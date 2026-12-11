//! Rewriting a document in its own format (see [`crate::OutputMode::KeepFormat`]).
//!
//! The original is only read. Its text is extracted again together with a
//! source map (where each piece of the text comes from in the file), and the
//! result must be exactly the text that was analyzed: otherwise the file
//! changed after the analysis and nothing is written. Each replacement is then
//! applied where its text comes from, so only the replaced values change.
//!
//! Everything in the file that the extractor does not read is removed or
//! emptied, because a copy of it would carry personal data that was never
//! analyzed. What was removed is counted per kind for the report.

use std::collections::BTreeMap;

use crate::extract::{ExtractError, Format};
use crate::substitute::Replacement;

/// A kind of content removed from a rewritten document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Removed {
    /// Document properties: author, company, last modified by…
    Metadata,
    Comments,
    /// Text deleted with track changes.
    TrackedDeletions,
    /// Images, replaced by a blank area of the same size.
    Images,
    /// Any other part of the file that the extractor does not read.
    OtherParts,
}

impl Removed {
    /// Name for the report: `metadata`, `comments`…
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Metadata => "metadata",
            Self::Comments => "comments",
            Self::TrackedDeletions => "tracked deletions",
            Self::Images => "images",
            Self::OtherParts => "other parts",
        }
    }
}

/// A rewritten document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rewritten {
    pub bytes: Vec<u8>,
    /// What was removed, per kind. Kinds with nothing removed are absent.
    pub removed: BTreeMap<Removed, usize>,
}

/// Why a document could not be rewritten. Messages never include document
/// content.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RewriteError {
    #[error("{format} files cannot be rewritten in their own format")]
    NotRewritable { format: &'static str },
    #[error(transparent)]
    Extract(#[from] ExtractError),
}

/// True when files of `format` can be rewritten in their own format.
pub(crate) fn rewritable(_format: Format) -> bool {
    false
}

/// Rewrites `original`, whose extracted text is `text`, replacing each of
/// `replacements` (byte ranges of `text`, sorted and not overlapping) with
/// its token.
pub(crate) fn rewrite(
    format: Format,
    _original: &[u8],
    _text: &str,
    _replacements: &[Replacement],
) -> Result<Rewritten, RewriteError> {
    Err(RewriteError::NotRewritable {
        format: format.name(),
    })
}
