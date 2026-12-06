use std::collections::BTreeSet;

use klisp::{Syntax, SyntaxKind};

use crate::closure::{Closure, call_parts};
use crate::reserved::unannotated;

type Scope = BTreeSet<String>;

const HINT: char = '^';
const WILDCARD: &str = "_";
const REST: &str = "&";
const DEFINING: &[&str] = &["def", "defn", "defn-", "defsyntax", "deftest"];

/// The names `closure`'s code uses as klisp's own: symbols in evaluated
/// positions (including elements of quoted list literals `'([...])`, which
/// klisp evaluates) that no local binding or module definition shadows.
/// Binders, the names a definition introduces, type hints, and the arguments
/// the spec prelude reads as text instead of running them (the expected side
/// and the `=` of `(is (= ...))`, `with-commands` scripts, `with-stubs` keys,
/// `syntax/text` forms) do not count.
pub(crate) fn written_names(closure: &Closure) -> BTreeSet<String> {
    let module = module_definitions(closure);
    let mut walk = Walk::default();
    for file in closure.files() {
        for (form, _) in &file.forms {
            walk.code(form, &module);
        }
    }
    walk.written
}

fn module_definitions(closure: &Closure) -> Scope {
    closure
        .files()
        .flat_map(|file| &file.forms)
        .filter_map(|(form, _)| match call_parts(form)? {
            (head, [name, ..]) if DEFINING.contains(&head) => symbol_name(name),
            _ => None,
        })
        .collect()
}

fn symbol_name(node: &Syntax) -> Option<String> {
    match &node.kind {
        SyntaxKind::Symbol(name) => Some(name.to_string()),
        _ => None,
    }
}

fn is_symbol(node: &Syntax, expected: &str) -> bool {
    matches!(&node.kind, SyntaxKind::Symbol(name) if name.as_ref() == expected)
}

fn bind(pattern: &Syntax, scope: &mut Scope) {
    match &pattern.kind {
        SyntaxKind::Symbol(name)
            if !name.starts_with(HINT) && ![WILDCARD, REST].contains(&name.as_ref()) =>
        {
            scope.insert(name.to_string());
        }
        SyntaxKind::List(items) => unannotated(items)
            .skip(1)
            .for_each(|item| bind(item, scope)),
        SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
            unannotated(items).for_each(|item| bind(item, scope));
        }
        SyntaxKind::Map(entries) => {
            for (key, value) in entries {
                bind(key, scope);
                bind(value, scope);
            }
        }
        _ => {}
    }
}

fn bound(scope: &Scope, pattern: &Syntax) -> Scope {
    let mut inner = scope.clone();
    bind(pattern, &mut inner);
    inner
}

#[derive(Default)]
struct Walk {
    written: BTreeSet<String>,
}

