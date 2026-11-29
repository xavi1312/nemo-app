//! PDF extraction with `pdf-extract` (pure Rust, no system libraries), page
//! by page so progress can be reported and cancellation checked.
//!
//! Only PDFs with a text layer are supported; one without any text (usually
//! a scan) is reported as needing OCR.

use std::panic::{AssertUnwindSafe, catch_unwind};

use pdf_extract::{Document, PlainTextOutput, output_doc_page};

use super::ExtractError;
use crate::progress::{CancellationToken, ProgressEvent, ProgressSink};

const FORMAT: &str = "pdf";

/// Returns the text of every page and whether the document needs OCR.
pub(super) fn extract(
    bytes: &[u8],
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<(String, bool), ExtractError> {
    // pdf-extract and lopdf may panic on malformed files; a bad file must
    // fail on its own, never abort the run.
    let mut doc = catch_unwind(|| Document::load_mem(bytes))
        .map_err(|_| corrupt())?
        .map_err(|_| corrupt())?;
    if doc.is_encrypted() && doc.decrypt("").is_err() {
        return Err(ExtractError::Encrypted);
    }

    let pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    let total = pages.len();
    let mut texts = Vec::with_capacity(total);
    for (index, page) in pages.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(ExtractError::Cancelled);
        }
        progress.event(ProgressEvent::PageProgress {
            page: index + 1,
            total,
        });
        let mut text = String::new();
        let result = catch_unwind(AssertUnwindSafe(|| {
            let mut output = PlainTextOutput::new(&mut text);
            output_doc_page(&doc, &mut output, page)
        }));
        match result {
            Ok(Ok(())) => texts.push(text),
            Ok(Err(_)) | Err(_) => return Err(corrupt()),
        }
    }

    let needs_ocr = total > 0 && texts.iter().all(|t| t.trim().is_empty());
    Ok((texts.join("\n\n"), needs_ocr))
}

fn corrupt() -> ExtractError {
    ExtractError::Corrupt { format: FORMAT }
}
