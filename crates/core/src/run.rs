//! A full run: extract, detect, replace and write every planned file, and
//! collect a [`Report`] as data (interfaces render it in their own format).
//!
//! A file that fails is recorded and the run goes on. Outputs are written to
//! a temporary file and renamed, so cancelling never leaves a half-written
//! output.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::detect::{Category, Confidence, DetectError, Detector, Hit, resolve_overlaps};
use crate::extract::{ExtractError, Extracted, Format, IMAGE_EXTENSIONS, IMAGE_WITHOUT_OCR};
use crate::plan::{Plan, PlannedFile};
use crate::progress::{CancellationToken, ProgressEvent, ProgressSink};
use crate::rewrite::{Removed, rewrite};
use crate::substitute::{Analysis, TokenMap, analyze_text, apply, replacements, token_kind};
use crate::terms::{TermList, TermStats, TermTally, is_kept};

/// Characters of context shown on each side of an uncertain hit.
const CONTEXT_CHARS: usize = 30;
/// Makes temporary file names unique within the process.
static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);
/// Placeholder for the uncertain value in the context.
pub const UNCERTAIN_MARK: &str = "«?»";

/// Extracts one file. The default is [`crate::extract_file`]; the CLI passes
/// its own to extract PDFs in a separate process.
pub type Extractor<'a> = dyn Fn(&Path, &CancellationToken, &dyn ProgressSink) -> Result<Extracted, ExtractError>
    + Sync
    + 'a;

/// Result of a run, without any detected value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// Version of the core that produced it.
    pub version: &'static str,
    /// Every planned file, in processing order.
    pub files: Vec<FileReport>,
    /// Distinct entities replaced in this run, per category.
    pub distinct: BTreeMap<Category, usize>,
    /// What the terms list did, when one was used.
    pub terms: Option<TermStats>,
}

impl Report {
    /// True when a file failed or needs OCR: the run completed, but not fully.
    pub fn has_problems(&self) -> bool {
        self.files
            .iter()
            .any(|f| matches!(f.status, FileStatus::Failed { .. } | FileStatus::NeedsOcr))
    }

    /// How many files ended in each kind of status.
    pub fn status_counts(&self) -> StatusCounts {
        let mut counts = StatusCounts::default();
        for file in &self.files {
            match file.status {
                FileStatus::Ok | FileStatus::Renamed | FileStatus::Ocr => counts.processed += 1,
                FileStatus::Skipped { .. } => counts.skipped += 1,
                FileStatus::Failed { .. } => counts.failed += 1,
                FileStatus::NeedsOcr => counts.needs_ocr += 1,
            }
        }
        counts
    }

    /// Detections replaced in this run, per category.
    pub fn detections(&self) -> BTreeMap<Category, usize> {
        let mut totals = BTreeMap::new();
        for file in &self.files {
            for (category, count) in &file.counts {
                *totals.entry(*category).or_insert(0) += count;
            }
        }
        totals
    }
}

/// What happened to one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileReport {
    /// Input path relative to the working directory.
    pub input: PathBuf,
    /// Output path relative to the output directory, when one was written.
    pub output: Option<PathBuf>,
    pub status: FileStatus,
    /// Replacements per category.
    pub counts: BTreeMap<Category, usize>,
    /// Detections left in the text for the user to review. Detections left
    /// as is because of the terms list are not listed.
    pub uncertain: Vec<UncertainItem>,
    /// Output path this file would have had without a name collision.
    pub renamed_from: Option<PathBuf>,
    /// PDF pages or sheets that could not be read.
    pub skipped_parts: usize,
    /// Pages (of a PDF, a TIFF, or one image) that were read with OCR.
    pub ocr_pages: usize,
    pub format: Option<Format>,
    /// What was removed from an output rewritten in its own format, per kind.
    /// Empty for Markdown outputs.
    pub removed: BTreeMap<Removed, usize>,
}

/// Number of files per kind of status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusCounts {
    /// Written, with or without a rename.
    pub processed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub needs_ocr: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileStatus {
    Ok,
    /// Written under a different name because of a collision.
    Renamed,
    /// Written, and at least one page was read with OCR.
    Ocr,
    NeedsOcr,
    /// Not processed, for example an unsupported format.
    Skipped {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

impl FileStatus {
    /// True when an output was written (status `ok`, `ocr` or `renamed`).
    pub fn is_processed(&self) -> bool {
        matches!(self, Self::Ok | Self::Renamed | Self::Ocr)
    }
}

/// An uncertain detection, located in the extracted text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncertainItem {
    /// 1-based line in the extracted text.
    pub line: usize,
    /// 1-based column, in characters.
    pub column: usize,
    pub category: Category,
    pub reason: String,
    /// Surrounding text with the value shown as `«?»` and every other
    /// detection replaced by its token or by `«?»`.
    pub context: String,
}

/// Why a run stopped before the end.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("cancelled")]
    Cancelled,
    #[error("cannot write {}: {kind}", path.display())]
    Write { path: PathBuf, kind: io::ErrorKind },
}

