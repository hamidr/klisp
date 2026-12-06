use std::borrow::Cow;

use klisp::{SourceLimits, Syntax, SyntaxKind, parse_form, scan_balanced_form};

use crate::closure::{Closure, call_parts};
use crate::placement::syntax_text;

const REQUIRES: &str = "requires";
const FEATURES: [(&str, bool); 1] = [("pipe", cfg!(feature = "pipe"))];
const UNKNOWN: &str = "requires takes one feature name the runner knows";
const MISPLACED: &str = "requires must be the first form of a spec file, written once, outside any deftest, macro or fixture";

pub(crate) struct Requirement<'a> {
    pub(crate) missing: Option<String>,
    pub(crate) source: Cow<'a, str>,
}

pub(crate) fn requirement<'a>(
    closure: &Closure,
    source: &'a str,
    limits: SourceLimits,
) -> Result<Requirement<'a>, String> {
    let header = header(source, limits);
    let mut errors = Vec::new();
    let mut missing = None;
    if let Some((form, _)) = &header {
        match feature(form) {
            Some((name, compiled)) => missing = (!compiled).then(|| name.to_string()),
            None => errors.push(render(&closure.spec.name, form.pos.line, form, &unknown())),
        }
    }
    let mut misplaced = Vec::new();
    for (index, file) in closure.files().enumerate() {
        let skip = usize::from(index == 0 && header.is_some());
        for (form, line) in file.forms.iter().skip(skip) {
            let offset = line.saturating_sub(form.pos.line);
            calls(form, &mut |call| {
                let line = offset.saturating_add(call.pos.line);
                misplaced.push(render(&file.name, line, call, MISPLACED));
            });
        }
    }
    errors.append(&mut misplaced);
    if !errors.is_empty() {
        return Err(errors.join("\n\n"));
    }
    let source = match header {
        Some((_, len)) => Cow::Owned(blanked(source, len)),
        None => Cow::Borrowed(source),
    };
    Ok(Requirement { missing, source })
}

pub(crate) fn skip_reason(feature: &str) -> String {
    format!("({REQUIRES} {feature}): the runner was built without the `{feature}` feature")
}

fn header(source: &str, limits: SourceLimits) -> Option<(Syntax, usize)> {
    let len = scan_balanced_form(source, limits).ok()?;
    let form = parse_form(&source[..len], limits).ok()?;
    matches!(call_parts(&form), Some((REQUIRES, _))).then_some((form, len))
}

fn feature(form: &Syntax) -> Option<(&'static str, bool)> {
    let Some((_, [name])) = call_parts(form) else {
        return None;
    };
    let SyntaxKind::Symbol(name) = &name.kind else {
        return None;
    };
    FEATURES
        .into_iter()
        .find(|(known, _)| *known == name.as_ref())
}

fn unknown() -> String {
    let names: Vec<&str> = FEATURES.iter().map(|(name, _)| *name).collect();
    format!("{UNKNOWN}: {}", names.join(", "))
}

fn calls(node: &Syntax, found: &mut dyn FnMut(&Syntax)) {
    if matches!(call_parts(node), Some((REQUIRES, _))) {
        found(node);
    }
    match &node.kind {
        SyntaxKind::List(items) | SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
            items.iter().for_each(|item| calls(item, found));
        }
        SyntaxKind::Map(entries) => entries.iter().for_each(|(key, value)| {
            calls(key, found);
            calls(value, found);
        }),
        _ => {}
    }
}

fn render(file: &str, line: u32, form: &Syntax, message: &str) -> String {
    format!("{file}:{line}: {}\n  {message}", syntax_text(form))
}

fn blanked(source: &str, len: usize) -> String {
    let (header, rest) = source.split_at(len);
    header
        .chars()
        .map(|c| if matches!(c, '\n' | '\r') { c } else { ' ' })
        .chain(rest.chars())
        .collect()
}
