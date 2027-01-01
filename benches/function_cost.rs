//! Per-call cost of compiled functions, VM hot loops (dispatch, calls,
//! record reads, lazy twins holding one unused `'expr`, and a large-container
//! return), and parse plus typecheck of declarations: a 20-line
//! function, a long `let` chain, a function built from nested `let`s over
//! records, tuples and lists with a row-polymorphic helper, with `macros`
//! the standard prelude, and with `modules` a `deftype` alias chain eight
//! records deep and a 34-`def` order module (aliases over records, `defdata`
//! enums with payloads and `match`, open-record functions, mutual
//! recursion). The `compile/*` names are the ADR-032 G6 comparison keys.
//! Local-only, gated on `KLISP_RUN_BENCH=1`; the binary returns immediately
//! otherwise.
//!
//! Run with:
//!   KLISP_RUN_BENCH=1 cargo bench --bench function_cost
//!   KLISP_RUN_BENCH=1 cargo bench --bench function_cost --features macros
//!   KLISP_RUN_BENCH=1 cargo bench --bench function_cost --features macros,modules
//!
//! Only the declare cases, all of them:
//!   KLISP_RUN_BENCH=1 cargo bench --bench function_cost --features macros,modules -- compile/

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use klisp::{declare, ChainLimits, Journal, Limits, Value};
use std::hint::black_box;

const TIER: &str = r#"(fn [score]
  (cond (>= score 90) "gold"
        (>= score 50) "silver"
        :else         "bronze"))"#;

const ADULT: &str = "(fn ^bool [age] (>= age 18))";

const BMI: &str = "(fn [kg cm] (let [m (/ cm 100.0)] (/ kg (* m m))))";

const TWENTY_LINES: &str = r#"(fn [score age name]
  (let [band  (cond (>= score 90) "gold"
                    (>= score 75) "silver"
                    (>= score 50) "bronze"
                    :else         "none")
        adult (>= age 18)
        base  (if adult 10 5)
        bonus (cond (>= score 90) 4
                    (>= score 75) 3
                    (>= score 50) 2
                    :else         0)
        total (+ base bonus)
        label (str band "-" name)
        grade (get-or (hmap 90 "A" 80 "B" 70 "C" 60 "D")
                      (* 10 (/ score 10))
                      "F")
        flag  (contains #{"gold" "silver"} band)]
    (if flag
      (str label ":" grade)
      (if adult (str label "/" grade) grade))))"#;

const FIB: &str = "(fn [n] (if (< n 2) n (+ (fib (- n 1)) (fib (- n 2)))))";

const LOOP_SUM: &str = "(fn [n] (loop [i 0 acc 0] (if (>= i n) acc (recur (+ i 1) (+ acc i)))))";

const CLOSURE_CALLS: &str = "(fn [n]
  (let [inc (fn [x] (+ x 1))]
    (loop [i 0 acc 0] (if (>= i n) acc (recur (+ i 1) (inc acc))))))";

const LOOP_SUM_LAZY: &str = "(fn [n]
  (let [unused '(+ n 1)]
    (loop [i 0 acc 0] (if (>= i n) acc (recur (+ i 1) (+ acc i))))))";

const CLOSURE_CALLS_LAZY: &str = "(fn [n]
  (let [unused '(+ n 1)
        inc (fn [x] (+ x 1))]
    (loop [i 0 acc 0] (if (>= i n) acc (recur (+ i 1) (inc acc))))))";

const LARGE_CONTAINER: &str = r#"(fn [n]
  (loop [i 0 acc []]
    (if (>= i n) acc (recur (+ i 1) (cons {:id i :sq (* i i) :tag "row"} acc)))))"#;

const LARGE_CONTAINER_LEN: i64 = 2_000;

const LAZY_OPS: [&str; 2] = [r#"["lazy" "#, r#"["lazy_move" "#];

const RECORD_READS: &str = "(fn [n]
  (let [r {:a 1 :b 2 :c 3 :d 4}]
    (loop [i 0 acc 0] (if (>= i n) acc (recur (+ i 1) (+ acc (:c r)))))))";

