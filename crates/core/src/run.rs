//! A full run: extract, detect, replace and write every planned file, and
//! collect a [`Report`] as data (interfaces render it in their own format).
//!
//! A file that fails is recorded and the run goes on. Outputs are written to
//! a temporary file and renamed, so cancelling never leaves a half-written
//! output.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::detect::{Category, Confidence, DetectError, Detector, Hit, resolve_overlaps};
use crate::extract::{ExtractError, Extracted, Format, IMAGE_EXTENSIONS, IMAGE_WITHOUT_OCR};
use crate::plan::{Plan, PlannedFile};
use crate::progress::{CancellationToken, ProgressEvent, ProgressSink};
use crate::rewrite::{
    MarkdownReason, RedactError, RedactedPdf, Redaction, Removed, redact_pdf, rewrite,
};
use crate::substitute::{
    Analysis, MapEntry, TokenMap, analyze_text, apply, coherence_key, replacements, token_kind,
};
use crate::terms::{TermList, TermStats, TermTally, is_kept};

/// Characters of context shown on each side of an uncertain hit.
const CONTEXT_CHARS: usize = 30;
/// Makes temporary file names unique within the process.
static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);
/// Placeholder for the uncertain value in the context.
pub const UNCERTAIN_MARK: &str = "«?»";
/// Placeholder, in the context of an uncertain value of a PDF with black bars,
/// for a value that was blacked out: the output has no token for it.
pub const BLACKED_OUT_MARK: &str = "█████";

/// Extracts one file. The default is [`crate::extract_file`]; the CLI passes
/// its own to extract PDFs in a separate process.
pub type Extractor<'a> = dyn Fn(&Path, &CancellationToken, &dyn ProgressSink) -> Result<Extracted, ExtractError>
    + Sync
    + 'a;

/// A PDF to redact for an output that keeps its format.
#[derive(Debug, Clone, Copy)]
pub struct PdfJob<'a> {
    /// The original file. It is only read.
    pub original: &'a Path,
    /// The text that was analyzed for it.
    pub text: &'a str,
    /// The byte ranges of `text` to black out, sorted and not overlapping.
    pub values: &'a [Range<usize>],
    /// A free path next to the final output, for a redactor that writes the
    /// PDF itself (see [`PdfOutcome::Staged`]).
    pub staging: &'a Path,
}

/// What a [`PdfRedactor`] made of a PDF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfOutcome {
    /// The redacted PDF, in memory: the run writes it.
    Redacted(RedactedPdf),
    /// The redacted PDF was already written at [`PdfJob::staging`]: the run
    /// renames it into place. For a redactor that works in another process.
    Staged { removed: BTreeMap<Removed, usize> },
    /// The PDF cannot be redacted safely: it is written as Markdown.
    Markdown(MarkdownReason),
}

