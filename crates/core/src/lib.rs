//! Core library for `nemo`: detection, substitution, map and report.
//!
//! This crate performs no terminal I/O, reads no environment variables and
//! never opens network connections.

pub mod detect;
pub mod extract;
pub mod manual;
pub mod map_file;
pub mod plan;
pub mod progress;
pub mod review;
pub mod run;
pub mod substitute;
pub mod text;
pub mod validate;

pub use age::secrecy::SecretString;
pub use detect::{
    Category, Confidence, DetectError, Detector, Hit, NAME_THRESHOLD, RuleSet, resolve_overlaps,
};
pub use extract::{ExtractError, Extracted, Format, decode_text, extract_bytes, extract_file};
pub use manual::{MANUAL_RULE, ManualHitError, Occurrences, find_occurrences};
pub use map_file::{LoadedMap, MapError, load_map, save_map};
pub use plan::{
    Plan, PlanError, PlannedFile, REPORT_FILE, collect_files, plan, relative_to, resolve_path,
};
pub use progress::{CancellationToken, NoProgress, ProgressEvent, ProgressSink};
pub use review::{
    Decision, Location, ReviewValue, ValueId, commit_decisions, default_decision, preview_tokens,
    replaced_by_default, review_values,
};
pub use run::{
    Analyzed, ApplyError, Extractor, FileAnalysis, FileReport, FileStatus, Report, RunError,
    StatusCounts, UNCERTAIN_MARK, UncertainItem, analyze_plan, apply_plan, ready_analyses,
    ready_indices, run, set_ready_analyses, write_atomically,
};
pub use substitute::{
    Analysis, MapEntry, Output, Reverted, SubstituteError, TokenMap, analyze_text, apply, revert,
    token_kind,
};
