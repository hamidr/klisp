use std::collections::BTreeSet;

use klisp::{SourceLimits, Syntax, SyntaxKind};

use crate::closure::{SourceFile, call_parts, top_level_forms};
use crate::deftest::RUNNER_NAMESPACE;
use crate::{Failure, FailureKind};

const PATTERN_VARIABLE: char = '?';
const ELLIPSIS: &str = "...";
const ANNOTATION: &str = "^";
const DEFDATA: &str = "defdata";

/// Every name the spec prelude defines, and every name its templates use
/// without binding it. The runner's dialect reserves them in klisp
/// ([`klisp::Dialect::reserve_names`]), so no spec file or fixture can define
/// or bind one and change what an assertion's expansion means.
pub(crate) fn prelude_names(prelude: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (form, _) in top_level_forms(prelude, SourceLimits::default()) {
        let Some(("defsyntax", [name, clauses @ ..])) = call_parts(&form) else {
            continue;
        };
        names.extend(symbol_name(name));
        for clause in clauses {
            if let SyntaxKind::List(parts) = &clause.kind
                && let [_pattern, template] = parts.as_slice()
            {
                template_names(template, &BTreeSet::new(), &mut names);
            }
        }
    }
    names
}

/// Every `spec/` name written in `file`, and every `defdata` whose
/// constructors land in `spec/`: those names are the runner's own commands
/// and macros, which only the spec prelude may write. Macros cannot build a
/// symbol from parts, so a `spec/` name the module calls is always written
/// somewhere in the spec file, a fixture or a prelude.
pub(crate) fn runner_names_written(file: &SourceFile) -> Vec<Failure> {
    let mut scan = Scan {
        line_offset: 0,
        found: Vec::new(),
    };
    for (form, line) in &file.forms {
        scan.line_offset = line.saturating_sub(form.pos.line);
        scan.visit(form, Slot::Other);
    }
    scan.found
}

fn template_names(node: &Syntax, scope: &BTreeSet<String>, names: &mut BTreeSet<String>) {
    match &node.kind {
        SyntaxKind::Symbol(name)
            if !name.starts_with(PATTERN_VARIABLE)
                && name.as_ref() != ELLIPSIS
                && !scope.contains(name.as_ref()) =>
        {
            names.insert(name.to_string());
        }
        SyntaxKind::List(items) => match call_parts(node) {
            Some((head @ "let", [bindings, body @ ..])) => {
                names.insert(head.to_string());
                let mut inner = scope.clone();
                if let SyntaxKind::Vector(pairs) = &bindings.kind {
                    for pair in pairs.chunks(2) {
                        if let [_, value] = pair {
                            template_names(value, &inner, names);
                        }
                        inner.extend(symbol_name(&pair[0]));
                    }
                }
                body.iter()
                    .for_each(|item| template_names(item, &inner, names));
            }
            Some((head @ "fn", rest)) => {
                names.insert(head.to_string());
                let parts: Vec<&Syntax> = unannotated(rest).collect();
                let mut inner = scope.clone();
                let body = if let Some((params, body)) = parts.split_first()
                    && let SyntaxKind::Vector(params) = &params.kind
                {
                    inner.extend(unannotated(params).filter_map(symbol_name));
                    body
                } else {
                    &parts[..]
                };
                body.iter()
                    .for_each(|item| template_names(item, &inner, names));
            }
            _ => unannotated(items).for_each(|item| template_names(item, scope, names)),
        },
        SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
            unannotated(items).for_each(|item| template_names(item, scope, names));
        }
        SyntaxKind::Map(entries) => entries.iter().for_each(|(key, value)| {
            template_names(key, scope, names);
            template_names(value, scope, names);
        }),
        SyntaxKind::Quote(inner) => template_names(inner, scope, names),
        _ => {}
    }
}

fn symbol_name(node: &Syntax) -> Option<String> {
    match &node.kind {
        SyntaxKind::Symbol(name) => Some(name.to_string()),
        _ => None,
    }
}

pub(crate) fn unannotated(items: &[Syntax]) -> impl Iterator<Item = &Syntax> {
    let mut skip = false;
    items.iter().filter(move |item| {
        let hint = match &item.kind {
            SyntaxKind::Symbol(s) => s.starts_with(ANNOTATION).then(|| s.as_ref() == ANNOTATION),
            _ => None,
        };
        let keep = !skip && hint.is_none();
        skip = hint == Some(true);
        keep
    })
}

#[derive(Clone, Copy)]
enum Slot<'a> {
    Head,
    NamedBy(&'a str),
    Other,
}

