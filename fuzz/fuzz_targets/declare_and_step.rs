#![no_main]

use klisp::{
    declare_module, declare_with, BoundaryType, CallError, ChainLimits, CommandSig, CommandType,
    CompiledFn, Dialect, IoCache, Journal, KeyType, StepResult, Value,
};
use libfuzzer_sys::fuzz_target;
use std::collections::BTreeMap;
use std::sync::Arc;

const MAX_STEPS: usize = 8;
const STEP_FUEL: u64 = 50_000;

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.bytes.is_empty() {
            return 0;
        }
        let b = self.bytes[self.pos % self.bytes.len()];
        self.pos = self.pos.wrapping_add(1);
        b
    }

    fn choose(&mut self, n: u8) -> u8 {
        if n == 0 {
            0
        } else {
            self.next_u8() % n
        }
    }

    fn small_int(&mut self) -> i64 {
        (self.next_u8() % 7) as i64 - 2
    }
}

fn make_dialect() -> Dialect {
    Dialect::new()
        .with_standard_prelude()
        .command(CommandSig::new(
            "cmd",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "opt_cmd",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Option(BoundaryType::Int),
        ))
}

fn sample_key(ty: KeyType) -> klisp::Key {
    match ty {
        KeyType::Int => klisp::Key::Int(1),
        KeyType::Bool => klisp::Key::Bool(true),
        KeyType::Text => klisp::Key::Text(Arc::from("k")),
    }
}

fn sample_value(ty: &BoundaryType) -> Option<Value> {
    match ty {
        BoundaryType::Int => Some(Value::Int(1)),
        BoundaryType::Float => Some(Value::Float(1.0)),
        BoundaryType::Bool => Some(Value::Bool(true)),
        BoundaryType::Text => Some(Value::text("x")),
        BoundaryType::Unit => Some(Value::Unit),
        BoundaryType::Option(_) => Some(Value::nil()),
        BoundaryType::List(_) => Some(Value::list(Vec::new())),
        BoundaryType::Tuple(items) => {
            let vals: Option<Vec<Value>> = items.iter().map(sample_value).collect();
            vals.map(Value::tuple)
        }
        BoundaryType::Map(k, v) => {
            let val = sample_value(v)?;
            Some(Value::map([(sample_key(*k), val)]))
        }
        BoundaryType::Set(k) => Some(Value::set([sample_key(*k)])),
        BoundaryType::Record(fields) | BoundaryType::OpenRecord(fields) => {
            let mut out = BTreeMap::new();
            for (name, fty) in fields {
                out.insert(Arc::from(name.as_str()), sample_value(fty)?);
            }
            Some(Value::record(out))
        }
        BoundaryType::Enum { name, variants } => {
            let (tag, payload_ty) = variants.iter().next()?;
            let payload = match payload_ty {
                Some(pty) => Some(sample_value(pty)?),
                None => None,
            };
            Some(Value::variant(name.as_str(), tag.as_str(), payload))
        }
    }
}

fn gen_int_expr(c: &mut Cursor<'_>, depth: u8, allow_opt: bool) -> String {
    if depth == 0 {
        let choices = if allow_opt { 8 } else { 6 };
        return match c.choose(choices) {
            0 => "x".to_string(),
            1 => c.small_int().to_string(),
            2 => "(cmd x)".to_string(),
            3 => "(fail \"boom\")".to_string(),
            4 => format!("(fail {})", c.small_int()),
            5 => "(+ x 1)".to_string(),
            6 => "(? (opt_cmd x))".to_string(),
            _ => "(? (if (= x 0) nil (some 5)))".to_string(),
        };
    }

    let d = depth - 1;
    let choices = if allow_opt { 17 } else { 13 };
    match c.choose(choices) {
        0 => format!("(cmd {})", gen_int_expr(c, d, allow_opt)),
        1 => format!(
            "(+ {} {})",
            gen_int_expr(c, d, allow_opt),
            gen_int_expr(c, d, allow_opt)
        ),
        2 => format!(
            "(let [a {}] (+ a {}))",
            gen_int_expr(c, d, allow_opt),
            gen_int_expr(c, d, allow_opt)
        ),
        3 => format!(
            "(do {} {})",
            gen_int_expr(c, d, allow_opt),
            gen_int_expr(c, d, allow_opt)
        ),
        4 => format!(
            "(if (= {} 0) {} {})",
            gen_int_expr(c, d, allow_opt),
            gen_int_expr(c, d, allow_opt),
            gen_int_expr(c, d, allow_opt)
        ),
        5 => "(fail \"boom\")".to_string(),
        6 => format!("(fail {})", gen_int_expr(c, d, allow_opt)),
        7 => format!(
            "(recover {} _ {})",
            gen_int_expr(c, d, allow_opt),
            gen_int_expr(c, d, allow_opt)
        ),
        8 => format!(
            "(recover {} e (+ e {}))",
            gen_int_expr(c, d, allow_opt),
            gen_int_expr(c, d, allow_opt)
        ),
        9 => format!(
            "(recover {} \"boom\" {} _ {})",
            gen_int_expr(c, d, allow_opt),
            gen_int_expr(c, d, allow_opt),
            gen_int_expr(c, d, allow_opt)
        ),
        10 => format!(
            "(finally {} {})",
            gen_int_expr(c, d, allow_opt),
            gen_int_expr(c, d, allow_opt)
        ),
        11 => format!(
            "(match ((fn [y] (some (+ (? (opt_cmd y)) {}))) {}) (some v) v nil 0)",
            gen_int_expr(c, d, false),
            gen_int_expr(c, d, allow_opt)
        ),
        12 => format!(
            "(let [_ (map (fn [y] (cmd y)) (list 1 2))] {})",
            gen_int_expr(c, d, allow_opt)
        ),
        13 => format!("(? (opt_cmd {}))", gen_int_expr(c, d, allow_opt)),
        14 => format!("(? (try-opt {}))", gen_int_expr(c, d, allow_opt)),
        15 => format!(
            "(? (if (= {} 0) nil (some {})))",
            gen_int_expr(c, d, allow_opt),
            gen_int_expr(c, d, allow_opt)
        ),
        _ => format!(
            "(or-fail (opt_cmd {}) \"missing\")",
            gen_int_expr(c, d, allow_opt)
        ),
    }
}

