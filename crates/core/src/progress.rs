//! Progress reporting and cancellation for long operations.
//!
//! Interfaces (the CLI, the future GUI) pass a [`ProgressSink`] to receive
//! events and a [`CancellationToken`] to stop work between files or pages.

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

/// An event emitted while work progresses. Never carries detected values.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProgressEvent {
    /// A page of a paged document (PDF) is about to be extracted. 1-based.
    PageProgress { page: usize, total: usize },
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
