use klisp::{
    declare_module, declare_with, format_syntax, parse_form, BoundaryType, ChainLimits, CommandSig,
    CommandType, CompiledFn, Dialect, ExpansionLimits, IoCache, Journal, Key, KeyType, Limits,
    OrdMap, SourceLimits, StepResult, TypeLimits, Value, VariantVal,
};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};

const FUZZ_STACK_BYTES: usize = 256 * 1024;
const CALL_FUEL: u64 = 50_000;
const MAX_SOURCE_BYTES: usize = 131_072;
const MAX_TYPE_NODES: usize = 8_192;
const MAX_STORED_BYTES: usize = 524_288;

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

    fn next_u16(&mut self) -> u16 {
        let lo = self.next_u8() as u16;
        let hi = self.next_u8() as u16;
        lo | (hi << 8)
    }

    fn choose(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u8() as usize) % n
        }
    }

    fn range(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        if hi_inclusive <= lo {
            return lo;
        }
        let span = hi_inclusive - lo + 1;
        lo + (self.next_u16() as usize) % span
    }

    fn small_int(&mut self) -> i64 {
        (self.next_u8() % 9) as i64 - 4
    }
}

struct Worker {
    tx: mpsc::Sender<Vec<u8>>,
    rx: mpsc::Receiver<()>,
}

fn worker() -> &'static Mutex<Worker> {
    static WORKER: OnceLock<Mutex<Worker>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (in_tx, in_rx) = mpsc::channel::<Vec<u8>>();
        let (out_tx, out_rx) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("klisp-fuzz-deep".to_string())
            .stack_size(FUZZ_STACK_BYTES)
            .spawn(move || {
                while let Ok(bytes) = in_rx.recv() {
                    run_generated(&bytes);
                    if out_tx.send(()).is_err() {
                        break;
                    }
                }
            })
            .expect("spawns tight-stack fuzz worker");
        Mutex::new(Worker {
            tx: in_tx,
            rx: out_rx,
        })
    })
}

/// Runs one byte-driven deep-shape fuzz case on a tight-stack worker thread.
pub fn fuzz_once(data: &[u8]) {
    let guard = worker().lock().expect("fuzz worker mutex not poisoned");
    guard
        .tx
        .send(data.to_vec())
        .expect("fuzz worker channel open");
    guard
        .rx
        .recv()
        .expect("fuzz worker completed without panic");
}

fn source_caps(bytes: usize) -> SourceLimits {
    SourceLimits {
        max_bytes: bytes.clamp(1024, MAX_STORED_BYTES),
        ..SourceLimits::default()
    }
}

fn make_dialect(c: &mut Cursor<'_>, max_bytes: usize) -> Dialect {
    let max_nodes = c.range(64, MAX_TYPE_NODES);
    Dialect::new()
        .with_source_limits(SourceLimits {
            max_bytes: max_bytes.clamp(1024, MAX_SOURCE_BYTES),
            max_nesting: c.range(32, 100),
            ..SourceLimits::default()
        })
        .with_type_limits(TypeLimits { max_nodes })
}

fn round_trip_artifact(f: &CompiledFn) {
    let text = f.to_artifact_text();
    if text.len() <= MAX_STORED_BYTES {
        let restored = CompiledFn::from_artifact_text_with(&text, source_caps(text.len()))
            .expect("compiled artifact round-trip must succeed");
        assert_eq!(restored.to_artifact_text(), text);
    }
}

