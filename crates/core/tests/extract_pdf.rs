//! PDF extraction tests. PDFs are built in memory; every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::sync::Mutex;

use nemo_core::{
    CancellationToken, ExtractError, Extracted, Format, NoProgress, ProgressEvent, ProgressSink,
    extract_bytes,
};

/// Builds a minimal PDF with one page per entry. Each page holds the given
/// lines in Helvetica (WinAnsi; use octal escapes such as `\351` for é), or
/// no text at all when the list is empty, like a scanned page.
fn pdf(pages: &[&[&str]]) -> Vec<u8> {
    let page_count = pages.len();
    let font_id = 3 + 2 * page_count;
    let mut objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {page_count} >>",
            (0..page_count)
                .map(|i| format!("{} 0 R", 3 + 2 * i))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    ];
    for (i, lines) in pages.iter().enumerate() {
        let content_id = 4 + 2 * i;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_id} 0 R \
             /Resources << /Font << /F1 {font_id} 0 R >> >> >>"
        ));
        let mut stream = String::new();
        if !lines.is_empty() {
            stream.push_str("BT /F1 12 Tf 72 720 Td 14 TL ");
            for line in *lines {
                stream.push_str(&format!("({line}) Tj T* "));
            }
            stream.push_str("ET");
        }
        objects.push(format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }
    objects.push(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
    );

    let mut out: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn extract(bytes: &[u8]) -> Result<Extracted, ExtractError> {
    extract_bytes(Format::Pdf, bytes, &CancellationToken::new(), &NoProgress)
}

#[test]
fn text_pdf_is_extracted() {
    let bytes = pdf(&[&["Paciente: Ana P\\351rez", "DNI 12345678Z"]]);
    let out = extract(&bytes).expect("extracts");
    assert!(!out.needs_ocr);
    assert!(
        out.text.contains("Paciente: Ana Pérez"),
        "got {:?}",
        out.text
    );
    assert!(out.text.contains("DNI 12345678Z"), "got {:?}", out.text);
}

#[test]
fn pages_are_extracted_in_order() {
    let bytes = pdf(&[&["Primera"], &["Segunda"]]);
    let text = extract(&bytes).expect("extracts").text;
    let first = text.find("Primera").expect("first page");
    let second = text.find("Segunda").expect("second page");
    assert!(first < second, "got {text:?}");
}

#[test]
fn pdf_without_text_needs_ocr() {
    let out = extract(&pdf(&[&[], &[]])).expect("extracts");
    assert!(out.needs_ocr);
    assert_eq!(out.text, "");
}

#[test]
fn one_page_with_text_is_enough_to_skip_ocr() {
    let out = extract(&pdf(&[&[], &["Texto"]])).expect("extracts");
    assert!(!out.needs_ocr);
}

#[test]
fn pages_without_text_are_counted_when_nothing_read_them() {
    let out = extract(&pdf(&[&["Texto"], &[], &["Otro"], &[]])).expect("extracts");
    assert_eq!(out.textless_pages, 2);
    assert_eq!(out.ocr_pages, 0);
    assert_eq!(
        extract(&pdf(&[&["Texto"], &["Otro"]]))
            .expect("ok")
            .textless_pages,
        0
    );
}

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<ProgressEvent>>,
    cancel_on_first: Option<CancellationToken>,
}

impl ProgressSink for Recorder {
    fn event(&self, event: ProgressEvent) {
        if let Ok(mut events) = self.events.lock() {
            events.push(event);
        }
        if let Some(token) = &self.cancel_on_first {
            token.cancel();
        }
    }
}

#[test]
fn progress_is_reported_per_page() {
    let recorder = Recorder::default();
    extract_bytes(
        Format::Pdf,
        &pdf(&[&["a"], &["b"]]),
        &CancellationToken::new(),
        &recorder,
    )
    .expect("extracts");
    let events = recorder.events.lock().expect("lock").clone();
    assert_eq!(
        events,
        [
            ProgressEvent::PageProgress { page: 1, total: 2 },
            ProgressEvent::PageProgress { page: 2, total: 2 },
        ]
    );
}

#[test]
fn cancellation_is_checked_between_pages() {
    let token = CancellationToken::new();
    let recorder = Recorder {
        cancel_on_first: Some(token.clone()),
        ..Recorder::default()
    };
    let err = extract_bytes(Format::Pdf, &pdf(&[&["a"], &["b"]]), &token, &recorder)
        .expect_err("cancelled");
    assert!(matches!(err, ExtractError::Cancelled));
    assert_eq!(recorder.events.lock().expect("lock").len(), 1);
}

#[test]
fn garbage_is_corrupt() {
    let err = extract(b"%PDF-1.4\nnot really a pdf").expect_err("corrupt");
    assert!(matches!(err, ExtractError::Corrupt { format: "pdf" }));
}
