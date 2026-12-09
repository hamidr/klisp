use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::ThreadId;

use crate::{declare, declare_with, Budget, BudgetExceeded, Dialect};

struct RecordingBudget {
    cap: usize,
    current: AtomicUsize,
    peak: AtomicUsize,
    total_charged: AtomicUsize,
    total_released: AtomicUsize,
    charge_calls: AtomicUsize,
    release_calls: AtomicUsize,
    expected_thread: Option<ThreadId>,
    wrong_thread_seen: AtomicBool,
}

impl RecordingBudget {
    fn new(cap: usize) -> Arc<Self> {
        Arc::new(Self {
            cap,
            current: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            total_charged: AtomicUsize::new(0),
            total_released: AtomicUsize::new(0),
            charge_calls: AtomicUsize::new(0),
            release_calls: AtomicUsize::new(0),
            expected_thread: Some(std::thread::current().id()),
            wrong_thread_seen: AtomicBool::new(false),
        })
    }

    fn check_thread(&self) {
        if let Some(expected) = self.expected_thread {
            if std::thread::current().id() != expected {
                self.wrong_thread_seen.store(true, Ordering::SeqCst);
            }
        }
    }

    fn current_bytes(&self) -> usize {
        self.current.load(Ordering::SeqCst)
    }

    fn peak_bytes(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }

    fn total_charged(&self) -> usize {
        self.total_charged.load(Ordering::SeqCst)
    }

    fn total_released(&self) -> usize {
        self.total_released.load(Ordering::SeqCst)
    }

    fn charge_calls(&self) -> usize {
        self.charge_calls.load(Ordering::SeqCst)
    }

    fn wrong_thread_seen(&self) -> bool {
        self.wrong_thread_seen.load(Ordering::SeqCst)
    }
}

impl Budget for RecordingBudget {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        self.check_thread();
        self.charge_calls.fetch_add(1, Ordering::SeqCst);
        let mut cur = self.current.load(Ordering::SeqCst);
        loop {
            let next = cur.checked_add(bytes).ok_or(BudgetExceeded)?;
            if next > self.cap {
                return Err(BudgetExceeded);
            }
            match self
                .current
                .compare_exchange_weak(cur, next, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => {
                    self.total_charged.fetch_add(bytes, Ordering::SeqCst);
                    self.peak.fetch_max(next, Ordering::SeqCst);
                    return Ok(());
                }
                Err(actual) => cur = actual,
            }
        }
    }

    fn release(&self, bytes: usize) {
        self.check_thread();
        self.release_calls.fetch_add(1, Ordering::SeqCst);
        self.total_released.fetch_add(bytes, Ordering::SeqCst);
        let prev = self.current.fetch_sub(bytes, Ordering::SeqCst);
        assert!(
            prev >= bytes,
            "released more bytes ({bytes}) than currently charged ({prev})"
        );
    }
}

#[test]
fn given_default_declare_when_no_budget_set_then_succeeds() {
    assert!(Dialect::new().compile_budget().is_none());
    let f = declare("id", "(fn ^int [^int x] x)").expect("declare without budget succeeds");
    assert_eq!(f.signature().to_string(), "(int) -> int");
}

#[test]
fn given_small_host_budget_when_declare_with_then_refused_and_all_bytes_released() {
    let budget = RecordingBudget::new(64);
    let dialect = Dialect::new().with_compile_budget(budget.clone());
    assert!(dialect.compile_budget().is_some());

    let err = declare_with(&dialect, "add", "(fn ^int [^int a ^int b] (+ a b))")
        .expect_err("declaration under tiny compile budget must be refused");
    assert!(
        err.message.contains("budget"),
        "expected budget diagnostic, got: {}",
        err.message
    );
    assert!(budget.charge_calls() > 0);
    assert_eq!(budget.current_bytes(), 0);
    assert_eq!(budget.total_charged(), budget.total_released());
    assert!(!budget.wrong_thread_seen());
}

#[test]
fn given_adequate_host_budget_when_declare_with_then_succeeds_charges_and_releases_all() {
    let budget = RecordingBudget::new(1 << 20);
    let dialect = Dialect::new().with_compile_budget(budget.clone());

    let f = declare_with(&dialect, "add", "(fn ^int [^int a ^int b] (+ a b))")
        .expect("declaration under adequate compile budget must succeed");
    assert_eq!(f.signature().to_string(), "(int, int) -> int");
    assert!(
        budget.peak_bytes() > 0,
        "arena bytes must be charged during declaration"
    );
    assert_eq!(budget.current_bytes(), 0);
    assert_eq!(budget.total_charged(), budget.total_released());
    assert!(!budget.wrong_thread_seen());
}

#[test]
fn given_type_error_under_host_budget_when_declare_with_then_all_charged_bytes_released() {
    let budget = RecordingBudget::new(1 << 20);
    let dialect = Dialect::new().with_compile_budget(budget.clone());

    let err = declare_with(&dialect, "bad", "(fn [^int x] (+ x \"nope\"))")
        .expect_err("type error must fail");
    assert!(!err.message.contains("budget"));
    assert!(budget.peak_bytes() > 0);
    assert_eq!(budget.current_bytes(), 0);
    assert_eq!(budget.total_charged(), budget.total_released());
    assert!(!budget.wrong_thread_seen());
}

