//! Redacting a PDF in its own format (see `SPEC.md` › «Salida en el formato
//! original»): the glyphs of each value are removed from the page content and
//! a black bar of the same size is drawn in their place. Nothing is written
//! that was not analyzed: a PDF Nemo cannot redact safely comes out as
//! Markdown instead, with the reason.

use std::collections::BTreeMap;
use std::ops::Range;

use super::Removed;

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
    /// Text inside a Form XObject.
    FormXObject,
    /// A content stream with a compression Nemo cannot read.
    Compression,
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
    // Placeholder until the redactor lands: never writes an unanalyzed PDF.
    let _ = (original, text, values);
    Ok(Redaction::Markdown(MarkdownReason::Mismatch))
}
