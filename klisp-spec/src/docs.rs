use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use klisp::{Dialect, read_confined_file};
use libtest_mimic::{Arguments, Completion, Failed, Trial};

use crate::closure::Closure;
use crate::placement::deftest_parts;
use crate::requires::{Requirement, requirement};
use crate::{Entry, FileReport, Outcome, Report, declare_and_run, deftest, module_name};

struct DocBlock {
    start_line: usize,
    source: String,
}

/// Scans `path` (a single `.md` file or a directory walked recursively for
/// `**/*.md`) and checks every `klisp` fenced code block not marked `no-run`.
///
/// A block containing a top-level `deftest` runs through the spec runner; any
/// other `klisp` block must declare as a klisp module under `dialect`.
/// `(requires pipe)` at the top of a block skips it on builds without `pipe`.
///
/// # Errors
///
/// Returns an IO error when `path` or a Markdown file under it cannot be read.
pub fn run_docs(dialect: &Dialect, path: impl AsRef<Path>) -> io::Result<Report> {
    let root = path.as_ref();
    let mut md_files = Vec::new();
    collect_markdown_files(root, &mut md_files)?;
    md_files.sort();
    let base = if root.is_file() {
        root.parent().unwrap_or(Path::new("."))
    } else {
        root
    };
    let max_bytes = dialect.source_limits().max_bytes;
    let base_owned = base.to_path_buf();
    let host_dialect = dialect
        .clone()
        .with_loader(move |name| read_confined_file(&base_owned, name, max_bytes));
    let spec_base = base.to_path_buf();
    let spec_dialect = deftest::spec_dialect(dialect)
        .with_loader(move |name| read_confined_file(&spec_base, name, max_bytes));
    let fixture = |name: &str| read_confined_file(base, name, max_bytes);

    let mut files = Vec::new();
    for md_path in md_files {
        let text = std::fs::read_to_string(&md_path)?;
        let relative = md_path.strip_prefix(base).unwrap_or(&md_path);
        let rel_name = module_name(relative);
        for block in extract_klisp_blocks(&text) {
            files.push(run_doc_block(
                &host_dialect,
                &spec_dialect,
                &rel_name,
                block,
                &fixture,
            ));
        }
    }
    Ok(Report { files })
}

/// Runs [`run_docs`] over `path` and wraps every checked block or `deftest` as
/// a libtest-mimic [`Trial`].
///
/// # Errors
///
/// Returns an IO error when `path` or a Markdown file under it cannot be read.
pub fn docs_trials(dialect: &Dialect, path: impl AsRef<Path>) -> io::Result<Vec<Trial>> {
    let report = run_docs(dialect, path)?;
    let mut trials = Vec::new();
    for file in &report.files {
        let entries = doc_file_entries(file);
        for Entry {
            name,
            failure,
            skipped,
        } in entries
        {
            let trial = match skipped {
                Some(reason) => {
                    Trial::ignorable_test(name, move || Ok(Completion::ignored_with(reason)))
                        .with_ignored_flag(true)
                }
                None => Trial::test(name, move || {
                    failure.map_or(Ok(()), |text| Err(Failed::from(text)))
                }),
            };
            trials.push(trial);
        }
    }
    Ok(trials)
}

/// Entry point for a `harness = false` test target that checks every `klisp`
/// fenced block under `path` (a directory of `.md` files or a single `.md`
/// file).
pub fn docs_harness(dialect: &Dialect, path: impl AsRef<Path>) -> ExitCode {
    let path = path.as_ref();
    let args = Arguments::from_args();
    match docs_trials(dialect, path) {
        Ok(trials) => libtest_mimic::run(&args, trials).exit_code(),
        Err(error) => {
            eprintln!("cannot read docs path `{}`: {error}", path.display());
            ExitCode::FAILURE
        }
    }
}

fn doc_file_entries(file: &FileReport) -> Vec<Entry> {
    let single = Report {
        files: vec![file.clone()],
    };
    let entries = single.entries();
    if entries.is_empty() && matches!(file.outcome, Outcome::Declared) {
        vec![Entry {
            name: module_name(&file.path),
            failure: None,
            skipped: None,
        }]
    } else {
        entries
    }
}