#[test]
fn given_spawned_thread_when_declare_with_then_budget_callbacks_run_on_caller_thread() {
    let handle = std::thread::spawn(|| {
        let ok_budget = RecordingBudget::new(1 << 20);
        let ok_dialect = Dialect::new().with_compile_budget(ok_budget.clone());
        declare_with(&ok_dialect, "inc", "(fn ^int [^int x] (+ x 1))")
            .expect("ok declaration on spawned thread");
        assert!(ok_budget.peak_bytes() > 0);
        assert_eq!(ok_budget.current_bytes(), 0);
        assert!(!ok_budget.wrong_thread_seen());

        let tight_budget = RecordingBudget::new(32);
        let tight_dialect = Dialect::new().with_compile_budget(tight_budget.clone());
        let err = declare_with(&tight_dialect, "inc", "(fn ^int [^int x] (+ x 1))")
            .expect_err("tight declaration on spawned thread must be refused");
        assert!(err.message.contains("budget"));
        assert_eq!(tight_budget.current_bytes(), 0);
        assert!(!tight_budget.wrong_thread_seen());
    });
    handle.join().expect("worker thread must not panic");
}

#[test]
fn given_large_let_chain_when_budget_smaller_than_ir_arena_then_refused_and_released() {
    let mut src = String::from("(fn ^int [^int x] (let [");
    for i in 0..400 {
        src.push_str(&format!("v{i} (+ x {i}) "));
    }
    src.push_str("] v399))");

    let probe = RecordingBudget::new(16 << 20);
    let probe_dialect = Dialect::new().with_compile_budget(probe.clone());
    declare_with(&probe_dialect, "chain", &src).expect("probe chain succeeds");
    let full_peak = probe.peak_bytes();
    assert!(full_peak > 4096, "expected >4KiB peak, got {full_peak}");
    assert_eq!(probe.current_bytes(), 0);

    let half = RecordingBudget::new(full_peak / 2);
    let half_dialect = Dialect::new().with_compile_budget(half.clone());
    let err = declare_with(&half_dialect, "chain", &src)
        .expect_err("half-peak budget must refuse large let chain");
    assert!(
        err.message.contains("budget"),
        "expected budget diagnostic, got: {}",
        err.message
    );
    assert_eq!(half.current_bytes(), 0);
    assert_eq!(half.total_charged(), half.total_released());
    assert!(!half.wrong_thread_seen());
}

#[cfg(feature = "modules")]
#[test]
fn given_host_budget_when_declare_module_and_helpers_then_refuses_small_and_releases_all() {
    use crate::{declare_module, declare_with_helpers};

    let src = r#"
        (def helper (fn [x] (+ x 1)))
        (def main (fn ^int [^int n] (helper (helper n))))
    "#;

    let tight = RecordingBudget::new(64);
    let tight_dialect = Dialect::new().with_compile_budget(tight.clone());
    let err = declare_module(&tight_dialect, "m", src)
        .expect_err("module under tiny budget must be refused");
    assert!(
        err.message.contains("budget"),
        "expected budget diagnostic, got: {}",
        err.message
    );
    assert_eq!(tight.current_bytes(), 0);
    assert_eq!(tight.total_charged(), tight.total_released());
    assert!(!tight.wrong_thread_seen());

    let adequate = RecordingBudget::new(1 << 20);
    let adequate_dialect = Dialect::new().with_compile_budget(adequate.clone());
    let m = declare_module(&adequate_dialect, "m", src)
        .expect("module under adequate budget must succeed");
    assert!(m.get("main").is_some());
    assert!(adequate.peak_bytes() > 0);
    assert_eq!(adequate.current_bytes(), 0);
    assert_eq!(adequate.total_charged(), adequate.total_released());
    assert!(!adequate.wrong_thread_seen());

    let helper_tight = RecordingBudget::new(64);
    let helper_dialect = Dialect::new().with_compile_budget(helper_tight.clone());
    let err = declare_with_helpers(
        &helper_dialect,
        "main",
        "(fn ^int [^int x] (h x))",
        [("h", "(fn [x] (+ x 1))")],
    )
    .expect_err("declare_with_helpers under tiny budget must be refused");
    assert!(err.message.contains("budget"));
    assert_eq!(helper_tight.current_bytes(), 0);
    assert_eq!(helper_tight.total_charged(), helper_tight.total_released());
    assert!(!helper_tight.wrong_thread_seen());
}

#[cfg(feature = "include")]
#[test]
fn given_small_budget_when_alias_resolution_runs_then_refused_and_released() {
    let mut defs = String::from("(deftype T0 {:a int :b text})\n");
    for i in 1..=20 {
        defs.push_str(&format!("(deftype T{i} {{:l T{} :r T{}}})\n", i - 1, i - 1));
    }
    let defs_arc = Arc::new(defs);
    let tight = RecordingBudget::new(128);
    let dialect = Dialect::new()
        .with_compile_budget(tight.clone())
        .with_loader(move |_| Ok((*defs_arc).clone()));
    let err = declare_with(&dialect, "f", "(include \"t.klisp\") (fn ^int [^T20 x] 1)")
        .expect_err("alias resolution under tiny budget must be refused");
    assert!(
        err.message.contains("budget"),
        "expected budget diagnostic, got: {}",
        err.message
    );
    assert_eq!(tight.current_bytes(), 0);
    assert_eq!(tight.total_charged(), tight.total_released());
    assert!(!tight.wrong_thread_seen());
}
