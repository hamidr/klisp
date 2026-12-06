use klisp::{
    Command, CommandSig, CommandType, SourceLimits, Syntax, SyntaxKind, Value, parse_form,
};

use crate::FailureKind;
use crate::closure::call_parts;
use crate::deftest::RUNNER_NAMESPACE;
use crate::literal::literal_value;
use crate::placement::syntax_text;

const FAIL: &str = "fail";

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Answer {
    Value(Value),
    Fail(String),
}

struct Step {
    name: String,
    args: Vec<Value>,
    answer: Answer,
}

impl Step {
    fn text(&self) -> String {
        call_text(&self.name, &self.args)
    }
}

pub(crate) struct Script {
    steps: Vec<Step>,
    next: usize,
}

impl Script {
    pub(crate) fn parse(text: &str, commands: &[CommandSig]) -> Result<Self, FailureKind> {
        let form = parse_form(text, SourceLimits::default()).map_err(|diagnostic| {
            FailureKind::NotLiteral(format!("`{text}` does not parse: {diagnostic:?}"))
        })?;
        let SyntaxKind::Vector(items) = &form.kind else {
            return Err(FailureKind::NotLiteral(format!(
                "`{text}` is not a vector of commands, each followed by its answer"
            )));
        };
        if items.len() % 2 != 0 {
            return Err(FailureKind::NotLiteral(format!(
                "`{}` has no answer",
                syntax_text(&items[items.len() - 1])
            )));
        }
        let steps = items
            .chunks(2)
            .enumerate()
            .map(|(index, pair)| step(index, &pair[0], &pair[1], commands))
            .collect::<Result<_, _>>()?;
        Ok(Script { steps, next: 0 })
    }

    pub(crate) fn answer(&mut self, command: &Command) -> Result<Answer, FailureKind> {
        let index = self.next;
        let actual = Some(call_text(&command.name, &command.args));
        match self.steps.get(index) {
            Some(step) if step.name == command.name && step.args == command.args => {
                self.next += 1;
                Ok(step.answer.clone())
            }
            step => Err(FailureKind::ScriptMismatch {
                index,
                expected: step.map(Step::text),
                actual,
                stubbed: false,
            }),
        }
    }

    pub(crate) fn finish(&self) -> Option<FailureKind> {
        self.missing()
            .map(|(index, command)| FailureKind::ScriptMismatch {
                index,
                expected: Some(command),
                actual: None,
                stubbed: false,
            })
    }

    pub(crate) fn name_at(&self, index: usize) -> Option<&str> {
        self.steps.get(index).map(|step| step.name.as_str())
    }

    pub(crate) fn missing(&self) -> Option<(usize, String)> {
        self.steps
            .get(self.next)
            .map(|step| (self.next, step.text()))
    }
}

fn step(
    index: usize,
    command: &Syntax,
    answer: &Syntax,
    commands: &[CommandSig],
) -> Result<Step, FailureKind> {
    let (name, args) = expected_command(command)?;
    let sig = commands
        .iter()
        .find(|sig| sig.name == name && !name.starts_with(RUNNER_NAMESPACE))
        .ok_or_else(|| FailureKind::UnknownCommand(name.to_string()))?;
    check_arguments(sig, &args)?;
    let answer = match scripted_answer(answer)? {
        Answer::Value(value) => {
            let answered = as_result(&sig.ret, value.clone());
            if !sig.ret.matches_value(&answered) {
                return Err(FailureKind::AnswerType {
                    index,
                    command: call_text(name, &args),
                    answer: value.to_string(),
                });
            }
            Answer::Value(answered)
        }
        failure => failure,
    };
    Ok(Step {
        name: name.to_string(),
        args,
        answer,
    })
}

fn as_result(ret: &CommandType, value: Value) -> Value {
    match (ret, value) {
        (CommandType::Option(_), option @ Value::Option(_)) => option,
        (CommandType::Option(_), present) => Value::some(present),
        (_, value) => value,
    }
}

fn check_arguments(sig: &CommandSig, args: &[Value]) -> Result<(), FailureKind> {
    let command = call_text(&sig.name, args);
    if args.len() != sig.params.len() {
        let word = if args.len() == 1 {
            "argument"
        } else {
            "arguments"
        };
        return Err(FailureKind::NotLiteral(format!(
            "`{command}` gives {} {word}; `{}` is declared with {}",
            args.len(),
            sig.name,
            sig.params.len()
        )));
    }
    match sig
        .params
        .iter()
        .zip(args)
        .position(|(param, arg)| !param.matches_value(arg))
    {
        Some(position) => Err(FailureKind::NotLiteral(format!(
            "argument {} of `{command}` does not match declared parameter type `{:?}`",
            position + 1,
            sig.params[position]
        ))),
        None => Ok(()),
    }
}

fn expected_command(form: &Syntax) -> Result<(&str, Vec<Value>), FailureKind> {
    let (name, args) = call_parts(form).ok_or_else(|| {
        FailureKind::NotLiteral(format!(
            "`{}` is not a command call such as `(post \"u\" \"hi\")`",
            syntax_text(form)
        ))
    })?;
    let args = args
        .iter()
        .map(literal_value)
        .collect::<Result<_, _>>()
        .map_err(|reason| {
            FailureKind::NotLiteral(format!(
                "an argument of `{}` is not a literal: {reason}",
                syntax_text(form)
            ))
        })?;
    Ok((name, args))
}

fn scripted_answer(form: &Syntax) -> Result<Answer, FailureKind> {
    match call_parts(form) {
        Some((FAIL, [reason])) => match &reason.kind {
            SyntaxKind::Str(raw) => Ok(Answer::Fail(raw.to_string())),
            _ => Err(FailureKind::NotLiteral(format!(
                "`{}` needs a text literal; failures are text until ADR-022 makes them typed",
                syntax_text(form)
            ))),
        },
        _ => literal_value(form).map(Answer::Value).map_err(|reason| {
            FailureKind::NotLiteral(format!(
                "the answer `{}` is neither a literal nor `(fail \"<text>\")`: {reason}",
                syntax_text(form)
            ))
        }),
    }
}

fn call_text(name: &str, args: &[Value]) -> String {
    let args: String = args.iter().map(|arg| format!(" {arg}")).collect();
    format!("({name}{args})")
}

#[cfg(test)]
mod tests {
    use klisp::Dialect;

    use super::Script;
    use crate::FailureKind;
    use crate::deftest::spec_dialect;

    #[test]
    fn given_a_runner_command_the_spec_dialect_declares_when_scripted_then_it_is_an_unknown_command()
     {
        let dialect = spec_dialect(&Dialect::new());

        assert_eq!(
            Script::parse("[(spec/leave) unit]", dialect.commands()).err(),
            Some(FailureKind::UnknownCommand("spec/leave".to_string()))
        );
    }
}