/// Why [`apply_plan`] or [`set_ready_analyses`] stopped. A separate type from
/// [`RunError`] so that matches on it elsewhere keep compiling.
#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    /// The analyses are not the ones [`analyze_plan`] returned for the plan.
    /// Nothing was written.
    #[error("the analyses do not match the plan")]
    AnalysesMismatch,
    #[error(transparent)]
    Run(#[from] RunError),
}

/// Outcome of analyzing one planned file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Analyzed {
    /// Text extracted and detections found; ready to review and apply.
    Ready {
        analysis: Analysis,
        /// PDF pages or sheets that could not be read.
        skipped_parts: usize,
        /// Pages (of a PDF, a TIFF, or one image) that were read with OCR.
        ocr_pages: usize,
    },
    /// A scanned document: there is no text to analyze.
    NeedsOcr {
        skipped_parts: usize,
        ocr_pages: usize,
    },
    /// Not processed, for example an unsupported format.
    Skipped { reason: String },
    /// Extraction or detection failed. The reason never has values.
    Failed { reason: String },
}

/// A planned file after [`analyze_plan`]: nothing has been written for it.
///
/// [`apply_plan`] takes one per planned file, in plan order. To review or add
/// detections, use [`ready_analyses`] and [`set_ready_analyses`]: they expose
/// exactly the `Ready` analyses as a plain `Vec<Analysis>`, the shape that
/// [`crate::review_values`] and [`crate::find_occurrences`] work on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAnalysis {
    /// Position of the file in the plan (0-based).
    pub index: usize,
    /// Input path relative to the working directory.
    pub input: PathBuf,
    pub format: Option<Format>,
    pub outcome: Analyzed,
}

/// Positions in `files` of the `Ready` analyses, in order. Position `i` of
/// [`ready_analyses`] is `ready_indices(files)[i]`.
pub fn ready_indices(files: &[FileAnalysis]) -> Vec<usize> {
    files
        .iter()
        .enumerate()
        .filter(|(_, f)| matches!(f.outcome, Analyzed::Ready { .. }))
        .map(|(i, _)| i)
        .collect()
}

/// Copies of the `Ready` analyses, in file order. Edit them (manual hits,
/// review decisions) and put them back with [`set_ready_analyses`].
pub fn ready_analyses(files: &[FileAnalysis]) -> Vec<Analysis> {
    files
        .iter()
        .filter_map(|f| match &f.outcome {
            Analyzed::Ready { analysis, .. } => Some(analysis.clone()),
            _ => None,
        })
        .collect()
}

/// Replaces the `Ready` analyses of `files` with `analyses`, which must have
/// the same length and order as [`ready_analyses`] returned, each with the
/// text of the file it replaces. Nothing changes if they do not match.
pub fn set_ready_analyses(
    files: &mut [FileAnalysis],
    analyses: Vec<Analysis>,
) -> Result<(), ApplyError> {
    let current = files.iter().filter_map(|file| match &file.outcome {
        Analyzed::Ready { analysis, .. } => Some(analysis),
        _ => None,
    });
    // Reviewing only changes hits, so the texts must be the same: otherwise
    // one file's content would be written to another file's output.
    let matches = ready_indices(files).len() == analyses.len()
        && current
            .zip(&analyses)
            .all(|(old, new)| old.text == new.text);
    if !matches {
        return Err(ApplyError::AnalysesMismatch);
    }
    let mut analyses = analyses.into_iter();
    for file in files.iter_mut() {
        if let Analyzed::Ready { analysis, .. } = &mut file.outcome
            && let Some(new) = analyses.next()
        {
            *analysis = new;
        }
    }
    Ok(())
}

