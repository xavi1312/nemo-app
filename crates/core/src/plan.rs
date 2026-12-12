//! Planning a run: which files are processed and where each output goes.
//!
//! - One file into a directory gives `<output>/<name>.md`; into a path ending
//!   in `.md`, exactly that file. With [`OutputMode::KeepFormat`], a file whose
//!   format can be rewritten keeps its extension instead (`<name>.docx`). A
//!   PDF that turns out not to be safe to redact is written as Markdown under
//!   its planned name with `.md`, which the plan reserves up front
//!   ([`PlannedFile::fallback`]).
//! - A directory is walked recursively and mirrored; with several directories
//!   each one gets a subfolder named after it.
//! - Outputs whose paths only differ in case get a numeric suffix
//!   (`contract-2.md`), and `report.md` is reserved for the report.
//! - Files are sorted by path, so token numbering is deterministic.
//! - Hidden files and folders (starting with `.`) and symbolic links are
//!   ignored.
//! - An output is never the same file as an input, compared by file identity
//!   and not by path, even with `force`.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::extract::Format;
use crate::rewrite;

/// Name of the report inside an output directory.
pub const REPORT_FILE: &str = "report.md";

/// Extensions that make `--output` a single output file instead of a directory.
const FILE_OUTPUT_EXTENSIONS: [&str; 4] = ["md", "docx", "odt", "pdf"];

/// How the outputs of a run are written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum OutputMode {
    /// Every output is Markdown.
    #[default]
    Markdown,
    /// Formats that can be rewritten in place (see [`rewritable`]) keep their
    /// format and layout; every other file is still written as Markdown.
    KeepFormat,
}

/// True when files of `format` are rewritten in place with
/// [`OutputMode::KeepFormat`] instead of being written as Markdown.
pub fn rewritable(format: Format) -> bool {
    rewrite::rewritable(format)
}

/// Extension of the output written for `input` in `mode`, without the dot.
pub fn output_extension(input: &Path, mode: OutputMode) -> &'static str {
    match (mode, Format::from_path(input)) {
        (OutputMode::KeepFormat, Some(format)) if rewritable(format) => format.name(),
        _ => "md",
    }
}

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
    /// The input is rewritten in its own format instead of written as Markdown.
    pub keep_format: bool,
    /// Where the output goes when a PDF that should keep its format cannot be
    /// redacted safely and is written as Markdown instead (see
    /// [`crate::MarkdownReason`]): the planned name with the extension `.md`,
    /// settled against every other output. `None` for every other file.
    pub fallback: Option<PlannedOutput>,
}

/// An output path: absolute, relative to the output directory, and the path
/// it would have had without a name collision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedOutput {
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
    /// The output directory, or `None` when the output is a single file.
    pub output_dir: Option<PathBuf>,
}

/// Why a run cannot start. Paths are the user's own, never document content.
#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    #[error("no input given")]
    NoInputs,
    #[error("input not found: {}", path.display())]
    InputNotFound { path: PathBuf },
    #[error("an output file (.md, .docx…) needs exactly one input file")]
    FileOutputNeedsOneFile,
    /// The extension of the output file does not match what the input is
    /// written as in this mode.
    #[error("the output file must end in .{expected} for this input")]
    OutputExtension { expected: &'static str },
    /// The output (or the report) would be written over an input.
    #[error("the output {} is the input itself", path.display())]
    OutputIsInput { path: PathBuf },
    #[error("output {} and input {} are nested", output.display(), input.display())]
    Nested { output: PathBuf, input: PathBuf },
    #[error("output already exists: {}", path.display())]
    OutputNotEmpty { path: PathBuf },
    /// A single PDF output whose Markdown name already exists: that is where
    /// the PDF goes if it cannot keep its format.
    #[error(
        "{} already exists, and it is where this PDF would be written as Markdown if it cannot keep its format",
        path.display()
    )]
    MarkdownNameTaken { path: PathBuf },
    #[error("the report would replace the input {}", input.display())]
    ReportWouldReplaceInput { input: PathBuf },
    #[error("cannot read {}: {kind}", path.display())]
    Io { path: PathBuf, kind: io::ErrorKind },
}

/// Plans a run with Markdown outputs. `base` is the directory relative input
/// paths are shown from in the report (the working directory of the CLI).
pub fn plan(
    inputs: &[PathBuf],
    output: &Path,
    base: &Path,
    force: bool,
) -> Result<Plan, PlanError> {
    plan_with_mode(inputs, output, base, force, OutputMode::Markdown)
}

