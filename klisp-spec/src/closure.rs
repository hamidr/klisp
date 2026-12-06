use std::collections::BTreeSet;
use std::sync::Arc;

use klisp::{SourceLimits, Syntax, SyntaxKind, parse_form, scan_balanced_form};

use crate::{Failure, FailureKind, FileFailure};

pub(crate) struct SourceFile {
    pub(crate) name: String,
    pub(crate) forms: Vec<(Syntax, u32)>,
}

pub(crate) struct Closure {
    pub(crate) spec: SourceFile,
    pub(crate) fixtures: Vec<SourceFile>,
    pub(crate) unread: Vec<FileFailure>,
}

impl Closure {
    pub(crate) fn load(
        name: &str,
        source: &str,
        limits: SourceLimits,
        loader: &dyn Fn(&str) -> Result<String, String>,
    ) -> Self {
        let spec = SourceFile {
            name: name.to_string(),
            forms: top_level_forms(source, limits),
        };
        let mut walk = IncludeWalk {
            limits,
            loader,
            seen: BTreeSet::from([name.to_string()]),
            fixtures: Vec::new(),
            unread: Vec::new(),
        };
        walk.visit(&spec.name, includes(&spec.forms));
        Closure {
            spec,
            fixtures: walk.fixtures,
            unread: walk.unread,
        }
    }

    pub(crate) fn files(&self) -> impl Iterator<Item = &SourceFile> {
        std::iter::once(&self.spec).chain(&self.fixtures)
    }

    pub(crate) fn symbols(&self) -> BTreeSet<Arc<str>> {
        let mut symbols = BTreeSet::new();
        for file in self.files() {
            collect_symbols(file.forms.iter().map(|(form, _)| form), &mut symbols);
        }
        symbols
    }
}

struct IncludeWalk<'a> {
    limits: SourceLimits,
    loader: &'a dyn Fn(&str) -> Result<String, String>,
    seen: BTreeSet<String>,
    fixtures: Vec<SourceFile>,
    unread: Vec<FileFailure>,
}

impl IncludeWalk<'_> {
    fn visit(&mut self, from: &str, targets: Vec<(String, u32)>) {
        for (target, line) in targets {
            if !self.seen.insert(target.clone()) {
                continue;
            }
            let text = match (self.loader)(&target) {
                Ok(text) => text,
                Err(reason) => {
                    self.unread.push(FileFailure {
                        file: from.to_string(),
                        failure: Failure {
                            assertion: format!("(include \"{target}\")"),
                            path: Vec::new(),
                            file: None,
                            line,
                            kind: FailureKind::Error(format!(
                                "the runner cannot read this fixture to check it: {reason}"
                            )),
                        },
                    });
                    continue;
                }
            };
            let forms = top_level_forms(&text, self.limits);
            let nested = includes(&forms);
            self.fixtures.push(SourceFile {
                name: target.clone(),
                forms,
            });
            self.visit(&target, nested);
        }
    }
}

fn includes(forms: &[(Syntax, u32)]) -> Vec<(String, u32)> {
    forms
        .iter()
        .filter_map(|(form, line)| match call_parts(form)? {
            ("include", [target]) => Some((include_target(target)?, *line)),
            _ => None,
        })
        .collect()
}

// TODO: klisp hands its loader the raw, undecoded literal text; when ADR-025
// decodes include paths at read time, decode here in the same change.
fn include_target(target: &Syntax) -> Option<String> {
    match &target.kind {
        SyntaxKind::Str(raw) => Some(raw.to_string()),
        _ => None,
    }
}

pub(crate) fn collect_symbols<'a>(
    forms: impl IntoIterator<Item = &'a Syntax>,
    symbols: &mut BTreeSet<Arc<str>>,
) {
    for form in forms {
        match &form.kind {
            SyntaxKind::Symbol(name) => {
                symbols.insert(Arc::clone(name));
            }
            SyntaxKind::List(items) | SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
                collect_symbols(items, symbols);
            }
            SyntaxKind::Map(entries) => {
                for (key, value) in entries {
                    collect_symbols([key, value], symbols);
                }
            }
            SyntaxKind::Quote(inner) => collect_symbols([inner.as_ref()], symbols),
            _ => {}
        }
    }
}

pub(crate) fn call_parts(node: &Syntax) -> Option<(&str, &[Syntax])> {
    let SyntaxKind::List(items) = &node.kind else {
        return None;
    };
    let (head, rest) = items.split_first()?;
    match &head.kind {
        SyntaxKind::Symbol(name) => Some((name.as_ref(), rest)),
        _ => None,
    }
}

pub(crate) fn top_level_forms(source: &str, limits: SourceLimits) -> Vec<(Syntax, u32)> {
    let mut forms = Vec::new();
    let mut offset = 0;
    let mut lines_before = 0u32;
    while let Ok(len) = scan_balanced_form(&source[offset..], limits) {
        let text = &source[offset..offset + len];
        if let Ok(form) = parse_form(text, limits) {
            let line = lines_before.saturating_add(form.pos.line);
            forms.push((form, line));
        }
        let newlines = u32::try_from(text.matches('\n').count()).unwrap_or(u32::MAX);
        lines_before = lines_before.saturating_add(newlines);
        offset += len;
    }
    forms
}

#[cfg(test)]
mod tests {
    use klisp::SourceLimits;

    use super::Closure;
    use crate::FailureKind;

    #[test]
    fn given_an_include_the_loader_cannot_read_when_the_closure_loads_then_it_is_reported_at_the_include()
     {
        let loader = |name: &str| -> Result<String, String> {
            match name {
                "a\\\\b.klisp" => Ok("(include \"gone.klisp\")\n".to_string()),
                other => Err(format!("`{other}` not found")),
            }
        };
        let closure = Closure::load(
            "one.spec.klisp",
            "(include \"a\\\\b.klisp\")\n",
            SourceLimits::default(),
            &loader,
        );

        let names: Vec<&str> = closure.files().map(|file| file.name.as_str()).collect();
        assert_eq!(names, vec!["one.spec.klisp", "a\\\\b.klisp"]);
        assert_eq!(closure.unread.len(), 1);
        let unread = &closure.unread[0];
        assert_eq!(unread.file, "a\\\\b.klisp");
        assert_eq!(unread.failure.line, 1);
        assert_eq!(unread.failure.assertion, "(include \"gone.klisp\")");
        assert!(
            matches!(&unread.failure.kind, FailureKind::Error(message) if message.contains("`gone.klisp` not found")),
            "{:?}",
            unread.failure.kind
        );
    }
}