/// Processes every file of `plan` in order, sharing `map` so tokens stay
/// coherent across files. `terms`, when given, is applied to each file
/// between detection and replacement (see [`TermList`]).
pub fn run(
    plan: &Plan,
    detector: &Detector,
    terms: Option<&TermList>,
    map: &mut TokenMap,
    extractor: &Extractor<'_>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Report, RunError> {
    let total = plan.files.len();
    let mut files = Vec::with_capacity(total);
    let mut used_tokens: BTreeSet<String> = BTreeSet::new();
    let mut tally = terms.map(TermList::empty_tally);
    for (index, planned) in plan.files.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        progress.event(ProgressEvent::FileStarted {
            index: index + 1,
            total,
            path: planned.relative_input.clone(),
        });
        let mut analysis = analyze_file(index, planned, detector, extractor, cancel, progress)?;
        if let (Some(list), Some(tally), Analyzed::Ready { analysis, .. }) =
            (terms, tally.as_mut(), &mut analysis.outcome)
        {
            tally.merge(list.apply_one(analysis));
        }
        let file = apply_file(planned, analysis, map, &mut used_tokens);
        emit_finished(progress, planned, &file);
        files.push(file);
    }
    let mut report = finish_report(files, &used_tokens, map);
    report.terms = tally.map(|t: TermTally| t.stats());
    Ok(report)
}

/// First phase of a run: extracts and analyzes every planned file without
/// writing anything. Review the result, then pass it to [`apply_plan`].
///
/// Emits `FileStarted` per file, then `FileFailed` for failed or skipped
/// files and `FileFinished` for the rest, where `replaced` counts the
/// detections that would be replaced and `uncertain` the ones left in the text.
pub fn analyze_plan(
    plan: &Plan,
    detector: &Detector,
    extractor: &Extractor<'_>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Vec<FileAnalysis>, RunError> {
    let total = plan.files.len();
    let mut out = Vec::with_capacity(total);
    for (index, planned) in plan.files.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        progress.event(ProgressEvent::FileStarted {
            index: index + 1,
            total,
            path: planned.relative_input.clone(),
        });
        let analysis = analyze_file(index, planned, detector, extractor, cancel, progress)?;
        match &analysis.outcome {
            Analyzed::Skipped { reason } | Analyzed::Failed { reason } => {
                progress.event(ProgressEvent::FileFailed {
                    path: planned.relative_input.clone(),
                    error: reason.clone(),
                });
            }
            Analyzed::NeedsOcr { .. } => progress.event(ProgressEvent::FileFinished {
                path: planned.relative_input.clone(),
                replaced: 0,
                uncertain: 0,
            }),
            Analyzed::Ready { analysis, .. } => {
                let hits = resolve_overlaps(&analysis.text, analysis.hits.clone());
                let uncertain = hits
                    .iter()
                    .filter(|h| h.confidence == Confidence::Low && !is_kept(h))
                    .count();
                progress.event(ProgressEvent::FileFinished {
                    path: planned.relative_input.clone(),
                    replaced: hits.len() - uncertain,
                    uncertain,
                });
            }
        }
        out.push(analysis);
    }
    Ok(out)
}

