//! Planning a run: which files are processed and where each output goes.
//!
//! - One file into a directory gives `<output>/<name>.md`; into a path ending
//!   in `.md`, exactly that file.
//! - A directory is walked recursively and mirrored; with several directories
//!   each one gets a subfolder named after it.
//! - Outputs whose paths only differ in case get a numeric suffix
//!   (`contract-2.md`), and `report.md` is reserved for the report.
//! - Files are sorted by path, so token numbering is deterministic.
//! - Hidden files and folders (starting with `.`) and symbolic links are
//!   ignored.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Name of the report inside an output directory.
pub const REPORT_FILE: &str = "report.md";

/// One input file and where its output goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    /// Absolute, canonical input path.
    pub input: PathBuf,
    /// Input path relative to the base directory, for the report.
    pub relative_input: PathBuf,
    /// Absolute output path.
    pub output: PathBuf,
    /// Output path relative to the output directory, for the report.
    pub relative_output: PathBuf,
    /// The output path this file would have had without a collision.
    pub renamed_from: Option<PathBuf>,
}

/// Every file of a run, in processing order, and where the report goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub files: Vec<PlannedFile>,
    pub report_path: PathBuf,
    /// The output directory, or `None` when the output is a single `.md` file.
    pub output_dir: Option<PathBuf>,
}

/// Why a run cannot start. Paths are the user's own, never document content.
#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    #[error("no input given")]
    NoInputs,
    #[error("input not found: {}", path.display())]
    InputNotFound { path: PathBuf },
    #[error("an output ending in .md needs exactly one input file")]
    MarkdownOutputNeedsOneFile,
    #[error("output {} and input {} are nested", output.display(), input.display())]
    Nested { output: PathBuf, input: PathBuf },
    #[error("output already exists: {}", path.display())]
    OutputNotEmpty { path: PathBuf },
    #[error("the report would replace the input {}", input.display())]
    ReportWouldReplaceInput { input: PathBuf },
    #[error("cannot read {}: {kind}", path.display())]
    Io { path: PathBuf, kind: io::ErrorKind },
}

/// Plans a run. `base` is the directory relative input paths are shown from
/// in the report (the working directory of the CLI).
pub fn plan(
    inputs: &[PathBuf],
    output: &Path,
    base: &Path,
    force: bool,
) -> Result<Plan, PlanError> {
    if inputs.is_empty() {
        return Err(PlanError::NoInputs);
    }
    let base = base.canonicalize().unwrap_or_else(|_| base.to_path_buf());
    let inputs = inputs
        .iter()
        .map(|input| canonical_input(&base, input))
        .collect::<Result<Vec<_>, _>>()?;

    let output = resolve(&absolute(&base, output));
    let markdown = has_md_extension(&output) && !output.is_dir();
    if markdown && (inputs.len() != 1 || inputs[0].is_dir()) {
        return Err(PlanError::MarkdownOutputNeedsOneFile);
    }
    check_nesting(&inputs, &output, markdown)?;

    let report_path = if markdown {
        output.with_file_name(format!("{}.report.md", file_stem(&output)))
    } else {
        output.join(REPORT_FILE)
    };
    // Writing the report must never replace an input, even with `force`.
    if let Some(input) = inputs.iter().find(|i| **i == report_path) {
        return Err(PlanError::ReportWouldReplaceInput {
            input: input.clone(),
        });
    }
    if !force {
        check_not_overwriting(&output, &report_path, markdown)?;
    }

    // (input, output relative to the output directory before collisions)
    let several_dirs = inputs.iter().filter(|i| i.is_dir()).count() > 1;
    let mut sources: Vec<(PathBuf, PathBuf)> = Vec::new();
    for input in &inputs {
        if input.is_dir() {
            let prefix = if several_dirs {
                PathBuf::from(input.file_name().unwrap_or_default())
            } else {
                PathBuf::new()
            };
            let mut files = Vec::new();
            walk(input, &mut files)?;
            for file in files {
                let inner = file.strip_prefix(input).unwrap_or(&file).to_path_buf();
                sources.push((file, prefix.join(inner)));
            }
        } else {
            sources.push((
                input.clone(),
                PathBuf::from(input.file_name().unwrap_or_default()),
            ));
        }
    }
    sources.sort();
    sources.dedup_by(|a, b| a.0 == b.0);

    let mut taken: HashSet<String> = HashSet::new();
    if !markdown {
        taken.insert(REPORT_FILE.to_owned());
    }
    let files = sources
        .into_iter()
        .map(|(input, relative)| {
            let wanted = relative.with_extension("md");
            let (relative_output, renamed_from) = if markdown {
                (PathBuf::from(output.file_name().unwrap_or_default()), None)
            } else {
                let unique = unique_path(&wanted, &mut taken);
                let renamed = (unique != wanted).then_some(wanted);
                (unique, renamed)
            };
            let output_path = if markdown {
                output.clone()
            } else {
                output.join(&relative_output)
            };
            PlannedFile {
                relative_input: relative_to(&input, &base),
                input,
                output: output_path,
                relative_output,
                renamed_from,
            }
        })
        .collect();
    Ok(Plan {
        files,
        report_path,
        output_dir: (!markdown).then_some(output),
    })
}