struct Scan {
    line_offset: u32,
    found: Vec<Failure>,
}

impl Scan {
    fn visit(&mut self, node: &Syntax, slot: Slot<'_>) {
        match &node.kind {
            SyntaxKind::Symbol(name) => self.check(node, name, slot),
            SyntaxKind::List(items) => {
                self.check_constructors(node);
                let head = match items.first().map(|head| &head.kind) {
                    Some(SyntaxKind::Symbol(head)) => Some(head.as_ref()),
                    _ => None,
                };
                for (index, item) in items.iter().enumerate() {
                    let slot = match (index, head) {
                        (0, _) => Slot::Head,
                        (1, Some(head)) => Slot::NamedBy(head),
                        _ => Slot::Other,
                    };
                    self.visit(item, slot);
                }
            }
            SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
                items.iter().for_each(|item| self.visit(item, Slot::Other));
            }
            SyntaxKind::Map(entries) => entries.iter().for_each(|(key, value)| {
                self.visit(key, Slot::Other);
                self.visit(value, Slot::Other);
            }),
            SyntaxKind::Quote(inner) => self.visit(inner, Slot::Other),
            _ => {}
        }
    }

    fn check(&mut self, node: &Syntax, name: &str, slot: Slot<'_>) {
        if !name.starts_with(RUNNER_NAMESPACE) {
            return;
        }
        let assertion = match slot {
            Slot::Head => format!("({name} ...)"),
            Slot::NamedBy(head) => format!("({head} {name} ...)"),
            Slot::Other => name.to_string(),
        };
        self.report(node, assertion, name.to_string());
    }

    fn check_constructors(&mut self, node: &Syntax) {
        let Some((DEFDATA, [type_name, variants @ ..])) = call_parts(node) else {
            return;
        };
        let SyntaxKind::Symbol(type_name) = &type_name.kind else {
            return;
        };
        for variant in variants {
            let name = match (&variant.kind, call_parts(variant)) {
                (SyntaxKind::Symbol(name), _) => name.as_ref(),
                (_, Some((name, _))) => name,
                _ => continue,
            };
            let constructor = format!("{type_name}/{name}");
            if constructor.starts_with(RUNNER_NAMESPACE) {
                self.report(variant, format!("({DEFDATA} {type_name} ...)"), constructor);
            }
        }
    }

    fn report(&mut self, node: &Syntax, assertion: String, name: String) {
        self.found.push(Failure {
            assertion,
            path: Vec::new(),
            file: None,
            line: self.line_offset.saturating_add(node.pos.line),
            kind: FailureKind::Reserved { name },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::prelude_names;
    use crate::deftest::{RUNNER_NAMESPACE, SPEC_PRELUDE};

    fn unprefixed(prelude: &str) -> Vec<String> {
        prelude_names(prelude)
            .into_iter()
            .filter(|name| !name.starts_with(RUNNER_NAMESPACE))
            .collect()
    }

    #[test]
    fn given_the_spec_prelude_when_reserved_names_are_derived_then_they_are_its_macros_and_the_free_names_of_its_templates()
     {
        assert_eq!(
            unprefixed(SPEC_PRELUDE),
            vec![
                "!",
                "def",
                "deftest",
                "fails?",
                "fn",
                "io/catch",
                "io/done",
                "io/fail",
                "io/map",
                "io/then",
                "is",
                "let",
                "refused?",
                "runtime-error?",
                "signature?",
                "some",
                "syntax/line",
                "syntax/text",
                "testing",
                "with-commands",
                "with-fuel",
                "with-stubs",
            ]
        );
    }

    #[test]
    fn given_a_name_bound_in_one_template_and_free_in_another_when_derived_then_it_stays_reserved()
    {
        assert_eq!(
            unprefixed(
                "(defsyntax a ([?x] (let [k ?x] (k ?x))))\n(defsyntax b ([?x] (fn [j] (k j))))"
            ),
            vec!["a", "b", "fn", "k", "let"]
        );
    }

    #[test]
    fn given_the_run_docs_when_their_reserved_list_is_read_then_it_equals_the_derived_names() {
        let docs = include_str!("lib.rs")
            .split_once("/// Reserved names:")
            .and_then(|(_, rest)| rest.split_once("defines or its templates call ("))
            .and_then(|(_, rest)| rest.split_once(')'))
            .map(|(list, _)| list)
            .expect("the run docs list the reserved names in parentheses");
        let mut documented: Vec<&str> = docs.split('`').skip(1).step_by(2).collect();
        documented.sort_unstable();

        assert_eq!(documented, unprefixed(SPEC_PRELUDE));
    }
}