/// Second phase of a run: replaces and writes every analyzed file, sharing
/// `map`. Produces the same [`Report`] as [`run`] would for the same
/// (possibly reviewed) analyses.
///
/// `analyses` must be the result of [`analyze_plan`] for this same `plan`;
/// otherwise [`ApplyError::AnalysesMismatch`] is returned before anything is
/// written. Emits `FileFinished` or `FileFailed` per file (not `FileStarted`:
/// the files were announced during analysis).
pub fn apply_plan(
    plan: &Plan,
    analyses: Vec<FileAnalysis>,
    map: &mut TokenMap,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Report, ApplyError> {
    let matches = analyses.len() == plan.files.len()
        && analyses
            .iter()
            .zip(&plan.files)
            .enumerate()
            .all(|(i, (a, p))| a.index == i && a.input == p.relative_input);
    if !matches {
        return Err(ApplyError::AnalysesMismatch);
    }
    let mut files = Vec::with_capacity(analyses.len());
    let mut used_tokens: BTreeSet<String> = BTreeSet::new();
    for (planned, analysis) in plan.files.iter().zip(analyses) {
        if cancel.is_cancelled() {
            return Err(RunError::Cancelled.into());
        }
        let file = apply_file(planned, analysis, map, &mut used_tokens);
        emit_finished(progress, planned, &file);
        files.push(file);
    }
    Ok(finish_report(files, &used_tokens, map))
}

fn emit_finished(progress: &dyn ProgressSink, planned: &PlannedFile, file: &FileReport) {
    match &file.status {
        FileStatus::Failed { reason } | FileStatus::Skipped { reason } => {
            progress.event(ProgressEvent::FileFailed {
                path: planned.relative_input.clone(),
                error: reason.clone(),
            });
        }
        _ => progress.event(ProgressEvent::FileFinished {
            path: planned.relative_input.clone(),
            replaced: file.counts.values().sum(),
            uncertain: file.uncertain.len(),
        }),
    }
}

fn finish_report(files: Vec<FileReport>, used_tokens: &BTreeSet<String>, map: &TokenMap) -> Report {
    let mut distinct = BTreeMap::new();
    for token in used_tokens {
        if let Some(entry) = map.get(token) {
            *distinct.entry(entry.category).or_insert(0) += 1;
        }
    }
    Report {
        version: env!("CARGO_PKG_VERSION"),
        files,
        distinct,
        terms: None,
    }
}

fn analyze_file(
    index: usize,
    planned: &PlannedFile,
    detector: &Detector,
    extractor: &Extractor<'_>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<FileAnalysis, RunError> {
    let format = Format::from_path(&planned.input);
    let done = |outcome| FileAnalysis {
        index,
        input: planned.relative_input.clone(),
        format,
        outcome,
    };
    if format.is_none() {
        return Ok(done(Analyzed::Skipped {
            reason: unsupported_reason(&planned.input),
        }));
    }
    let extracted = match extractor(&planned.input, cancel, progress) {
        Ok(extracted) => extracted,
        Err(ExtractError::Cancelled) => return Err(RunError::Cancelled),
        Err(err @ ExtractError::OcrNotAvailable) => {
            return Ok(done(Analyzed::Skipped {
                reason: err.to_string(),
            }));
        }
        Err(err) => {
            return Ok(done(Analyzed::Failed {
                reason: err.to_string(),
            }));
        }
    };
    if extracted.needs_ocr {
        return Ok(done(Analyzed::NeedsOcr {
            skipped_parts: extracted.skipped_parts,
            ocr_pages: extracted.ocr_pages,
        }));
    }
    match analyze_text(detector, &extracted.text, cancel, progress) {
        Ok(analysis) => Ok(done(Analyzed::Ready {
            analysis,
            skipped_parts: extracted.skipped_parts,
            ocr_pages: extracted.ocr_pages,
        })),
        Err(DetectError::Cancelled) => Err(RunError::Cancelled),
        Err(err) => Ok(done(Analyzed::Failed {
            reason: err.to_string(),
        })),
    }
}

fn apply_file(
    planned: &PlannedFile,
    analyzed: FileAnalysis,
    map: &mut TokenMap,
    used_tokens: &mut BTreeSet<String>,
) -> FileReport {
    let mut file = FileReport {
        input: planned.relative_input.clone(),
        output: None,
        status: FileStatus::Ok,
        counts: BTreeMap::new(),
        uncertain: Vec::new(),
        renamed_from: planned.renamed_from.clone(),
        skipped_parts: 0,
        ocr_pages: 0,
        format: analyzed.format,
        removed: BTreeMap::new(),
    };
    let (analysis, skipped_parts, ocr_pages) = match analyzed.outcome {
        Analyzed::Skipped { reason } => {
            file.status = FileStatus::Skipped { reason };
            return file;
        }
        Analyzed::Failed { reason } => {
            file.status = FileStatus::Failed { reason };
            return file;
        }
        Analyzed::NeedsOcr {
            skipped_parts,
            ocr_pages,
        } => {
            file.skipped_parts = skipped_parts;
            file.ocr_pages = ocr_pages;
            file.status = FileStatus::NeedsOcr;
            return file;
        }
        Analyzed::Ready {
            analysis,
            skipped_parts,
            ocr_pages,
        } => (analysis, skipped_parts, ocr_pages),
    };
    file.skipped_parts = skipped_parts;
    file.ocr_pages = ocr_pages;
    let written = match analyzed.format {
        Some(format) if planned.keep_format => rewrite_file(planned, format, &analysis, map),
        _ => markdown_file(&analysis, map),
    };
    let written = match written {
        Ok(written) => written,
        Err(reason) => {
            file.status = FileStatus::Failed { reason };
            return file;
        }
    };
    // A write failure (full disk, permissions, a file in the way) only fails
    // this file; the run goes on.
    if let Err(RunError::Write { kind, .. }) = write_atomically(&planned.output, &written.bytes) {
        file.status = FileStatus::Failed {
            reason: format!("cannot write the output ({kind})"),
        };
        return file;
    }

    used_tokens.extend(written.tokens);
    file.counts = written.counts;
    file.removed = written.removed;
    file.uncertain = uncertain_items(&analysis, map);
    file.output = Some(planned.relative_output.clone());
    if planned.renamed_from.is_some() {
        file.status = FileStatus::Renamed;
    } else if file.ocr_pages > 0 {
        file.status = FileStatus::Ocr;
    }
    file
}

/// An output ready to be written, and what it replaced.
struct Written {
    bytes: Vec<u8>,
    counts: BTreeMap<Category, usize>,
    tokens: Vec<String>,
    removed: BTreeMap<Removed, usize>,
}

fn markdown_file(analysis: &Analysis, map: &mut TokenMap) -> Result<Written, String> {
    let output = apply(analysis, map).map_err(|err| err.to_string())?;
    Ok(Written {
        bytes: output.text.into_bytes(),
        counts: output.counts,
        tokens: output.tokens,
        removed: BTreeMap::new(),
    })
}

/// Reads the original again and rewrites it in its own format. Tokens are only
/// taken from `map` once the rewrite succeeded, so a failed file adds nothing
/// to the map.
fn rewrite_file(
    planned: &PlannedFile,
    format: Format,
    analysis: &Analysis,
    map: &mut TokenMap,
) -> Result<Written, String> {
    let original = fs::read(&planned.input)
        .map_err(|err| format!("cannot read the original again ({})", err.kind()))?;
    let mut scratch = map.clone();
    let replaced = replacements(analysis, &mut scratch).map_err(|err| err.to_string())?;
    let rewritten = rewrite(format, &original, &analysis.text, &replaced.items)
        .map_err(|err| err.to_string())?;
    *map = scratch;
    Ok(Written {
        bytes: rewritten.bytes,
        counts: replaced.counts,
        tokens: replaced.tokens,
        removed: rewritten.removed,
    })
}

fn unsupported_reason(path: &Path) -> String {
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if IMAGE_EXTENSIONS.contains(&extension.as_str()) {
        return IMAGE_WITHOUT_OCR.to_owned();
    }
    let hint = match extension.as_str() {
        "doc" => " Save it as .docx.",
        "xls" => " Save it as .xlsx.",
        "ppt" | "pptx" => " Export it as PDF.",
        _ => "",
    };
    if extension.is_empty() {
        format!("unsupported format (no extension).{hint}")
    } else {
        format!("unsupported format (.{extension}).{hint}")
    }
}

/// Writes through a temporary file in the same directory and renames it, so a
/// reader never sees a half-written output. Missing parent directories are
/// created.
pub fn write_atomically(path: &Path, content: impl AsRef<[u8]>) -> Result<(), RunError> {
    let error = |err: io::Error| RunError::Write {
        path: path.to_path_buf(),
        kind: err.kind(),
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(error)?;
    }
    // A short, unique name: appending to the output name could exceed the
    // file system's name length limit when the output name is already long.
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".nemo-{}-{n}.tmp", std::process::id()));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(content.as_ref())?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(error)
}