impl Walk {
    fn code(&mut self, node: &Syntax, scope: &Scope) {
        match &node.kind {
            SyntaxKind::Symbol(name) => self.name(name, scope),
            SyntaxKind::List(items) => self.form(&unannotated(items).collect::<Vec<_>>(), scope),
            SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
                self.each(unannotated(items), scope);
            }
            SyntaxKind::Map(entries) => {
                for (key, value) in entries {
                    self.code(key, scope);
                    self.code(value, scope);
                }
            }
            SyntaxKind::Quote(inner) => {
                if let SyntaxKind::List(items) = &inner.kind {
                    self.each(unannotated(items), scope);
                }
            }
            _ => {}
        }
    }

    fn each<'a>(&mut self, items: impl IntoIterator<Item = &'a Syntax>, scope: &Scope) {
        for item in items {
            self.code(item, scope);
        }
    }

    fn name(&mut self, name: &str, scope: &Scope) {
        if !scope.contains(name) && !name.starts_with(HINT) {
            self.written.insert(name.to_string());
        }
    }

    fn form(&mut self, items: &[&Syntax], scope: &Scope) {
        let Some((head, rest)) = items.split_first() else {
            return;
        };
        match &head.kind {
            SyntaxKind::Symbol(name) if !scope.contains(name.as_ref()) => {
                self.head(name, rest, scope);
            }
            _ => self.each(items.iter().copied(), scope),
        }
    }

    fn head(&mut self, head: &str, rest: &[&Syntax], scope: &Scope) {
        let after_first = rest.get(1..).unwrap_or(&[]);
        match head {
            "is" => self.assertion(rest, scope),
            "with-stubs" => self.stubs(rest, scope),
            "signature?" | "refused?" | "requires" => {}
            "deftest" | "testing" | "runtime-error?" | "fails?" | "with-commands" | "with-fuel" => {
                self.each(after_first.iter().copied(), scope);
            }
            _ => {
                self.name(head, scope);
                self.language_form(head, rest, scope);
            }
        }
    }

    fn language_form(&mut self, head: &str, rest: &[&Syntax], scope: &Scope) {
        let after_first = rest.get(1..).unwrap_or(&[]);
        match head {
            "fn" | "pred" | "action" => self.function(rest, scope),
            "defn" | "defn-" => self.function(after_first, scope),
            "let" | "loop" | "io/do" | "if_let" | "when_let" => self.bindings(rest, scope),
            "as->" => self.threaded_as(rest, scope),
            "match" => self.match_arms(rest, scope),
            "def" => self.each(after_first.iter().copied(), scope),
            "defsyntax" => self.templates(after_first, scope),
            "deftype" | "defdata" | "defsig" | "include" | "syntax/text" | "syntax/line" => {}
            _ => self.each(rest.iter().copied(), scope),
        }
    }

    fn function(&mut self, rest: &[&Syntax], scope: &Scope) {
        let Some(at) = rest
            .iter()
            .position(|item| matches!(item.kind, SyntaxKind::Vector(_)))
        else {
            return;
        };
        let inner = bound(scope, rest[at]);
        self.each(rest[at + 1..].iter().copied(), &inner);
    }

    fn bindings(&mut self, rest: &[&Syntax], scope: &Scope) {
        let Some((bindings, body)) = rest.split_first() else {
            return;
        };
        let SyntaxKind::Vector(pairs) = &bindings.kind else {
            return;
        };
        let pairs: Vec<&Syntax> = unannotated(pairs).collect();
        let mut inner = scope.clone();
        for pair in pairs.chunks(2) {
            if let [pattern, value] = pair {
                self.code(value, &inner);
                bind(pattern, &mut inner);
            }
        }
        self.each(body.iter().copied(), &inner);
    }

    fn threaded_as(&mut self, rest: &[&Syntax], scope: &Scope) {
        if let [expr, name, steps @ ..] = rest {
            self.code(expr, scope);
            self.each(steps.iter().copied(), &bound(scope, name));
        }
    }

    fn match_arms(&mut self, rest: &[&Syntax], scope: &Scope) {
        let Some((target, arms)) = rest.split_first() else {
            return;
        };
        self.code(target, scope);
        for arm in arms.chunks(2) {
            if let [pattern, result] = arm {
                self.code(result, &bound(scope, pattern));
            }
        }
    }

    fn templates(&mut self, clauses: &[&Syntax], scope: &Scope) {
        for clause in clauses {
            if let SyntaxKind::List(parts) = &clause.kind
                && let [_pattern, template] = parts.as_slice()
            {
                self.code(template, scope);
            }
        }
    }

    fn assertion(&mut self, rest: &[&Syntax], scope: &Scope) {
        if let [checked] = rest
            && let SyntaxKind::List(parts) = &checked.kind
            && let [equals, _expected, actual] = unannotated(parts).collect::<Vec<_>>()[..]
            && is_symbol(equals, "=")
        {
            self.code(actual, scope);
            return;
        }
        self.each(rest.iter().copied(), scope);
    }

    fn stubs(&mut self, rest: &[&Syntax], scope: &Scope) {
        let Some((stubs, body)) = rest.split_first() else {
            return;
        };
        if let SyntaxKind::Map(entries) = &stubs.kind {
            self.each(entries.iter().map(|(_, stub)| stub), scope);
        }
        self.each(body.iter().copied(), scope);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use klisp::SourceLimits;

    use super::written_names;
    use crate::closure::Closure;

    fn written(source: &str) -> BTreeSet<String> {
        let closure = Closure::load(
            "t.spec.klisp",
            source,
            SourceLimits::default(),
            &|name: &str| Err(format!("no fixture `{name}`")),
        );
        written_names(&closure)
    }

    fn assert_written(source: &str, counted: &[&str], not_counted: &[&str]) {
        let names = written(source);
        for name in counted {
            assert!(names.contains(*name), "`{name}` not counted in {source}");
        }
        for name in not_counted {
            assert!(!names.contains(*name), "`{name}` counted in {source}");
        }
    }

    #[test]
    fn given_fn_parameters_when_counted_then_they_and_their_uses_do_not_count_but_the_body_does() {
        assert_written(
            "(def f (fn [action not] (action (car not))))",
            &["fn", "def", "car"],
            &["action", "not"],
        );
    }

    #[test]
    fn given_destructuring_and_keys_parameters_when_counted_then_the_bound_names_do_not_count() {
        assert_written(
            "(def f (fn [[car cdr] {:keys [reverse]}] (fold car cdr reverse)))",
            &["fold"],
            &["car", "cdr", "reverse"],
        );
    }

    #[test]
    fn given_defn_when_counted_then_its_name_hint_and_parameters_do_not_count() {
        assert_written(
            "(defn reverse ^(map text int) [keys] (str keys))\n(defn- vals int [get] (fst get))",
            &["defn", "defn-", "str", "fst"],
            &["reverse", "map", "keys", "vals", "get"],
        );
    }

    #[test]
    fn given_pred_and_action_when_counted_then_their_parameters_do_not_count() {
        assert_written(
            "(def p (pred [car] (is_nil car)))\n(def a (action [cdr] (io/done cdr)))",
            &["pred", "action", "is_nil", "io/done"],
            &["car", "cdr"],
        );
    }

    #[test]
    fn given_let_and_loop_bindings_when_counted_then_names_do_not_count_and_values_do() {
        assert_written(
            "(def f (fn [] (let [car (cdr '(1)) [fst snd] (merge {} {})] (loop [keys (vals {})] (recur car)))))",
            &["let", "loop", "recur", "cdr", "merge", "vals"],
            &["car", "fst", "snd", "keys"],
        );
    }

    #[test]
    fn given_option_and_io_binders_when_counted_then_names_do_not_count_and_values_do() {
        assert_written(
            "(def f (fn [m] (if_let [car (get m 1)] car (when_let [cdr (get_or m 1 nil)] cdr))))\n\
             (def g (fn [] (io/do [keys (io/done 1)] (as-> (reverse '()) vals (str vals keys)))))",
            &[
                "if_let", "when_let", "get", "get_or", "io/do", "io/done", "as->", "reverse", "str",
            ],
            &["car", "cdr", "keys", "vals"],
        );
    }

    #[test]
    fn given_match_patterns_when_counted_then_pattern_names_do_not_count_and_results_do() {
        assert_written(
            "(def f (fn [x] (match x nil (str 1) (some car) (car 1) (cons fst rest) (fst rest))))",
            &["match", "str"],
            &["some", "car", "cons", "fst", "rest"],
        );
    }

    #[test]
    fn given_module_definitions_when_counted_then_defined_names_do_not_count_anywhere() {
        assert_written(
            "(def keys (fn [] 1))\n(defsyntax vals ([?x] (str ?x)))\n(deftest merge (is (keys)) (vals 1))",
            &["def", "defsyntax", "str"],
            &["keys", "vals", "merge"],
        );
    }

    #[test]
    fn given_deftype_and_defdata_when_counted_then_only_their_heads_count() {
        assert_written(
            "(deftype Lookup (map text int))\n(defdata Shape (Circle float) (keys int))",
            &["deftype", "defdata"],
            &["map", "keys", "Lookup", "Shape", "Circle"],
        );
    }

    #[test]
    fn given_defsig_when_counted_then_only_its_head_counts() {
        assert_written(
            "(defsig f [(fn [a] b) (list a) (map text int) (set text) (open {:k int})] -> (io (option b)))",
            &["defsig"],
            &[
                "f", "fn", "a", "b", "list", "map", "set", "open", "->", "io", "option",
            ],
        );
    }

    #[test]
    fn given_type_hints_when_counted_then_the_hint_forms_do_not_count() {
        assert_written(
            "(def f (fn ^(map text int) [] {}))\n(def g (fn ^ (map text int) [] {}))\n(def h (fn ^set [] (car '())))",
            &["car"],
            &["map", "set", "^set", "^"],
        );
    }

    #[test]
    fn given_is_with_equals_when_counted_then_equals_and_the_expected_side_do_not_count() {
        assert_written(
            "(deftest t (is (= 3 (car '(3)))) (is (not (= 1 (cdr '())))))",
            &["car", "not", "cdr"],
            &[],
        );
        assert_written("(deftest t (is (= 3 (car '(3)))))", &["car"], &["="]);
        assert_written("(deftest t (is (not (= 1 2))))", &["not", "="], &[]);
    }

    #[test]
    fn given_assertion_texts_when_counted_then_only_evaluated_arguments_count() {
        assert_written(
            "(deftest t (signature? \"(int) -> int\" reverse) (runtime-error? \"x\" (car '())) (fails? \"y\" (io/fail \"y\")))",
            &["car", "io/fail"],
            &["reverse"],
        );
    }

    #[test]
    fn given_with_stubs_when_counted_then_keys_do_not_count_and_stub_bodies_do() {
        assert_written(
            "(deftest t (with-stubs {reverse (fn [u] (str u))} (is true)))",
            &["str", "fn"],
            &["reverse", "u"],
        );
    }

    #[test]
    fn given_a_with_commands_script_when_counted_then_nothing_in_it_counts() {
        assert_written(
            "(deftest t (with-commands [(reverse \"a\") 1 (keys \"b\") (fail \"x\")] (is (car '(1)))))",
            &["car"],
            &["reverse", "keys", "fail"],
        );
    }

    #[test]
    fn given_syntax_text_and_line_when_counted_then_their_forms_do_not_count() {
        assert_written(
            "(def f (fn [] [(syntax/text (car 1)) (syntax/line (cdr 1))]))",
            &["syntax/text", "syntax/line"],
            &["car", "cdr"],
        );
    }

    #[test]
    fn given_a_local_shadowing_a_head_when_called_then_the_head_does_not_count() {
        assert_written("(def f (fn [map] (map 1)))", &["fn"], &["map"]);
    }

    #[test]
    fn given_a_quoted_list_with_expressions_when_counted_then_its_elements_count_as_code() {
        assert_written(
            "(def f (fn [x] '((+ 1 2) (car x))))",
            &["fn", "+", "car"],
            &["x"],
        );
    }
}
