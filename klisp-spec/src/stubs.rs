use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use klisp::{
    CallError, CommandSig, CommandType, CompiledFn, Dialect, Journal, SourceLimits, StepResult,
    SyntaxKind, Value, declare_module, parse_form,
};

use crate::FailureKind;
use crate::deftest::RUNNER_NAMESPACE;
use crate::meter::{Grant, Halt, MemoryCap};
use crate::placement::syntax_text;
use crate::script::Answer;

const STUB_NAME: &str = "spec-stub";
const ANSWER_COMMAND: &str = "spec/stub-answer";

pub(crate) type StubFrame = BTreeMap<String, Arc<Stub>>;

pub(crate) struct Lift<'a> {
    pub(crate) dialect: &'a Dialect,
    pub(crate) module: &'a str,
    pub(crate) source: &'a str,
    pub(crate) taken: &'a BTreeSet<Arc<str>>,
}

pub(crate) struct Stub {
    name: String,
    function: CompiledFn,
}

impl Stub {
    pub(crate) fn answer(
        &self,
        args: &[Value],
        grant: Grant,
        memory: &MemoryCap,
    ) -> (Result<Answer, Halt>, u64) {
        let outcome = self
            .function
            .step(args, &Journal::new(), &grant.limits(memory));
        let answer = match outcome.result {
            Ok(StepResult::Command { mut command, .. }) if command.name == ANSWER_COMMAND => {
                command.args.pop().map(Answer::Value).ok_or_else(|| {
                    Halt::Error(format!(
                        "the stub for `{}` answered with no value",
                        self.name
                    ))
                })
            }
            Err(CallError::Body { reason, .. }) => Ok(Answer::Fail(reason)),
            Err(error) => match grant.exhausted(&error) {
                Some(exhausted) => Err(Halt::Exhausted(exhausted)),
                None => Err(self.ended(Err(error))),
            },
            other => Err(self.ended(other)),
        };
        (answer, outcome.fuel_used)
    }

    fn ended(&self, outcome: Result<StepResult, CallError>) -> Halt {
        Halt::Error(format!("the stub for `{}` {}", self.name, ended(outcome)))
    }
}

fn ended(outcome: Result<StepResult, CallError>) -> String {
    match outcome {
        Ok(StepResult::Command { command, .. }) => {
            format!("issued the command `{}` instead of answering", command.name)
        }
        Ok(StepResult::Done(_)) => "returned without answering".to_string(),
        #[cfg(feature = "pipe")]
        Ok(StepResult::Pipe { .. }) => "awaited a pipe instead of answering".to_string(),
        Err(CallError::IoError(failure)) => {
            format!("failed with {} instead of answering", Value::text(&failure))
        }
        Err(other) => format!("stopped with {other:?} before answering"),
        Ok(other) => format!("stopped with {other:?} before answering"),
    }
}

pub(crate) fn stub_for<'f>(frames: &'f [StubFrame], name: &str) -> Option<&'f Arc<Stub>> {
    frames.iter().rev().find_map(|frame| frame.get(name))
}

impl Lift<'_> {
    pub(crate) fn frame(&self, text: &str) -> Result<StubFrame, FailureKind> {
        let form = parse_form(text, SourceLimits::default()).map_err(|diagnostic| {
            FailureKind::NotLiteral(format!("`{text}` does not parse: {diagnostic:?}"))
        })?;
        let SyntaxKind::Map(entries) = &form.kind else {
            return Err(FailureKind::NotLiteral(format!(
                "`{text}` is not a map from command or pipe source names to stub functions"
            )));
        };
        let mut frame = StubFrame::new();
        for (key, stub) in entries {
            let SyntaxKind::Symbol(name) = &key.kind else {
                return Err(FailureKind::NotLiteral(format!(
                    "the key `{}` is not a command or pipe source name",
                    syntax_text(key)
                )));
            };
            if frame.contains_key(name.as_ref()) {
                return Err(FailureKind::NotLiteral(format!(
                    "`{name}` is stubbed twice in `{text}`; give each name one stub"
                )));
            }
            let stub = self.stub(name, &syntax_text(stub))?;
            frame.insert(name.to_string(), Arc::new(stub));
        }
        Ok(frame)
    }

    fn stub(&self, name: &str, stub: &str) -> Result<Stub, FailureKind> {
        let (params, answer) = answered(self.dialect, name)?;
        let refused = |diagnostic: String| FailureKind::StubRefused {
            command: name.to_string(),
            diagnostic,
        };
        let mut names = fresh_names(self.taken, params.len() + 1);
        let function = names.remove(0);
        let args = names.join(" ");
        let lifted = format!(
            "{}\n(def {function} (fn ^(io _) [{args}] (! ({ANSWER_COMMAND} {args} ({stub} {args})))))",
            self.source
        );
        let mut answer_params = params;
        answer_params.push(answer);
        let dialect = self.dialect.clone().command(CommandSig::new(
            ANSWER_COMMAND,
            answer_params,
            CommandType::unit(),
        ));
        let mut functions = declare_module(&dialect, self.module, &lifted)
            .map_err(|diagnostic| refused(diagnostic.message))?
            .into_functions();
        let function = functions
            .remove(&function)
            .ok_or_else(|| refused(format!("`{stub}` compiled to no function")))?;
        Ok(Stub {
            name: name.to_string(),
            function,
        })
    }
}

fn answered(dialect: &Dialect, name: &str) -> Result<(Vec<CommandType>, CommandType), FailureKind> {
    let declared = |sigs: &[CommandSig]| {
        sigs.iter()
            .find(|sig| sig.name == name && !name.starts_with(RUNNER_NAMESPACE))
            .map(|sig| (sig.params.clone(), sig.ret.clone()))
    };
    let command = declared(dialect.commands());
    #[cfg(feature = "pipe")]
    let command = command.or_else(|| {
        declared(dialect.pipe_sources())
            .map(|(params, element)| (params, CommandType::List(Box::new(element))))
    });
    command.ok_or_else(|| FailureKind::UnknownCommand(name.to_string()))
}

fn fresh_names(taken: &BTreeSet<Arc<str>>, count: usize) -> Vec<String> {
    (0..)
        .map(|n| format!("{STUB_NAME}-{n}"))
        .filter(|name| !taken.contains(name.as_str()))
        .take(count)
        .collect()
}

#[cfg(test)]
mod tests {
    use klisp::Dialect;

    use super::answered;
    use crate::FailureKind;
    use crate::deftest::spec_dialect;

    #[test]
    fn given_a_runner_command_the_spec_dialect_declares_when_stubbed_then_it_is_an_unknown_command()
    {
        let dialect = spec_dialect(&Dialect::new());

        assert_eq!(
            answered(&dialect, "spec/is").err(),
            Some(FailureKind::UnknownCommand("spec/is".to_string()))
        );
    }
}