fn build_let_chain_source(c: &mut Cursor<'_>, variant: usize, depth: usize) -> String {
    let mut src = String::new();
    match variant {
        0 => {
            src.push_str("(fn [] (let [a 1");
            for i in 1..depth {
                match (c.next_u8() as usize + i) % 4 {
                    0 => src.push_str(" a [a 0]"),
                    1 => src.push_str(" a {:v a :n 1}"),
                    2 => src.push_str(" a (some a)"),
                    _ => src.push_str(" a (cons a '())"),
                }
            }
            src.push_str("] a))");
        }
        1 => {
            src.push_str("(fn [] (let [a0 1");
            for i in 1..depth {
                let prev = i - 1;
                let _ = write!(src, " a{i} [a{prev} {i}]");
            }
            let _ = write!(src, "] a{}))", depth - 1);
        }
        2 => {
            src.push_str("(fn [^int x] ");
            for i in 0..depth {
                let prev = if i == 0 {
                    "x".to_string()
                } else {
                    format!("v{}", i - 1)
                };
                let _ = write!(src, "(let [v{i} (+ {prev} 1)] ");
            }
            let _ = write!(src, "v{}", depth - 1);
            for _ in 0..depth {
                src.push(')');
            }
            src.push(')');
        }
        3 => {
            src.push_str("(fn [^int x] (let [f (fn [y] (+ y 1))");
            for i in 1..depth {
                if c.choose(2) == 0 {
                    let _ = write!(src, " f (fn [y] (f (+ y {})))", i % 3);
                } else {
                    src.push_str(" f (let [g f] (fn [y] (g y)))");
                }
            }
            src.push_str("] (f x)))");
        }
        _ => {
            src.push_str("(fn [] (let [a0 1");
            let mut has_fn = false;
            for i in 1..depth {
                let prev = i - 1;
                match c.choose(3) {
                    0 => {
                        let _ = write!(src, " a{i} [a{prev} a{prev}]");
                    }
                    1 => {
                        let _ = write!(src, " a{i} {{:l a{prev} :r a{prev}}}");
                    }
                    _ => {
                        has_fn = true;
                        let _ = write!(src, " a{i} (fn [k] (k a{prev} a{prev}))");
                    }
                }
            }
            if has_fn || c.choose(2) == 0 {
                src.push_str("] 0))");
            } else {
                let _ = write!(src, "] a{}))", depth - 1);
            }
        }
    }
    src
}

fn exercise_let_chains(c: &mut Cursor<'_>) {
    let variant = c.choose(5);
    let depth = match variant {
        0 => c.range(2, 600),
        1 => c.range(2, 400),
        2 => c.range(2, 70),
        3 => c.range(2, 250),
        _ => c.range(2, 28),
    };
    let src = build_let_chain_source(c, variant, depth);

    let dialect = make_dialect(c, src.len() + 64);
    if let Ok(f) = declare_with(&dialect, "deep_let", &src) {
        round_trip_artifact(&f);
        let limits = Limits::unbounded(CALL_FUEL).with_max_depth(128);
        if f.signature().params.is_empty() {
            let _ = f.call(&[], &limits);
        } else if f.signature().params == [BoundaryType::Int] {
            let _ = f.call(&[Value::Int(c.small_int())], &limits);
        }
    }
}

fn build_deftype_chain_source(c: &mut Cursor<'_>, variant: usize, depth: usize) -> String {
    let mut src = String::new();
    match variant {
        0 => {
            for i in 0..depth {
                let next = i + 1;
                match c.choose(7) {
                    0 => {
                        let _ = writeln!(src, "(deftype A{i} (list A{next}))");
                    }
                    1 => {
                        let _ = writeln!(src, "(deftype A{i} (option A{next}))");
                    }
                    2 => {
                        let _ = writeln!(src, "(deftype A{i} [A{next} int])");
                    }
                    3 => {
                        let _ = writeln!(src, "(deftype A{i} {{:v A{next} :n int}})");
                    }
                    4 => {
                        let _ = writeln!(src, "(deftype A{i} (open {{:v A{next}}}))");
                    }
                    5 => {
                        let _ = writeln!(src, "(deftype A{i} (map text A{next}))");
                    }
                    _ => {
                        let _ = writeln!(src, "(deftype A{i} [(set text) A{next}])");
                    }
                }
            }
            let _ = writeln!(src, "(deftype A{depth} int)");
            src.push_str("(def f (fn [^A0 x] 1))");
        }
        1 => {
            src.push_str("(deftype A0 int)\n");
            for i in 1..=depth {
                let prev = i - 1;
                match c.choose(3) {
                    0 => {
                        let _ = writeln!(src, "(deftype A{i} [A{prev} A{prev}])");
                    }
                    1 => {
                        let _ = writeln!(src, "(deftype A{i} {{:l A{prev} :r A{prev}}})");
                    }
                    _ => {
                        let _ = writeln!(src, "(deftype A{i} (open {{:l A{prev} :r A{prev}}}))");
                    }
                }
            }
            let _ = writeln!(src, "(def f (fn [^A{depth} x] 1))");
        }
        2 => {
            src.push_str("(defdata E0 (Leaf int) Empty)\n");
            for i in 1..=depth {
                let prev = i - 1;
                if i % 3 == 0 {
                    let _ = writeln!(src, "(defdata E{i} (Wrap E{prev}) Empty)");
                } else {
                    let _ = writeln!(src, "(deftype E{i} (option E{prev}))");
                }
            }
            let _ = writeln!(src, "(def f (fn ^E{depth} [^E{depth} x] x))");
        }
        3 => {
            for i in 0..depth {
                let next = (i + 1) % depth;
                let _ = writeln!(src, "(deftype C{i} (list C{next}))");
            }
            src.push_str("(def f (fn [^C0 x] 0))");
        }
        _ => {
            src.push_str("(deftype R0 int)\n");
            for i in 1..=depth {
                let prev = i - 1;
                let _ = writeln!(src, "(deftype R{i} (open {{:k{i} R{prev}}}))");
            }
            let _ = writeln!(
                src,
                "(defsig helper [R{depth} (fn [int] int ! #{{(fail text)}})] -> int ! #{{(fail text)}})"
            );
            src.push_str("(def helper (fn [r g] (if true 1 (g 0))))\n");
            let _ = writeln!(
                src,
                "(def f (fn [^R{depth} r] (helper r (fn [x] (if true x (fail \"e\"))))))"
            );
        }
    }
    src
}