/// [`plan`] with an output mode.
pub fn plan_with_mode(
    inputs: &[PathBuf],
    output: &Path,
    base: &Path,
    force: bool,
    mode: OutputMode,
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
    let single = has_file_output_extension(&output) && !output.is_dir();
    if single {
        if inputs.len() != 1 || inputs[0].is_dir() {
            return Err(PlanError::FileOutputNeedsOneFile);
        }
        let expected = output_extension(&inputs[0], mode);
        if !has_extension(&output, expected) {
            return Err(PlanError::OutputExtension { expected });
        }
    }
    check_nesting(&inputs, &output, single)?;

    let report_path = if single {
        output.with_file_name(format!("{}.report.md", file_stem(&output)))
    } else {
        output.join(REPORT_FILE)
    };
    // Writing the report must never replace an input, even with `force`.
    if let Some(input) = inputs
        .iter()
        .find(|i| **i == report_path || same_entry(i, &report_path))
    {
        return Err(PlanError::ReportWouldReplaceInput {
            input: input.clone(),
        });
    }
    if !force {
        check_not_overwriting(&output, &report_path, single)?;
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
    if !single {
        taken.insert(REPORT_FILE.to_owned());
    }
    let mut files: Vec<PlannedFile> = sources
        .into_iter()
        .map(|(input, relative)| {
            let extension = output_extension(&input, mode);
            let wanted = relative.with_extension(extension);
            let (relative_output, renamed_from) = if single {
                (PathBuf::from(output.file_name().unwrap_or_default()), None)
            } else {
                let unique = unique_path(&wanted, &mut taken);
                let renamed = (unique != wanted).then_some(wanted);
                (unique, renamed)
            };
            let output_path = if single {
                output.clone()
            } else {
                output.join(&relative_output)
            };
            PlannedFile {
                relative_input: relative_to(&input, &base),
                keep_format: extension != "md",
                input,
                output: output_path,
                relative_output,
                renamed_from,
                fallback: None,
            }
        })
        .collect();
    // After every output has its name, so the reserve names never move one.
    for file in &mut files {
        if file.keep_format && Format::from_path(&file.input) == Some(Format::Pdf) {
            file.fallback = Some(markdown_fallback(file, &output, single, &mut taken));
        }
    }
    if single
        && !force
        && let Some(fallback) = files.first().and_then(|f| f.fallback.as_ref())
        && fallback.output.exists()
    {
        return Err(PlanError::MarkdownNameTaken {
            path: fallback.output.clone(),
        });
    }
    Ok(Plan {
        files,
        report_path,
        output_dir: (!single).then_some(output),
    })
}

/// The name of a keep-format PDF written as Markdown: its planned name with
/// the extension `.md`, kept apart from every other output.
fn markdown_fallback(
    file: &PlannedFile,
    output: &Path,
    single: bool,
    taken: &mut HashSet<String>,
) -> PlannedOutput {
    if single {
        let path = output.with_extension("md");
        return PlannedOutput {
            relative_output: PathBuf::from(path.file_name().unwrap_or_default()),
            output: path,
            renamed_from: None,
        };
    }
    let wanted = file.relative_output.with_extension("md");
    let unique = unique_path(&wanted, taken);
    // A name that already lost a collision as PDF keeps saying so.
    let renamed_from = if unique == wanted {
        file.renamed_from
            .as_ref()
            .map(|path| path.with_extension("md"))
    } else {
        Some(wanted)
    };
    PlannedOutput {
        output: output.join(&unique),
        relative_output: unique,
        renamed_from,
    }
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

/// Rejects an output inside an input directory, an input inside the output
/// directory, and a single output that is the input itself. Paths are
/// compared as they are and by file identity, so a path that only differs in
/// case on a case-insensitive file system, or that goes through a symbolic
/// link, is caught too.
fn check_nesting(inputs: &[PathBuf], output: &Path, single: bool) -> Result<(), PlanError> {
    for input in inputs {
        if single && (input == output || same_entry(input, output)) {
            return Err(PlanError::OutputIsInput {
                path: output.to_path_buf(),
            });
        }
        let output_inside_input = input.is_dir() && is_within(output, input);
        let input_inside_output = !single && is_within(input, output);
        if output_inside_input || input_inside_output {
            return Err(PlanError::Nested {
                output: output.to_path_buf(),
                input: input.clone(),
            });
        }
    }
    Ok(())
}

/// True when `path` is `dir` or lies inside it, by path or by the identity
/// of one of its existing ancestors.
fn is_within(path: &Path, dir: &Path) -> bool {
    path.starts_with(dir)
        || dir.exists() && path.ancestors().any(|ancestor| same_entry(ancestor, dir))
}

/// True when both paths exist and are the same file or directory.
fn same_entry(a: &Path, b: &Path) -> bool {
    same_file::is_same_file(a, b).unwrap_or(false)
}

fn check_not_overwriting(output: &Path, report: &Path, single: bool) -> Result<(), PlanError> {
    let existing = if single {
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

/// `wanted`, or `stem-2.md`, `stem-3.md`… (keeping the extension of `wanted`)
/// if a path equal ignoring case is taken.
fn unique_path(wanted: &Path, taken: &mut HashSet<String>) -> PathBuf {
    let stem = file_stem(wanted);
    let extension = wanted
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut candidate = wanted.to_path_buf();
    let mut n = 2;
    while !taken.insert(case_key(&candidate)) {
        candidate = wanted.with_file_name(format!("{stem}-{n}.{extension}"));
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

fn has_file_output_extension(path: &Path) -> bool {
    FILE_OUTPUT_EXTENSIONS
        .iter()
        .any(|extension| has_extension(path, extension))
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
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
