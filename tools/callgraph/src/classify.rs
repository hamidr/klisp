//! Cycle classification baseline parsing, checking, and updating (ADR-032 Decision 6).
//!
//! Baseline format (`scripts/callgraph-baseline.txt`):
//! - `# class <name>: <deep-test-or-note>` declares each class's deep test.
//!   `drop-glue` and `std-log` require a non-empty deep test name when used.
//! - `<class>\t<key>\t<member>` assigns every member of a cycle to one of
//!   `drop-glue`, `std-log`, or `to-remove`.

use std::collections::{BTreeMap, BTreeSet};

/// Allowed cycle classes (ADR-032 Decision 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CycleClass {
    /// Generated drop glue of a public tree draining children onto the engine.
    DropGlue,
    /// Logarithmic-depth recursion in std sort, `BTreeMap`, or `imbl` B-trees.
    StdLog,
    /// Temporary ratchet class for remaining recursion; emptied in ADR-032 T22.
    ToRemove,
}

impl CycleClass {
    pub const ALL: [CycleClass; 3] = [
        CycleClass::DropGlue,
        CycleClass::StdLog,
        CycleClass::ToRemove,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            CycleClass::DropGlue => "drop-glue",
            CycleClass::StdLog => "std-log",
            CycleClass::ToRemove => "to-remove",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "drop-glue" => Some(CycleClass::DropGlue),
            "std-log" => Some(CycleClass::StdLog),
            "to-remove" => Some(CycleClass::ToRemove),
            _ => None,
        }
    }

    pub fn requires_deep_test(self) -> bool {
        matches!(self, CycleClass::DropGlue | CycleClass::StdLog)
    }
}

/// Parsed classified cycle baseline.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ClassifiedBaseline {
    pub headers: BTreeMap<CycleClass, String>,
    pub cycles: BTreeMap<String, (CycleClass, BTreeSet<String>)>,
}

/// Result of comparing current IR cycles against a classified baseline.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    pub counts: BTreeMap<CycleClass, usize>,
    pub total_cycles: usize,
    pub total_members: usize,
    pub unclassified: Vec<(String, Vec<String>)>,
    pub to_remove_cycles: Vec<(String, usize)>,
    pub new_members: Vec<(CycleClass, String, String)>,
    pub stale_members: Vec<(CycleClass, String, String)>,
    pub stale_cycles: Vec<(CycleClass, String, usize)>,
}

impl CheckReport {
    pub fn is_ok(&self) -> bool {
        self.unclassified.is_empty()
            && self.to_remove_cycles.is_empty()
            && self.new_members.is_empty()
            && self.stale_members.is_empty()
            && self.stale_cycles.is_empty()
    }
}

/// Parses raw `<key>\t<member>` cycle lines produced by the analyzer.
pub fn parse_current_cycles(text: &str) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let mut cycles: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let Some((key, member)) = line.split_once('\t') else {
            return Err(format!(
                "line {}: expected '<key>\\t<member>', got: {line}",
                index + 1
            ));
        };
        if member.contains('\t') {
            return Err(format!(
                "line {}: unexpected extra tab in current cycles: {line}",
                index + 1
            ));
        }
        cycles
            .entry(key.to_string())
            .or_default()
            .insert(member.to_string());
    }
    Ok(cycles)
}

/// Parses a classified baseline file strictly (rejects `UNCLASSIFIED` and
/// missing deep-test headers for proven classes).
pub fn parse_baseline(text: &str) -> Result<ClassifiedBaseline, Vec<String>> {
    parse_baseline_inner(text, false)
}

/// Parses an existing baseline file for `--update`: preserves all valid
/// `# class` headers and valid `drop-glue`/`std-log`/`to-remove` cycle entries,
/// ignores `UNCLASSIFIED` rows, and rejects malformed lines, unknown classes, or
/// inconsistent classes so corrupt files fail instead of wiping classifications.
pub fn parse_existing_for_update(text: &str) -> Result<ClassifiedBaseline, Vec<String>> {
    parse_baseline_inner(text, true)
}