fn exercise_deftype_chains(c: &mut Cursor<'_>) {
    let variant = c.choose(5);
    let depth = match variant {
        0 => c.range(2, 700),
        1 => c.range(2, 28),
        2 => c.range(2, 200),
        3 => c.range(2, 250),
        _ => c.range(2, 180),
    };
    let src = build_deftype_chain_source(c, variant, depth);

    let dialect = make_dialect(c, src.len() + 64);
    if let Ok(module) = declare_module(&dialect, "deep_types", &src) {
        if let Some(f) = module.get("f") {
            let sig = f.signature();
            for p in &sig.params {
                let _ = format!("{p}");
                let _ = format!("{p:?}");
            }
            let _ = format!("{}", sig.ret);
            round_trip_artifact(f);
        }
    }
}

fn build_control_source(c: &mut Cursor<'_>, variant: usize, depth: usize) -> String {
    match variant {
        0 => {
            let mut src = String::from("(fn ^int [^int x] (match x");
            for i in 0..depth {
                let _ = write!(src, " {i} {}", i + 1);
            }
            src.push_str(" _ -1))");
            src
        }
        1 => {
            let mut src = String::from("(fn ^int [^int x] ");
            let mut closers = Vec::with_capacity(depth);
            for i in 0..depth {
                match c.choose(5) {
                    0 => {
                        let _ = write!(src, "(if (= x {}) ", i % 5);
                        closers.push(" 0)");
                    }
                    1 => {
                        src.push_str("(recover ");
                        closers.push(" _ 1)");
                    }
                    2 => {
                        src.push_str("(finally ");
                        closers.push(" (+ x 1))");
                    }
                    3 => {
                        src.push_str("(match (some x) (some y) ");
                        closers.push(" nil 0)");
                    }
                    _ => {
                        src.push_str("(recover (if (= x 0) (fail \"e\") ");
                        closers.push(") _ 2)");
                    }
                }
            }
            src.push('x');
            for close in closers.into_iter().rev() {
                src.push_str(close);
            }
            src.push(')');
            src
        }
        _ => {
            let mut src = String::from("(fn ^int [^int n] ");
            for i in 0..depth {
                let _ = write!(src, "(loop [[i{i} a{i}] [n 0]] (if (<= i{i} 0) ");
            }
            src.push('0');
            for i in (0..depth).rev() {
                let _ = write!(src, " (recur [(- i{i} 1) (+ a{i} 1)])))");
            }
            src.push(')');
            src
        }
    }
}

