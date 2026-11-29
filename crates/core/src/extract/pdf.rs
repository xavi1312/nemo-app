//! PDF extraction with `pdf-extract` (pure Rust, no system libraries), page
//! by page so progress can be reported and cancellation checked.
//!
//! Only PDFs with a text layer are supported; one without any text (usually
//! a scan) is reported as needing OCR.
//!
//! Every call into `pdf-extract`/`lopdf` runs under `catch_unwind`, because
//! they may panic on malformed files: a bad file, or a bad page, must fail on
//! its own. A caught panic still goes through the process panic hook, which
//! by default prints its message; embedders must install a silent hook (see
//! [`crate::extract::extract_bytes`]).
//!
//! Known limitation: `lopdf` inflates streams without a size limit, so a PDF
//! built to decompress to gigabytes can exhaust memory, which no in-process
//! guard can catch. Callers that process untrusted batches should extract
//! PDFs in a separate process with a time limit and a cap on its output (the
//! CLI does).

use std::panic::{AssertUnwindSafe, catch_unwind};

use pdf_extract::{Document, PlainTextOutput, output_doc_page};

use super::{ExtractError, Raw};
use crate::progress::{CancellationToken, ProgressEvent, ProgressSink};

const FORMAT: &str = "pdf";

pub(super) fn extract(
    bytes: &[u8],
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Raw, ExtractError> {
    let mut doc = isolated(|| Document::load_mem(bytes))?.map_err(|_| corrupt())?;
    if isolated(|| doc.is_encrypted())? && isolated(|| doc.decrypt(""))?.is_err() {
        return Err(ExtractError::Encrypted);
    }
    let pages: Vec<u32> = isolated(|| doc.get_pages().keys().copied().collect())?;
    collect_pages(&pages, cancel, progress, |page| {
        let mut text = String::new();
        let result = isolated(|| {
            let mut output = PlainTextOutput::new(&mut text);
            output_doc_page(&doc, &mut output, page)
        });
        match result {
            Ok(Ok(())) => Some(text),
            _ => None,
        }
    })
}

/// Extracts each page with `page_text`, checking cancellation and reporting
/// progress before every page. Pages that fail are skipped and counted; the
/// document only fails when it has pages and none of them could be read.
fn collect_pages(
    pages: &[u32],
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    mut page_text: impl FnMut(u32) -> Option<String>,
) -> Result<Raw, ExtractError> {
    let total = pages.len();
    let mut texts = Vec::with_capacity(total);
    let mut skipped = 0;
    for (index, &page) in pages.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(ExtractError::Cancelled);
        }
        progress.event(ProgressEvent::PageProgress {
            page: index + 1,
            total,
        });
        match page_text(page) {
            Some(text) => texts.push(text),
            None => skipped += 1,
        }
    }
    if total > 0 && skipped == total {
        return Err(corrupt());
    }
    let needs_ocr = total > 0 && texts.iter().all(|t| t.trim().is_empty());
    Ok(Raw {
        text: texts.join("\n\n"),
        needs_ocr,
        skipped_parts: skipped,
    })
}

/// Runs `f`, turning a panic into a corrupt-file error.
fn isolated<T>(f: impl FnOnce() -> T) -> Result<T, ExtractError> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| corrupt())
}

fn corrupt() -> ExtractError {
    ExtractError::Corrupt { format: FORMAT }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progress::NoProgress;

    #[test]
    fn a_failing_page_is_skipped_and_counted() {
        let raw = collect_pages(&[1, 2, 3], &CancellationToken::new(), &NoProgress, |page| {
            (page != 2).then(|| format!("page {page}"))
        })
        .expect("other pages survive");
        assert_eq!(raw.text, "page 1\n\npage 3");
        assert_eq!(raw.skipped_parts, 1);
        assert!(!raw.needs_ocr);
    }

    #[test]
    fn a_document_whose_pages_all_fail_is_corrupt() {
        let result = collect_pages(&[1, 2], &CancellationToken::new(), &NoProgress, |_| None);
        assert!(matches!(
            result,
            Err(ExtractError::Corrupt { format: "pdf" })
        ));
    }

    #[test]
    fn a_document_without_pages_is_empty_not_corrupt() {
        let raw =
            collect_pages(&[], &CancellationToken::new(), &NoProgress, |_| None).expect("empty");
        assert_eq!(raw.text, "");
        assert!(!raw.needs_ocr);
    }

    #[test]
    fn a_panic_becomes_a_corrupt_error() {
        let result: Result<(), _> = isolated(|| panic!("boom"));
        assert!(matches!(
            result,
            Err(ExtractError::Corrupt { format: "pdf" })
        ));
    }
}
