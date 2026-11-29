//! Text extraction from supported document formats into Markdown.
//!
//! Every extractor returns normalized text: LF line endings, no zero-width
//! characters and no runs of blank lines.

mod docx;
mod pdf;
mod table;
mod text;
mod xlsx;
mod zipguard;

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
    Xlsx,
    Pdf,
}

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
            "xlsx" => Self::Xlsx,
            "pdf" => Self::Pdf,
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
            Self::Xlsx => "xlsx",
            Self::Pdf => "pdf",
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
    #[error("cancelled")]
    Cancelled,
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

/// Reads and extracts a file. The format comes from its extension.
pub fn extract_file(
    path: &Path,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Extracted, ExtractError> {
    let Some(format) = Format::from_path(path) else {
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        return Err(ExtractError::Unsupported { extension });
    };
    let bytes = std::fs::read(path)?;
    extract_bytes(format, &bytes, cancel, progress)
}

/// Extracts a document already in memory.
pub fn extract_bytes(
    format: Format,
    bytes: &[u8],
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Extracted, ExtractError> {
    if cancel.is_cancelled() {
        return Err(ExtractError::Cancelled);
    }
    let (text, needs_ocr) = match format {
        Format::Txt | Format::Markdown => (text::decode(bytes), false),
        Format::Csv | Format::Tsv => (text::delimited(bytes, format), false),
        Format::Json => (text::json(bytes)?, false),
        Format::Docx => (docx::extract(bytes)?, false),
        Format::Xlsx => (xlsx::extract(bytes)?, false),
        Format::Pdf => pdf::extract(bytes, cancel, progress)?,
    };
    Ok(Extracted {
        text: text::normalize(&text),
        needs_ocr,
    })
}
