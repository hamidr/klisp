use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::Path;
use std::process::ExitCode;

use klisp::{Dialect, SourceLimits, SyntaxKind, read_confined_file};
use libtest_mimic::{Arguments, Failed, Trial};

use crate::closure::{Closure, call_parts, top_level_forms};
use crate::{find_spec_files, module_name, written};

/// The file in the spec directory that lists the names no spec covers yet.
pub const UNCOVERED_FILE: &str = "uncovered.txt";

const BYTE_ORDER_MARK: char = '\u{feff}';

/// Result of [`coverage`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    /// Every name checked: klisp's builtins and special forms in this build,
    /// and the macros the dialect's preludes define.
    pub names: BTreeSet<String>,
    /// The checked names some spec file, or a fixture it includes, writes.
    pub covered: BTreeSet<String>,
    /// Every way the specs and [`UNCOVERED_FILE`] disagree, in name order
    /// for unlisted names first, then in line order of the file.
    pub gaps: Vec<Gap>,
}

/// One way the specs and [`UNCOVERED_FILE`] disagree.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Gap {
    /// No spec file writes the name, and the file does not list it.
    #[non_exhaustive]
    Uncovered {
        /// The name.
        name: String,
    },
    /// The file lists the name without a reason.
    #[non_exhaustive]
    NoReason {
        /// The name.
        name: String,
        /// The line of the entry.
        line: usize,
    },
    /// The file lists a name some spec file writes, so the entry is stale.
    #[non_exhaustive]
    Covered {
        /// The name.
        name: String,
        /// The line of the entry.
        line: usize,
    },
    /// The file lists a name that is no builtin, special form or prelude
    /// macro of this build, so the entry is stale.
    #[non_exhaustive]
    Unknown {
        /// The name.
        name: String,
        /// The line of the entry.
        line: usize,
    },
    /// The file lists the name a second time.
    #[non_exhaustive]
    Duplicate {
        /// The name.
        name: String,
        /// The line of the repeated entry.
        line: usize,
    },
}

impl fmt::Display for Gap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Gap::Uncovered { name } => write!(
                f,
                "`{name}`: no spec writes it; add a spec or list it in {UNCOVERED_FILE} with a reason"
            ),
            Gap::NoReason { name, line } => {
                write!(
                    f,
                    "{UNCOVERED_FILE}:{line}: `{name}` is listed without a reason"
                )
            }
            Gap::Covered { name, line } => write!(
                f,
                "{UNCOVERED_FILE}:{line}: `{name}` is listed but a spec writes it; remove the entry"
            ),
            Gap::Unknown { name, line } => write!(
                f,
                "{UNCOVERED_FILE}:{line}: `{name}` is listed but is no builtin, special form or prelude macro of this build; remove the entry"
            ),
            Gap::Duplicate { name, line } => {
                write!(f, "{UNCOVERED_FILE}:{line}: `{name}` is listed twice")
            }
        }
    }
}