fn canonical_input(base: &Path, input: &Path) -> Result<PathBuf, PlanError> {
    absolute(base, input)
        .canonicalize()
        .map_err(|err| match err.kind() {
            io::ErrorKind::NotFound => PlanError::InputNotFound {
                path: input.to_path_buf(),
            },
            kind => PlanError::Io {
                path: input.to_path_buf(),
                kind,
            },
        })
}

fn check_nesting(inputs: &[PathBuf], output: &Path, markdown: bool) -> Result<(), PlanError> {
    for input in inputs {
        let output_inside_input = input.is_dir() && output.starts_with(input);
        let input_inside_output = !markdown && input.starts_with(output);
        let same_file = markdown && input == output;
        if output_inside_input || input_inside_output || same_file {
            return Err(PlanError::Nested {
                output: output.to_path_buf(),
                input: input.clone(),
            });
        }
    }
    Ok(())
}

fn check_not_overwriting(output: &Path, report: &Path, markdown: bool) -> Result<(), PlanError> {
    let existing = if markdown {
        [output, report].into_iter().find(|p| p.exists())
    } else {
        let non_empty = fs::read_dir(output).is_ok_and(|mut entries| entries.next().is_some());
        non_empty.then_some(output)
    };
    match existing {
        Some(path) => Err(PlanError::OutputNotEmpty {
            path: path.to_path_buf(),
        }),
        None => Ok(()),
    }
}

/// Every file of `inputs`: files as given, directories walked recursively.
/// Sorted by path, without duplicates, hidden entries or symbolic links.
pub fn collect_files(inputs: &[PathBuf]) -> Result<Vec<PathBuf>, PlanError> {
    let mut files = Vec::new();
    for input in inputs {
        if input.is_dir() {
            walk(input, &mut files)?;
        } else if input.exists() {
            files.push(input.clone());
        } else {
            return Err(PlanError::InputNotFound {
                path: input.clone(),
            });
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// Appends every regular file under `dir`, sorted, skipping hidden entries
/// and symbolic links.
fn walk(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), PlanError> {
    let io_error = |err: io::Error| PlanError::Io {
        path: dir.to_path_buf(),
        kind: err.kind(),
    };
    let mut entries = fs::read_dir(dir)
        .map_err(io_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(io_error)?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let kind = entry.file_type().map_err(io_error)?;
        if kind.is_dir() {
            walk(&entry.path(), files)?;
        } else if kind.is_file() {
            files.push(entry.path());
        }
    }
    Ok(())
}

/// `wanted`, or `stem-2.md`, `stem-3.md`… if a path equal ignoring case is taken.
fn unique_path(wanted: &Path, taken: &mut HashSet<String>) -> PathBuf {
    let stem = file_stem(wanted);
    let mut candidate = wanted.to_path_buf();
    let mut n = 2;
    while !taken.insert(case_key(&candidate)) {
        candidate = wanted.with_file_name(format!("{stem}-{n}.md"));
        n += 1;
    }
    candidate
}

fn case_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn has_md_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

fn absolute(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// Canonicalizes the longest existing ancestor and appends the rest, so
/// paths that do not exist yet compare correctly with canonical inputs (on
/// Windows, canonical paths carry the `\\?\` prefix). Relative paths are
/// taken from `base`.
pub fn resolve_path(base: &Path, path: &Path) -> PathBuf {
    resolve(&absolute(base, path))
}

/// Canonicalizes the longest existing ancestor and appends the rest, so
/// paths that do not exist yet compare correctly with canonical inputs.
fn resolve(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    while !existing.exists() {
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_os_string());
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    let mut resolved = existing.canonicalize().unwrap_or(existing);
    for name in rest.into_iter().rev() {
        resolved.push(name);
    }
    resolved
}

/// `path` relative to `base` (with `..` if needed), or just the file name when
/// they share no root. Never the absolute path, which would show the home
/// directory and so the user name. Both paths should be absolute.
pub fn relative_to(path: &Path, base: &Path) -> PathBuf {
    let path_parts: Vec<Component<'_>> = path.components().collect();
    let base_parts: Vec<Component<'_>> = base.components().collect();
    let common = path_parts
        .iter()
        .zip(&base_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let shares_root = common > 0
        && path_parts
            .first()
            .is_some_and(|c| !matches!(c, Component::Prefix(_)) || common > 1);
    if !shares_root {
        return PathBuf::from(path.file_name().unwrap_or_default());
    }
    let mut relative = PathBuf::new();
    for _ in common..base_parts.len() {
        relative.push("..");
    }
    for part in &path_parts[common..] {
        relative.push(part.as_os_str());
    }
    relative
}
