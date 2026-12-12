//! Redacting a PDF in its own format (see `SPEC.md` › «Salida en el formato
//! original»): the glyphs of each value are removed from the page content and
//! a black bar of the same size is drawn in their place. Nothing is written
//! that was not analyzed: a PDF Nemo cannot redact safely comes out as
//! Markdown instead, with the reason.
//!
//! How it works:
//!
//! 1. Each page is checked ([`content::plan`]): content streams it cannot
//!    decode, text drawn with operators the extractor does not read, text in
//!    the Form XObjects they draw and fonts whose codes cannot be split all
//!    send the PDF to Markdown.
//! 2. The text is read again exactly like the extractor reads it, with the
//!    character code each character comes from ([`read`]); it must be the
//!    analyzed text.
//! 3. The codes of each value are removed from their strings and replaced
//!    with a `TJ` adjustment of the same advance, and a bar is drawn over
//!    them, one per line ([`content::rewrite`]).
//! 4. A new document is built with only what draws the pages ([`build`]);
//!    the rest (metadata, annotations, forms, bookmarks, attachments,
//!    scripts, images, structure…) is left behind and counted.
//! 5. The output is read again: its text must be the analyzed text without
//!    the removed characters.

mod build;
mod content;
mod fonts;
mod objects;
mod read;

use std::collections::BTreeMap;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};

use pdf_extract::{Document, ObjectId};

use super::Removed;
use super::source::Sink;

/// A redacted PDF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactedPdf {
    pub bytes: Vec<u8>,
    /// What was removed, per kind. Kinds with nothing removed are absent.
    pub removed: BTreeMap<Removed, usize>,
}

/// What a PDF becomes with `--keep-format`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Redaction {
    Pdf(RedactedPdf),
    /// The PDF cannot be redacted safely and is written as Markdown.
    Markdown(MarkdownReason),
}

/// Why a PDF is written as Markdown with `--keep-format`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MarkdownReason {
    /// Some page was read with OCR.
    ScannedPages,
    /// Some page has no text and was not read (no OCR).
    TextlessPages,
    /// Text in a font whose glyph codes cannot be split (Type3, unknown
    /// composite encodings).
    Font,
    /// Text drawn with an operator the extractor does not read (`'`, `"`).
    TextOperator,
    /// Text inside a Form XObject or tiling pattern the pages draw (one
    /// nothing draws is left behind).
    FormXObject,
    /// A content stream with a compression Nemo cannot read.
    Compression,
    /// Glyphs that do not read as text (a font without `ToUnicode`, or codes
    /// that map to no printable character): they would be drawn unanalyzed.
    UnreadableText,
    /// The text read for redaction is not the analyzed text.
    Mismatch,
}

impl MarkdownReason {
    /// The reason for the report, without document content.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ScannedPages => "it has scanned pages",
            Self::TextlessPages => "it has pages without text",
            Self::Font => "it uses a font Nemo cannot redact",
            Self::TextOperator => "it draws text in a way Nemo does not read",
            Self::FormXObject => "it has text inside a reusable drawing",
            Self::Compression => "it uses a compression Nemo cannot read",
            Self::UnreadableText => "it has text Nemo cannot read",
            Self::Mismatch => "its text could not be matched for redaction",
        }
    }
}

/// Why a PDF could not be redacted or written. Messages never include
/// document content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RedactError {
    #[error("cannot read this pdf file")]
    Corrupt,
    #[error("this pdf file is protected by a password")]
    Encrypted,
    #[error("cannot build the redacted pdf file")]
    Build,
}

/// Redacts `original`, whose analyzed text is `text`, blacking out each of
/// `values` (byte ranges of `text`, sorted and not overlapping).
///
/// Runs `lopdf` on the whole file, so callers outside tests run it in a child
/// process (see `SPEC.md` › «Decisiones de la CLI»).
pub fn redact_pdf(
    original: &[u8],
    text: &str,
    values: &[Range<usize>],
) -> Result<Redaction, RedactError> {
    let Ok(Ok(mut doc)) = isolated(|| Document::load_mem(original)) else {
        return Err(RedactError::Corrupt);
    };
    // `lopdf` opens files encrypted with an empty password by itself.
    let mut encrypted = doc.was_encrypted();
    if doc.is_encrypted() {
        if !matches!(isolated(|| doc.decrypt("")), Ok(Ok(()))) {
            return Err(RedactError::Encrypted);
        }
        encrypted = true;
    }
    // A panic in the PDF library means the file cannot be redacted safely.
    let outcome = isolated(|| redact(&doc, text, values, encrypted))
        .unwrap_or(Err(Stop::Markdown(MarkdownReason::Mismatch)));
    match outcome {
        Ok(pdf) => Ok(Redaction::Pdf(pdf)),
        Err(Stop::Markdown(reason)) => Ok(Redaction::Markdown(reason)),
        Err(Stop::Error(err)) => Err(err),
    }
}

/// Why redaction stopped.
enum Stop {
    Markdown(MarkdownReason),
    Error(RedactError),
}

impl From<MarkdownReason> for Stop {
    fn from(reason: MarkdownReason) -> Self {
        Self::Markdown(reason)
    }
}

impl From<RedactError> for Stop {
    fn from(err: RedactError) -> Self {
        Self::Error(err)
    }
}

fn redact(
    doc: &Document,
    text: &str,
    values: &[Range<usize>],
    encrypted: bool,
) -> Result<RedactedPdf, Stop> {
    let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
    let mut builder = build::Builder::new(doc);
    let mut plans = Vec::with_capacity(pages.len());
    for &page in &pages {
        plans.push(content::plan(doc, page, &mut builder)?);
    }
    let reading = read::read(doc).ok_or(MarkdownReason::Mismatch)?;
    if reading.unreadable {
        return Err(MarkdownReason::UnreadableText.into());
    }
    if reading.text.text() != text || reading.pages.len() != pages.len() {
        return Err(MarkdownReason::Mismatch.into());
    }
    let marks = read::marks(&reading, values)?;
    let mut built = Vec::with_capacity(pages.len());
    for ((plan, page), page_marks) in plans.into_iter().zip(&reading.pages).zip(&marks) {
        let content = content::rewrite(doc, &plan, page, page_marks, &mut builder)?;
        built.push((plan.new_resources, content));
    }
    let (bytes, removed) = builder.finish(&pages, built, encrypted)?;
    check(&bytes, &read::kept_text(&reading, &marks))?;
    Ok(RedactedPdf { bytes, removed })
}

/// Reads the output like the extractor: its text, ignoring whitespace, must
/// be `expected`. A PDF that cannot be read back is never written.
fn check(bytes: &[u8], expected: &str) -> Result<(), MarkdownReason> {
    let Ok(Ok(doc)) = isolated(|| Document::load_mem(bytes)) else {
        return Err(MarkdownReason::Mismatch);
    };
    let reading = read::read(&doc).ok_or(MarkdownReason::Mismatch)?;
    if read::without_whitespace(reading.text.text()) != expected {
        return Err(MarkdownReason::Mismatch);
    }
    Ok(())
}

/// Runs `f`, catching a panic of the PDF library.
fn isolated<T>(f: impl FnOnce() -> T) -> Result<T, ()> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| ())
}
