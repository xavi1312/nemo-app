//! PDF extraction with `pdf-extract` (pure Rust, no system libraries), page
//! by page so progress can be reported and cancellation checked.
//!
//! Only PDFs with a text layer are read by `pdf-extract`; the pages without
//! text (usually scans) are read by the caller's OCR when there is one, and
//! otherwise a PDF without any text is reported as needing OCR.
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

/// Reads the page at a 0-based index of a PDF that has no text, with OCR. `Ok(None)` means
/// the page could not be read and is skipped; an error stops the document.
pub(super) type ScannedPage<'a> = dyn FnMut(usize) -> Result<Option<String>, ExtractError> + 'a;

pub(super) fn extract(
    bytes: &[u8],
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    scanned: Option<&mut ScannedPage<'_>>,
) -> Result<(Raw, usize), ExtractError> {
    let mut doc = isolated(|| Document::load_mem(bytes))?.map_err(|_| corrupt())?;
    if isolated(|| doc.is_encrypted())? && isolated(|| doc.decrypt(""))?.is_err() {
        return Err(ExtractError::Encrypted);
    }
    let pages: Vec<u32> = isolated(|| doc.get_pages().keys().copied().collect())?;
    collect_pages(
        &pages,
        cancel,
        progress,
        |page| {
            let mut text = String::new();
            let result = isolated(|| {
                let mut output = PlainTextOutput::new(&mut text);
                output_doc_page(&doc, &mut output, page)
            });
            match result {
                Ok(Ok(())) => Some(text),
                _ => None,
            }
        },
        scanned,
    )
}