const RESULT_CLONES: &str = "(fn [n]
  (let [r (ok 42)]
    (loop [i 0 acc 0]
      (if (>= i n)
        acc
        (recur (+ i 1) (match r (ok v) (+ acc v) (err _) acc))))))";

const TUPLE_ALLOCS: &str = "(fn [n]
  (loop [i 0 acc 0]
    (if (>= i n)
      acc
      (let [t (tuple i (+ i 1))]
        (recur (+ i 1) (+ acc (+ (fst t) (snd t))))))))";

const LOOP_ITERATIONS: i64 = 10_000;

const TYPED_LETS: &str = r##"(fn [n name]
  (let [money    (fn [c cur] {:cents c :currency cur})
        add      (fn [a b] {:cents (+ (:cents a) (:cents b)) :currency (:currency a)})
        label    (fn [x] (if (> (:id x) 0) (str (:name x) "#" (:ref x)) (:name x)))
        item     (fn [sku qty c] {:sku sku :qty qty :price (money c "EUR")})
        items    (cons (item "a" 1 100) (cons (item "b" 2 250) (cons (item "c" n 75) [])))
        customer {:id n :ref "C-1" :name name :tags (cons "new" [])
                  :address {:street "Main" :city "Oslo" :zip "0150"}}
        order    {:id (+ n 1) :ref "O-1" :name "order" :customer customer :items items}
        zero     (money 0 "EUR")
        total    (fold (fn [li acc]
                         (add acc (money (* (:qty li) (:cents (:price li))) "EUR")))
                       zero items)
        pairs    (map (fn [li] (tuple (:sku li) (:qty li))) items)
        summary  (tuple (label customer) (label order) total pairs)]
    (let [(tuple cl ol t ps) summary
          counts (fold (fn [p acc] (let [(tuple _ q) p] (+ acc q))) 0 ps)
          city   (:city (:address (:customer order)))
          tags   (map (fn [tag] (tuple tag (:id customer))) (:tags customer))]
      (match tags
        [(tuple first_tag _) & _]
          (if (> (:cents t) counts) (str cl "/" ol "@" city ":" first_tag) city)
        [] name))))"##;

#[cfg(feature = "modules")]
const ALIAS_CHAIN_DEPTH: usize = 8;

#[cfg(feature = "modules")]
const ORDER_MODULE: &str = r##"
(deftype Money {:cents int :currency text})
(deftype Address {:street text :city text :zip text :country text})
(deftype Contact {:email text :phone (option text) :address Address})
(deftype Customer {:id int :name text :contact Contact :tags (list text)})
(deftype LineItem {:sku text :qty int :price Money})
(deftype Order {:id int :customer Customer :items (list LineItem) :total Money})
(deftype Ledger (map text (list Order)))
(defdata Status
  Pending
  (Paid Money)
  (Shipped {:carrier text :tracking text})
  (Refunded (tuple Money text)))
(defdata Event (Placed Order) (Updated (tuple int Status)) Cancelled)

(def make_money (fn ^Money [cents currency] {:cents cents :currency currency}))
(def zero_money (fn ^Money [currency] (make_money 0 currency)))
(def add_money (fn ^Money [^Money a ^Money b]
  (make_money (+ (:cents a) (:cents b)) (:currency a))))
(def line_total (fn ^Money [^LineItem li]
  (make_money (* (:qty li) (:cents (:price li))) (:currency (:price li)))))
(def sum_lines (fn ^Money [items currency]
  (match items
    [] (zero_money currency)
    [h & t] (add_money (line_total h) (sum_lines t currency)))))
(def order_total (fn ^Money [^Order o] (sum_lines (:items o) (:currency (:total o)))))
(def label (fn ^text [^(open {:name text :id int}) x]
  (if (> (:id x) 0) (str (:name x) "#") (:name x))))
