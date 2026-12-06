use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use klisp::Dialect;
use klisp_spec::{Outcome, TestOutcome, run_docs};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn fresh_dir(tag: &str) -> PathBuf {
    let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../tmp/docs-tests")
        .join(format!("{tag}-{}-{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn given_markdown_with_deftest_module_and_no_run_klisp_blocks_when_run_docs_then_each_follows_its_rule()
 {
    let dir = fresh_dir("doc-blocks");
    fs::write(
        dir.join("guide.md"),
        r#"# Guide

```rust
fn ignored_rust() { syntax error here }
```

```klisp
(def double (fn [^int x] (* x 2)))
```

```klisp
(deftest adds
  (is (= 3 (+ 1 2))))
```

```klisp
(deftest wrong
  (is (= 4 (+ 1 2))))
```

```klisp no-run
(this is not valid klisp
```

~~~klisp,no-run
(also skipped
~~~

```klisp
(def broken (fn [] (+ 1 "nope")))
```
"#,
    )
    .unwrap();

    let report = run_docs(&Dialect::new().with_standard_prelude(), &dir).unwrap();
    assert_eq!(report.files.len(), 4);

    assert_eq!(report.files[0].outcome, Outcome::Declared);
    assert!(report.files[0].tests.is_empty());

    assert_eq!(report.files[1].outcome, Outcome::Declared);
    assert_eq!(report.files[1].tests.len(), 1);
    assert_eq!(report.files[1].tests[0].name, "adds");
    assert_eq!(report.files[1].tests[0].outcome, TestOutcome::Passed);

    assert_eq!(report.files[2].outcome, Outcome::Declared);
    assert_eq!(report.files[2].tests.len(), 1);
    assert_eq!(report.files[2].tests[0].name, "wrong");
    assert!(matches!(
        report.files[2].tests[0].outcome,
        TestOutcome::Failed(_)
    ));

    assert!(matches!(report.files[3].outcome, Outcome::Refused(_)));
}

#[test]
fn given_a_klisp_doc_block_with_requires_pipe_when_run_docs_then_it_runs_with_pipe_and_skips_without()
 {
    let dir = fresh_dir("doc-pipe");
    fs::write(
        dir.join("pipes.md"),
        r#"# Pipes

```klisp
(requires pipe)
(deftest count-pipe
  (is (= 2 (! (pipe/count (pipe/from_list '(1 2)))))))
```
"#,
    )
    .unwrap();

    let report = run_docs(&Dialect::new().with_standard_prelude(), &dir).unwrap();
    assert_eq!(report.files.len(), 1);
    #[cfg(feature = "pipe")]
    {
        assert_eq!(report.files[0].outcome, Outcome::Declared);
        assert_eq!(report.files[0].tests[0].outcome, TestOutcome::Passed);
    }
    #[cfg(not(feature = "pipe"))]
    {
        assert_eq!(
            report.files[0].outcome,
            Outcome::Skipped("pipe".to_string())
        );
        assert_eq!(report.files[0].tests[0].outcome, TestOutcome::Skipped);
    }
}
