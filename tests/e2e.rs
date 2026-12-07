use klisp::{
    artifact_expanded_text, declare, Budget, BudgetExceeded, CallError, CompiledFn, Limits, Value,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn must_declare(name: &str, source: &str) -> CompiledFn {
    match declare(name, source) {
        Ok(f) => f,
        Err(d) => panic!("{}", d.render(name, source)),
    }
}

#[cfg(feature = "macros")]
fn call_ok(f: &CompiledFn, args: &[Value]) -> Value {
    match f.call(args, &Limits::unbounded(500_000)).result {
        Ok(v) => v,
        Err(e) => panic!("{} failed: {e:?}", f.name()),
    }
}

struct TrackingBudget {
    cap: usize,
    live: AtomicUsize,
}

impl TrackingBudget {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            live: AtomicUsize::new(0),
        }
    }

    fn live(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }
}

impl Budget for TrackingBudget {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        let mut cur = self.live.load(Ordering::SeqCst);
        loop {
            let next = cur.checked_add(bytes).ok_or(BudgetExceeded)?;
            if next > self.cap {
                return Err(BudgetExceeded);
            }
            match self
                .live
                .compare_exchange(cur, next, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return Ok(()),
                Err(actual) => cur = actual,
            }
        }
    }

    fn release(&self, bytes: usize) {
        self.live.fetch_sub(bytes, Ordering::SeqCst);
    }
}