fn build_deep_pattern_artifact(depth: usize) -> String {
    let base = declare_with(
        &Dialect::new(),
        "pat_base",
        "(fn ^int [^int x] (match x _ 1))",
    )
    .expect("base match declares")
    .to_artifact_text();
    let mut deep_rule = String::with_capacity(depth * 10 + 16);
    let mut deep_type = String::with_capacity(depth * 12 + 8);
    for _ in 0..depth {
        deep_rule.push_str("[\"some\" ");
        deep_type.push_str("[\"option\" ");
    }
    deep_rule.push_str("[\"wild\"]");
    deep_type.push_str("\"int\"");
    for _ in 0..depth {
        deep_rule.push(']');
        deep_type.push(']');
    }
    base.replacen(":params [\"int\"]", &format!(":params [{deep_type}]"), 1)
        .replacen("[\"wild\"]", &deep_rule, 1)
}

fn exercise_control_and_patterns(c: &mut Cursor<'_>) {
    match c.choose(4) {
        0 => {
            let arms = c.range(2, 450);
            let src = build_control_source(c, 0, arms);
            let dialect = make_dialect(c, src.len() + 64);
            if let Ok(f) = declare_with(&dialect, "match_arms", &src) {
                round_trip_artifact(&f);
                let _ = f.call(
                    &[Value::Int((c.next_u16() as i64) % (arms as i64 + 2))],
                    &Limits::unbounded(CALL_FUEL),
                );
            }
        }
        1 => {
            let depth = c.range(2, 55);
            let src = build_control_source(c, 1, depth);
            let dialect = make_dialect(c, src.len() + 64);
            if let Ok(f) = declare_with(&dialect, "deep_ctrl", &src) {
                round_trip_artifact(&f);
                let _ = f.call(&[Value::Int(c.small_int())], &Limits::unbounded(CALL_FUEL));
            }
        }
        2 => {
            let depth = c.range(1, 35);
            let src = build_control_source(c, 2, depth);
            let dialect = make_dialect(c, src.len() + 64);
            if let Ok(f) = declare_with(&dialect, "deep_loop", &src) {
                round_trip_artifact(&f);
                let _ = f.call(
                    &[Value::Int(c.range(0, 6) as i64)],
                    &Limits::unbounded(CALL_FUEL),
                );
            }
        }
        _ => {
            let depth = c.range(2, 1_000);
            let art = build_deep_pattern_artifact(depth);
            if let Ok(restored) = CompiledFn::from_artifact_text_with(&art, source_caps(art.len()))
            {
                let mut arg = Value::Int(7);
                for _ in 0..depth {
                    arg = Value::some(arg);
                }
                let _ = restored.call(&[arg], &Limits::unbounded(CALL_FUEL));
            }
        }
    }
}

fn build_macro_case(variant: usize, depth: usize, recursive: bool) -> (Option<String>, String) {
    match variant {
        0 => {
            let mut prelude = String::new();
            for i in 0..depth {
                let next = i + 1;
                let _ = writeln!(prelude, "(defsyntax m{i} ([?x] (m{next} (+ ?x 1))))");
            }
            let _ = writeln!(prelude, "(defsyntax m{depth} ([?x] ?x))");
            (Some(prelude), "(fn ^int [^int x] (m0 x))".to_string())
        }
        1 => {
            let prelude = if recursive {
                "(defsyntax dup ([?x] (dup [?x ?x])))".to_string()
            } else {
                "(defsyntax dup ([?x] [?x ?x]))".to_string()
            };
            let mut expr = String::from("x");
            for _ in 0..depth {
                expr = format!("(dup {expr})");
            }
            (Some(prelude), format!("(fn [^int x] {expr})"))
        }
        _ => {
            let mut src = String::from("(fn ^int [^int x] (-> x");
            for i in 0..depth {
                let _ = write!(src, " (+ {})", (i % 5) + 1);
            }
            src.push_str("))");
            (None, src)
        }
    }
}