fn run_doc_block(
    host_dialect: &Dialect,
    spec_dialect: &Dialect,
    rel_name: &str,
    block: DocBlock,
    fixture: &dyn Fn(&str) -> Result<String, String>,
) -> FileReport {
    let label = format!("{rel_name}:L{}", block.start_line);
    let limits = spec_dialect.source_limits();
    let closure = Closure::load(&label, &block.source, limits, fixture);
    let has_deftest = closure
        .spec
        .forms
        .iter()
        .any(|(form, _)| deftest_parts(form).is_some());

    let (outcome, tests, failures) = match requirement(&closure, &block.source, limits) {
        Err(refusal) => (Outcome::Refused(refusal), Vec::new(), Vec::new()),
        Ok(Requirement {
            missing: Some(feature),
            ..
        }) => (
            Outcome::Skipped(feature),
            if has_deftest {
                deftest::skipped(&closure)
            } else {
                Vec::new()
            },
            Vec::new(),
        ),
        Ok(Requirement { source: body, .. }) if has_deftest => {
            declare_and_run(spec_dialect, &label, &body, &closure)
        }
        Ok(Requirement { source: body, .. }) => {
            match klisp::declare_module(host_dialect, &label, &body) {
                Ok(_) => (Outcome::Declared, Vec::new(), Vec::new()),
                Err(diagnostic) => (
                    Outcome::Refused(diagnostic.render(&label, &body)),
                    Vec::new(),
                    Vec::new(),
                ),
            }
        }
    };
    FileReport {
        path: PathBuf::from(label),
        outcome,
        tests,
        failures,
    }
}

fn collect_markdown_files(path: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    if path.is_file() {
        if is_markdown(path) {
            found.push(path.to_path_buf());
        }
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let child = entry.path();
        if entry.file_type()?.is_dir() {
            collect_markdown_files(&child, found)?;
        } else if is_markdown(&child) {
            found.push(child);
        }
    }
    Ok(())
}

fn is_markdown(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

fn extract_klisp_blocks(markdown: &str) -> Vec<DocBlock> {
    let mut blocks = Vec::new();
    let mut active: Option<(char, usize, bool, usize, String)> = None;
    for (idx, raw_line) in markdown.lines().enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let line_no = idx + 1;
        if let Some((fence_ch, fence_len, capture, start_line, mut body)) = active.take() {
            if is_closing_fence(line, fence_ch, fence_len) {
                if capture {
                    blocks.push(DocBlock {
                        start_line,
                        source: body,
                    });
                }
            } else {
                if capture {
                    body.push_str(line);
                    body.push('\n');
                }
                active = Some((fence_ch, fence_len, capture, start_line, body));
            }
        } else if let Some((fence_ch, fence_len, info)) = opening_fence(line) {
            let capture = is_runnable_klisp_info(info);
            active = Some((fence_ch, fence_len, capture, line_no + 1, String::new()));
        }
    }
    blocks
}

fn opening_fence(line: &str) -> Option<(char, usize, &str)> {
    let trimmed = strip_up_to_three_spaces(line);
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    if count < 3 {
        return None;
    }
    let info = trimmed[count..].trim();
    if ch == '`' && info.contains('`') {
        return None;
    }
    Some((ch, count, info))
}

fn is_closing_fence(line: &str, ch: char, min_len: usize) -> bool {
    let trimmed = strip_up_to_three_spaces(line);
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn strip_up_to_three_spaces(line: &str) -> &str {
    let spaces = line.bytes().take(3).take_while(|&b| b == b' ').count();
    &line[spaces..]
}

fn is_runnable_klisp_info(info: &str) -> bool {
    let mut tokens = info
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|tok| !tok.is_empty());
    let Some(lang) = tokens.next() else {
        return false;
    };
    lang == "klisp" && !tokens.any(|tok| tok == "no-run")
}
