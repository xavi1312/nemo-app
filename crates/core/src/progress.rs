//! Progress reporting and cancellation for long operations.
//!
//! Interfaces (the CLI, the future GUI) pass a [`ProgressSink`] to receive
//! events and a [`CancellationToken`] to stop work between files, pages or
//! model windows.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Shared flag checked between files and between pages. Cloning shares it.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks every operation holding this token to stop as soon as possible.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// An event emitted while work progresses. Never carries detected values:
/// paths are relative input paths and errors describe the failure only.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProgressEvent {
    /// A file is about to be processed. `index` is 1-based.
    FileStarted {
        index: usize,
        total: usize,
        path: PathBuf,
    },
    /// A page of a paged document (PDF) is about to be extracted. 1-based.
    PageProgress { page: usize, total: usize },
    /// A page of a PDF or image without text was just read with OCR (or the
    /// attempt failed); the next page is about to start. 1-based. Emitted
    /// after `PageProgress` for that page, so a slow OCR run still shows life.
    OcrPage { page: usize, total: usize },
    /// Named-entity recognition finished `done` of the `total` windows of
    /// the current file.
    DetectionProgress { done: usize, total: usize },
    /// A file was processed (written, or found to need OCR).
    FileFinished {
        path: PathBuf,
        replaced: usize,
        uncertain: usize,
    },
    /// A file failed or was skipped; the run goes on with the next one.
    FileFailed { path: PathBuf, error: String },
}

/// Receives progress events. Implementations must be cheap: they are called
/// from the worker thread.
pub trait ProgressSink: Send + Sync {
    fn event(&self, event: ProgressEvent);
}

/// A sink that ignores every event.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn event(&self, _event: ProgressEvent) {}
}