fn uncertain_items(analysis: &Analysis, map: &mut TokenMap) -> Vec<UncertainItem> {
    let text = analysis.text.as_str();
    let hits = resolve_overlaps(text, analysis.hits.clone());
    hits.iter()
        .filter(|h| h.confidence == Confidence::Low && !is_kept(h))
        .map(|hit| {
            let (line, column) = line_column(text, hit.start);
            UncertainItem {
                line,
                column,
                category: hit.category,
                reason: hit.reason.clone().unwrap_or_else(|| "uncertain".to_owned()),
                context: context(text, &hits, hit, map),
            }
        })
        .collect()
}

fn line_column(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = text[line_start..offset].chars().count() + 1;
    (line, column)
}

/// A window of text around `target`, where every detection is masked:
/// replaced ones by their token, uncertain ones (the target included) by `«?»`.
fn context(text: &str, hits: &[Hit], target: &Hit, map: &mut TokenMap) -> String {
    let start = char_boundary_before(text, target.start, CONTEXT_CHARS);
    let end = char_boundary_after(text, target.end, CONTEXT_CHARS);
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    let mut cursor = start;
    for hit in hits.iter().filter(|h| h.end > start && h.start < end) {
        let (hit_start, hit_end) = (hit.start.max(start), hit.end.min(end));
        if hit_start > cursor {
            out.push_str(&text[cursor..hit_start]);
        }
        if hit.confidence == Confidence::Low {
            out.push_str(UNCERTAIN_MARK);
        } else {
            out.push_str(&map.token_for(token_kind(hit), hit.category, &hit.value));
        }
        cursor = cursor.max(hit_end);
    }
    if end > cursor {
        out.push_str(&text[cursor..end]);
    }
    if end < text.len() {
        out.push('…');
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn char_boundary_before(text: &str, offset: usize, chars: usize) -> usize {
    text[..offset]
        .char_indices()
        .rev()
        .nth(chars.saturating_sub(1))
        .map_or(0, |(i, _)| i)
}

fn char_boundary_after(text: &str, offset: usize, chars: usize) -> usize {
    text[offset..]
        .char_indices()
        .nth(chars)
        .map_or(text.len(), |(i, _)| offset + i)
}
