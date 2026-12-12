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

mod docx;
mod odt;
mod pdf;
pub(crate) mod source;
mod values;

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use crate::extract::text::{INVISIBLE_CHARS, normalize_mapped};
use crate::extract::{ExtractError, Format};
use crate::substitute::Replacement;
pub use pdf::{MarkdownReason, RedactError, RedactedPdf, Redaction, redact_pdf};
use source::{Mapped, Sink};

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
    /// PDF annotations (notes, highlights, links, stamps…).
    Annotations,
    /// PDF form fields and their values.
    FormFields,
    /// PDF bookmarks (the outline).
    Bookmarks,
    /// Files attached to a PDF.
    Attachments,
    /// PDF JavaScript and actions.
    Scripts,
    /// The encryption and restrictions of a PDF: the output is not encrypted.
    Encryption,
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
            Self::Annotations => "annotations",
            Self::FormFields => "form fields",
            Self::Bookmarks => "bookmarks",
            Self::Attachments => "attachments",
            Self::Scripts => "scripts",
            Self::Encryption => "encryption",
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
    /// The text of the original is not the analyzed text any more.
    #[error("the file changed after it was analyzed; analyze it again")]
    Changed,
    /// A value to replace has no place in the original it can be written to.
    #[error("a value to replace could not be located in the original file")]
    Unlocated,
    /// The file uses a structure the rewriter does not handle safely.
    #[error("cannot rewrite this {format} file ({reason})")]
    Unsupported {
        format: &'static str,
        reason: &'static str,
    },
    /// Building the output failed.
    #[error("cannot build the rewritten {format} file")]
    Build { format: &'static str },
}

/// True when files of `format` can be rewritten in their own format. PDFs are
/// redacted by [`redact_pdf`] (see `run`), not by [`rewrite`], and may still
/// come out as Markdown.
pub(crate) fn rewritable(format: Format) -> bool {
    matches!(format, Format::Docx | Format::Odt | Format::Pdf)
}

/// Rewrites `original`, whose extracted text is `text`, replacing each of
/// `replacements` (byte ranges of `text`, sorted and not overlapping) with
/// its token.
pub(crate) fn rewrite(
    format: Format,
    original: &[u8],
    text: &str,
    replacements: &[Replacement],
) -> Result<Rewritten, RewriteError> {
    match format {
        Format::Docx => docx::rewrite(original, text, replacements),
        Format::Odt => odt::rewrite(original, text, replacements),
        _ => Err(RewriteError::NotRewritable {
            format: format.name(),
        }),
    }
}

/// Normalizes the re-extracted text `raw` of the original, checks that it is
/// exactly the analyzed `text` (else the file changed after the analysis),
/// and places every replacement in the text nodes it comes from.
fn locate_in(
    raw: &Mapped,
    text: &str,
    replacements: &[Replacement],
) -> Result<HashMap<NodeKey, NodeText>, RewriteError> {
    let mapped = normalize_mapped(raw);
    if mapped.text() != text {
        return Err(RewriteError::Changed);
    }
    locate(&mapped, replacements)
}

/// What to do with one text node: the byte ranges of its text that were
/// analyzed, and the values to replace in it.
#[derive(Debug, Default)]
pub(super) struct NodeText {
    covered: Vec<Range<usize>>,
    edits: Vec<Edit>,
}

/// A value (or the part of it) held by one text node. Only the first node of
/// a value gets the token.
#[derive(Debug)]
struct Edit {
    range: Range<usize>,
    token: Option<String>,
}

pub(super) type NodeKey = (usize, usize);

/// Places every replacement in the text nodes it comes from.
fn locate(
    mapped: &Mapped,
    replacements: &[Replacement],
) -> Result<HashMap<NodeKey, NodeText>, RewriteError> {
    let mut nodes: HashMap<NodeKey, NodeText> = HashMap::new();
    for (range, src) in mapped.origins() {
        nodes
            .entry((src.part, src.node))
            .or_default()
            .covered
            .push(src.offset..src.offset + range.len());
    }
    for replacement in replacements {
        if replacement.start >= replacement.end
            || mapped
                .text()
                .get(replacement.start..replacement.end)
                .is_none()
        {
            return Err(RewriteError::Unlocated);
        }
        // The node of the value's first character comes first.
        let mut spans: Vec<(NodeKey, Range<usize>)> = Vec::new();
        for (range, src) in mapped.origins_in(replacement.start..replacement.end) {
            let key = (src.part, src.node);
            let span = src.offset..src.offset + range.len();
            match spans.iter_mut().find(|(k, _)| *k == key) {
                Some((_, existing)) => {
                    existing.start = existing.start.min(span.start);
                    existing.end = existing.end.max(span.end);
                }
                None => spans.push((key, span)),
            }
        }
        if spans.is_empty() {
            return Err(RewriteError::Unlocated);
        }
        for (i, (key, range)) in spans.into_iter().enumerate() {
            nodes.entry(key).or_default().edits.push(Edit {
                range,
                token: (i == 0).then(|| replacement.token.clone()),
            });
        }
    }
    for node in nodes.values_mut() {
        node.covered.sort_by_key(|r| r.start);
        node.edits.sort_by_key(|e| e.range.start);
        if node
            .edits
            .windows(2)
            .any(|w| w[0].range.end > w[1].range.start)
        {
            return Err(RewriteError::Unlocated);
        }
    }
    Ok(nodes)
}

/// The new text of a text node: replaced values become their token, the
/// analyzed text and whitespace stay, anything else is removed. Returns the
/// text and whether non-invisible characters that were never analyzed were
/// removed.
pub(super) fn rebuild(text: &str, node: Option<&NodeText>) -> Result<(String, bool), RewriteError> {
    let empty = NodeText::default();
    let node = node.unwrap_or(&empty);
    for edit in &node.edits {
        if edit.range.end > text.len() || !text.is_char_boundary(edit.range.start) {
            return Err(RewriteError::Unlocated);
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut unanalyzed = false;
    let mut edits = node.edits.iter().peekable();
    let mut covered = node.covered.iter().peekable();
    for (i, c) in text.char_indices() {
        while edits.peek().is_some_and(|e| e.range.end <= i) {
            edits.next();
        }
        if let Some(edit) = edits.peek()
            && edit.range.start <= i
        {
            if edit.range.start == i
                && let Some(token) = &edit.token
            {
                out.push_str(token);
            }
            continue;
        }
        while covered.peek().is_some_and(|r| r.end <= i) {
            covered.next();
        }
        if covered.peek().is_some_and(|r| r.start <= i) || c.is_whitespace() {
            out.push(c);
        } else if !INVISIBLE_CHARS.contains(&c) {
            unanalyzed = true;
        }
    }
    Ok((out, unanalyzed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebuild_replaces_values_and_drops_what_was_not_analyzed() {
        let node = NodeText {
            covered: vec![0..4, 10..15],
            edits: vec![Edit {
                range: 4..10,
                token: Some("[X]".into()),
            }],
        };
        // "Hola" and " fin " were analyzed, "Ana\u{AD}R" is the value (with a
        // soft hyphen inside), "zz" was never analyzed; the space before it
        // stays.
        let (text, unanalyzed) = rebuild("HolaAna\u{AD}R fin zz", Some(&node)).expect("rebuilds");
        assert_eq!(text, "Hola[X] fin ");
        assert!(unanalyzed);
    }
}