/// Why a PDF could not be redacted. Messages never include document content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PdfRedactError {
    #[error(transparent)]
    Redact(#[from] RedactError),
    /// The process that redacts the PDF failed or ran out of limits.
    #[error("{reason}")]
    Aborted { reason: &'static str },
    #[error("cancelled")]
    Cancelled,
}

/// Redacts one PDF. The default is [`redact_pdf_in_process`]; the CLI and the
/// GUI pass their own to redact PDFs in a separate process.
pub type PdfRedactor<'a> =
    dyn Fn(&PdfJob<'_>, &CancellationToken) -> Result<PdfOutcome, PdfRedactError> + Sync + 'a;

/// The default [`PdfRedactor`]: reads the original and runs [`redact_pdf`] in
/// this process, so a hostile PDF can take it down. Interfaces use a child
/// process instead (see `SPEC.md` › «Decisiones de la CLI»).
pub fn redact_pdf_in_process(
    job: &PdfJob<'_>,
    cancel: &CancellationToken,
) -> Result<PdfOutcome, PdfRedactError> {
    if cancel.is_cancelled() {
        return Err(PdfRedactError::Cancelled);
    }
    let original = fs::read(job.original).map_err(|_| PdfRedactError::Aborted {
        reason: "cannot read the original again",
    })?;
    Ok(match redact_pdf(&original, job.text, job.values)? {
        Redaction::Pdf(pdf) => PdfOutcome::Redacted(pdf),
        Redaction::Markdown(reason) => PdfOutcome::Markdown(reason),
    })
}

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
    /// Why a PDF that should keep its format was written as Markdown instead.
    pub markdown_reason: Option<MarkdownReason>,
    /// A PDF written as PDF: its values are covered with black bars, so it
    /// has no tokens in the map and cannot be reverted.
    pub blacked_out: bool,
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
        /// PDF pages without text that were not read (there was no OCR).
        textless_pages: usize,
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
///
/// PDFs that keep their format are redacted in this process; use
/// [`run_with`] to choose where.
pub fn run(
    plan: &Plan,
    detector: &Detector,
    terms: Option<&TermList>,
    map: &mut TokenMap,
    extractor: &Extractor<'_>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Report, RunError> {
    run_with(
        plan,
        detector,
        terms,
        map,
        extractor,
        &redact_pdf_in_process,
        cancel,
        progress,
    )
}

/// [`run`] with the [`PdfRedactor`] that redacts the PDFs that keep their
/// format.
#[allow(clippy::too_many_arguments)]
pub fn run_with(
    plan: &Plan,
    detector: &Detector,
    terms: Option<&TermList>,
    map: &mut TokenMap,
    extractor: &Extractor<'_>,
    redactor: &PdfRedactor<'_>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Report, RunError> {
    let total = plan.files.len();
    let mut files = Vec::with_capacity(total);
    let mut used = Used::default();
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
        let file = apply_file(planned, analysis, map, &mut used, redactor, cancel)?;
        emit_finished(progress, planned, &file);
        files.push(file);
    }
    let mut report = finish_report(files, &used, map);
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
    apply_plan_with(
        plan,
        analyses,
        map,
        &redact_pdf_in_process,
        cancel,
        progress,
    )
}

/// [`apply_plan`] with the [`PdfRedactor`] that redacts the PDFs that keep
/// their format.
pub fn apply_plan_with(
    plan: &Plan,
    analyses: Vec<FileAnalysis>,
    map: &mut TokenMap,
    redactor: &PdfRedactor<'_>,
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
    let mut used = Used::default();
    for (planned, analysis) in plan.files.iter().zip(analyses) {
        if cancel.is_cancelled() {
            return Err(RunError::Cancelled.into());
        }
        let file = apply_file(planned, analysis, map, &mut used, redactor, cancel)?;
        emit_finished(progress, planned, &file);
        files.push(file);
    }
    Ok(finish_report(files, &used, map))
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

/// What the files of a run replaced, to count distinct entities.
#[derive(Default)]
struct Used {
    /// Tokens written to outputs, which are in the map.
    tokens: BTreeSet<String>,
    /// Values blacked out in PDFs, which have no token in the map.
    blacked_out: Vec<MapEntry>,
}

fn finish_report(files: Vec<FileReport>, used: &Used, map: &TokenMap) -> Report {
    // An entity is a kind and a coherence key (the map shares one token per
    // entity), so a value in a PDF with bars and the same value in another
    // file count once.
    let mut entities: BTreeSet<(Category, String, String)> = BTreeSet::new();
    let entries = used
        .tokens
        .iter()
        .filter_map(|token| map.get(token))
        .chain(&used.blacked_out);
    for entry in entries {
        let key = coherence_key(&entry.kind, &entry.value);
        entities.insert((entry.category, entry.kind.clone(), key));
    }
    let mut distinct = BTreeMap::new();
    for (category, _, _) in entities {
        *distinct.entry(category).or_insert(0) += 1;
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
            textless_pages: extracted.textless_pages,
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
    used: &mut Used,
    redactor: &PdfRedactor<'_>,
    cancel: &CancellationToken,
) -> Result<FileReport, RunError> {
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
        markdown_reason: None,
        blacked_out: false,
    };
    let (analysis, skipped_parts, ocr_pages, textless_pages) = match analyzed.outcome {
        Analyzed::Skipped { reason } => {
            file.status = FileStatus::Skipped { reason };
            return Ok(file);
        }
        Analyzed::Failed { reason } => {
            file.status = FileStatus::Failed { reason };
            return Ok(file);
        }
        Analyzed::NeedsOcr {
            skipped_parts,
            ocr_pages,
        } => {
            file.skipped_parts = skipped_parts;
            file.ocr_pages = ocr_pages;
            file.status = FileStatus::NeedsOcr;
            return Ok(file);
        }
        Analyzed::Ready {
            analysis,
            skipped_parts,
            ocr_pages,
            textless_pages,
        } => (analysis, skipped_parts, ocr_pages, textless_pages),
    };
    file.skipped_parts = skipped_parts;
    file.ocr_pages = ocr_pages;
    // Where the output goes: the planned name, or the Markdown name a PDF
    // gets when it cannot be redacted safely.
    let mut target = Target::planned(planned);
    let written = match analyzed.format {
        Some(Format::Pdf) if planned.keep_format => {
            let evidence = PdfEvidence {
                ocr_pages,
                unread_pages: textless_pages + skipped_parts,
            };
            match pdf_file(planned, &analysis, evidence, map, redactor, cancel) {
                Ok(PdfWritten::Pdf(written)) => written,
                Ok(PdfWritten::Markdown(reason)) => match markdown_file(&analysis, map) {
                    Ok(written) => {
                        target = Target::fallback(planned);
                        file.markdown_reason = Some(reason);
                        written
                    }
                    Err(reason) => {
                        file.status = FileStatus::Failed { reason };
                        return Ok(file);
                    }
                },
                Err(PdfFailure::Cancelled) => return Err(RunError::Cancelled),
                Err(PdfFailure::Failed(reason)) => {
                    file.status = FileStatus::Failed { reason };
                    return Ok(file);
                }
            }
        }
        Some(format) if planned.keep_format => {
            match rewrite_file(planned, format, &analysis, map) {
                Ok(written) => written,
                Err(reason) => {
                    file.status = FileStatus::Failed { reason };
                    return Ok(file);
                }
            }
        }
        _ => match markdown_file(&analysis, map) {
            Ok(written) => written,
            Err(reason) => {
                file.status = FileStatus::Failed { reason };
                return Ok(file);
            }
        },
    };
    // A PDF written as Markdown leaves no PDF of an earlier run (kept with
    // `force`) under the name it would have had.
    if target.output != planned.output
        && let Err(err) = remove_stale_output(planned)
    {
        file.status = FileStatus::Failed {
            reason: format!("cannot remove the earlier output ({})", err.kind()),
        };
        return Ok(file);
    }
    // A write failure (full disk, permissions, a file in the way) only fails
    // this file; the run goes on.
    if let Err(RunError::Write { kind, .. }) = write_output(&target.output, &written.payload) {
        file.status = FileStatus::Failed {
            reason: format!("cannot write the output ({kind})"),
        };
        return Ok(file);
    }

    used.tokens.extend(written.tokens);
    used.blacked_out.extend(written.entities);
    file.counts = written.counts;
    file.removed = written.removed;
    file.blacked_out = written.blacked_out;
    // A PDF with black bars has no tokens: what its report shows of the
    // uncertain values must not add any to the map, nor show one.
    file.uncertain = uncertain_items(
        &analysis,
        if written.blacked_out {
            Mask::BlackedOut
        } else {
            Mask::Tokens(map)
        },
    );
    file.output = Some(target.relative_output);
    file.renamed_from = target.renamed_from;
    if file.renamed_from.is_some() {
        file.status = FileStatus::Renamed;
    } else if file.ocr_pages > 0 {
        file.status = FileStatus::Ocr;
    }
    Ok(file)
}

/// Where an output is written, and how its name came about.
struct Target {
    output: PathBuf,
    relative_output: PathBuf,
    renamed_from: Option<PathBuf>,
}

impl Target {
    fn planned(planned: &PlannedFile) -> Self {
        Self {
            output: planned.output.clone(),
            relative_output: planned.relative_output.clone(),
            renamed_from: planned.renamed_from.clone(),
        }
    }

    /// The Markdown name reserved for a PDF; the planned one if the plan has
    /// none (which only happens for a plan not made by this crate).
    fn fallback(planned: &PlannedFile) -> Self {
        match &planned.fallback {
            Some(fallback) => Self {
                output: fallback.output.clone(),
                relative_output: fallback.relative_output.clone(),
                renamed_from: fallback.renamed_from.clone(),
            },
            None => Self {
                output: planned.output.with_extension("md"),
                relative_output: planned.relative_output.with_extension("md"),
                renamed_from: planned.renamed_from.clone(),
            },
        }
    }
}

/// The output itself.
enum Payload {
    Bytes(Vec<u8>),
    /// Already written at this path next to the output; renamed into place.
    Staged(PathBuf),
}

/// An output ready to be written, and what it replaced.
struct Written {
    payload: Payload,
    counts: BTreeMap<Category, usize>,
    tokens: Vec<String>,
    /// What a PDF with bars blacked out, which has no tokens.
    entities: Vec<MapEntry>,
    removed: BTreeMap<Removed, usize>,
    /// A PDF with black bars.
    blacked_out: bool,
}

fn markdown_file(analysis: &Analysis, map: &mut TokenMap) -> Result<Written, String> {
    let output = apply(analysis, map).map_err(|err| err.to_string())?;
    Ok(Written {
        payload: Payload::Bytes(output.text.into_bytes()),
        counts: output.counts,
        tokens: output.tokens,
        entities: Vec::new(),
        removed: BTreeMap::new(),
        blacked_out: false,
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
        payload: Payload::Bytes(rewritten.bytes),
        counts: replaced.counts,
        tokens: replaced.tokens,
        entities: Vec::new(),
        removed: rewritten.removed,
        blacked_out: false,
    })
}

/// What was read of a PDF, to decide whether it can keep its format.
#[derive(Debug, Clone, Copy)]
struct PdfEvidence {
    /// Pages read with OCR.
    ocr_pages: usize,
    /// Pages that were not read at all: without text and without OCR, or
    /// that failed. A copy of the PDF would carry them unanalyzed.
    unread_pages: usize,
}

/// What became of a PDF that keeps its format.
enum PdfWritten {
    Pdf(Written),
    /// To be written as Markdown, for this reason.
    Markdown(MarkdownReason),
}

enum PdfFailure {
    Cancelled,
    Failed(String),
}

/// Redacts a PDF for an output that keeps its format, or says why it must be
/// written as Markdown. Nothing leaves `map`: a PDF has black bars and no
/// tokens, so its values never reach the map.
fn pdf_file(
    planned: &PlannedFile,
    analysis: &Analysis,
    evidence: PdfEvidence,
    map: &TokenMap,
    redactor: &PdfRedactor<'_>,
    cancel: &CancellationToken,
) -> Result<PdfWritten, PdfFailure> {
    // Pages read with OCR, or not read at all, cannot be copied: their
    // content was never analyzed, or only as far as the OCR could read it.
    if evidence.ocr_pages > 0 {
        return Ok(PdfWritten::Markdown(MarkdownReason::ScannedPages));
    }
    if evidence.unread_pages > 0 {
        return Ok(PdfWritten::Markdown(MarkdownReason::TextlessPages));
    }
    // The same decision as the Markdown output, on a copy of the map that is
    // dropped: only the places of the values are used, never their tokens.
    let mut scratch = map.clone();
    let replaced =
        replacements(analysis, &mut scratch).map_err(|err| PdfFailure::Failed(err.to_string()))?;
    let values: Vec<Range<usize>> = replaced.items.iter().map(|r| r.start..r.end).collect();
    let staging = temp_path(&planned.output);
    if let Some(parent) = planned.output.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        return Err(PdfFailure::Failed(format!(
            "cannot write the output ({})",
            err.kind()
        )));
    }
    let job = PdfJob {
        original: &planned.input,
        text: &analysis.text,
        values: &values,
        staging: &staging,
    };
    let outcome = redactor(&job, cancel);
    let (payload, removed) = match outcome {
        Ok(PdfOutcome::Redacted(pdf)) => (Payload::Bytes(pdf.bytes), pdf.removed),
        Ok(PdfOutcome::Staged { removed }) => (Payload::Staged(staging), removed),
        Ok(PdfOutcome::Markdown(reason)) => {
            let _ = fs::remove_file(&staging);
            return Ok(PdfWritten::Markdown(reason));
        }
        Err(err) => {
            let _ = fs::remove_file(&staging);
            return Err(match err {
                PdfRedactError::Cancelled => PdfFailure::Cancelled,
                other => PdfFailure::Failed(other.to_string()),
            });
        }
    };
    // The values blacked out, as the entities they would have been.
    let entities = replaced
        .tokens
        .iter()
        .filter_map(|token| scratch.get(token).cloned())
        .collect();
    Ok(PdfWritten::Pdf(Written {
        payload,
        counts: replaced.counts,
        tokens: Vec::new(),
        entities,
        removed,
        blacked_out: true,
    }))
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
    let tmp = temp_path(path);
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

/// A free, hidden path next to `path` for its temporary file.
///
/// A short, unique name: appending to the output name could exceed the file
/// system's name length limit when the output name is already long.
fn temp_path(path: &Path) -> PathBuf {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(".nemo-{}-{n}.tmp", std::process::id()))
}

/// Removes the file under the planned name of `planned`, left by an earlier
/// run. Never a directory, nor the input (which the plan already refuses as
/// an output, even through a link).
fn remove_stale_output(planned: &PlannedFile) -> io::Result<()> {
    let path = &planned.output;
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) if same_file::is_same_file(path, &planned.input).unwrap_or(false) => Ok(()),
        Ok(_) => fs::remove_file(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Writes an output atomically: bytes through a temporary file, or a file
/// that was already staged next to it by renaming it into place.
fn write_output(path: &Path, payload: &Payload) -> Result<(), RunError> {
    match payload {
        Payload::Bytes(bytes) => write_atomically(path, bytes),
        Payload::Staged(staged) => fs::rename(staged, path).map_err(|err| {
            let _ = fs::remove_file(staged);
            RunError::Write {
                path: path.to_path_buf(),
                kind: err.kind(),
            }
        }),
    }
}

/// How the replaced values show in the context of an uncertain one.
enum Mask<'a> {
    /// By their token, which the output has.
    Tokens(&'a mut TokenMap),
    /// By [`BLACKED_OUT_MARK`]: the output has bars and no tokens.
    BlackedOut,
}

fn uncertain_items(analysis: &Analysis, mut mask: Mask<'_>) -> Vec<UncertainItem> {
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
                context: context(text, &hits, hit, &mut mask),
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
/// replaced ones by their token (or by [`BLACKED_OUT_MARK`] for a PDF with
/// bars), uncertain ones (the target included) by `«?»`.
fn context(text: &str, hits: &[Hit], target: &Hit, mask: &mut Mask<'_>) -> String {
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
            match mask {
                Mask::Tokens(map) => {
                    out.push_str(&map.token_for(token_kind(hit), hit.category, &hit.value));
                }
                Mask::BlackedOut => out.push_str(BLACKED_OUT_MARK),
            }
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
