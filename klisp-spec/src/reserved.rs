use std::collections::BTreeSet;

use klisp::{SourceLimits, Syntax, SyntaxKind};

use crate::closure::{SourceFile, call_parts, top_level_forms};
use crate::deftest::RUNNER_NAMESPACE;
use crate::{Failure, FailureKind};

const ANNOTATION: &str = "^";
const DEFDATA: &str = "defdata";

/// Every DSL entry point the spec prelude defines (its `defsyntax` names
/// outside the `spec/` namespace). The runner's dialect reserves them in klisp
/// ([`klisp::Dialect::reserve_names`]), so no spec file or fixture can
/// override a DSL keyword at the call site. Free names inside prelude templates
/// are protected by definition-site macro hygiene, and `spec/` names written in
/// source are refused by [`runner_names_written`].
pub(crate) fn prelude_names(prelude: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (form, _) in top_level_forms(prelude, SourceLimits::default()) {
        let Some(("defsyntax", [name, ..])) = call_parts(&form) else {
            continue;
        };
        if let SyntaxKind::Symbol(name) = &name.kind
            && !name.starts_with(RUNNER_NAMESPACE)
        {
            names.insert(name.to_string());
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
    use crate::deftest::SPEC_PRELUDE;

    fn derived(prelude: &str) -> Vec<String> {
        prelude_names(prelude).into_iter().collect()
    }

    #[test]
    fn given_the_spec_prelude_when_reserved_names_are_derived_then_they_are_only_the_dsl_entry_points()
     {
        assert_eq!(
            derived(SPEC_PRELUDE),
            vec![
                "deftest",
                "fails?",
                "is",
                "refused?",
                "runtime-error?",
                "signature?",
                "testing",
                "with-commands",
                "with-fuel",
                "with-stubs",
            ]
        );
    }

    #[test]
    fn given_a_prelude_with_runner_and_template_names_when_derived_then_only_non_runner_defsyntax_names_are_reserved()
     {
        assert_eq!(
            derived(
                "(defsyntax spec/helper ([?x] (let [k ?x] (some k))))\n(defsyntax check ([?x] (io/then ?x (fn [y] (some y)))))"
            ),
            vec!["check"]
        );
    }

    #[test]
    fn given_the_run_docs_when_their_reserved_list_is_read_then_it_equals_the_derived_names() {
        let docs = include_str!("lib.rs")
            .split_once("/// Reserved names:")
            .and_then(|(_, rest)| rest.split_once("defines ("))
            .and_then(|(_, rest)| rest.split_once(')'))
            .map(|(list, _)| list)
            .expect("the run docs list the reserved names in parentheses");
        let mut documented: Vec<&str> = docs.split('`').skip(1).step_by(2).collect();
        documented.sort_unstable();

        assert_eq!(documented, derived(SPEC_PRELUDE));
    }
}
