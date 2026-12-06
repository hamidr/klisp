use std::collections::BTreeMap;
use std::fmt::Write;

use klisp::{Syntax, SyntaxKind};

use crate::closure::{Closure, SourceFile, call_parts};
use crate::literal::unescape;
use crate::reserved::runner_names_written;
use crate::{Failure, FailureKind, FileFailure};

const RUNTIME_ERROR: &str = "runtime-error?";
const TESTING: &str = "testing";
const WITH_STUBS: &str = "with-stubs";
const WITH_COMMANDS: &str = "with-commands";
const WITH_FUEL: &str = "with-fuel";

pub(crate) type DirectStubs = BTreeMap<String, Vec<(u32, String)>>;

#[derive(Default)]
pub(crate) struct Placement {
    pub(crate) deftests: BTreeMap<String, Vec<Failure>>,
    pub(crate) outside: Vec<FileFailure>,
    pub(crate) direct_stubs: DirectStubs,
    pub(crate) reserved_written: bool,
}

pub(crate) fn misplaced_forms(closure: &Closure) -> Placement {
    let mut placement = Placement::default();
    placement.add_reserved(&closure.spec);
    for (form, line) in &closure.spec.forms {
        let mut walk = Walk::new(form, *line);
        match deftest_parts(form) {
            Some((name, body)) => {
                body.iter().for_each(|item| walk.direct(item, false));
                placement
                    .direct_stubs
                    .entry(name.clone())
                    .or_default()
                    .append(&mut walk.direct_stubs);
                if !walk.found.is_empty() {
                    placement
                        .deftests
                        .entry(name)
                        .or_default()
                        .extend(walk.found);
                }
            }
            None => {
                walk.nested(form);
                placement.add_outside(&closure.spec, walk.found);
            }
        }
    }
    for fixture in &closure.fixtures {
        placement.add_reserved(fixture);
        for (form, line) in &fixture.forms {
            let mut walk = Walk::new(form, *line);
            walk.nested(form);
            placement.add_outside(fixture, walk.found);
        }
    }
    placement.outside.extend(closure.unread.iter().cloned());
    placement
}

impl Placement {
    fn add_reserved(&mut self, file: &SourceFile) {
        let found = runner_names_written(file);
        self.reserved_written |= !found.is_empty();
        self.add_outside(file, found);
    }

    fn add_outside(&mut self, file: &SourceFile, found: Vec<Failure>) {
        self.outside
            .extend(found.into_iter().map(|failure| FileFailure {
                file: file.name.clone(),
                failure,
            }));
    }
}

pub(crate) fn deftest_parts(form: &Syntax) -> Option<(String, &[Syntax])> {
    match call_parts(form)? {
        ("deftest", [name, body @ ..]) => match &name.kind {
            SyntaxKind::Symbol(name) => Some((name.to_string(), body)),
            _ => None,
        },
        _ => None,
    }
}

struct Walk {
    line_offset: u32,
    path: Vec<String>,
    found: Vec<Failure>,
    direct_stubs: Vec<(u32, String)>,
}

impl Walk {
    fn new(form: &Syntax, line: u32) -> Self {
        Walk {
            line_offset: line.saturating_sub(form.pos.line),
            path: Vec::new(),
            found: Vec::new(),
            direct_stubs: Vec::new(),
        }
    }

    fn line(&self, node: &Syntax) -> u32 {
        self.line_offset.saturating_add(node.pos.line)
    }

    fn direct(&mut self, node: &Syntax, in_block: bool) {
        match call_parts(node) {
            Some((RUNTIME_ERROR, args)) if !in_block => {
                args.iter().for_each(|arg| self.nested(arg));
            }
            Some((TESTING, [label, body @ ..])) => {
                self.nested(label);
                self.path.push(label_text(label));
                body.iter().for_each(|item| self.direct(item, in_block));
                self.path.pop();
            }
            Some((WITH_FUEL, [fuel, body @ ..])) => {
                self.nested(fuel);
                body.iter().for_each(|item| self.direct(item, in_block));
            }
            Some((WITH_STUBS, [stubs, body @ ..])) => {
                self.nested(stubs);
                self.direct_stubs
                    .push((self.line(stubs), syntax_text(stubs)));
                body.iter().for_each(|item| self.direct(item, true));
            }
            Some((WITH_COMMANDS, [script, body @ ..])) => {
                self.nested(script);
                body.iter().for_each(|item| self.direct(item, true));
            }
            _ => self.nested(node),
        }
    }