(def email_of (fn [c] (:email (:contact c))))
(def city_of (fn [c] (:city (:address (:contact c)))))
(def customer_label (fn ^text [^Customer c]
  (str (label c) " <" (email_of c) "> " (city_of c))))
(def address_line (fn ^text [^Address a]
  (str (:street a) ", " (:zip a) " " (:city a) ", " (:country a))))
(def ship_to (fn ^text [^Order o] (address_line (:address (:contact (:customer o))))))
(def phone_or (fn ^text [^Contact c fallback]
  (match (:phone c)
    nil fallback
    (some p) p)))
(def relocate (fn ^Customer [^Customer c ^Address a]
  (assoc c :contact (assoc (:contact c) :address a))))
(def describe_status (fn ^text [^Status s]
  (match s
    Status/Pending "pending"
    (Status/Paid m) (str "paid " (:currency m))
    (Status/Shipped {:carrier c :tracking t}) (str c ":" t)
    (Status/Refunded (tuple m why)) (str "refunded " (:currency m) " " why))))
(def status_amount (fn ^int [^Status s]
  (match s
    Status/Pending 0
    (Status/Paid m) (:cents m)
    (Status/Shipped _) 0
    (Status/Refunded (tuple m _)) (- 0 (:cents m)))))
(def ship (fn ^Status [carrier tracking] (Status/Shipped {:carrier carrier :tracking tracking})))
(def refund (fn ^Status [^Money m why] (Status/Refunded (tuple m why))))
(def update_event (fn ^Event [id ^Status s] (Event/Updated (tuple id s))))
(def describe_event (fn ^text [^Event e]
  (match e
    (Event/Placed o) (str "placed " (ship_to o))
    (Event/Updated (tuple _ s)) (describe_status s)
    Event/Cancelled "cancelled")))
(def events_for (fn [^Order o]
  (cons (Event/Placed o)
    (cons (update_event (:id o) (Status/Paid (order_total o)))
      (cons (update_event (:id o) (ship "post" "T-1")) [])))))
(def describe_all (fn [^Order o] (map describe_event (events_for o))))
(def even_items (fn [xs] (match xs [] true [_ & t] (odd_items t))))
(def odd_items (fn [xs] (match xs [] false [_ & t] (even_items t))))
(def parity (fn ^text [^Order o] (if (even_items (:items o)) "even" "odd")))
(def orders_for (fn [^Ledger l name] (get-or l name [])))
(def big_orders (fn [os min]
  (filter (fn [o] (> (:cents (order_total o)) min)) os)))
(def ledger_cents (fn ^int [^Ledger l name]
  (fold (fn [o acc] (+ acc (:cents (order_total o)))) 0 (orders_for l name))))
(def order_summary (fn [^Order o]
  (tuple (:id o) (customer_label (:customer o)) (order_total o) (parity o))))
(def net_amount (fn ^int [^Order o]
  (fold (fn [e acc]
          (match e
            (Event/Updated (tuple _ s)) (+ acc (status_amount s))
            _ acc))
        0 (events_for o))))
(def report (fn ^text [^Ledger l name ^Status s]
  (let [orders (big_orders (orders_for l name) 0)
        lines (map (fn [o]
                     (let [(tuple id who total p) (order_summary o)
                           notes (describe_all o)]
                       (str (if (> id 0) who "anon") " " (:currency total) " " p
                            " " (fold (fn [n acc] (str acc ";" n)) "" notes)
                            (if (> (net_amount o) 0) " credit" " debit"))))
                   orders)]
    (str (describe_status s) (if (> (ledger_cents l name) 0) " due " " clear ")
         (fold (fn [line acc] (str acc "\n" line)) "" lines)))))
(def refund_all (fn [^Ledger l name why]
  (map (fn [o] (refund (order_total o) why)) (orders_for l name))))
(def move_all (fn [^Ledger l name ^Address a]
  (map (fn [o] (relocate (:customer o) a)) (orders_for l name))))