fn parse_baseline_inner(
    text: &str,
    allow_unclassified: bool,
) -> Result<ClassifiedBaseline, Vec<String>> {
    let mut baseline = ClassifiedBaseline::default();
    let mut errors = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line_no = index + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("# class ") {
            let Some((name, detail)) = rest.split_once(':') else {
                errors.push(format!(
                    "line {line_no}: expected '# class <name>: <deep-test>', got: {line}"
                ));
                continue;
            };
            let Some(class) = CycleClass::parse(name.trim()) else {
                errors.push(format!(
                    "line {line_no}: unknown cycle class '{}' in header",
                    name.trim()
                ));
                continue;
            };
            baseline.headers.insert(class, detail.trim().to_string());
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != 3 {
            errors.push(format!(
                "line {line_no}: expected '<class>\\t<key>\\t<member>', got: {line}"
            ));
            continue;
        }
        let (class_str, key, member) = (parts[0], parts[1], parts[2]);
        if allow_unclassified && class_str == "UNCLASSIFIED" {
            continue;
        }
        let Some(class) = CycleClass::parse(class_str) else {
            errors.push(format!(
                "line {line_no}: unknown or unclassified cycle class '{class_str}' for {key}"
            ));
            continue;
        };
        match baseline.cycles.get_mut(key) {
            Some((existing_class, members)) => {
                if *existing_class != class {
                    errors.push(format!(
                        "line {line_no}: inconsistent class '{class_str}' for {key} (already '{}')",
                        existing_class.as_str()
                    ));
                } else {
                    members.insert(member.to_string());
                }
            }
            None => {
                baseline.cycles.insert(
                    key.to_string(),
                    (class, BTreeSet::from([member.to_string()])),
                );
            }
        }
    }
    if !allow_unclassified {
        let used_classes: BTreeSet<CycleClass> =
            baseline.cycles.values().map(|(class, _)| *class).collect();
        for class in used_classes {
            if class.requires_deep_test()
                && baseline
                    .headers
                    .get(&class)
                    .is_none_or(|detail| detail.is_empty())
            {
                errors.push(format!(
                    "missing '# class {}: <deep-test>' header naming the deep test for {}",
                    class.as_str(),
                    class.as_str()
                ));
            }
        }
    }
    if errors.is_empty() {
        Ok(baseline)
    } else {
        Err(errors)
    }
}

/// Checks current IR cycles against a parsed classified baseline.
pub fn check_cycles(
    baseline: &ClassifiedBaseline,
    current: &BTreeMap<String, BTreeSet<String>>,
) -> CheckReport {
    let mut report = CheckReport {
        total_cycles: current.len(),
        total_members: current.values().map(BTreeSet::len).sum(),
        ..CheckReport::default()
    };
    for class in CycleClass::ALL {
        report.counts.insert(class, 0);
    }
    for (key, current_members) in current {
        match baseline.cycles.get(key) {
            None => {
                report
                    .unclassified
                    .push((key.clone(), current_members.iter().cloned().collect()));
            }
            Some((class, baseline_members)) => {
                *report.counts.entry(*class).or_insert(0) += 1;
                if *class == CycleClass::ToRemove {
                    report
                        .to_remove_cycles
                        .push((key.clone(), current_members.len()));
                }
                for member in current_members.difference(baseline_members) {
                    report
                        .new_members
                        .push((*class, key.clone(), member.clone()));
                }
                for member in baseline_members.difference(current_members) {
                    report
                        .stale_members
                        .push((*class, key.clone(), member.clone()));
                }
            }
        }
    }
    for (key, (class, baseline_members)) in &baseline.cycles {
        if !current.contains_key(key) {
            report
                .stale_cycles
                .push((*class, key.clone(), baseline_members.len()));
        }
    }
    report
}