    fn nested(&mut self, node: &Syntax) {
        let label = match call_parts(node) {
            Some((RUNTIME_ERROR, args)) => {
                self.report(node, args);
                None
            }
            Some((WITH_STUBS, [stubs, ..])) => {
                self.report_stubs(stubs);
                None
            }
            Some((TESTING, [label, ..])) => Some(label_text(label)),
            _ => None,
        };
        if let Some(label) = &label {
            self.path.push(label.clone());
        }
        match &node.kind {
            SyntaxKind::List(items) | SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
                items.iter().for_each(|item| self.nested(item));
            }
            SyntaxKind::Map(entries) => entries.iter().for_each(|(key, value)| {
                self.nested(key);
                self.nested(value);
            }),
            _ => {}
        }
        if label.is_some() {
            self.path.pop();
        }
    }

    fn report(&mut self, node: &Syntax, args: &[Syntax]) {
        let (assertion, checked) = match args {
            [expected, expr] => (
                format!(
                    "({RUNTIME_ERROR} {} {})",
                    syntax_text(expected),
                    syntax_text(expr)
                ),
                expr,
            ),
            _ => (syntax_text(node), node),
        };
        self.found.push(Failure {
            assertion,
            path: self.path.clone(),
            file: None,
            line: self.line(checked),
            kind: FailureKind::Misplaced,
        });
    }

    fn report_stubs(&mut self, stubs: &Syntax) {
        self.found.push(Failure {
            assertion: format!("({WITH_STUBS} {} ...)", syntax_text(stubs)),
            path: self.path.clone(),
            file: None,
            line: self.line(stubs),
            kind: FailureKind::Misplaced,
        });
    }
}

fn label_text(label: &Syntax) -> String {
    match &label.kind {
        SyntaxKind::Str(raw) => unescape(raw).unwrap_or_else(|_| raw.to_string()),
        _ => syntax_text(label),
    }
}

pub(crate) fn syntax_text(node: &Syntax) -> String {
    let mut out = String::new();
    write_syntax(&mut out, node);
    out
}

fn write_syntax(out: &mut String, node: &Syntax) {
    match &node.kind {
        SyntaxKind::Int(n) => {
            let _ = write!(out, "{n}");
        }
        SyntaxKind::Float(x) => {
            let text = x.to_string();
            out.push_str(&text);
            if !text.contains(['.', 'e', 'E']) {
                out.push_str(".0");
            }
        }
        SyntaxKind::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        SyntaxKind::Char(c) => write_char(out, *c),
        SyntaxKind::Str(raw) => {
            let _ = write!(out, "\"{raw}\"");
        }
        SyntaxKind::Symbol(name) => out.push_str(name),
        SyntaxKind::Key(raw) => {
            if !raw.starts_with(':') {
                out.push(':');
            }
            out.push_str(raw);
        }
        SyntaxKind::Unit => out.push_str("unit"),
        SyntaxKind::Nil | SyntaxKind::Unsupported => out.push_str("nil"),
        SyntaxKind::Quote(inner) => {
            out.push('\'');
            write_syntax(out, inner);
        }
        SyntaxKind::List(items) => write_delimited(out, "(", ")", items),
        SyntaxKind::Vector(items) => write_delimited(out, "[", "]", items),
        SyntaxKind::Set(items) => write_delimited(out, "#{", "}", items),
        SyntaxKind::Map(entries) => {
            out.push('{');
            for (i, (key, value)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_syntax(out, key);
                out.push(' ');
                write_syntax(out, value);
            }
            out.push('}');
        }
    }
}

fn write_delimited(out: &mut String, open: &str, close: &str, items: &[Syntax]) {
    out.push_str(open);
    let mut attach_next = false;
    for (i, item) in items.iter().enumerate() {
        if i > 0 && !attach_next {
            out.push(' ');
        }
        write_syntax(out, item);
        attach_next =
            matches!(&item.kind, SyntaxKind::Symbol(s) if matches!(s.as_ref(), "^" | "'"));
    }
    out.push_str(close);
}

fn write_char(out: &mut String, c: char) {
    match c {
        ' ' => out.push_str("\\space"),
        '\n' => out.push_str("\\newline"),
        '\t' => out.push_str("\\tab"),
        '\r' => out.push_str("\\return"),
        '\x08' => out.push_str("\\backspace"),
        '\x0c' => out.push_str("\\formfeed"),
        c if c.is_control() => {
            let _ = write!(out, "\\u{:04x}", c as u32);
        }
        c => {
            out.push('\\');
            out.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use klisp::{Limits, SourceLimits, Value, declare, parse_form};

    use super::syntax_text;

    fn klisp_text(form: &str) -> String {
        let function = declare("text", &format!("(fn [] (syntax/text {form}))")).unwrap();
        match function.call(&[], &Limits::unbounded(1_000)).result {
            Ok(Value::Text(text)) => text.to_string(),
            other => panic!("syntax/text of `{form}` gave {other:?}"),
        }
    }

    #[test]
    fn given_written_forms_when_printed_then_the_text_matches_klisp_syntax_text() {
        for form in [
            "(runtime-error? \"division by zero\"\n   (/ 1 x))",
            "(f 1 -2 1.5 2.0 1e300 true false nil unit)",
            "[\\a \\space \\newline \\tab \"say \\\"hi\\\"\\n\"]",
            "{:a 1 :b [x y]}",
            "#{1 2}",
            "'(1 (g))",
            "(fn ^int [^text s] (count s))",
            "(let [x {1 \"one\"}] ?expr)",
            "[\\return]",
            "[\\\u{c}]",
            "[\\\u{8}]",
            "[\\\u{1}]",
            "[\\\u{e9}]",
            "(f -1.5 -0.0 -2 0.1)",
            "(f () [] {} #{})",
            "(get m :ns/key)",
        ] {
            let parsed = parse_form(form, SourceLimits::default())
                .unwrap_or_else(|diagnostic| panic!("`{form}` does not parse: {diagnostic:?}"));
            assert_eq!(syntax_text(&parsed), klisp_text(form), "for `{form}`");
        }
    }
}