fn gen_program(c: &mut Cursor<'_>) -> String {
    let depth = c.choose(3) + 1;
    let opt_ret = c.choose(2) == 1;
    let body = gen_int_expr(c, depth, opt_ret);
    if opt_ret {
        format!("(fn [x] (some {body}))")
    } else {
        format!("(fn [x] {body})")
    }
}

fn same_outcome<T: PartialEq + std::fmt::Debug>(
    a: &Result<T, CallError>,
    b: &Result<T, CallError>,
) -> bool {
    a == b || format!("{a:?}") == format!("{b:?}")
}

fn answer_command(journal: &mut Journal, name: &str, args: Vec<Value>, c: &mut Cursor<'_>) -> bool {
    match name {
        "cmd" => match c.choose(5) {
            0 | 1 => journal.push(name, args, Value::Int(c.small_int())),
            2 => journal.push_error(name, args, "boom"),
            3 => journal.push_failed(name, args, Value::Int(c.small_int())),
            _ => journal.push_failed(name, args, Value::text("typed-err")),
        },
        "opt_cmd" => match c.choose(5) {
            0 => journal.push(name, args, Value::some(Value::Int(c.small_int()))),
            1 => journal.push(name, args, Value::nil()),
            2 => journal.push_error(name, args, "boom"),
            3 => journal.push_failed(name, args, Value::Int(c.small_int())),
            _ => journal.push_failed(name, args, Value::text("typed-err")),
        },
        _ => return false,
    }
    true
}

fn exercise_fn(f: &CompiledFn, args: &[Value], c: &mut Cursor<'_>) {
    let art = f.to_artifact_text();
    let f_rt =
        CompiledFn::from_artifact_text(&art).expect("compiled artifact round-trip must succeed");

    let limits = ChainLimits::unbounded(STEP_FUEL).with_max_steps(MAX_STEPS);
    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let mut cache_rt = IoCache::new();

    for _ in 0..=MAX_STEPS {
        let j_text = journal.to_text();
        let j_rt = Journal::from_text(&j_text).expect("journal round-trip must succeed");
        assert_eq!(j_rt, journal, "journal round-trip diverged");

        let out_plain = f.step(args, &journal, &limits);
        let out_replay = f.step(args, &j_rt, &limits);
        let out_art = f_rt.step(args, &j_rt, &limits);
        assert!(
            same_outcome(&out_plain.result, &out_replay.result),
            "replay from round-tripped journal diverged: {:?} vs {:?}",
            out_plain.result,
            out_replay.result
        );
        assert!(
            same_outcome(&out_plain.result, &out_art.result),
            "replay from round-tripped artifact diverged: {:?} vs {:?}",
            out_plain.result,
            out_art.result
        );

        let out_cached = f.step_cached(args, &journal, &mut cache, &limits);
        let out_cache_rt = f_rt.step_cached(args, &j_rt, &mut cache_rt, &limits);
        if !matches!(out_plain.result, Err(CallError::Fuel))
            && !matches!(out_cached.result, Err(CallError::Fuel))
        {
            assert!(
                same_outcome(&out_plain.result, &out_cached.result),
                "step_cached diverged from step: {:?} vs {:?}",
                out_plain.result,
                out_cached.result
            );
        }
        if !matches!(out_plain.result, Err(CallError::Fuel))
            && !matches!(out_cache_rt.result, Err(CallError::Fuel))
        {
            assert!(
                same_outcome(&out_plain.result, &out_cache_rt.result),
                "deserialized IoCache step_cached diverged from step: {:?} vs {:?}",
                out_plain.result,
                out_cache_rt.result
            );
        }

        let snap = cache.to_text();
        cache_rt = IoCache::from_text(&snap).expect("IoCache round-trip must succeed");

        let b1 = f.step_batch(args, &journal, &limits);
        let b2 = f_rt.step_batch(args, &j_rt, &limits);
        assert!(
            same_outcome(&b1.result, &b2.result),
            "step_batch replay diverged: {:?} vs {:?}",
            b1.result,
            b2.result
        );

        match out_plain.result {
            Ok(StepResult::Command { command, .. }) => {
                if !answer_command(&mut journal, &command.name, command.args, c) {
                    break;
                }
            }
            _ => break,
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let dialect = make_dialect();
    let mut cursor = Cursor::new(data);

    let generated = gen_program(&mut cursor);
    if let Ok(f) = declare_with(&dialect, "gen_f", &generated) {
        let arg = Value::Int(cursor.small_int());
        exercise_fn(&f, &[arg], &mut cursor);
    }

    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = Journal::from_text(text);
    let _ = CompiledFn::from_artifact_text(text);
    let _ = IoCache::from_text(text);
    let _ = declare_module(&dialect, "m", text);
    if let Ok(f) = declare_with(&dialect, "f", text) {
        let args: Option<Vec<Value>> = f.signature().params.iter().map(sample_value).collect();
        if let Some(args) = args {
            exercise_fn(&f, &args, &mut cursor);
        }
    }
});