(def contact_card (fn ^text [^Customer c]
  (str (customer_label c) " " (phone_or (:contact c) "-"))))
"##;

fn let_chain(len: usize) -> String {
    let mut src = String::from("(fn [x] (let [a0 x");
    for i in 1..len {
        src.push_str(&format!(" a{i} (+ a{} 1)", i - 1));
    }
    src.push_str(&format!("] a{}))", len - 1));
    src
}

#[cfg(feature = "modules")]
fn alias_chain(depth: usize) -> String {
    let mut src = String::from(
        "(deftype L0 {:id int :name text :tags (list text)})\n\
         (def read_0 (fn ^int [^L0 x] (:id x)))\n\
         (def make_0 (fn ^L0 [n] {:id n :name \"leaf\" :tags (cons \"t\" [])}))\n",
    );
    for i in 1..=depth {
        let p = i - 1;
        src.push_str(&format!(
            "(deftype L{i} {{:inner L{p} :depth int :label text}})\n\
             (def read_{i} (fn ^int [^L{i} x] (+ (:depth x) (read_{p} (:inner x)))))\n\
             (def make_{i} (fn ^L{i} [n] {{:inner (make_{p} (- n 1)) :depth n :label \"l{i}\"}}))\n"
        ));
    }
    src.push_str(&format!(
        "(def roundtrip (fn ^int [n] (read_{depth} (make_{depth} n))))\n"
    ));
    src
}

fn has_lazy_op(compiled: &klisp::CompiledFn) -> bool {
    let text = compiled.to_artifact_text();
    LAZY_OPS.iter().any(|op| text.contains(op))
}

fn declare_lazy_twin(
    name: &str,
    src: &str,
    eager: &klisp::CompiledFn,
    limits: &Limits<'_>,
) -> klisp::CompiledFn {
    let lazy = declare(name, src).unwrap();
    assert!(has_lazy_op(&lazy));
    assert!(!has_lazy_op(eager));
    let args = [Value::Int(LOOP_ITERATIONS)];
    assert_eq!(
        lazy.call(&args, limits).result.unwrap(),
        eager.call(&args, limits).result.unwrap()
    );
    lazy
}

