//! Core library for `nemo`: detection, substitution, map and report.
//!
//! This crate performs no terminal I/O, reads no environment variables and
//! never opens network connections.

pub mod detect;
pub mod extract;
pub mod manual;
pub mod map_file;
#[cfg(feature = "ocr")]
pub mod ocr;
pub mod plan;
pub mod progress;
pub mod review;
mod rewrite;
pub mod run;
pub mod substitute;
pub mod terms;
pub mod text;
pub mod validate;

// `ner` enables the optional `tract-onnx`, but only its macOS Intel engine
// uses it; this keeps the unused-dependency lint quiet elsewhere.
#[cfg(all(
    feature = "ner",
    not(feature = "ocr"),
    not(all(target_os = "macos", target_arch = "x86_64"))
))]
use tract_onnx as _;

pub use age::secrecy::SecretString;
pub use detect::{
    Category, Confidence, DetectError, Detector, Hit, NAME_THRESHOLD, RuleSet, resolve_overlaps,
};
pub use extract::{
    ExtractError, Extracted, Format, IMAGE_WITHOUT_OCR, decode_text, extract_bytes, extract_file,
};
#[cfg(feature = "ocr")]
pub use extract::{extract_bytes_ocr, extract_file_ocr};
pub use manual::{MANUAL_RULE, ManualHitError, Occurrences, find_occurrences};
pub use map_file::{LoadedMap, MapError, load_map, save_map};
pub use plan::{
    OutputMode, Plan, PlanError, PlannedFile, PlannedOutput, REPORT_FILE, collect_files,
    output_extension, plan, plan_with_mode, relative_to, resolve_path, rewritable,
};
pub use progress::{CancellationToken, NoProgress, ProgressEvent, ProgressSink};
pub use review::{
    Decision, Location, ReviewValue, ValueId, commit_decisions, default_decision, preview_tokens,
    replaced_by_default, review_values,
};
pub use rewrite::{MarkdownReason, RedactError, RedactedPdf, Redaction, Removed, redact_pdf};
pub use run::{
    Analyzed, ApplyError, BLACKED_OUT_MARK, Extractor, FileAnalysis, FileReport, FileStatus,
    PdfJob, PdfOutcome, PdfRedactError, PdfRedactor, Report, RunError, StatusCounts,
    UNCERTAIN_MARK, UncertainItem, analyze_plan, apply_plan, apply_plan_with, ready_analyses,
    ready_indices, redact_pdf_in_process, run, run_with, set_ready_analyses, write_atomically,
};
pub use substitute::{
    Analysis, MapEntry, Output, Reverted, SubstituteError, TokenMap, analyze_text, apply, revert,
    token_kind,
};
pub use terms::{
    KEEP_REASON, MAX_TERMS, MAX_TERMS_BYTES, TERMS_RULE, TermEntry, TermList, TermListError,
    TermStats, add_entries, is_kept,
};