fn exercise_macros(c: &mut Cursor<'_>) {
    let exp_limits = ExpansionLimits {
        max_depth: c.range(4, 128),
        max_nodes: c.range(64, 8_192),
        max_nesting: c.range(16, 100),
    };
    let variant = c.choose(3);
    match variant {
        0 => {
            let depth = c.range(2, 80);
            let (prelude, src) = build_macro_case(0, depth, false);
            let dialect = make_dialect(c, MAX_SOURCE_BYTES)
                .with_expansion_limits(exp_limits)
                .prelude(prelude.expect("chain prelude"));
            if let Ok(f) = declare_with(&dialect, "macro_chain", &src) {
                let _ = f.call(&[Value::Int(1)], &Limits::unbounded(CALL_FUEL));
            }
        }
        1 => {
            let depth = c.range(1, 14);
            let recursive = c.choose(2) == 1;
            let (prelude, src) = build_macro_case(1, depth, recursive);
            let dialect = make_dialect(c, src.len() + 64)
                .with_expansion_limits(exp_limits)
                .prelude(prelude.expect("dup prelude"));
            let _ = declare_with(&dialect, "macro_exp", &src);
        }
        _ => {
            let steps = c.range(2, 160);
            let (_, src) = build_macro_case(2, steps, false);
            let dialect = make_dialect(c, src.len() + 64)
                .with_expansion_limits(exp_limits)
                .with_standard_prelude();
            if let Ok(f) = declare_with(&dialect, "macro_thread", &src) {
                let _ = f.call(&[Value::Int(0)], &Limits::unbounded(CALL_FUEL));
            }
        }
    }
}

fn linear_include_loader(depth: usize) -> impl Fn(&str) -> Result<String, String> + Send + Sync {
    move |name: &str| {
        let idx: usize = name
            .strip_prefix('m')
            .and_then(|s| s.strip_suffix(".klisp"))
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("missing {name}"))?;
        if idx + 1 < depth {
            Ok(format!("(include \"m{}.klisp\")", idx + 1))
        } else {
            Ok("(deftype Leaf int)".to_string())
        }
    }
}

fn diamond_include_loader(depth: usize) -> impl Fn(&str) -> Result<String, String> + Send + Sync {
    move |name: &str| {
        if name == "leaf.klisp" {
            return Ok("(deftype Leaf int)".to_string());
        }
        let (prefix, rest) = name.split_at(1);
        let idx: usize = rest
            .strip_suffix(".klisp")
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("missing {name}"))?;
        if idx + 1 >= depth {
            return Ok("(include \"leaf.klisp\")".to_string());
        }
        let next = idx + 1;
        match prefix {
            "a" | "b" => Ok(format!(
                "(include \"a{next}.klisp\")\n(include \"b{next}.klisp\")"
            )),
            _ => Err(format!("unknown {name}")),
        }
    }
}

fn exercise_includes(c: &mut Cursor<'_>) {
    let variant = c.choose(4);
    match variant {
        0 => {
            let depth = c.range(2, 800);
            let dialect =
                make_dialect(c, MAX_SOURCE_BYTES).with_loader(linear_include_loader(depth));
            let src = "(include \"m0.klisp\") (fn ^Leaf [^Leaf x] (+ x 1))";
            if let Ok(f) = declare_with(&dialect, "inc_chain", src) {
                let _ = f.call(&[Value::Int(1)], &Limits::unbounded(CALL_FUEL));
            }
        }
        1 => {
            let depth = c.range(2, 24);
            let dialect =
                make_dialect(c, MAX_SOURCE_BYTES).with_loader(diamond_include_loader(depth));
            let src = "(include \"a0.klisp\") (def f (fn ^Leaf [^Leaf x] x))";
            let _ = declare_module(&dialect, "inc_diamond", src);
        }
        2 => {
            let depth = c.range(2, 160);
            let dialect = make_dialect(c, MAX_SOURCE_BYTES).with_loader(move |name: &str| {
                let idx: usize = name
                    .strip_prefix('c')
                    .and_then(|s| s.strip_suffix(".klisp"))
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("missing {name}"))?;
                let next = (idx + 1) % depth;
                Ok(format!("(include \"c{next}.klisp\")"))
            });
            let src = "(include \"c0.klisp\") (fn [^int x] x)";
            let _ = declare_with(&dialect, "inc_cycle", src);
        }
        _ => {
            let dialect = make_dialect(c, MAX_SOURCE_BYTES)
                .with_loader(|name: &str| Err(format!("no {name}")));
            let _ = declare_with(
                &dialect,
                "inc_missing",
                "(include \"nope.klisp\") (fn [] 1)",
            );
        }
    }
}

