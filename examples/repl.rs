//! A small REPL for trying the function language.
//!
//!   cargo run --example repl --features macros
//!
//! Type a declaration, then call it:
//!
//! ```text
//! > (fn [score] (cond (>= score 90) "gold" :else "other"))
//! f : (int) -> text
//! > 95
//! => "gold"   (fuel 9 of 1000000)
//! ```
//!
//! `:help` lists the commands.

#[cfg(feature = "modules")]
use klisp::declare_module;
use klisp::{
    declare_with, format_syntax, parse_form, scan_balanced_form, CallError, CompiledFn, Diagnostic,
    Dialect, Limits, SourceLimits, SyntaxKind, Value, DEFAULT_FUEL,
};
#[cfg(feature = "io")]
use klisp::{
    BatchStepResult, BoundaryType, ChainLimits, Command, CommandSig, CommandType, IoCache, Journal,
    StepResult,
};
use std::collections::BTreeMap;
use std::io::{self, BufRead, IsTerminal, Write};

#[cfg(all(feature = "macros", feature = "io"))]
const HELP: &str = "\
(fn [x] ...)         declare a function (named f unless :name was used)
(pred [x] ...)       declare a predicate (from standard prelude)
(action [x] ...)     declare an IO action (from standard prelude)
:def NAME FORM       declare under NAME (a body can call itself by NAME)
:name NAME           name the next bare declaration
:cmd NAME [T..] -> R register an IO command (types: int, float, bool, text, T?)
:reply VALUE         feed the result for the pending IO command and step again
:batch NAME ARGS...  step NAME with step_batch and print the frontier command batch
:journal             print the current IO journal
:artifact NAME       print NAME's serialized bytecode artifact
:expanded NAME       print NAME's macro-expanded source
NAME ARGS...         call NAME, e.g.  tier 95   or   bmi 82.5 181.0
ARGS...              call the current function, e.g.  95   or   \"ada\" \"\"
:use NAME            make NAME the current function
:list                show the declared functions
:source NAME         show NAME's source
:fuel N              set the fuel per call (now shown after each call)
:help, :quit";

#[cfg(all(feature = "macros", not(feature = "io")))]
const HELP: &str = "\
(fn [x] ...)         declare a function (named f unless :name was used)
(pred [x] ...)       declare a predicate (from standard prelude)
(action [x] ...)     declare an IO action (from standard prelude; needs io)
:def NAME FORM       declare under NAME (a body can call itself by NAME)
:name NAME           name the next bare declaration
:artifact NAME       print NAME's serialized bytecode artifact
:expanded NAME       print NAME's macro-expanded source
NAME ARGS...         call NAME, e.g.  tier 95   or   bmi 82.5 181.0
ARGS...              call the current function, e.g.  95   or   \"ada\" \"\"
:use NAME            make NAME the current function
:list                show the declared functions
:source NAME         show NAME's source
:fuel N              set the fuel per call (now shown after each call)
:help, :quit";

#[cfg(not(feature = "macros"))]
const HELP: &str = "\
(fn [x] ...)         declare a function (named f unless :name was used)
:def NAME FORM       declare under NAME (a body can call itself by NAME)
:name NAME           name the next bare declaration
:artifact NAME       print NAME's serialized bytecode artifact
:expanded NAME       print NAME's macro-expanded source
NAME ARGS...         call NAME, e.g.  tier 95   or   bmi 82.5 181.0
ARGS...              call the current function, e.g.  95   or   \"ada\" \"\"
:use NAME            make NAME the current function
:list                show the declared functions
:source NAME         show NAME's source
:fuel N              set the fuel per call (now shown after each call)
:help, :quit";

#[cfg(feature = "io")]
struct PendingChain {
    fn_name: String,
    args: Vec<Value>,
    journal: Journal,
    cache: IoCache,
    fuel_spent: u64,
    command: Command,
}

struct Repl {
    dialect: Dialect,
    fns: BTreeMap<String, (CompiledFn, String)>,
    current: Option<String>,
    next_name: String,
    fuel: u64,
    #[cfg(feature = "io")]
    pending_chain: Option<PendingChain>,
    #[cfg(feature = "io")]
    last_journal: Journal,
}