fn bench_hot_loops(c: &mut Criterion, limits: &Limits<'_>) {
    let fib = declare("fib", FIB).unwrap();
    let loop_sum = declare("loop_sum", LOOP_SUM).unwrap();
    let closure_calls = declare("closure_calls", CLOSURE_CALLS).unwrap();
    let record_reads = declare("record_reads", RECORD_READS).unwrap();
    let result_clones = declare("result_clones", RESULT_CLONES).unwrap();
    let tuple_allocs = declare("tuple_allocs", TUPLE_ALLOCS).unwrap();
    let loop_sum_lazy = declare_lazy_twin("loop_sum_lazy", LOOP_SUM_LAZY, &loop_sum, limits);
    let closure_calls_lazy = declare_lazy_twin(
        "closure_calls_lazy",
        CLOSURE_CALLS_LAZY,
        &closure_calls,
        limits,
    );
    let large_container = declare("large_container", LARGE_CONTAINER).unwrap();
    let large_args = [Value::Int(LARGE_CONTAINER_LEN)];
    let large_out = large_container.call(&large_args, limits).result.unwrap();
    assert!(!has_lazy_op(&large_container));
    assert!(matches!(&large_out, Value::List(xs) if xs.len() == LARGE_CONTAINER_LEN as usize));

    let dyn_nav = declare(
        "dyn_nav",
        r#"(fn [^dyn doc]
             (match (dyn/get doc "outer")
               nil 0
               (some outer)
                 (match (dyn/get outer "items")
                   nil 0
                   (some items)
                     (match (dyn/at items 500)
                       nil 0
                       (some item)
                         (match (dyn/get item "id")
                           nil 0
                           (some _) 1)))))"#,
    )
    .expect("declare dyn_nav");
    let mut json_buf = String::from(r#"{"outer":{"items":["#);
    for i in 0..1000 {
        if i > 0 {
            json_buf.push(',');
        }
        json_buf.push_str(&format!(r#"{{"id":{i},"payload":"item-{i}"}}"#));
    }
    json_buf.push_str(r#"]}}"#);
    let dyn_doc = Value::dyn_val(klisp::DynVal::from_json(&json_buf).expect("parse bench json"));
    let dyn_args = [dyn_doc];
    assert_eq!(
        dyn_nav.call(&dyn_args, limits).result.unwrap(),
        Value::Int(1)
    );

    let mut group = c.benchmark_group("vm");
    group.bench_function("fib_20_non_tail_calls", |b| {
        b.iter(|| fib.call(black_box(&[Value::Int(20)]), limits))
    });
    group.bench_function("loop_sum_10k_dispatch", |b| {
        b.iter(|| loop_sum.call(black_box(&[Value::Int(LOOP_ITERATIONS)]), limits))
    });
    group.bench_function("closure_calls_10k", |b| {
        b.iter(|| closure_calls.call(black_box(&[Value::Int(LOOP_ITERATIONS)]), limits))
    });
    group.bench_function("record_reads_10k", |b| {
        b.iter(|| record_reads.call(black_box(&[Value::Int(LOOP_ITERATIONS)]), limits))
    });
    group.bench_function("result_clones_10k", |b| {
        b.iter(|| result_clones.call(black_box(&[Value::Int(LOOP_ITERATIONS)]), limits))
    });
    group.bench_function("tuple_allocs_10k", |b| {
        b.iter(|| tuple_allocs.call(black_box(&[Value::Int(LOOP_ITERATIONS)]), limits))
    });
    group.bench_function("loop_sum_10k_dispatch_lazy", |b| {
        b.iter(|| loop_sum_lazy.call(black_box(&[Value::Int(LOOP_ITERATIONS)]), limits))
    });
    group.bench_function("closure_calls_10k_lazy", |b| {
        b.iter(|| closure_calls_lazy.call(black_box(&[Value::Int(LOOP_ITERATIONS)]), limits))
    });
    group.bench_function("large_container_return", |b| {
        b.iter(|| large_container.call(black_box(&large_args), limits))
    });
    group.bench_function("dyn_get_nested_1k", |b| {
        b.iter(|| dyn_nav.call(black_box(&dyn_args), limits))
    });
    group.finish();
}

const BATCH_ROWS: usize = 10_000;

fn bench_batch_10k(
    c: &mut Criterion,
    adult: &klisp::CompiledFn,
    tier: &klisp::CompiledFn,
    limits: &Limits<'_>,
) {
    let adult_rows: Vec<[Value; 1]> = (0..BATCH_ROWS)
        .map(|i| [Value::Int((i % 100) as i64)])
        .collect();
    let tier_rows: Vec<[Value; 1]> = (0..BATCH_ROWS)
        .map(|i| [Value::Int((i % 120) as i64)])
        .collect();

    let mut group = c.benchmark_group("batch_10k");
    group.throughput(Throughput::Elements(BATCH_ROWS as u64));

    for (name, func, rows) in [("adult", adult, &adult_rows), ("tier", tier, &tier_rows)] {
        group.bench_with_input(
            BenchmarkId::new("single_step_baseline", name),
            rows,
            |b, rows| {
                b.iter(|| {
                    let mut fuel = 0u64;
                    for row in black_box(rows) {
                        let out = func.step(row, &Journal::new(), &ChainLimits::new(*limits));
                        fuel += out.fuel_used;
                        let _ = black_box(out.result);
                    }
                    fuel
                })
            },
        );
        group.bench_with_input(
            BenchmarkId::new("single_call_fast_path", name),
            rows,
            |b, rows| {
                b.iter(|| {
                    let mut fuel = 0u64;
                    for row in black_box(rows) {
                        let out = func.call(row, limits);
                        fuel += out.fuel_used;
                        let _ = black_box(out.result);
                    }
                    fuel
                })
            },
        );
        group.bench_with_input(BenchmarkId::new("call_batch", name), rows, |b, rows| {
            b.iter(|| {
                let out = func.call_batch(black_box(rows), limits);
                let fuel = out.total_fuel_used;
                let _ = black_box(out.result);
                fuel
            })
        });
    }

    group.finish();
}

fn bench_function_cost(c: &mut Criterion) {
    if std::env::var("KLISP_RUN_BENCH").is_err() {
        eprintln!("function_cost: skipping (set KLISP_RUN_BENCH=1)");
        return;
    }
    let limits = Limits::unbounded(1_000_000);
    let tier = declare("tier", TIER).unwrap();
    let adult = declare("adult", ADULT).unwrap();
    let bmi = declare("bmi", BMI).unwrap();

    let mut calls = c.benchmark_group("call");
    calls.bench_function("fn_tier_int_to_text", |b| {
        b.iter(|| tier.call(black_box(&[Value::Int(72)]), &limits))
    });
    calls.bench_function("pred_adult_int_to_bool", |b| {
        b.iter(|| adult.call(black_box(&[Value::Int(31)]), &limits))
    });
    calls.bench_function("fn_bmi_float_arithmetic", |b| {
        b.iter(|| {
            bmi.call(
                black_box(&[Value::Float(82.0), Value::Float(181.0)]),
                &limits,
            )
        })
    });
    calls.finish();

    let mut compile = c.benchmark_group("compile");
    assert_eq!(TWENTY_LINES.lines().count(), 20);
    declare("twenty", TWENTY_LINES).unwrap();
    compile.bench_function("parse_and_typecheck_20_lines", |b| {
        b.iter(|| declare("twenty", black_box(TWENTY_LINES)).unwrap())
    });
    compile.bench_function("parse_and_typecheck_tier", |b| {
        b.iter(|| declare("tier", black_box(TIER)).unwrap())
    });
    for len in [100, 400] {
        let src = let_chain(len);
        declare("chain", &src).unwrap();
        compile.bench_function(format!("let_chain_{len}"), |b| {
            b.iter(|| declare("chain", black_box(&src)).unwrap())
        });
    }
    declare("typed_lets", TYPED_LETS).unwrap();
    compile.bench_function("typed_lets_records_tuples_lists", |b| {
        b.iter(|| declare("typed_lets", black_box(TYPED_LETS)).unwrap())
    });
    {
        let dialect = klisp::Dialect::new().with_standard_prelude();
        klisp::declare_with(&dialect, "adult", ADULT).unwrap();
        compile.bench_function("standard_prelude_adult", |b| {
            b.iter(|| klisp::declare_with(&dialect, "adult", black_box(ADULT)).unwrap())
        });
    }
    #[cfg(feature = "modules")]
    {
        let dialect = klisp::Dialect::new();
        let chain = alias_chain(ALIAS_CHAIN_DEPTH);
        klisp::declare_module(&dialect, "chain", &chain).unwrap();
        compile.bench_function(format!("module_alias_chain_{ALIAS_CHAIN_DEPTH}"), |b| {
            b.iter(|| klisp::declare_module(&dialect, "chain", black_box(&chain)).unwrap())
        });
        assert_eq!(ORDER_MODULE.matches("(def ").count(), 34);
        klisp::declare_module(&dialect, "orders", ORDER_MODULE).unwrap();
        compile.bench_function("module_orders_34_defs", |b| {
            b.iter(|| klisp::declare_module(&dialect, "orders", black_box(ORDER_MODULE)).unwrap())
        });
    }
    compile.finish();

    bench_batch_10k(c, &adult, &tier, &limits);
    bench_hot_loops(c, &limits);
}

criterion_group!(benches, bench_function_cost);
criterion_main!(benches);
