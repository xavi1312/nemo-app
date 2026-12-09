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
use crate::substitute::{Analysis, TokenMap, analyze_text, apply, token_kind};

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
    /// Detections left in the text for the user to review.
    pub uncertain: Vec<UncertainItem>,
    /// Output path this file would have had without a name collision.
    pub renamed_from: Option<PathBuf>,
    /// PDF pages or sheets that could not be read.
    pub skipped_parts: usize,
    /// Pages (of a PDF, a TIFF, or one image) that were read with OCR.
    pub ocr_pages: usize,
    pub format: Option<Format>,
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

/// Processes every file of `plan` in order, sharing `map` so tokens stay
/// coherent across files.
pub fn run(
    plan: &Plan,
    detector: &Detector,
    map: &mut TokenMap,
    extractor: &Extractor<'_>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Report, RunError> {
    let total = plan.files.len();
    let mut files = Vec::with_capacity(total);
    let mut used_tokens: BTreeSet<String> = BTreeSet::new();
    for (index, planned) in plan.files.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        progress.event(ProgressEvent::FileStarted {
            index: index + 1,
            total,
            path: planned.relative_input.clone(),
        });
        let file = process_file(
            planned,
            detector,
            map,
            extractor,
            cancel,
            progress,
            &mut used_tokens,
        )?;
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
        files.push(file);
    }

    let mut distinct = BTreeMap::new();
    for token in &used_tokens {
        if let Some(entry) = map.get(token) {
            *distinct.entry(entry.category).or_insert(0) += 1;
        }
    }
    Ok(Report {
        version: env!("CARGO_PKG_VERSION"),
        files,
        distinct,
    })
}

fn process_file(
    planned: &PlannedFile,
    detector: &Detector,
    map: &mut TokenMap,
    extractor: &Extractor<'_>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    used_tokens: &mut BTreeSet<String>,
) -> Result<FileReport, RunError> {
    let format = Format::from_path(&planned.input);
    let mut file = FileReport {
        input: planned.relative_input.clone(),
        output: None,
        status: FileStatus::Ok,
        counts: BTreeMap::new(),
        uncertain: Vec::new(),
        renamed_from: planned.renamed_from.clone(),
        skipped_parts: 0,
        ocr_pages: 0,
        format,
    };
    if format.is_none() {
        file.status = FileStatus::Skipped {
            reason: unsupported_reason(&planned.input),
        };
        return Ok(file);
    }

    let extracted = match extractor(&planned.input, cancel, progress) {
        Ok(extracted) => extracted,
        Err(ExtractError::Cancelled) => return Err(RunError::Cancelled),
        Err(err @ ExtractError::OcrNotAvailable) => {
            file.status = FileStatus::Skipped {
                reason: err.to_string(),
            };
            return Ok(file);
        }
        Err(err) => {
            file.status = FileStatus::Failed {
                reason: err.to_string(),
            };
            return Ok(file);
        }
    };
    file.skipped_parts = extracted.skipped_parts;
    file.ocr_pages = extracted.ocr_pages;
    if extracted.needs_ocr {
        file.status = FileStatus::NeedsOcr;
        return Ok(file);
    }

    let analysis = match analyze_text(detector, &extracted.text, cancel, progress) {
        Ok(analysis) => analysis,
        Err(DetectError::Cancelled) => return Err(RunError::Cancelled),
        Err(err) => {
            file.status = FileStatus::Failed {
                reason: err.to_string(),
            };
            return Ok(file);
        }
    };
    let output = match apply(&analysis, map) {
        Ok(output) => output,
        Err(err) => {
            file.status = FileStatus::Failed {
                reason: err.to_string(),
            };
            return Ok(file);
        }
    };
    // A write failure (full disk, permissions, a file in the way) only fails
    // this file; the run goes on.
    if let Err(RunError::Write { kind, .. }) = write_atomically(&planned.output, &output.text) {
        file.status = FileStatus::Failed {
            reason: format!("cannot write the output ({kind})"),
        };
        return Ok(file);
    }

    used_tokens.extend(output.tokens);
    file.counts = output.counts;
    file.uncertain = uncertain_items(&analysis, map);
    file.output = Some(planned.relative_output.clone());
    if planned.renamed_from.is_some() {
        file.status = FileStatus::Renamed;
    } else if file.ocr_pages > 0 {
        file.status = FileStatus::Ocr;
    }
    Ok(file)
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
        .filter(|h| h.confidence == Confidence::Low)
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