fn balanced(text: &str) -> bool {
    let mut depth = 0i64;
    let mut in_string = false;
    let mut escaped = false;
    let mut in_comment = false;
    let mut prev_backslash = false;
    for c in text.chars() {
        if in_comment {
            in_comment = c != '\n';
            continue;
        }
        if in_string {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
            continue;
        }
        if prev_backslash {
            prev_backslash = false;
            continue;
        }
        match c {
            '\\' => prev_backslash = true,
            '"' => in_string = true,
            ';' => in_comment = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    depth <= 0 && !in_string
}

fn parse_args(text: &str) -> Result<Vec<Value>, String> {
    let limits = SourceLimits::default();
    let mut rest = text;
    let mut out = Vec::new();
    while !rest.trim().is_empty() {
        let len = scan_balanced_form(rest, limits)
            .map_err(|e| format!("cannot read arguments: {}", e.message))?;
        let form = parse_form(&rest[..len], limits)
            .map_err(|e| format!("cannot read arguments: {}", e.message))?;
        out.push(match &form.kind {
            SyntaxKind::Int(n) => Value::Int(*n),
            SyntaxKind::Float(x) => Value::Float(*x),
            SyntaxKind::Bool(b) => Value::Bool(*b),
            SyntaxKind::Str(s) => Value::text(s.as_ref()),
            _ => {
                return Err(format!(
                    "argument `{}` is not an int, float, bool or text",
                    format_syntax(&form)
                ))
            }
        });
        rest = &rest[len..];
    }
    Ok(out)
}

fn show_error(e: &CallError, name: &str, source: &str) -> String {
    match e {
        CallError::Body {
            reason,
            pos,
            source: err_source,
        } => Diagnostic {
            message: format!("body error: {reason}"),
            pos: Some(*pos),
            source: err_source.clone(),
        }
        .render(name, source),
        CallError::Arity { expected, found } => {
            format!("expected {expected} arguments, found {found}")
        }
        CallError::ArgType {
            index,
            expected,
            found,
        } => format!(
            "argument {} should be {}, found {found}",
            index + 1,
            expected.name()
        ),
        CallError::Fuel => "fuel exhausted".to_string(),
        CallError::Cancelled => "cancelled".to_string(),
        CallError::Memory => "memory budget exceeded".to_string(),
        #[cfg(feature = "io")]
        CallError::Steps => "IO step limit exceeded".to_string(),
        #[cfg(feature = "io")]
        CallError::ResultType { index, command } => {
            format!("journal entry {index} for `{command}` has the wrong result type")
        }
        #[cfg(feature = "io")]
        CallError::Journal { index, reason } => {
            format!("journal mismatch at step {index}: {reason}")
        }
        CallError::Failed(val) => format!("failed: {val}"),
        other => format!("{other:?}"),
    }
}

#[cfg(feature = "io")]
fn parse_boundary_type(name: &str) -> Result<BoundaryType, String> {
    match name {
        "int" => Ok(BoundaryType::Int),
        "float" => Ok(BoundaryType::Float),
        "bool" => Ok(BoundaryType::Bool),
        "text" => Ok(BoundaryType::Text),
        other => Err(format!("unknown type `{other}`")),
    }
}

#[cfg(feature = "io")]
fn parse_cmd_type(name: &str) -> Result<CommandType, String> {
    if let Some(base) = name.strip_suffix('?') {
        Ok(CommandType::Option(parse_boundary_type(base)?))
    } else {
        Ok(CommandType::Scalar(parse_boundary_type(name)?))
    }
}

#[cfg(feature = "io")]
fn parse_cmd_sig(rest: &str) -> Result<CommandSig, String> {
    let (lhs, rhs) = rest
        .split_once("->")
        .ok_or_else(|| "usage: :cmd NAME [T..] -> R".to_string())?;
    let lhs = lhs.trim();
    let open = lhs
        .find('[')
        .ok_or_else(|| "usage: :cmd NAME [T..] -> R".to_string())?;
    let close = lhs
        .rfind(']')
        .ok_or_else(|| "usage: :cmd NAME [T..] -> R".to_string())?;
    let name = lhs[..open].trim();
    if name.is_empty() || close < open {
        return Err("usage: :cmd NAME [T..] -> R".to_string());
    }
    let mut params = Vec::new();
    for tok in lhs[open + 1..close].split_whitespace() {
        params.push(parse_cmd_type(tok)?);
    }
    let ret = parse_cmd_type(rhs.trim())?;
    Ok(CommandSig::new(name, params, ret))
}

#[cfg(feature = "io")]
fn format_command(index: usize, command: &Command) -> String {
    let mut s = format!("step {index}: ({}", command.name);
    for arg in &command.args {
        s.push(' ');
        s.push_str(&arg.to_string());
    }
    s.push(')');
    s
}

#[cfg(feature = "io")]
fn parse_reply_value(text: &str) -> Result<Value, String> {
    let trimmed = text.trim();
    if trimmed == "nil" {
        return Ok(Value::nil());
    }
    let mut vals = parse_args(trimmed)?;
    if vals.len() != 1 {
        return Err("expected a single reply value".to_string());
    }
    Ok(vals.remove(0))
}

impl Repl {
    #[cfg(all(test, feature = "io", feature = "macros"))]
    fn pending_command_summary(&self) -> Option<String> {
        self.pending_chain
            .as_ref()
            .map(|p| format_command(p.journal.len(), &p.command))
    }

    #[cfg(all(test, feature = "io", feature = "macros"))]
    fn journal_text(&self) -> String {
        self.pending_chain
            .as_ref()
            .map(|p| p.journal.to_text())
            .unwrap_or_else(|| self.last_journal.to_text())
    }

    fn declare(&mut self, name: &str, source: &str) {
        #[cfg(feature = "modules")]
        if source.contains("(def ") || source.contains("(def\n") || source.contains("(def\t") {
            match declare_module(&self.dialect, name, source) {
                Ok(m) => {
                    for (fn_name, f) in m.into_functions() {
                        println!("{fn_name} : {}", f.signature());
                        self.current = Some(fn_name.clone());
                        self.fns.insert(fn_name, (f, source.to_string()));
                    }
                }
                Err(d) => println!("{}", d.render(name, source)),
            }
            return;
        }
        match declare_with(&self.dialect, name, source) {
            Ok(f) => {
                println!("{name} : {}", f.signature());
                self.fns.insert(name.to_string(), (f, source.to_string()));
                self.current = Some(name.to_string());
            }
            Err(d) => println!("{}", d.render(name, source)),
        }
    }

    fn call(&mut self, name: &str, args: &str) {
        let Some((f, source)) = self.fns.get(name) else {
            println!("no function named {name}; declare one first");
            return;
        };
        let args = match parse_args(args) {
            Ok(a) => a,
            Err(e) => {
                println!("{e}");
                return;
            }
        };
        #[cfg(feature = "io")]
        if f.signature().effects.io {
            self.start_io(name.to_string(), args);
            return;
        }
        let out = f.call(&args, &Limits::unbounded(self.fuel));
        match out.result {
            Ok(v) => println!("=> {v}   (fuel {} of {})", out.fuel_used, self.fuel),
            Err(e) => println!(
                "{}   (fuel {} of {})",
                show_error(&e, name, source),
                out.fuel_used,
                self.fuel
            ),
        }
    }

    #[cfg(feature = "io")]
    fn start_io(&mut self, fn_name: String, args: Vec<Value>) {
        self.drive_chain(fn_name, args, Journal::new(), IoCache::new(), 0);
    }

    #[cfg(feature = "io")]
    fn drive_chain(
        &mut self,
        fn_name: String,
        args: Vec<Value>,
        journal: Journal,
        mut cache: IoCache,
        fuel_spent: u64,
    ) {
        let Some((f, source)) = self.fns.get(&fn_name) else {
            println!("no function named {fn_name}");
            return;
        };
        let limits = ChainLimits::unbounded(self.fuel).with_fuel_spent(fuel_spent);
        let out = f.step_cached(&args, &journal, &mut cache, &limits);
        let total_fuel = fuel_spent.saturating_add(out.fuel_used);
        match out.result {
            Ok(StepResult::Done(v)) => {
                println!("=> {v}   (fuel {total_fuel} of {})", self.fuel);
                self.last_journal = journal;
                self.pending_chain = None;
            }
            Ok(StepResult::Command { index, command }) => {
                println!(
                    "{}   (fuel {total_fuel} of {}; use :reply VALUE)",
                    format_command(index, &command),
                    self.fuel
                );
                self.last_journal = journal.clone();
                self.pending_chain = Some(PendingChain {
                    fn_name,
                    args,
                    journal,
                    cache,
                    fuel_spent: total_fuel,
                    command,
                });
            }
            #[cfg(feature = "pipe")]
            Ok(StepResult::Pipe { index, terminal }) => {
                let command = terminal.to_journal_command();
                println!(
                    "{}   (fuel {total_fuel} of {}; use :reply VALUE)",
                    format_command(index, &command),
                    self.fuel
                );
                self.last_journal = journal.clone();
                self.pending_chain = Some(PendingChain {
                    fn_name,
                    args,
                    journal,
                    cache,
                    fuel_spent: total_fuel,
                    command,
                });
            }
            Err(e) => {
                println!(
                    "{}   (fuel {total_fuel} of {})",
                    show_error(&e, &fn_name, source),
                    self.fuel
                );
                self.last_journal = journal;
                self.pending_chain = None;
            }
            Ok(other) => {
                println!("unexpected step result: {other:?}");
                self.pending_chain = None;
            }
        }
    }

    #[cfg(feature = "io")]
    fn reply_io(&mut self, rest: &str) {
        let Some(mut pending) = self.pending_chain.take() else {
            println!("no pending IO command; call an IO function first");
            return;
        };
        let val = match parse_reply_value(rest) {
            Ok(v) => v,
            Err(e) => {
                println!("{e}");
                self.pending_chain = Some(pending);
                return;
            }
        };
        pending
            .journal
            .push(pending.command.name, pending.command.args, val);
        self.drive_chain(
            pending.fn_name,
            pending.args,
            pending.journal,
            pending.cache,
            pending.fuel_spent,
        );
    }

    fn command(&mut self, line: &str) -> bool {
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        match cmd {
            ":quit" | ":q" => return false,
            ":help" | ":h" => println!("{HELP}"),
            ":name" => {
                self.next_name = rest.to_string();
                println!("next declaration is named {rest}");
            }
            ":def" => match rest.split_once(char::is_whitespace) {
                Some((name, form)) => self.declare(name, form.trim()),
                None => println!("usage: :def NAME FORM"),
            },
            #[cfg(feature = "io")]
            ":cmd" => match parse_cmd_sig(rest) {
                Ok(sig) => {
                    println!("command {} registered", sig.name);
                    let d = std::mem::take(&mut self.dialect);
                    self.dialect = d.command(sig);
                }
                Err(e) => println!("{e}"),
            },
            #[cfg(feature = "io")]
            ":reply" => self.reply_io(rest),
            #[cfg(feature = "io")]
            ":journal" => {
                let text = self
                    .pending_chain
                    .as_ref()
                    .map(|p| p.journal.to_text())
                    .unwrap_or_else(|| self.last_journal.to_text());
                println!("{text}");
            }
            ":use" => {
                if self.fns.contains_key(rest) {
                    self.current = Some(rest.to_string());
                } else {
                    println!("no function named {rest}");
                }
            }
            ":list" => {
                for (name, (f, _)) in &self.fns {
                    println!("{name} : {}", f.signature());
                }
            }
            ":source" => match self.fns.get(rest) {
                Some((_, source)) => println!("{source}"),
                None => println!("no function named {rest}"),
            },
            ":expanded" => match self.fns.get(rest) {
                Some((f, _)) => println!("{}", f.expanded()),
                None => println!("no function named {rest}"),
            },
            ":artifact" => match self.fns.get(rest) {
                Some((f, _)) => println!("{}", f.to_artifact_text()),
                None => println!("no function named {rest}"),
            },
            #[cfg(feature = "io")]
            ":batch" => match rest.split_once(char::is_whitespace).unwrap_or((rest, "")) {
                (name, args_str) if !name.is_empty() => {
                    let Some((f, source)) = self.fns.get(name) else {
                        println!("no function named {name}");
                        return true;
                    };
                    let Ok(args) = parse_args(args_str) else {
                        println!("cannot parse batch arguments");
                        return true;
                    };
                    let limits = ChainLimits::unbounded(self.fuel);
                    let out = f.step_batch(&args, &Journal::new(), &limits);
                    match out.result {
                        Ok(BatchStepResult::Done(v)) => {
                            println!("=> {v}   (fuel {} of {})", out.fuel_used, self.fuel);
                        }
                        Ok(BatchStepResult::Commands(cmds)) => {
                            for ic in cmds {
                                println!("{}", format_command(ic.index, &ic.command));
                            }
                        }
                        #[cfg(feature = "pipe")]
                        Ok(BatchStepResult::Pipes(pipes)) => {
                            for ip in pipes {
                                let cmd = ip.terminal.to_journal_command();
                                println!("{}", format_command(ip.index, &cmd));
                            }
                        }
                        Err(e) => println!("{}", show_error(&e, name, source)),
                        Ok(other) => println!("unexpected batch result: {other:?}"),
                    }
                }
                _ => println!("usage: :batch NAME ARGS..."),
            },
            ":fuel" => match rest.parse::<u64>() {
                Ok(n) => self.fuel = n,
                Err(_) => println!("usage: :fuel N"),
            },
            other => println!("unknown command {other}; :help lists them"),
        }
        true
    }

    fn line(&mut self, line: &str) -> bool {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return true;
        }
        if trimmed.starts_with(':') {
            return self.command(trimmed);
        }
        if trimmed.starts_with('(') {
            let name = self.next_name.clone();
            self.declare(&name, trimmed);
            return true;
        }
        let (first, rest) = trimmed
            .split_once(char::is_whitespace)
            .unwrap_or((trimmed, ""));
        if self.fns.contains_key(first) {
            self.call(first, rest);
        } else if let Some(current) = self.current.clone() {
            self.call(&current, trimmed);
        } else {
            println!("declare a function first, e.g.  (fn [x] (+ x 1))");
        }
        true
    }
}

fn main() {
    let interactive = io::stdin().is_terminal();
    #[cfg(feature = "macros")]
    let dialect = Dialect::new().with_standard_prelude();
    #[cfg(not(feature = "macros"))]
    let dialect = Dialect::new();
    #[cfg(feature = "fs-loader")]
    let dialect = match std::env::current_dir() {
        Ok(dir) => dialect.with_fs_loader(dir),
        Err(_) => dialect,
    };
    let mut repl = Repl {
        dialect,
        fns: BTreeMap::new(),
        current: None,
        next_name: "f".to_string(),
        fuel: DEFAULT_FUEL,
        #[cfg(feature = "io")]
        pending_chain: None,
        #[cfg(feature = "io")]
        last_journal: Journal::new(),
    };
    if interactive {
        println!("klisp repl. :help lists the commands.");
    }
    let stdin = io::stdin();
    let mut pending = String::new();
    loop {
        if interactive {
            print!("{}", if pending.is_empty() { "> " } else { "  " });
            let _ = io::stdout().flush();
        }
        let mut buf = String::new();
        match stdin.lock().read_line(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        pending.push_str(&buf);
        if !balanced(&pending) {
            continue;
        }
        let text = std::mem::take(&mut pending);
        if !repl.line(text.trim_end()) {
            break;
        }
    }
}

#[cfg(all(test, feature = "io", feature = "macros"))]
mod tests {
    use super::*;

    fn new_repl() -> Repl {
        Repl {
            dialect: Dialect::new().with_standard_prelude(),
            fns: BTreeMap::new(),
            current: None,
            next_name: "f".to_string(),
            fuel: DEFAULT_FUEL,
            pending_chain: None,
            last_journal: Journal::new(),
        }
    }

    #[test]
    fn given_registered_command_and_action_when_stepped_with_reply_then_it_completes_and_records_journal(
    ) {
        let mut repl = new_repl();
        repl.line(":cmd post [text text] -> int");
        repl.line(r#":def notify (fn [url] (= (post url "hi") 200))"#);
        repl.line(r#"notify "https://example.test""#);
        assert_eq!(
            repl.pending_command_summary().as_deref(),
            Some(r#"step 0: (post "https://example.test" "hi")"#)
        );
        repl.line(":reply 200");
        assert_eq!(repl.pending_command_summary(), None);
        assert_eq!(
            repl.journal_text(),
            r#"{:version 2 :entries [{:command "post" :args ["https://example.test" "hi"] :result 200}]}"#
        );
    }

    #[test]
    fn given_pending_command_when_replied_with_wrong_type_then_it_reports_error_and_clears_pending()
    {
        let mut repl = new_repl();
        repl.line(":cmd lookup [text] -> int?");
        repl.line(r#":def check (fn [k] (is_nil (lookup k)))"#);
        repl.line(r#"check "a""#);
        assert!(repl.pending_command_summary().is_some());
        repl.line(r#":reply "wrong""#);
        assert_eq!(repl.pending_command_summary(), None);

        repl.line(r#"check "a""#);
        repl.line(":reply nil");
        assert_eq!(repl.pending_command_summary(), None);
        assert_eq!(
            repl.journal_text(),
            r#"{:version 2 :entries [{:command "lookup" :args ["a"] :result nil}]}"#
        );
    }

    #[cfg(feature = "modules")]
    #[test]
    fn given_module_with_mutually_recursive_defs_when_entered_in_repl_then_public_defs_are_registered_and_callable(
    ) {
        let mut repl = new_repl();
        repl.line(
            "(def helper_list (fn [x] (cons x '()))) \
             (def even_n (pred [^int n] (if (<= n 0) true (odd_n (- n 1))))) \
             (def odd_n (pred [^int n] (if (<= n 0) false (even_n (- n 1)))))",
        );
        assert!(repl.fns.contains_key("even_n"));
        assert!(repl.fns.contains_key("odd_n"));
        assert!(!repl.fns.contains_key("helper_list"));
    }
}