#[test]
fn given_core_language_collections_and_tuples_when_persisted_then_artifact_and_expanded_match_original(
) {
    let source = r##"(fn [^text probe ^int bonus]
  (let [pair [probe (+ bonus 3)]
        [key adjusted] pair
        scale (fn [x] (+ x adjusted))
        tri (scale 10)
        base (assoc {"b" 10 "a" 20} "c" 30 "a" 25)
        extra (from_entries '(["d" 40] ["b" 15] ["e" 50]))
        merged (merge base extra {"f" 60})
        pruned (dissoc merged "e" "missing")
        bumped (update pruned "b" (fn [v] (+ v tri)))
        untouched (update bumped "absent" (fn [v] (+ v 999)))
        with_default (update_or untouched "g" 5 (fn [v] (* v 2)))
        key_order (fold (fn [k acc] (if (= acc "") k (str acc "," k))) "" (keys with_default))
        val_sum (fold (fn [v acc] (+ acc v)) 0 (vals with_default))
        entry_sum (fold (fn [p acc] (+ acc (snd p))) 0 (entries with_default))
        s1 (set/conj (set/from_list '("x" "a" "b" "a")) "c")
        s2 (set/disj (set/union s1 #{"d" "e"}) "x")
        s_inter (set/intersection s2 #{"b" "d" "z"})
        s_diff (set/difference s2 s_inter)
        set_order (fold (fn [k acc] (if (= acc "") k (str acc "," k))) "" (set/to_list s_diff))
        probe_val (match (get with_default key)
                    nil -1
                    (some v) v)
        has_probe (if (has_key with_default key) "yes" "no")
        checks (if (and (= (map_len with_default) 6)
                        (= (set/len s_inter) 2)
                        (= val_sum entry_sum))
                 "ok"
                 "bad")]
    (str key_order "|" set_order "|" has_probe "|" checks ":"
         (if (= probe_val (+ 15 tri)) "hit" "miss"))))"##;

    let compiled = must_declare("reconcile", source);
    assert_eq!(compiled.signature().to_string(), "(text, int) -> text");

    let artifact_text = compiled.to_artifact_text();
    let restored = CompiledFn::from_artifact_text(&artifact_text)
        .unwrap_or_else(|e| panic!("artifact restore failed: {e}"));
    let extracted_expanded = artifact_expanded_text(&artifact_text)
        .unwrap_or_else(|e| panic!("artifact_expanded_text failed: {e}"));
    assert_eq!(extracted_expanded, compiled.expanded());
    let redeclared = must_declare("reconcile_expanded", &extracted_expanded);

    let budget = TrackingBudget::new(1024 * 1024);
    let limits = Limits::unbounded(500_000).with_budget(&budget);

    let expected_hit = Value::text("a,b,c,d,f,g|a,c,e|yes|ok:hit");
    let expected_miss = Value::text("a,b,c,d,f,g|a,c,e|no|ok:miss");

    for func in [&compiled, &restored, &redeclared] {
        let hit = func
            .call(&[Value::text("b"), Value::Int(4)], &limits)
            .result
            .unwrap();
        assert_eq!(hit, expected_hit);
        assert_eq!(budget.live(), 0);

        let miss = func
            .call(&[Value::text("z"), Value::Int(4)], &limits)
            .result
            .unwrap();
        assert_eq!(miss, expected_miss);
        assert_eq!(budget.live(), 0);
    }
}

#[test]
fn given_heavy_programs_when_limits_apply_then_fuel_depth_memory_and_cancel_stop_cleanly() {
    let spin = must_declare("spin", "(fn ^int [^int n] (spin (+ n 1)))");
    let fuel_err = spin
        .call(&[Value::Int(0)], &Limits::unbounded(500))
        .result
        .unwrap_err();
    assert_eq!(fuel_err, CallError::Fuel);

    let deep = must_declare(
        "deep",
        "(fn ^int [^int n] (if (<= n 0) 0 (+ 1 (deep (- n 1)))))",
    );
    let depth_err = deep
        .call(
            &[Value::Int(50)],
            &Limits::unbounded(50_000).with_max_depth(8),
        )
        .result
        .unwrap_err();
    assert!(
        matches!(depth_err, CallError::Body { .. }),
        "expected depth Body error, got {depth_err:?}"
    );

    let grow = must_declare(
        "grow",
        r#"(fn ^text [^text s ^int n] (if (<= n 0) s (grow (str s s) (- n 1))))"#,
    );
    let tight = TrackingBudget::new(256);
    let mem_err = grow
        .call(
            &[Value::text("abcdefgh"), Value::Int(12)],
            &Limits::unbounded(50_000).with_budget(&tight),
        )
        .result
        .unwrap_err();
    assert_eq!(mem_err, CallError::Memory);
    assert_eq!(tight.live(), 0);

    let flag = AtomicBool::new(true);
    let cancel_cb = || flag.load(Ordering::Relaxed);
    let cancel_err = spin
        .call(
            &[Value::Int(0)],
            &Limits::unbounded(100_000).with_cancel(&cancel_cb),
        )
        .result
        .unwrap_err();
    assert_eq!(cancel_err, CallError::Cancelled);
}

#[cfg(feature = "macros")]
#[test]
fn given_host_dsl_embedding_when_scanned_inspected_and_expanded_then_macros_compose_and_strip_cleanly(
) {
    use klisp::{declare_with, inspect_form, scan_balanced_form, Dialect, SourceLimits};

    let host_doc = r#"rule score_member = (fn ^int [^text team ^text member ^int bonus]
  (let [roster {"eng" {"ada" 10 "lin" 20}
                "ops" {"sam" 30}}
        add_bonus (fn [n] (some (+ n bonus)))
        double_opt (fn [n] (some (* n 2)))
        score_opt (some-> (get roster team)
                          (get member)
                          add_bonus
                          double_opt)
        adjusted (when_let [s score_opt]
                   (-> s
                       (+ 5)
                       (as-> n (- n 1))))]
    (if_let [v adjusted]
      (->> (cons v '(10 20))
           (map (fn [x] (+ x 1)))
           (fold (fn [x acc] (+ acc x)) 0))
      -1))) ; trailing host text"#;

    let start = host_doc.find("(fn").expect("embedded form start");
    let end = scan_balanced_form(&host_doc[start..], SourceLimits::default())
        .unwrap_or_else(|d| panic!("{}", d.render("host_doc", &host_doc[start..])));
    let form_src = &host_doc[start..start + end];

    let info = inspect_form(form_src, SourceLimits::default())
        .unwrap_or_else(|d| panic!("{}", d.render("form", form_src)));
    assert_eq!(info.head.as_deref(), Some("fn"));

    let prelude_dialect = Dialect::new().with_standard_prelude();
    let compiled = declare_with(&prelude_dialect, "score_member", form_src)
        .unwrap_or_else(|d| panic!("{}", d.render("score_member", form_src)));

    let expanded_src = compiled.expanded();
    for macro_name in [
        "->", "->>", "as->", "some->", "some->>", "if_let", "when_let",
    ] {
        assert!(
            !expanded_src.contains(macro_name),
            "expanded source still mentions `{macro_name}`: {expanded_src}"
        );
    }

    let bare = declare_with(&Dialect::new(), "score_member_bare", expanded_src)
        .unwrap_or_else(|d| panic!("{}", d.render("score_member_bare", expanded_src)));

    for (args, expected) in [
        (
            [Value::text("eng"), Value::text("ada"), Value::Int(5)],
            Value::Int(67),
        ),
        (
            [Value::text("eng"), Value::text("missing"), Value::Int(5)],
            Value::Int(-1),
        ),
    ] {
        assert_eq!(call_ok(&compiled, &args), expected);
        assert_eq!(call_ok(&bare, &args), expected);
    }
}

#[cfg(all(
    feature = "macros",
    feature = "modules",
    feature = "include",
    feature = "fs-loader"
))]
#[test]
fn given_fs_loaded_module_graph_with_defn_when_forbid_user_macros_enabled_then_cross_module_workflow_runs(
) {
    use klisp::{declare_module, Dialect};
    use std::fs;
    use std::path::PathBuf;

    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("klisp_e2e_modules");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create temp module root");

    let lib_src = r##"
(defn normalize_tags [a b]
  (-> #{}
      (set/conj a)
      (set/conj b)
      (set/union #{"core"})))

(defn score_lookup ^int [^text key ^int fallback]
  (let [scores (assoc {"alpha" 10} "beta" 25 "gamma" 40)]
    (if_let [v (get scores key)]
      v
      fallback)))
"##;

    let app_src = r##"
(include "lib.klisp")

(defn tag_count ^int [^text a ^text b]
  (set/len (normalize_tags a b)))

(defn classify ^bool [^text key ^text a ^text b]
  (let [base (score_lookup key 0)
        tags (tag_count a b)]
    (>= (+ base (* tags 10)) 50)))
"##;

    fs::write(root.join("lib.klisp"), lib_src).expect("write lib.klisp");

    let dialect = Dialect::new()
        .with_standard_prelude()
        .forbid_user_macros(true)
        .with_fs_loader(&root);

    let module = declare_module(&dialect, "app", app_src)
        .unwrap_or_else(|d| panic!("{}", d.render("app", app_src)));

    let classify = module.get("classify").expect("classify exported");
    let tag_count = module.get("tag_count").expect("tag_count exported");

    assert_eq!(
        call_ok(tag_count, &[Value::text("x"), Value::text("core")]),
        Value::Int(2)
    );
    assert_eq!(
        call_ok(
            classify,
            &[Value::text("beta"), Value::text("x"), Value::text("y")],
        ),
        Value::Bool(true)
    );
    assert_eq!(
        call_ok(
            classify,
            &[
                Value::text("unknown"),
                Value::text("core"),
                Value::text("core"),
            ],
        ),
        Value::Bool(false)
    );

    let restored = CompiledFn::from_artifact_text(&classify.to_artifact_text())
        .unwrap_or_else(|e| panic!("artifact restore failed: {e}"));
    assert_eq!(
        call_ok(
            &restored,
            &[Value::text("gamma"), Value::text("a"), Value::text("b")],
        ),
        Value::Bool(true)
    );

    assert!(
        declare_module(
            &dialect,
            "escape",
            r#"(include "../escape.klisp") (defn f [] 1)"#
        )
        .is_err(),
        "fs-loader must reject path traversal"
    );
    assert!(
        declare_module(&dialect, "bad", "(defsyntax evil ([?x] ?x)) (defn f [x] x)").is_err(),
        "forbid_user_macros(true) must reject user defsyntax"
    );

    let _ = fs::remove_dir_all(&root);
}

#[cfg(all(feature = "macros", feature = "modules", feature = "io"))]
#[test]
fn given_io_module_with_batch_catch_and_update_callbacks_when_restarted_on_every_step_then_iocache_resumes_and_journal_replays(
) {
    use klisp::{
        declare_module, BatchStepResult, BoundaryType, ChainLimits, CommandSig, CommandType,
        Dialect, IoCache, Journal, StepResult,
    };

    let io_src = r#"
(defn adjust_cart [^text item]
  (let [cart (-> {"apple" 10 "pear" 20}
                 (assoc "plum" 30))
        m1 (update cart "apple" (fn [v] (+ v (fetch_delta "apple"))))
        m2 (update_or m1 item 5 (fn [v] (+ v (fetch_delta item))))
        bonus (recover (fetch_bonus item) _ 3)]
    (if_let [total (some-> (get m2 item)
                           (add_apple m2 bonus))]
      total
      -1)))

(defn add_apple [v m bonus]
  (some (+ (+ v (get_or m "apple" 0)) bonus)))

(defn fetch_both [^text a ^text b]
  (+ (fetch_delta a) (fetch_delta b)))
"#;

    let dialect = Dialect::new()
        .with_standard_prelude()
        .command(CommandSig::new(
            "fetch_delta",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        ))
        .command(CommandSig::new(
            "fetch_bonus",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        ));

    let module = declare_module(&dialect, "cart_mod", io_src)
        .unwrap_or_else(|d| panic!("{}", d.render("cart_mod", io_src)));
    let adjust_cart = module.get("adjust_cart").expect("adjust_cart exported");
    let fetch_both = module.get("fetch_both").expect("fetch_both exported");

    let artifact_text = adjust_cart.to_artifact_text();
    let args = [Value::text("mango")];
    let limits = ChainLimits::unbounded(500_000);

    let mut journal = Journal::new();
    let mut cache = IoCache::new();
    let mut active_fn = CompiledFn::from_artifact_text(&artifact_text)
        .unwrap_or_else(|e| panic!("CompiledFn restore failed: {e}"));
    let mut log = Vec::new();

    let final_value = loop {
        match active_fn
            .step_cached(&args, &journal, &mut cache, &limits)
            .result
        {
            Ok(StepResult::Done(v)) => break v,
            Ok(StepResult::Command { command, .. }) => {
                let key = match command.args.as_slice() {
                    [Value::Text(s)] => s.to_string(),
                    other => panic!("unexpected args: {other:?}"),
                };
                log.push(format!("{}:{key}", command.name));
                match command.name.as_str() {
                    "fetch_delta" => {
                        let delta = match key.as_str() {
                            "apple" => 4,
                            "mango" => 7,
                            other => panic!("unexpected item: {other}"),
                        };
                        journal.push(command.name, command.args, Value::Int(delta));
                    }
                    "fetch_bonus" => {
                        journal.push_error(command.name, command.args, "service unavailable");
                    }
                    other => panic!("unexpected command: {other}"),
                }

                let cache_text = cache.to_text();
                let journal_text = journal.to_text();
                cache = IoCache::from_text(&cache_text)
                    .unwrap_or_else(|e| panic!("IoCache restore failed: {e}"));
                journal = Journal::from_text(&journal_text)
                    .unwrap_or_else(|e| panic!("Journal restore failed: {e}"));
                active_fn = CompiledFn::from_artifact_text(&artifact_text)
                    .unwrap_or_else(|e| panic!("CompiledFn restore failed: {e}"));
            }
            other => panic!("unexpected step result: {other:?}"),
        }
    };

    assert_eq!(
        log,
        vec![
            "fetch_delta:apple".to_string(),
            "fetch_delta:mango".to_string(),
            "fetch_bonus:mango".to_string(),
        ]
    );
    assert_eq!(final_value, Value::Int(29));

    match adjust_cart.step(&args, &journal, &limits).result {
        Ok(StepResult::Done(v)) => assert_eq!(v, Value::Int(29)),
        other => panic!("journal replay did not finish deterministically: {other:?}"),
    }

    let batch_args = [Value::text("a"), Value::text("b")];
    let mut batch_journal = Journal::new();
    for reply in [11, 31] {
        match fetch_both
            .step_batch(&batch_args, &batch_journal, &limits)
            .result
        {
            Ok(BatchStepResult::Commands(cmds)) => {
                assert_eq!(cmds.len(), 1);
                batch_journal.push(
                    cmds[0].command.name.clone(),
                    cmds[0].command.args.clone(),
                    Value::Int(reply),
                );
            }
            other => panic!("expected 1 command, got {other:?}"),
        }
    }
    match fetch_both
        .step_batch(&batch_args, &batch_journal, &limits)
        .result
    {
        Ok(BatchStepResult::Done(v)) => assert_eq!(v, Value::Int(42)),
        other => panic!("expected batch Done(42), got {other:?}"),
    }
}

#[cfg(all(feature = "macros", feature = "pipe"))]
#[test]
fn given_pipe_blueprint_with_prelude_threading_when_stepped_then_fused_stages_and_host_source_survive_artifact_round_trip(
) {
    use klisp::{
        declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, Journal,
        PipeTerminal, StepResult,
    };

    let source = r##"(fn []
  (let [allowed (set/union #{"a" "b"} (set/conj #{} "c"))
        labels (assoc {"a" "alpha"} "b" "beta" "c" "gamma")]
    (-> (events)
        (pipe/filter (fn [k] (contains allowed k)))
        (pipe/map (fn [k] (get_or labels k "unknown")))
        (pipe/take 10)
        pipe/count)))"##;

    let dialect = Dialect::new()
        .with_standard_prelude()
        .pipe_source(CommandSig::new(
            "events",
            vec![],
            CommandType::Scalar(BoundaryType::Text),
        ));

    let compiled = declare_with(&dialect, "label_events", source)
        .unwrap_or_else(|d| panic!("{}", d.render("label_events", source)));
    let restored = CompiledFn::from_artifact_text(&compiled.to_artifact_text())
        .unwrap_or_else(|e| panic!("artifact restore failed: {e}"));

    let limits = ChainLimits::unbounded(500_000);
    for func in [&compiled, &restored] {
        match func.step(&[], &Journal::new(), &limits).result {
            Ok(StepResult::Pipe {
                terminal: PipeTerminal::Count(pipe),
                ..
            }) => {
                assert_eq!(pipe.stages().count(), 3);
                assert!(pipe.reads_host_source());
            }
            other => panic!("expected StepResult::Pipe(Count), got {other:?}"),
        }
    }
}

#[test]
fn given_klisp_declaration_form_when_parsed_with_parse_form_then_returns_syntax_with_positions() {
    use klisp::{parse_form, Pos, SourceLimits, SyntaxKind};

    let source = "(type/def account\n  (id int :key)\n  (email (text 64) :unique :check :valid_email)\n  (:on :insert :audit))";
    let form = parse_form(source, SourceLimits::default())
        .unwrap_or_else(|d| panic!("{}", d.render("decl", source)));

    assert_eq!(form.pos, Pos { line: 1, col: 1 });
    let SyntaxKind::List(items) = &form.kind else {
        panic!("expected outer list, got {:?}", form.kind);
    };
    assert_eq!(items.len(), 5);
    assert!(matches!(&items[0].kind, SyntaxKind::Symbol(s) if s.as_ref() == "type/def"));
    assert_eq!(items[0].pos, Pos { line: 1, col: 2 });
    assert!(matches!(&items[1].kind, SyntaxKind::Symbol(s) if s.as_ref() == "account"));

    let SyntaxKind::List(id_row) = &items[2].kind else {
        panic!("expected id field list");
    };
    assert_eq!(items[2].pos, Pos { line: 2, col: 3 });
    assert!(matches!(&id_row[0].kind, SyntaxKind::Symbol(s) if s.as_ref() == "id"));
    assert!(matches!(&id_row[1].kind, SyntaxKind::Symbol(s) if s.as_ref() == "int"));
    assert!(matches!(&id_row[2].kind, SyntaxKind::Key(k) if k.trim_start_matches(':') == "key"));

    let SyntaxKind::List(email_row) = &items[3].kind else {
        panic!("expected email field list");
    };
    let SyntaxKind::List(bounded_text) = &email_row[1].kind else {
        panic!("expected bounded text list");
    };
    assert!(matches!(&bounded_text[0].kind, SyntaxKind::Symbol(s) if s.as_ref() == "text"));
    assert!(matches!(bounded_text[1].kind, SyntaxKind::Int(64)));
}

#[test]
fn given_invalid_or_multi_form_input_when_parsed_with_parse_form_then_rejects_with_diagnostic() {
    use klisp::{parse_form, SourceLimits};

    let limits = SourceLimits::default();
    assert!(parse_form("   ; only comment\n", limits).is_err());
    assert!(parse_form("(type/def a) (type/def b)", limits).is_err());
    assert!(parse_form("(type/def a", limits).is_err());

    let tight = SourceLimits {
        max_bytes: 12,
        max_nesting: 2,
        ..limits
    };
    assert!(parse_form("(type/def too_long_name)", tight).is_err());
    assert!(parse_form(
        "(((deep)))",
        SourceLimits {
            max_nesting: 2,
            ..limits
        }
    )
    .is_err());
}

#[test]
fn given_atoms_and_containers_when_parsed_with_parse_form_then_span_slices_exact_source() {
    use klisp::{parse_form, SourceLimits, SyntaxKind};

    let limits = SourceLimits::default();
    let atom_cases = [
        "42",
        "-3.5",
        "true",
        "false",
        r"\a",
        r"\space",
        r#""hello""#,
        r#""a\"b\nc\\d""#,
        "foo/bar",
        ":status",
        "unit",
        "nil",
        "(+ 1 2)",
        "[1 2 3]",
        "{:a 1 :b 2}",
        "#{1 2}",
        "'foo",
        "'(1 2)",
        "''(1)",
        "' (1 2)",
    ];
    for source in atom_cases {
        let form =
            parse_form(source, limits).unwrap_or_else(|d| panic!("{}", d.render("span", source)));
        let span = form
            .span()
            .unwrap_or_else(|| panic!("expected Some(span) for `{source}`"));
        assert_eq!(&source[span], source, "slice mismatch for `{source}`");
    }

    let nested =
        "(type/def account\n  (id int :key)\n  {:name \"a\\nb\" :tags #{:v1 :v2}}\n  '(1 [2 3]))";
    let form =
        parse_form(nested, limits).unwrap_or_else(|d| panic!("{}", d.render("nested", nested)));
    assert_eq!(&nested[form.span().unwrap()], nested);

    let SyntaxKind::List(items) = &form.kind else {
        panic!("expected outer list");
    };
    assert_eq!(&nested[items[0].span().unwrap()], "type/def");
    assert_eq!(&nested[items[1].span().unwrap()], "account");
    assert_eq!(&nested[items[2].span().unwrap()], "(id int :key)");
    assert_eq!(
        &nested[items[3].span().unwrap()],
        "{:name \"a\\nb\" :tags #{:v1 :v2}}"
    );
    assert_eq!(&nested[items[4].span().unwrap()], "'(1 [2 3])");

    let SyntaxKind::Map(entries) = &items[3].kind else {
        panic!("expected map");
    };
    assert_eq!(&nested[entries[0].0.span().unwrap()], ":name");
    assert_eq!(&nested[entries[0].1.span().unwrap()], r#""a\nb""#);
    assert_eq!(&nested[entries[1].0.span().unwrap()], ":tags");
    assert_eq!(&nested[entries[1].1.span().unwrap()], "#{:v1 :v2}");

    let SyntaxKind::Quote(quoted_list) = &items[4].kind else {
        panic!("expected quote");
    };
    assert_eq!(&nested[quoted_list.span().unwrap()], "(1 [2 3])");
    let SyntaxKind::List(q_items) = &quoted_list.kind else {
        panic!("expected quoted list");
    };
    assert_eq!(&nested[q_items[1].span().unwrap()], "[2 3]");
}

#[test]
fn given_leading_trivia_and_discards_when_parsed_then_span_excludes_trivia_and_discards() {
    use klisp::{parse_form, SourceLimits};

    let limits = SourceLimits::default();
    let cases = [
        ("   (+ 1 2)  ", "(+ 1 2)"),
        ("; leading comment\n  [1 2]", "[1 2]"),
        ("#_(ignored form) {:k \"v\"}", "{:k \"v\"}"),
        ("  ; c1\n  #_[1 2] ; c2\n  '(a b)", "'(a b)"),
    ];
    for (source, expected) in cases {
        let form =
            parse_form(source, limits).unwrap_or_else(|d| panic!("{}", d.render("trivia", source)));
        let span = form
            .span()
            .unwrap_or_else(|| panic!("expected Some(span) for `{source}`"));
        assert_eq!(&source[span], expected, "slice mismatch for `{source}`");
    }
}

#[test]
fn given_identical_forms_at_different_offsets_when_compared_then_partial_eq_is_structural() {
    use klisp::{parse_form, SourceLimits};

    let limits = SourceLimits::default();
    let a = parse_form("(+ 1 '(2 3))", limits).expect("parse a");
    let b = parse_form("  ; comment\n  (+ 1 '(2 3))", limits).expect("parse b");
    assert_ne!(a.span(), b.span());
    assert_eq!(a, b);
}
