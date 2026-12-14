//! Text extraction from supported document formats into Markdown.
//!
//! Every extractor returns normalized text: LF line endings, no zero-width
//! characters and no runs of blank lines.

pub(crate) mod docx;
pub(crate) mod odt;
mod pdf;
#[cfg(feature = "ocr")]
mod scan;
mod table;
pub(crate) mod text;
mod xlsx;
pub(crate) mod zipguard;

use std::io;
use std::path::Path;

use crate::progress::{CancellationToken, ProgressSink};

/// A supported input format, chosen by file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Txt,
    Markdown,
    Csv,
    Tsv,
    Json,
    Docx,
    /// OpenDocument text.
    Odt,
    Xlsx,
    Pdf,
    /// PNG, JPEG or TIFF. Only recognized when the `ocr` feature is on, and
    /// only extracted when an OCR model is given.
    Image,
}

/// Why an image is skipped when OCR is not available. Also the text of
/// [`ExtractError::OcrNotAvailable`].
pub const IMAGE_WITHOUT_OCR: &str = "image (OCR not available)";

/// File extensions of the images that OCR reads.
pub(crate) const IMAGE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "tif", "tiff"];

impl Format {
    /// Format for a path's extension (case-insensitive), or `None` if unsupported.
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        let format = match extension.as_str() {
            "txt" => Self::Txt,
            "md" | "markdown" => Self::Markdown,
            "csv" => Self::Csv,
            "tsv" => Self::Tsv,
            "json" => Self::Json,
            "docx" => Self::Docx,
            "odt" => Self::Odt,
            "xlsx" => Self::Xlsx,
            "pdf" => Self::Pdf,
            #[cfg(feature = "ocr")]
            ext if IMAGE_EXTENSIONS.contains(&ext) => Self::Image,
            _ => return None,
        };
        Some(format)
    }

    /// Short name used in errors and the report.
    pub fn name(self) -> &'static str {
        match self {
            Self::Txt => "txt",
            Self::Markdown => "md",
            Self::Csv => "csv",
            Self::Tsv => "tsv",
            Self::Json => "json",
            Self::Docx => "docx",
            Self::Odt => "odt",
            Self::Xlsx => "xlsx",
            Self::Pdf => "pdf",
            Self::Image => "image",
        }
    }
}

/// Text extracted from a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extracted {
    /// Normalized Markdown.
    pub text: String,
    /// The document has pages but no extractable text (for example a scanned PDF).
    pub needs_ocr: bool,
    /// PDF pages or spreadsheet sheets that could not be read and were left
    /// out; the rest of the document was still extracted.
    pub skipped_parts: usize,
    /// PDF pages (or images, or pages of a TIFF) that were read with OCR.
    pub ocr_pages: usize,
    /// PDF pages without text that were not read with OCR (there was none):
    /// they stay in the text as empty pages, and nothing of them was
    /// analyzed. Always 0 for other formats.
    pub textless_pages: usize,
}

/// What an extractor returns before normalization.
pub(super) struct Raw {
    pub text: String,
    pub needs_ocr: bool,
    pub skipped_parts: usize,
    pub ocr_pages: usize,
}

impl Raw {
    fn text(text: String) -> Self {
        Self {
            text,
            needs_ocr: false,
            skipped_parts: 0,
            ocr_pages: 0,
        }
    }
}

