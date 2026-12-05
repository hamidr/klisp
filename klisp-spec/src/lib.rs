//! `klisp-spec` runs klisp spec files (`**/*.spec.klisp`) against a host [`Dialect`].

use std::io;
use std::path::{Path, PathBuf};

use klisp::Dialect;

/// Outcome of declaring one spec file as a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The file declared as a module.
    Declared,
    /// The file was refused; holds the rendered diagnostic.
    Refused(String),
}

/// One spec file found by [`run`] and its outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileReport {
    /// Path of the spec file relative to the directory given to [`run`].
    pub path: PathBuf,
    /// Whether the file declared, or the diagnostic it was refused with.
    pub outcome: Outcome,
}

/// Result of [`run`]: every spec file found, sorted by path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Per-file outcomes in sorted path order.
    pub files: Vec<FileReport>,
}

/// Finds every `*.spec.klisp` file under `dir`, recursively, and declares each
/// as a module with `dialect`.
///
/// # Errors
///
/// Returns an IO error when `dir` or a file under it cannot be read.
pub fn run(dialect: &Dialect, dir: impl AsRef<Path>) -> io::Result<Report> {
    let dir = dir.as_ref();
    let mut paths = Vec::new();
    find_spec_files(dir, &mut paths)?;
    paths.sort();
    let files = paths
        .into_iter()
        .map(|path| declare_spec_file(dialect, dir, path))
        .collect::<io::Result<_>>()?;
    Ok(Report { files })
}

const SPEC_SUFFIX: &str = ".spec.klisp";

fn find_spec_files(dir: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            find_spec_files(&path, found)?;
        } else if is_spec_file(&path) {
            found.push(path);
        }
    }
    Ok(())
}

fn is_spec_file(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.len() > SPEC_SUFFIX.len() && name.ends_with(SPEC_SUFFIX))
}

fn declare_spec_file(dialect: &Dialect, dir: &Path, path: PathBuf) -> io::Result<FileReport> {
    let source = std::fs::read_to_string(&path)?;
    let relative = path.strip_prefix(dir).unwrap_or(&path).to_path_buf();
    let name = module_name(&relative);
    let outcome = match klisp::declare_module(dialect, &name, &source) {
        Ok(_) => Outcome::Declared,
        Err(diagnostic) => Outcome::Refused(diagnostic.render(&name, &source)),
    };
    Ok(FileReport {
        path: relative,
        outcome,
    })
}

fn module_name(relative: &Path) -> String {
    relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
