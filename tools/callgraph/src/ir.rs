//! Reads the text form of LLVM IR into defined functions with their direct
//! callees, the number of call sites that go through a pointer, and every
//! symbol whose address is taken.

use std::collections::{BTreeSet, HashMap};
use std::io::BufRead;

/// The rustc-generated shim behind `catch_unwind`: `__rust_try(try_fn,
/// data, catch_fn)` calls its two function arguments, so a call to it is
/// read as direct calls of both, and its own body counts no indirect call.
const RUST_TRY: &str = "__rust_try";

/// One IR module.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Module {
    /// Every function body.
    pub functions: Vec<Function>,
    /// Symbols of every `define`d or `declare`d function.
    pub function_symbols: BTreeSet<String>,
    /// Symbols written anywhere except as a direct callee or as the name a
    /// definition introduces: vtable and other constant initializers,
    /// stores, call arguments. A function among them can be called through
    /// a pointer, possibly from upstream code the IR does not show.
    pub references: BTreeSet<String>,
    /// The symbols each global's initializer references, by global name.
    pub global_references: HashMap<String, BTreeSet<String>>,
}

/// One `define`d function of an IR module.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Function {
    /// The mangled symbol as written after `@`.
    pub symbol: String,
    /// Symbols called by `call`, `invoke` or `callbr`, LLVM intrinsics and
    /// inline assembly left out, plus the functions a `__rust_try` call runs.
    pub callees: Vec<String>,
    /// Call sites whose callee is a value, not a symbol: `dyn` methods,
    /// function pointers, vtable slots.
    pub indirect_calls: usize,
    /// Symbols this body references other than as a direct callee.
    pub references: BTreeSet<String>,
}

impl Module {
    /// Functions `function` hands out a pointer to: the functions it
    /// references, and those referenced by the initializers of the globals
    /// it references, transitively (a vtable inside a static). Upstream code
    /// may call any of them, so each is a call-graph edge.
    pub fn reference_targets(&self, function: &Function) -> BTreeSet<String> {
        let mut targets = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut pending: Vec<&String> = function.references.iter().collect();
        while let Some(symbol) = pending.pop() {
            if !seen.insert(symbol) {
                continue;
            }
            if self.function_symbols.contains(symbol) {
                targets.insert(symbol.clone());
            } else if let Some(inner) = self.global_references.get(symbol) {
                pending.extend(inner);
            }
        }
        targets
    }
}

enum Callee {
    Direct(String),
    Indirect,
    Ignored,
}

/// Parses one IR module.
///
/// A call instruction whose callee cannot be read is an error, so a call
/// the parser does not understand can never drop out of the graph.
pub fn parse(input: impl BufRead) -> Result<Module, String> {
    let mut module = Module::default();
    let mut current: Option<Function> = None;
    for (number, line) in input.lines().enumerate() {
        let line = line.map_err(|error| format!("line {}: {error}", number + 1))?;
        match current.as_mut() {
            Some(_) if line == "}" => module.functions.extend(current.take().map(close_function)),
            Some(function) => {
                let callee = record_call(function, &line)
                    .map_err(|error| format!("line {}: {error}: {line}", number + 1))?;
                let mut references = BTreeSet::new();
                collect_references(&line, callee.as_deref(), &mut references);
                if callee.as_deref() == Some(RUST_TRY) {
                    if references.is_empty() {
                        return Err(format!(
                            "line {}: {RUST_TRY} call without function arguments: {line}",
                            number + 1
                        ));
                    }
                    function.callees.extend(references);
                } else {
                    module.references.extend(references.iter().cloned());
                    function.references.extend(references);
                }
            }
            None => {
                if let Some(header) = line.strip_prefix("define ") {
                    current = first_symbol(header).map(|symbol| Function {
                        symbol,
                        ..Function::default()
                    });
                    module
                        .function_symbols
                        .extend(current.as_ref().map(|f| f.symbol.clone()));
                } else if let Some(header) = line.strip_prefix("declare ") {
                    module.function_symbols.extend(first_symbol(header));
                } else {
                    let defined = line.strip_prefix('@').and_then(symbol_at).map(|s| s.0);
                    let mut references = BTreeSet::new();
                    collect_references(&line, defined.as_deref(), &mut references);
                    module.references.extend(references.iter().cloned());
                    if let Some(global) = defined {
                        module.global_references.insert(global, references);
                    }
                }
            }
        }
    }
    Ok(module)
}

fn close_function(mut function: Function) -> Function {
    if function.symbol == RUST_TRY {
        function.indirect_calls = 0;
    }
    function
}

fn first_symbol(header: &str) -> Option<String> {
    let at = header.find('@')?;
    symbol_at(&header[at + 1..]).map(|(symbol, _)| symbol)
}