/// Why a file could not be extracted. Messages never include document content.
#[derive(Debug, thiserror::Error)]
pub enum ExtractError {
    #[error("unsupported format (.{extension})")]
    Unsupported { extension: String },
    #[error("corrupt or unreadable {format} file")]
    Corrupt { format: &'static str },
    #[error("{limit} exceeded")]
    TooLarge { limit: &'static str },
    #[error("password-protected file")]
    Encrypted,
    #[error("file not found")]
    NotFound,
    #[error("permission denied")]
    PermissionDenied,
    #[error("file is locked by another program")]
    Locked,
    #[error("read error ({kind})")]
    Io { kind: io::ErrorKind },
    /// The extraction was stopped from outside, for example because an
    /// isolated reader process crashed or ran out of time.
    #[error("extraction aborted: {reason}")]
    Aborted { reason: &'static str },
    #[error("cancelled")]
    Cancelled,
    /// An image, and no OCR model to read it with.
    #[error("image (OCR not available)")]
    OcrNotAvailable,
    /// The OCR model could not be loaded. `reason` describes the model, never
    /// a document.
    #[error("cannot load the OCR model ({reason})")]
    OcrModel { reason: String },
}

#[cfg(feature = "ocr")]
impl From<crate::ocr::OcrError> for ExtractError {
    fn from(err: crate::ocr::OcrError) -> Self {
        Self::OcrModel {
            reason: err.to_string(),
        }
    }
}

impl From<io::Error> for ExtractError {
    fn from(err: io::Error) -> Self {
        // Windows sharing and lock violations: the file is open in another program.
        if matches!(err.raw_os_error(), Some(32 | 33)) && cfg!(windows) {
            return Self::Locked;
        }
        match err.kind() {
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            kind => Self::Io { kind },
        }
    }
}

/// Decodes text the way the text extractors do (UTF-8 with or without BOM,
/// UTF-16 with BOM, or Windows-1252), without normalizing it.
pub fn decode_text(bytes: &[u8]) -> String {
    text::decode(bytes)
}

/// Reads and extracts a file. The format comes from its extension. Images
/// need an OCR model, so here they fail with [`ExtractError::OcrNotAvailable`];
/// use [`extract_file_ocr`] to read them.
pub fn extract_file(
    path: &Path,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Extracted, ExtractError> {
    let (format, bytes) = read_input(path)?;
    extract_bytes(format, &bytes, cancel, progress)
}

/// [`extract_file`] with an OCR model: reads images, and the pages of a PDF
/// that have no text, with it. Without a model it behaves like
/// [`extract_file`].
#[cfg(feature = "ocr")]
pub fn extract_file_ocr(
    path: &Path,
    ocr: Option<&mut crate::ocr::Ocr>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Extracted, ExtractError> {
    let (format, bytes) = read_input(path)?;
    extract_bytes_ocr(format, &bytes, ocr, cancel, progress)
}

fn read_input(path: &Path) -> Result<(Format, Vec<u8>), ExtractError> {
    let Some(format) = Format::from_path(path) else {
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        return Err(ExtractError::Unsupported { extension });
    };
    Ok((format, std::fs::read(path)?))
}

/// Extracts a document already in memory.
///
/// Malformed PDFs are isolated with `catch_unwind`, so a panic inside the PDF
/// library becomes [`ExtractError::Corrupt`]. The panic message still reaches
/// the process panic hook, which by default prints it to stderr and may echo
/// document text: interfaces must install a silent panic hook before
/// extracting. A PDF built to decompress to gigabytes can still exhaust
/// memory; batch callers should extract PDFs in a separate process with a
/// time limit and a cap on its output.
pub fn extract_bytes(
    format: Format,
    bytes: &[u8],
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Extracted, ExtractError> {
    extract_inner(format, bytes, cancel, progress, OcrSlot::None)
}

/// [`extract_bytes`] with an OCR model. With `Some`, images are read with it
/// and so are the pages of a PDF that have no text (each one emits
/// [`ProgressEvent::OcrPage`](crate::ProgressEvent::OcrPage)); the model is
/// loaded on first use. With `None` it is the same as [`extract_bytes`].
#[cfg(feature = "ocr")]
pub fn extract_bytes_ocr(
    format: Format,
    bytes: &[u8],
    ocr: Option<&mut crate::ocr::Ocr>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Extracted, ExtractError> {
    let ocr = ocr.map_or(OcrSlot::None, OcrSlot::Model);
    extract_inner(format, bytes, cancel, progress, ocr)
}

/// The OCR model, when the build has OCR.
#[cfg(feature = "ocr")]
enum OcrSlot<'a> {
    None,
    Model(&'a mut crate::ocr::Ocr),
}

/// Without OCR in the build there is never a model.
#[cfg(not(feature = "ocr"))]
enum OcrSlot<'a> {
    None,
    #[allow(dead_code)]
    Unused(std::marker::PhantomData<&'a ()>),
}

fn extract_inner(
    format: Format,
    bytes: &[u8],
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    ocr: OcrSlot<'_>,
) -> Result<Extracted, ExtractError> {
    if cancel.is_cancelled() {
        return Err(ExtractError::Cancelled);
    }
    let mut textless_pages = 0;
    let raw = match format {
        Format::Txt | Format::Markdown => Raw::text(text::decode(bytes)),
        Format::Csv | Format::Tsv => Raw::text(text::delimited(bytes, format)?),
        Format::Json => Raw::text(text::json(bytes)?),
        Format::Docx => Raw::text(docx::extract(bytes)?),
        Format::Odt => Raw::text(odt::extract(bytes)?),
        Format::Xlsx => xlsx::extract(bytes)?,
        Format::Pdf => {
            let (raw, textless) = pdf_raw(bytes, cancel, progress, ocr)?;
            textless_pages = textless;
            raw
        }
        Format::Image => image_raw(bytes, cancel, progress, ocr)?,
    };
    Ok(Extracted {
        text: text::normalize(&raw.text),
        needs_ocr: raw.needs_ocr,
        skipped_parts: raw.skipped_parts,
        ocr_pages: raw.ocr_pages,
        textless_pages,
    })
}

#[cfg(feature = "ocr")]
fn pdf_raw(
    bytes: &[u8],
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    ocr: OcrSlot<'_>,
) -> Result<(Raw, usize), ExtractError> {
    match ocr {
        OcrSlot::None => pdf::extract(bytes, cancel, progress, None),
        OcrSlot::Model(model) => {
            let mut scanned = scan::scanned_pages(bytes, model);
            pdf::extract(bytes, cancel, progress, Some(&mut scanned))
        }
    }
}

#[cfg(not(feature = "ocr"))]
fn pdf_raw(
    bytes: &[u8],
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    _ocr: OcrSlot<'_>,
) -> Result<(Raw, usize), ExtractError> {
    pdf::extract(bytes, cancel, progress, None)
}

#[cfg(feature = "ocr")]
fn image_raw(
    bytes: &[u8],
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    ocr: OcrSlot<'_>,
) -> Result<Raw, ExtractError> {
    match ocr {
        OcrSlot::None => Err(ExtractError::OcrNotAvailable),
        OcrSlot::Model(model) => scan::extract_image(bytes, model, cancel, progress),
    }
}

#[cfg(not(feature = "ocr"))]
fn image_raw(
    _bytes: &[u8],
    _cancel: &CancellationToken,
    _progress: &dyn ProgressSink,
    _ocr: OcrSlot<'_>,
) -> Result<Raw, ExtractError> {
    Err(ExtractError::OcrNotAvailable)
}