fn build_deep_value(c: &mut Cursor<'_>, depth: usize, seed: i64) -> Value {
    let mut val = Value::Int(seed);
    let field: Arc<str> = Arc::from("f");
    let ty: Arc<str> = Arc::from("Box");
    let tag: Arc<str> = Arc::from("Wrap");
    let k_text = Key::Text(Arc::from("k"));
    for level in 0..depth {
        val = match (c.next_u8() as usize + level) % 6 {
            0 => Value::list(vec![val]),
            1 => Value::tuple(vec![Value::Int(level as i64), val]),
            2 => {
                let mut fields = BTreeMap::new();
                fields.insert(Arc::clone(&field), val);
                Value::Record(Arc::new(fields))
            }
            3 => Value::Option(Some(Arc::new(val))),
            4 => Value::Variant(Arc::new(VariantVal {
                enum_name: Arc::clone(&ty),
                tag: Arc::clone(&tag),
                payload: Some(val),
            })),
            _ => {
                let mut map = OrdMap::new();
                map.insert(k_text.clone(), val);
                Value::Map(map)
            }
        };
    }
    val
}

fn exercise_stored_text(c: &mut Cursor<'_>, raw: &[u8]) {
    let depth = c.range(2, 1_200);
    let seed = c.small_int();
    let val = build_deep_value(c, depth, seed);

    let edn = val.to_edn_text();
    if edn.len() <= MAX_STORED_BYTES {
        let decoded = Value::from_edn_text_with(&edn, source_caps(edn.len()))
            .expect("deep value EDN round-trip must succeed");
        assert_eq!(decoded, val);
    }

    let mut journal = Journal::new();
    journal.push("cmd/ok", vec![val.clone()], val.clone());
    journal.push_failed("cmd/fail", vec![val.clone()], val);
    let j_text = journal.to_text();
    if j_text.len() <= MAX_STORED_BYTES {
        let restored = Journal::from_text_with(&j_text, source_caps(j_text.len()))
            .expect("deep journal round-trip must succeed");
        assert_eq!(restored, journal);
    }

    if c.choose(3) == 0 {
        let cache_depth = c.range(2, 800);
        let dialect = Dialect::new().command(CommandSig::new(
            "ping",
            vec![CommandType::Scalar(BoundaryType::Int)],
            CommandType::Scalar(BoundaryType::Int),
        ));
        let f = declare_with(
            &dialect,
            "cache_deep",
            "(fn ^int [^text s] (let [h (fold (fn [_ acc] (fn [y] (acc y))) (fn [y] (+ y 0)) (chars s)) _ (ping 1)] (if true 42 (h 0))))",
        )
        .expect("declares io cache fn");
        let input = Value::text(&"a".repeat(cache_depth));
        let mut j = Journal::new();
        let mut cache = IoCache::new();
        let limits = ChainLimits::unbounded(500_000).with_max_steps(4);
        if matches!(
            f.step_cached(std::slice::from_ref(&input), &j, &mut cache, &limits)
                .result,
            Ok(StepResult::Command { .. })
        ) {
            let snap = cache.to_text();
            if snap.len() <= MAX_STORED_BYTES {
                let mut rt = IoCache::from_text_with(&snap, source_caps(snap.len()))
                    .expect("deep IoCache round-trip must succeed");
                j.push("ping", vec![Value::Int(1)], Value::Int(2));
                let _ = f.step_cached(std::slice::from_ref(&input), &j, &mut rt, &limits);
            }
        }
    }

    if let Ok(text) = std::str::from_utf8(raw) {
        let caps = source_caps(raw.len().max(1024));
        let _ = Value::from_edn_text_with(text, caps);
        let _ = Journal::from_text_with(text, caps);
        let _ = IoCache::from_text_with(text, caps);
        let _ = CompiledFn::from_artifact_text_with(text, caps);
    }
}