fn record_call(function: &mut Function, line: &str) -> Result<Option<String>, String> {
    let Some(operands) = call_operands(line.trim_start()) else {
        return Ok(None);
    };
    match callee(operands).ok_or("unreadable callee")? {
        Callee::Direct(symbol) => {
            function.callees.push(symbol.clone());
            return Ok(Some(symbol));
        }
        Callee::Indirect => function.indirect_calls += 1,
        Callee::Ignored => {}
    }
    Ok(None)
}

fn collect_references(line: &str, skip_once: Option<&str>, references: &mut BTreeSet<String>) {
    let mut skip = skip_once;
    let mut rest = line;
    while let Some(at) = rest.find('@') {
        let Some((symbol, after)) = symbol_at(&rest[at + 1..]) else {
            rest = &rest[at + 1..];
            continue;
        };
        if skip == Some(symbol.as_str()) {
            skip = None;
        } else if !symbol.starts_with("llvm.") {
            references.insert(symbol);
        }
        rest = after;
    }
}

fn call_operands(instruction: &str) -> Option<&str> {
    let unnamed = match instruction.strip_prefix('%') {
        Some(named) => &named[named.find(" = ")? + 3..],
        None => instruction,
    };
    let untailed = ["tail ", "musttail ", "notail "]
        .iter()
        .find_map(|marker| unnamed.strip_prefix(marker))
        .unwrap_or(unnamed);
    ["call ", "invoke ", "callbr "]
        .iter()
        .find_map(|keyword| untailed.strip_prefix(keyword))
}

fn callee(operands: &str) -> Option<Callee> {
    let before_strings = operands.split('"').next().unwrap_or("");
    if before_strings.split_whitespace().any(|word| word == "asm") {
        return Some(Callee::Ignored);
    }
    let mut rest = operands;
    while let Some(at) = rest.find(['@', '%']) {
        let sigil = rest.as_bytes()[at];
        let (name, after) = symbol_at(&rest[at + 1..])?;
        if after.starts_with('(') {
            return Some(match sigil {
                b'@' if name.starts_with("llvm.") => Callee::Ignored,
                b'@' => Callee::Direct(name),
                _ => Callee::Indirect,
            });
        }
        rest = after;
    }
    None
}