/// Extracts each page with `page_text`, checking cancellation and reporting
/// progress before every page. A page whose text is empty goes to `scanned`
/// when there is one. Pages that fail are skipped and counted; the document
/// only fails when it has pages and none of them could be read.
///
/// Also returns how many pages have no text and were not read with OCR
/// (there was no OCR): their empty text stays in the result, but a copy of
/// the document would carry them unanalyzed.
fn collect_pages(
    pages: &[u32],
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    mut page_text: impl FnMut(u32) -> Option<String>,
    mut scanned: Option<&mut ScannedPage<'_>>,
) -> Result<(Raw, usize), ExtractError> {
    let total = pages.len();
    let mut texts = Vec::with_capacity(total);
    let mut skipped = 0;
    let mut ocr_pages = 0;
    let mut textless = 0;
    for (index, &page) in pages.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(ExtractError::Cancelled);
        }
        progress.event(ProgressEvent::PageProgress {
            page: index + 1,
            total,
        });
        let Some(mut text) = page_text(page) else {
            skipped += 1;
            continue;
        };
        if text.trim().is_empty() && scanned.is_none() {
            textless += 1;
        }
        if text.trim().is_empty()
            && let Some(read) = scanned.as_deref_mut()
        {
            let outcome = read(index);
            progress.event(ProgressEvent::OcrPage {
                page: index + 1,
                total,
            });
            match outcome? {
                Some(ocr_text) => {
                    text = ocr_text;
                    ocr_pages += 1;
                }
                None => {
                    skipped += 1;
                    continue;
                }
            }
        }
        texts.push(text);
    }
    if total > 0 && skipped == total {
        return Err(corrupt());
    }
    let needs_ocr = scanned.is_none() && total > 0 && texts.iter().all(|t| t.trim().is_empty());
    let raw = Raw {
        text: texts.join("\n\n"),
        needs_ocr,
        skipped_parts: skipped,
        ocr_pages,
    };
    Ok((raw, textless))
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
        let (raw, _) = collect_pages(
            &[1, 2, 3],
            &CancellationToken::new(),
            &NoProgress,
            |page| (page != 2).then(|| format!("page {page}")),
            None,
        )
        .expect("other pages survive");
        assert_eq!(raw.text, "page 1\n\npage 3");
        assert_eq!(raw.skipped_parts, 1);
        assert!(!raw.needs_ocr);
    }

    #[test]
    fn a_document_whose_pages_all_fail_is_corrupt() {
        let result = collect_pages(
            &[1, 2],
            &CancellationToken::new(),
            &NoProgress,
            |_| None,
            None,
        );
        assert!(matches!(
            result,
            Err(ExtractError::Corrupt { format: "pdf" })
        ));
    }

    #[test]
    fn a_document_without_pages_is_empty_not_corrupt() {
        let (raw, _) = collect_pages(&[], &CancellationToken::new(), &NoProgress, |_| None, None)
            .expect("empty");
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

    /// Text of pages 1 and 3; page 2 has none (a scan).
    fn mixed_page_text(page: u32) -> Option<String> {
        Some(if page == 2 {
            "  \n".to_owned()
        } else {
            format!("text {page}")
        })
    }

    #[test]
    fn only_pages_without_text_go_to_ocr_and_keep_their_order() {
        let mut asked = Vec::new();
        let mut scan = |index: usize| -> Result<Option<String>, ExtractError> {
            asked.push(index);
            Ok(Some(format!("scanned {}", index + 1)))
        };
        let (raw, _) = collect_pages(
            &[1, 2, 3],
            &CancellationToken::new(),
            &NoProgress,
            mixed_page_text,
            Some(&mut scan),
        )
        .expect("extracts");
        assert_eq!(raw.text, "text 1\n\nscanned 2\n\ntext 3");
        assert_eq!(raw.ocr_pages, 1);
        assert_eq!(raw.skipped_parts, 0);
        assert!(!raw.needs_ocr);
        assert_eq!(asked, [1]);
    }

    #[test]
    fn pages_without_text_that_were_not_read_are_counted() {
        let (raw, textless) = collect_pages(
            &[1, 2, 3],
            &CancellationToken::new(),
            &NoProgress,
            mixed_page_text,
            None,
        )
        .expect("extracts");
        assert_eq!(textless, 1);
        assert_eq!(raw.ocr_pages, 0);
        let (_, none) = collect_pages(
            &[1, 3],
            &CancellationToken::new(),
            &NoProgress,
            mixed_page_text,
            None,
        )
        .expect("extracts");
        assert_eq!(none, 0);
    }

    #[test]
    fn pages_read_with_ocr_are_not_counted_as_without_text() {
        let mut scan = |_: usize| -> Result<Option<String>, ExtractError> { Ok(Some("s".into())) };
        let (raw, textless) = collect_pages(
            &[1, 2, 3],
            &CancellationToken::new(),
            &NoProgress,
            mixed_page_text,
            Some(&mut scan),
        )
        .expect("extracts");
        assert_eq!(raw.ocr_pages, 1);
        assert_eq!(textless, 0);
    }

    #[test]
    fn without_ocr_a_mixed_pdf_keeps_its_empty_pages_and_is_not_needs_ocr() {
        let (raw, _) = collect_pages(
            &[1, 2, 3],
            &CancellationToken::new(),
            &NoProgress,
            mixed_page_text,
            None,
        )
        .expect("extracts");
        assert_eq!(raw.text, "text 1\n\n  \n\n\ntext 3");
        assert_eq!(raw.ocr_pages, 0);
        assert!(!raw.needs_ocr);
    }

    #[test]
    fn a_pdf_with_only_empty_pages_needs_ocr_without_it_and_not_with_it() {
        let empty = |_| Some(String::new());
        let (without, _) =
            collect_pages(&[1, 2], &CancellationToken::new(), &NoProgress, empty, None)
                .expect("extracts");
        assert!(without.needs_ocr);
        assert_eq!(without.ocr_pages, 0);

        let mut scan = |_: usize| -> Result<Option<String>, ExtractError> { Ok(Some("x".into())) };
        let (with, _) = collect_pages(
            &[1, 2],
            &CancellationToken::new(),
            &NoProgress,
            empty,
            Some(&mut scan),
        )
        .expect("extracts");
        assert!(!with.needs_ocr);
        assert_eq!(with.ocr_pages, 2);
    }

    #[test]
    fn a_page_that_fails_ocr_is_skipped_and_counted() {
        let mut scan = |index: usize| -> Result<Option<String>, ExtractError> {
            Ok((index != 1).then(|| "ok".to_owned()))
        };
        let (raw, _) = collect_pages(
            &[1, 2, 3],
            &CancellationToken::new(),
            &NoProgress,
            |_| Some(String::new()),
            Some(&mut scan),
        )
        .expect("extracts");
        assert_eq!(raw.skipped_parts, 1);
        assert_eq!(raw.ocr_pages, 2);
    }

    #[test]
    fn a_pdf_whose_pages_all_fail_ocr_is_corrupt() {
        let mut scan = |_: usize| -> Result<Option<String>, ExtractError> { Ok(None) };
        let result = collect_pages(
            &[1, 2],
            &CancellationToken::new(),
            &NoProgress,
            |_| Some(String::new()),
            Some(&mut scan),
        );
        assert!(matches!(
            result,
            Err(ExtractError::Corrupt { format: "pdf" })
        ));
    }

    #[test]
    fn a_model_that_does_not_load_stops_the_document() {
        let mut scan = |_: usize| -> Result<Option<String>, ExtractError> {
            Err(ExtractError::OcrModel {
                reason: "x".to_owned(),
            })
        };
        let result = collect_pages(
            &[1],
            &CancellationToken::new(),
            &NoProgress,
            |_| Some(String::new()),
            Some(&mut scan),
        );
        assert!(matches!(result, Err(ExtractError::OcrModel { .. })));
    }

    #[test]
    fn every_page_read_with_ocr_emits_page_and_ocr_progress() {
        use std::sync::Mutex;

        struct Events(Mutex<Vec<ProgressEvent>>);
        impl ProgressSink for Events {
            fn event(&self, event: ProgressEvent) {
                self.0.lock().expect("lock").push(event);
            }
        }
        let events = Events(Mutex::new(Vec::new()));
        let mut scan = |_: usize| -> Result<Option<String>, ExtractError> { Ok(Some("s".into())) };
        collect_pages(
            &[1, 2],
            &CancellationToken::new(),
            &events,
            mixed_page_text,
            Some(&mut scan),
        )
        .expect("extracts");
        assert_eq!(
            *events.0.lock().expect("lock"),
            [
                ProgressEvent::PageProgress { page: 1, total: 2 },
                ProgressEvent::PageProgress { page: 2, total: 2 },
                ProgressEvent::OcrPage { page: 2, total: 2 },
            ]
        );
    }
}