fn build_deep_boundary_type(c: &mut Cursor<'_>, depth: usize) -> BoundaryType {
    let mut ty = match c.choose(5) {
        0 => BoundaryType::Int,
        1 => BoundaryType::Float,
        2 => BoundaryType::Bool,
        3 => BoundaryType::Text,
        _ => BoundaryType::Unit,
    };
    for level in 0..depth {
        ty = match (c.next_u8() as usize + level) % 7 {
            0 => BoundaryType::Option(Box::new(ty)),
            1 => BoundaryType::List(Box::new(ty)),
            2 => BoundaryType::Tuple(vec![BoundaryType::Int, ty]),
            3 => BoundaryType::Map(KeyType::Text, Box::new(ty)),
            4 => {
                let mut m = BTreeMap::new();
                m.insert("f".to_string(), ty);
                BoundaryType::Record(m)
            }
            5 => {
                let mut m = BTreeMap::new();
                m.insert("f".to_string(), ty);
                BoundaryType::OpenRecord(m)
            }
            _ => {
                let mut variants = BTreeMap::new();
                variants.insert("Wrap".to_string(), Some(ty));
                variants.insert("Empty".to_string(), None);
                BoundaryType::Enum {
                    name: "Box".to_string(),
                    variants,
                }
            }
        };
    }
    ty
}

fn build_deep_command_type(c: &mut Cursor<'_>, depth: usize, leaf: BoundaryType) -> CommandType {
    let mut ty = if c.choose(2) == 0 {
        CommandType::Scalar(leaf)
    } else {
        CommandType::Option(leaf)
    };
    for level in 0..depth {
        ty = match (c.next_u8() as usize + level) % 5 {
            0 => CommandType::List(Box::new(ty)),
            1 => CommandType::Map(KeyType::Int, Box::new(ty)),
            2 => CommandType::Tuple(vec![CommandType::Any, ty]),
            3 => {
                let mut m = BTreeMap::new();
                m.insert("f".to_string(), ty);
                CommandType::Record(m)
            }
            _ => {
                let mut m = BTreeMap::new();
                m.insert("f".to_string(), ty);
                CommandType::OpenRecord(m)
            }
        };
    }
    ty
}

fn exercise_public_trees(c: &mut Cursor<'_>) {
    let depth = c.range(2, 1_200);

    let v1 = build_deep_value(c, depth, 1);
    let v2 = v1.clone();
    assert_eq!(v1, v2);
    let _ = format!("{v1}");
    let _ = format!("{v1:?}");
    drop(v2);
    drop(v1);

    let mut syn_src = String::with_capacity(depth * 4 + 8);
    let mut closers = Vec::with_capacity(depth);
    for level in 0..depth {
        match (c.next_u8() as usize + level) % 5 {
            0 => {
                syn_src.push('(');
                closers.push(')');
            }
            1 => {
                syn_src.push('[');
                closers.push(']');
            }
            2 => {
                syn_src.push_str("{:k ");
                closers.push('}');
            }
            3 => {
                syn_src.push_str("#{");
                closers.push('}');
            }
            _ => {
                syn_src.push('\'');
            }
        }
    }
    syn_src.push('1');
    for ch in closers.into_iter().rev() {
        syn_src.push(ch);
    }
    let syn_limits = SourceLimits {
        max_bytes: syn_src.len() + 64,
        max_nesting: depth + 8,
        ..SourceLimits::default()
    };
    if let Ok(parsed) = parse_form(&syn_src, syn_limits) {
        let cloned = parsed.clone();
        assert_eq!(parsed, cloned);
        let formatted = format_syntax(&parsed);
        assert!(!formatted.is_empty());
        drop(cloned);
        drop(parsed);
    }

    let bt = build_deep_boundary_type(c, depth);
    let bt_clone = bt.clone();
    assert_eq!(bt, bt_clone);
    let _ = format!("{bt}");
    let _ = format!("{bt:?}");
    let ct = build_deep_command_type(c, depth / 2, bt_clone);
    let ct_clone = ct.clone();
    assert_eq!(ct, ct_clone);
    drop(ct_clone);
    drop(ct);
    drop(bt);
}