fn symbol_at(text: &str) -> Option<(String, &str)> {
    if let Some(quoted) = text.strip_prefix('"') {
        let end = quoted.find('"')?;
        return Some((quoted[..end].to_string(), &quoted[end + 1..]));
    }
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || "-$._".contains(c)))
        .unwrap_or(text.len());
    (end > 0).then(|| (text[..end].to_string(), &text[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(ir: &str) -> Vec<Function> {
        let mut functions = parse(ir.as_bytes()).expect("parses").functions;
        for function in &mut functions {
            function.references.clear();
        }
        functions
    }

    fn function_named<'a>(module: &'a Module, symbol: &str) -> &'a Function {
        module
            .functions
            .iter()
            .find(|function| function.symbol == symbol)
            .expect("defined")
    }

    #[test]
    fn given_bodies_referencing_symbols_when_parsed_then_each_function_keeps_its_own() {
        let ir = "define void @f() {\n  store ptr @a, ptr %p\n}\ndefine void @g() {\n  call void @h(ptr @b)\n}\n";
        let module = parse(ir.as_bytes()).unwrap();
        assert_eq!(function_named(&module, "f").references, set(&["a"]));
        assert_eq!(function_named(&module, "g").references, set(&["b"]));
    }

    #[test]
    fn given_global_initializers_when_parsed_then_each_global_keeps_its_references() {
        let ir = "@vtable.0 = private constant <{ ptr, ptr }> <{ ptr @drop, ptr @method }>\n@holder = global ptr @vtable.0\n";
        let module = parse(ir.as_bytes()).unwrap();
        assert_eq!(
            module.global_references["vtable.0"],
            set(&["drop", "method"])
        );
        assert_eq!(module.global_references["holder"], set(&["vtable.0"]));
    }

    #[test]
    fn given_references_through_globals_when_resolved_then_every_reachable_function_is_a_target() {
        let ir = "declare void @declared()\ndefine void @drop() {\n  ret void\n}\ndefine void @method() {\n  ret void\n}\n@vtable.0 = private constant <{ ptr, ptr }> <{ ptr @drop, ptr @method }>\n@holder = global <{ ptr, ptr }> <{ ptr @vtable.0, ptr @holder }>\n@alloc_1 = private constant [1 x i8] c\"x\"\ndefine void @f() {\n  store ptr @holder, ptr %p\n  call void @g(ptr @declared, ptr @alloc_1)\n}\n";
        let module = parse(ir.as_bytes()).unwrap();
        assert_eq!(
            module.reference_targets(function_named(&module, "f")),
            set(&["declared", "drop", "method"])
        );
    }

    #[test]
    fn given_rust_try_when_parsed_then_its_try_and_catch_functions_are_direct_callees() {
        let ir = "define void @f() {\n  %r = call i1 @__rust_try(ptr @do_call, ptr %data, ptr @do_catch)\n}\ndefine internal i1 @__rust_try(ptr %0, ptr %1, ptr %2) {\n  invoke void %0(ptr %1)\n  call void %2(ptr %1, ptr %4)\n}\n";
        let module = parse(ir.as_bytes()).unwrap();
        let caller = function_named(&module, "f");
        assert_eq!(caller.callees, vec!["__rust_try", "do_call", "do_catch"]);
        assert!(caller.references.is_empty());
        assert!(module.references.is_empty());
        assert_eq!(function_named(&module, "__rust_try").indirect_calls, 0);
    }

    #[test]
    fn given_rust_try_without_symbol_arguments_when_parsed_then_it_is_an_error() {
        let ir =
            "define void @f() {\n  %r = call i1 @__rust_try(ptr %try, ptr %data, ptr %catch)\n}\n";
        let error = parse(ir.as_bytes()).unwrap_err();
        assert!(error.starts_with("line 2: __rust_try"), "{error}");
    }

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn function(symbol: &str, callees: &[&str], indirect_calls: usize) -> Function {
        Function {
            symbol: symbol.to_string(),
            callees: callees.iter().map(|c| c.to_string()).collect(),
            indirect_calls,
            references: BTreeSet::new(),
        }
    }

    #[test]
    fn given_call_and_invoke_when_parsed_then_both_callees_are_recorded() {
        let ir = "define void @f(ptr %x) unnamed_addr #0 {\nstart:\n  call void @g(ptr %x)\n  %r = invoke noundef i32 @h(i64 1)\n          to label %bb1 unwind label %cleanup\n  ret void\n}\n";
        assert_eq!(parsed(ir), vec![function("f", &["g", "h"], 0)]);
    }

    #[test]
    fn given_call_through_a_value_when_parsed_then_it_counts_as_indirect() {
        let ir = "define internal void @f(ptr %v) {\n  call void %drop(ptr %v)\n  %b = call zeroext i1 %_17(i32 %code)\n}\n";
        assert_eq!(parsed(ir), vec![function("f", &[], 2)]);
    }

    #[test]
    fn given_intrinsics_and_inline_asm_when_parsed_then_they_are_ignored() {
        let ir = "define void @f() {\n  call void @llvm.memcpy.p0.p0.i64(ptr %a, ptr %b, i64 8, i1 false)\n  call void asm sideeffect \"\", \"r,~{memory}\"(ptr %a)\n}\n";
        assert_eq!(parsed(ir), vec![function("f", &[], 0)]);
    }

    #[test]
    fn given_named_return_type_and_tail_marker_when_parsed_then_the_callee_is_the_symbol() {
        let ir = "define void @f() {\n  %r = tail call %\"core::fmt::Arguments\" @g(ptr byval(%\"T\") %a)\n  call i32 (ptr, ...) @printf(ptr @fmt)\n}\n";
        assert_eq!(parsed(ir), vec![function("f", &["g", "printf"], 0)]);
    }

    #[test]
    fn given_quoted_symbols_when_parsed_then_quotes_are_removed() {
        let ir = "define void @\"a b\"() {\n  call void @\"c d\"()\n}\n";
        assert_eq!(parsed(ir), vec![function("a b", &["c d"], 0)]);
    }

    #[test]
    fn given_declarations_and_globals_when_parsed_then_only_definitions_are_functions() {
        let ir = "declare void @g()\n@v = global ptr @g\ndefine void @f() {\n  store ptr @g, ptr %p\n  ret void\n}\n";
        assert_eq!(parsed(ir), vec![function("f", &[], 0)]);
    }

    #[test]
    fn given_defines_and_declares_when_parsed_then_both_are_function_symbols() {
        let ir = "declare void @g()\n@v = global ptr @g\ndefine void @f() personality ptr @p {\n  ret void\n}\n";
        assert_eq!(
            parse(ir.as_bytes()).unwrap().function_symbols,
            set(&["f", "g"])
        );
    }

    #[test]
    fn given_symbols_in_vtables_stores_and_arguments_when_parsed_then_they_are_references() {
        let ir = "@vtable.0 = private unnamed_addr constant <{ ptr, [16 x i8], ptr }> <{ ptr @drop, [16 x i8] c\"\\08\", ptr @method }>, align 8\ndefine void @f() personality ptr @p {\n  store ptr @stored, ptr %slot\n  call void @g(ptr @argument, ptr @g)\n  call void @llvm.memcpy.p0.p0.i64(ptr @copied)\n  call void @h()\n}\n";
        assert_eq!(
            parse(ir.as_bytes()).unwrap().references,
            set(&["argument", "copied", "drop", "g", "method", "stored"])
        );
    }

    #[test]
    fn given_call_without_readable_callee_when_parsed_then_it_is_an_error() {
        let error = parse("define void @f() {\n  call void undef\n}\n".as_bytes()).unwrap_err();
        assert!(error.starts_with("line 2: unreadable callee"), "{error}");
    }
}
