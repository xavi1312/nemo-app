//! OS-facing helpers shared by the Nemo binaries (the CLI and the GUI):
//! PDF extraction in an isolated process, the Markdown report, the NER and OCR
//! model location and loading, the map lock, reverting and the clock.
//!
//! This crate never opens network connections, except the `net` module, the
//! model downloads of `models` and the GUI update of `app_update`, which exist
//! only with the `updater` feature, and
//! it never prints detected values. `nemo-core` stays free of environment variables, process spawning
//! and terminal I/O; whatever needs them lives here.
//!
//! Every binary that uses [`worker::extract`] must dispatch the hidden
//! `extract-worker <path> [--ocr-model <dir>]` arguments to [`worker_main`] at the start of `main`,
//! because the parent re-runs its own executable with it. The same goes for
//! [`redact()`], which re-runs it with `redact-worker <original> <staging>`
//! for [`redact_worker_main`].

pub mod app_update;
pub mod clock;
pub mod map;
pub mod model_dir;
pub mod models;
pub mod ner;
#[cfg(feature = "updater")]
pub mod net;
pub mod ocr;
pub mod package;
pub mod redact;
pub mod report;
pub mod revert;
pub mod terms;
pub mod worker;

pub use clock::utc_now;
pub use map::{MapError, MapTarget, PendingMap, check_map_location, display_input, prepare_map};
pub use model_dir::{ner_model_dir, ocr_model_dir};
pub use ner::{NerError, NerState, attach};
pub use ocr::{OcrAttachError, OcrRuntime, OcrState, attach as attach_ocr};
pub use redact::{redact, redact_worker_main};
pub use report::{Header, render};
pub use terms::{
    TermsError, check_terms_location, exclude_from_plan, load_terms, prepare_terms, save_entries,
};
pub use worker::{Limits, extract, worker_main};