fn run_generated(data: &[u8]) {
    let mut cursor = Cursor::new(data);
    match cursor.choose(7) {
        0 => exercise_let_chains(&mut cursor),
        1 => exercise_deftype_chains(&mut cursor),
        2 => exercise_control_and_patterns(&mut cursor),
        3 => exercise_macros(&mut cursor),
        4 => exercise_includes(&mut cursor),
        5 => exercise_stored_text(&mut cursor, data),
        _ => exercise_public_trees(&mut cursor),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_control_source, build_deep_pattern_artifact, build_deftype_chain_source,
        build_let_chain_source, build_macro_case, diamond_include_loader, fuzz_once,
        linear_include_loader, source_caps, Cursor,
    };
    use klisp::{declare_module, declare_with, CompiledFn, Dialect};

    #[test]
    fn given_every_valid_shape_variant_at_modest_depth_when_compiled_then_it_succeeds() {
        let seed = [0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let dialect = Dialect::new();

        for variant in 0..=4 {
            let mut c = Cursor::new(&seed);
            let depth = if variant == 4 { 4 } else { 12 };
            let src = build_let_chain_source(&mut c, variant, depth);
            declare_with(&dialect, "f0", &src)
                .unwrap_or_else(|e| panic!("F0 v{variant} failed: {e:?}\nsrc:\n{src}"));
        }

        for variant in [0, 1, 2, 4] {
            let mut c = Cursor::new(&seed);
            let depth = if variant == 1 { 4 } else { 12 };
            let src = build_deftype_chain_source(&mut c, variant, depth);
            let module = declare_module(&dialect, "f1", &src)
                .unwrap_or_else(|e| panic!("F1 v{variant} failed: {e:?}\nsrc:\n{src}"));
            assert!(module.get("f").is_some(), "F1 v{variant} missing export f");
        }

        for variant in 0..=2 {
            let mut c = Cursor::new(&seed);
            let depth = if variant == 2 { 4 } else { 10 };
            let src = build_control_source(&mut c, variant, depth);
            declare_with(&dialect, "f2", &src)
                .unwrap_or_else(|e| panic!("F2 v{variant} failed: {e:?}\nsrc:\n{src}"));
        }
        let pat_art = build_deep_pattern_artifact(12);
        CompiledFn::from_artifact_text_with(&pat_art, source_caps(pat_art.len()))
            .expect("F2 v3 pattern artifact must restore");

        let (m0_prelude, m0_src) = build_macro_case(0, 8, false);
        declare_with(
            &Dialect::new().prelude(m0_prelude.expect("m0 prelude")),
            "f3_0",
            &m0_src,
        )
        .expect("F3 v0 macro chain must compile");

        let (m1_prelude, m1_src) = build_macro_case(1, 3, false);
        declare_with(
            &Dialect::new().prelude(m1_prelude.expect("m1 prelude")),
            "f3_1",
            &m1_src,
        )
        .expect("F3 v1 non-recursive dup macro must compile");

        let (_, m2_src) = build_macro_case(2, 10, false);
        declare_with(&Dialect::new().with_standard_prelude(), "f3_2", &m2_src)
            .expect("F3 v2 prelude threading must compile");

        let inc_linear = Dialect::new().with_loader(linear_include_loader(8));
        declare_with(
            &inc_linear,
            "f4_0",
            "(include \"m0.klisp\") (fn ^Leaf [^Leaf x] (+ x 1))",
        )
        .expect("F4 v0 linear include chain must compile");

        let inc_diamond = Dialect::new().with_loader(diamond_include_loader(4));
        let diamond_mod = declare_module(
            &inc_diamond,
            "f4_1",
            "(include \"a0.klisp\") (def f (fn ^Leaf [^Leaf x] x))",
        )
        .expect("F4 v1 diamond include DAG must compile");
        assert!(diamond_mod.get("f").is_some(), "F4 v1 missing export f");
    }

    #[test]
    fn given_1050_seeded_deep_shapes_when_run_on_tight_stack_then_none_panic_or_overflow() {
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut buf = [0u8; 64];
        for i in 0..1_050u64 {
            buf[0] = (i % 7) as u8;
            for byte in &mut buf[1..] {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                *byte = (state >> 33) as u8;
            }
            fuzz_once(&buf);
        }
    }
}