/// Builds an updated baseline text preserving existing classes and headers.
/// New cycles not present in `existing` are emitted as `UNCLASSIFIED` so the
/// gate fails until they are explicitly classified.
pub fn update_baseline(
    existing: Option<&ClassifiedBaseline>,
    current: &BTreeMap<String, BTreeSet<String>>,
) -> (String, usize) {
    let mut out = String::new();
    for class in CycleClass::ALL {
        let detail = existing
            .and_then(|base| base.headers.get(&class))
            .map(String::as_str)
            .unwrap_or(match class {
                CycleClass::DropGlue => "",
                CycleClass::StdLog => "",
                CycleClass::ToRemove => {
                    "(emptied in ADR-032 T22; any to-remove cycle fails the gate)"
                }
            });
        out.push_str(&format!("# class {}: {detail}\n", class.as_str()));
    }
    let mut rows: Vec<(u8, &str, &str, &str)> = Vec::new();
    let mut unclassified_cycles = 0usize;
    for (key, members) in current {
        let (order, class_label) = match existing.and_then(|base| base.cycles.get(key)) {
            Some((CycleClass::DropGlue, _)) => (0, "drop-glue"),
            Some((CycleClass::StdLog, _)) => (1, "std-log"),
            Some((CycleClass::ToRemove, _)) => (2, "to-remove"),
            None => {
                unclassified_cycles += 1;
                (3, "UNCLASSIFIED")
            }
        };
        for member in members {
            rows.push((order, class_label, key.as_str(), member.as_str()));
        }
    }
    rows.sort_unstable();
    for (_, class_label, key, member) in rows {
        out.push_str(&format!("{class_label}\t{key}\t{member}\n"));
    }
    (out, unclassified_cycles)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn current(entries: &[(&str, &[&str])]) -> BTreeMap<String, BTreeSet<String>> {
        entries
            .iter()
            .map(|(k, ms)| (k.to_string(), ms.iter().map(|m| m.to_string()).collect()))
            .collect()
    }

    const SAMPLE_BASELINE: &str = "\
# class drop-glue: value_drop_tests::deep_drop
# class std-log: value_drop_tests::large_btree
# class to-remove: (temporary ratchet list; emptied in ADR-032 T22)
drop-glue\tdrop_a\tdrop_a
drop-glue\tdrop_a\tdrop_b
std-log\tsort_a\tsort_a
to-remove\told_rec\told_rec
";

    const CLEAN_BASELINE: &str = "\
# class drop-glue: value_drop_tests::deep_drop
# class std-log: value_drop_tests::large_btree
# class to-remove: (emptied in ADR-032 T22; any to-remove cycle fails the gate)
drop-glue\tdrop_a\tdrop_a
drop-glue\tdrop_a\tdrop_b
std-log\tsort_a\tsort_a
";

    #[test]
    fn given_matching_classified_cycles_when_checked_then_report_is_ok_with_class_counts() {
        let base = parse_baseline(CLEAN_BASELINE).expect("valid baseline");
        let cur = current(&[("drop_a", &["drop_a", "drop_b"]), ("sort_a", &["sort_a"])]);
        let report = check_cycles(&base, &cur);
        assert!(report.is_ok(), "{report:?}");
        assert_eq!(report.counts[&CycleClass::DropGlue], 1);
        assert_eq!(report.counts[&CycleClass::StdLog], 1);
        assert_eq!(report.counts[&CycleClass::ToRemove], 0);
        assert_eq!(report.total_cycles, 2);
        assert_eq!(report.total_members, 3);
    }

    #[test]
    fn given_a_to_remove_cycle_when_checked_then_report_is_not_ok() {
        let base = parse_baseline(SAMPLE_BASELINE).expect("valid baseline");
        let cur = current(&[
            ("drop_a", &["drop_a", "drop_b"]),
            ("sort_a", &["sort_a"]),
            ("old_rec", &["old_rec"]),
        ]);
        let report = check_cycles(&base, &cur);
        assert!(!report.is_ok(), "to-remove cycles must fail the gate");
        assert_eq!(report.counts[&CycleClass::ToRemove], 1);
        assert_eq!(report.to_remove_cycles, vec![("old_rec".to_string(), 1)]);
    }

    #[test]
    fn given_an_unclassified_cycle_when_checked_then_it_is_reported() {
        let base = parse_baseline(SAMPLE_BASELINE).expect("valid baseline");
        let cur = current(&[
            ("drop_a", &["drop_a", "drop_b"]),
            ("sort_a", &["sort_a"]),
            ("old_rec", &["old_rec"]),
            ("new_rec", &["new_rec"]),
        ]);
        let report = check_cycles(&base, &cur);
        assert!(!report.is_ok());
        assert_eq!(
            report.unclassified,
            vec![("new_rec".to_string(), vec!["new_rec".to_string()])]
        );
    }

    #[test]
    fn given_a_new_member_in_a_classified_cycle_when_checked_then_it_is_reported() {
        let base = parse_baseline(SAMPLE_BASELINE).expect("valid baseline");
        let cur = current(&[
            ("drop_a", &["drop_a", "drop_b", "drop_c"]),
            ("sort_a", &["sort_a"]),
            ("old_rec", &["old_rec"]),
        ]);
        let report = check_cycles(&base, &cur);
        assert!(!report.is_ok());
        assert_eq!(
            report.new_members,
            vec![(
                CycleClass::DropGlue,
                "drop_a".to_string(),
                "drop_c".to_string()
            )]
        );
    }

    #[test]
    fn given_a_stale_cycle_and_stale_member_when_checked_then_both_are_reported() {
        let base = parse_baseline(SAMPLE_BASELINE).expect("valid baseline");
        let cur = current(&[("drop_a", &["drop_a"]), ("sort_a", &["sort_a"])]);
        let report = check_cycles(&base, &cur);
        assert!(!report.is_ok());
        assert_eq!(
            report.stale_members,
            vec![(
                CycleClass::DropGlue,
                "drop_a".to_string(),
                "drop_b".to_string()
            )]
        );
        assert_eq!(
            report.stale_cycles,
            vec![(CycleClass::ToRemove, "old_rec".to_string(), 1)]
        );
    }

    #[test]
    fn given_unknown_class_or_missing_deep_test_when_parsed_then_errors_are_returned() {
        let bad_class = "# class drop-glue: test_a\nbogus\tk\tm\n";
        let errs = parse_baseline(bad_class).unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("unknown or unclassified")),
            "{errs:?}"
        );

        let missing_header = "drop-glue\tk\tm\n";
        let errs = parse_baseline(missing_header).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.contains("missing '# class drop-glue:")),
            "{errs:?}"
        );

        let mixed = "# class drop-glue: t\n# class std-log: t2\ndrop-glue\tk\tm1\nstd-log\tk\tm2\n";
        let errs = parse_baseline(mixed).unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("inconsistent class")),
            "{errs:?}"
        );
    }

    #[test]
    fn given_existing_baseline_when_updated_then_known_classes_stay_and_new_cycles_are_unclassified(
    ) {
        let base = parse_baseline(SAMPLE_BASELINE).expect("valid baseline");
        let cur = current(&[
            ("drop_a", &["drop_a", "drop_b"]),
            ("brand_new", &["brand_new"]),
        ]);
        let (updated, unclassified) = update_baseline(Some(&base), &cur);
        assert_eq!(unclassified, 1);
        assert!(updated.contains("# class drop-glue: value_drop_tests::deep_drop\n"));
        assert!(updated.contains("drop-glue\tdrop_a\tdrop_a\n"));
        assert!(updated.contains("UNCLASSIFIED\tbrand_new\tbrand_new\n"));
        assert!(!updated.contains("old_rec"));
        assert!(parse_baseline(&updated).is_err());
    }

    #[test]
    fn given_baseline_with_unclassified_rows_when_updated_again_then_headers_and_existing_classes_are_preserved(
    ) {
        let base = parse_baseline(SAMPLE_BASELINE).expect("valid baseline");
        let cur = current(&[
            ("drop_a", &["drop_a", "drop_b"]),
            ("sort_a", &["sort_a"]),
            ("brand_new", &["brand_new"]),
        ]);
        let (first_update, first_unclassified) = update_baseline(Some(&base), &cur);
        assert_eq!(first_unclassified, 1);

        let reloaded =
            parse_existing_for_update(&first_update).expect("lenient parse accepts UNCLASSIFIED");
        let (second_update, second_unclassified) = update_baseline(Some(&reloaded), &cur);
        assert_eq!(second_unclassified, 1);
        assert_eq!(second_update, first_update);
        assert!(second_update.contains("# class drop-glue: value_drop_tests::deep_drop\n"));
        assert!(second_update.contains("# class std-log: value_drop_tests::large_btree\n"));
        assert!(second_update.contains("drop-glue\tdrop_a\tdrop_a\n"));
        assert!(second_update.contains("std-log\tsort_a\tsort_a\n"));
        assert!(second_update.contains("UNCLASSIFIED\tbrand_new\tbrand_new\n"));
    }

    #[test]
    fn given_corrupt_baseline_when_parsed_for_update_then_it_returns_errors() {
        let corrupt = "# class drop-glue: t\nbad_line_without_tabs\n";
        let errs = parse_existing_for_update(corrupt).unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("expected '<class>")),
            "{errs:?}"
        );

        let bogus_class = "# class drop-glue: t\nbogus\tk\tm\n";
        let errs = parse_existing_for_update(bogus_class).unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("unknown or unclassified")),
            "{errs:?}"
        );
    }
}