/// Checks that the specs under `dir` write every builtin and special form of
/// this klisp build ([`klisp::builtin_names`], [`klisp::special_forms`]) and
/// every macro `dialect`'s preludes define with `defsyntax`, unless
/// [`UNCOVERED_FILE`] in `dir` lists the name with a reason.
///
/// A name is covered when it is written as a symbol in an evaluated position
/// of a spec file (`**/*.spec.klisp`) or of a fixture that file includes: as
/// a call head, as a value such as `+` in `(fold + 0 xs)`, or as a special
/// form, and no local binding or module definition of that name is in scope
/// there. When unsure, it does not count, which forces a listing. Quoted list
/// elements (such as `(+ 1 2)` inside `'((+ 1 2))`) are evaluated by klisp and
/// do count. Not counted are comments, text literals (the sources given to
/// `refused?` included), keywords, parameters of
/// `fn`, `defn`, `defn-`, `pred` and `action` (destructuring and `:keys`
/// included); binding names of `let`, `loop`, `if-let`, `when-let`, `as->`
/// and `when-let` (the values bound still count); `match` patterns; the names
/// `def`, `defn`, `defn-`, `defsyntax` and `deftest` define, anywhere in the
/// module; the bodies of `deftype` and `defdata`; type hints; and what the
/// spec prelude reads as text instead of running it: the `=` and expected
/// side of `(is (= expected actual))`, the arguments of `signature?` and
/// `refused?`, the expected side of `runtime-error?` and `fails?`, a
/// `with-commands` script, the keys of a `with-stubs` map, and the forms of
/// `syntax/text` and `syntax/line`. A fixture no spec file includes does not
/// count. Names are read from the source, never run, so a `(requires pipe)`
/// file counts on every build. A name with one trivial spec counts as
/// covered.
///
/// [`UNCOVERED_FILE`] holds one entry per line: the name, then whitespace,
/// then the reason it has no spec yet. Blank lines, lines starting with `#`
/// and a leading UTF-8 byte order mark are skipped, and a missing file lists
/// nothing. Each disagreement is a
/// [`Gap`]: a name neither covered nor listed, an entry without a reason, a
/// repeated entry, and a stale entry, one naming a covered name or a name
/// this build does not have, so the file cannot rot. The names are this
/// build's: feature-gated builtins such as `pipe/map` exist only with their
/// feature, so run the check on the build with every feature the specs use,
/// or an entry for such a name is reported as [`Gap::Unknown`].
///
/// # Errors
///
/// Returns an IO error when `dir`, a spec file under it or [`UNCOVERED_FILE`]
/// cannot be read.
pub fn coverage(dialect: &Dialect, dir: impl AsRef<Path>) -> io::Result<Coverage> {
    let dir = dir.as_ref();
    let names = language_names(dialect);
    let written = written_names(dir, dialect.source_limits())?;
    let covered: BTreeSet<String> = names.intersection(&written).cloned().collect();
    let uncovered = match std::fs::read_to_string(dir.join(UNCOVERED_FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    let gaps = gaps(&names, &covered, &uncovered);
    Ok(Coverage {
        names,
        covered,
        gaps,
    })
}

/// Entry point for a `harness = false` test target: runs [`coverage`] on
/// `dir` as one `cargo test` entry named `coverage`, which fails listing
/// every [`Gap`], one per line, and honors the libtest command line.
///
/// ```no_run
/// fn main() -> std::process::ExitCode {
///     let dialect = klisp::Dialect::new().with_standard_prelude();
///     klisp_spec::coverage_harness(&dialect, concat!(env!("CARGO_MANIFEST_DIR"), "/specs"))
/// }
/// ```
pub fn coverage_harness(dialect: &Dialect, dir: impl AsRef<Path>) -> ExitCode {
    let dir = dir.as_ref();
    let args = Arguments::from_args();
    match coverage(dialect, dir) {
        Ok(report) => libtest_mimic::run(&args, vec![coverage_trial(report)]).exit_code(),
        Err(error) => {
            eprintln!("cannot check coverage of `{}`: {error}", dir.display());
            ExitCode::FAILURE
        }
    }
}

fn coverage_trial(report: Coverage) -> Trial {
    Trial::test("coverage", move || {
        if report.gaps.is_empty() {
            return Ok(());
        }
        let lines: Vec<String> = report.gaps.iter().map(ToString::to_string).collect();
        Err(Failed::from(format!(
            "{} coverage gap(s):\n{}",
            lines.len(),
            lines.join("\n")
        )))
    })
}

fn language_names(dialect: &Dialect) -> BTreeSet<String> {
    let mut names: BTreeSet<String> = klisp::builtin_names()
        .chain(klisp::special_forms())
        .map(str::to_string)
        .collect();
    for prelude in dialect.preludes() {
        for (form, _) in top_level_forms(prelude, SourceLimits::default()) {
            if let Some(("defsyntax", [name, ..])) = call_parts(&form)
                && let SyntaxKind::Symbol(name) = &name.kind
            {
                names.insert(name.to_string());
            }
        }
    }
    names
}

fn written_names(dir: &Path, limits: SourceLimits) -> io::Result<BTreeSet<String>> {
    let mut paths = Vec::new();
    find_spec_files(dir, &mut paths)?;
    let fixture = |name: &str| read_confined_file(dir, name, limits.max_bytes);
    let mut written = BTreeSet::new();
    for path in paths {
        let source = std::fs::read_to_string(&path)?;
        let name = module_name(path.strip_prefix(dir).unwrap_or(&path));
        let closure = Closure::load(&name, &source, limits, &fixture);
        written.extend(written::written_names(&closure));
    }
    Ok(written)
}

fn gaps(names: &BTreeSet<String>, covered: &BTreeSet<String>, uncovered: &str) -> Vec<Gap> {
    let uncovered = uncovered.strip_prefix(BYTE_ORDER_MARK).unwrap_or(uncovered);
    let mut listed = BTreeSet::new();
    let mut entry_gaps = Vec::new();
    for (index, text) in uncovered.lines().enumerate() {
        let entry = text.trim();
        if entry.is_empty() || entry.starts_with('#') {
            continue;
        }
        let (name, reason) = entry
            .split_once(char::is_whitespace)
            .map_or((entry, ""), |(name, reason)| (name, reason.trim()));
        if let Some(gap) = entry_gap(names, covered, &listed, name, reason, index + 1) {
            entry_gaps.push(gap);
        }
        listed.insert(name.to_string());
    }
    names
        .iter()
        .filter(|name| !covered.contains(*name) && !listed.contains(*name))
        .map(|name| Gap::Uncovered { name: name.clone() })
        .chain(entry_gaps)
        .collect()
}

fn entry_gap(
    names: &BTreeSet<String>,
    covered: &BTreeSet<String>,
    listed: &BTreeSet<String>,
    name: &str,
    reason: &str,
    line: usize,
) -> Option<Gap> {
    let name = name.to_string();
    if listed.contains(&name) {
        Some(Gap::Duplicate { name, line })
    } else if !names.contains(&name) {
        Some(Gap::Unknown { name, line })
    } else if covered.contains(&name) {
        Some(Gap::Covered { name, line })
    } else if reason.is_empty() {
        Some(Gap::NoReason { name, line })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{Gap, gaps};

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn given_every_name_covered_when_checked_with_an_empty_file_then_there_is_no_gap() {
        assert_eq!(gaps(&set(&["car", "if"]), &set(&["car", "if"]), ""), vec![]);
    }

    #[test]
    fn given_an_uncovered_unlisted_name_when_checked_then_the_gap_names_it() {
        assert_eq!(
            gaps(&set(&["car", "cdr"]), &set(&["car"]), ""),
            vec![Gap::Uncovered {
                name: "cdr".to_string()
            }]
        );
    }

    #[test]
    fn given_an_uncovered_name_listed_with_a_reason_when_checked_then_there_is_no_gap() {
        assert_eq!(
            gaps(
                &set(&["car", "cdr"]),
                &set(&["car"]),
                "cdr  not yet migrated (T14)\n"
            ),
            vec![]
        );
    }

    #[test]
    fn given_comments_and_blank_lines_when_checked_then_they_are_not_entries() {
        assert_eq!(
            gaps(
                &set(&["cdr"]),
                &set(&[]),
                "# name reason\n\n   \ncdr not yet migrated\n"
            ),
            vec![]
        );
    }

    #[test]
    fn given_a_file_starting_with_a_utf8_bom_when_checked_then_the_first_entry_still_parses() {
        assert_eq!(
            gaps(
                &set(&["cdr", "car"]),
                &set(&[]),
                "\u{feff}cdr not yet migrated\ncar not yet migrated\n"
            ),
            vec![]
        );
    }

    #[test]
    fn given_a_listed_name_without_a_reason_when_checked_then_the_gap_names_it_and_its_line() {
        assert_eq!(
            gaps(&set(&["cdr"]), &set(&[]), "# header\ncdr   \n"),
            vec![Gap::NoReason {
                name: "cdr".to_string(),
                line: 2
            }]
        );
    }

    #[test]
    fn given_a_listed_name_a_spec_now_writes_when_checked_then_the_entry_is_stale() {
        assert_eq!(
            gaps(&set(&["car"]), &set(&["car"]), "car not yet migrated\n"),
            vec![Gap::Covered {
                name: "car".to_string(),
                line: 1
            }]
        );
    }

    #[test]
    fn given_a_listed_name_this_build_does_not_have_when_checked_then_the_entry_is_stale() {
        assert_eq!(
            gaps(&set(&["car"]), &set(&["car"]), "frob removed long ago\n"),
            vec![Gap::Unknown {
                name: "frob".to_string(),
                line: 1
            }]
        );
    }

    #[test]
    fn given_a_name_listed_twice_when_checked_then_the_second_entry_is_a_gap() {
        assert_eq!(
            gaps(&set(&["cdr"]), &set(&[]), "cdr one reason\ncdr another\n"),
            vec![Gap::Duplicate {
                name: "cdr".to_string(),
                line: 2
            }]
        );
    }

    #[test]
    fn given_each_gap_when_displayed_then_it_names_the_name() {
        let shown = [
            Gap::Uncovered {
                name: "cdr".to_string(),
            },
            Gap::NoReason {
                name: "cdr".to_string(),
                line: 3,
            },
            Gap::Covered {
                name: "cdr".to_string(),
                line: 3,
            },
            Gap::Unknown {
                name: "cdr".to_string(),
                line: 3,
            },
            Gap::Duplicate {
                name: "cdr".to_string(),
                line: 3,
            },
        ]
        .map(|gap| gap.to_string());
        assert_eq!(
            shown,
            [
                "`cdr`: no spec writes it; add a spec or list it in uncovered.txt with a reason",
                "uncovered.txt:3: `cdr` is listed without a reason",
                "uncovered.txt:3: `cdr` is listed but a spec writes it; remove the entry",
                "uncovered.txt:3: `cdr` is listed but is no builtin, special form or prelude macro of this build; remove the entry",
                "uncovered.txt:3: `cdr` is listed twice",
            ]
        );
    }
}
