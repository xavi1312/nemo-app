//! Small helpers over `lopdf` objects.

use pdf_extract::content::{Content, Operation};
use pdf_extract::{Dictionary, Document, Object, Stream};

use super::MarkdownReason;

/// Most references followed in a row, and most page-tree levels climbed.
const MAX_HOPS: usize = 64;

static NULL: Object = Object::Null;

/// `obj` with references followed (a missing object is `null`).
pub(super) fn resolve<'a>(doc: &'a Document, obj: &'a Object) -> &'a Object {
    let mut obj = obj;
    for _ in 0..MAX_HOPS {
        match obj {
            Object::Reference(id) => obj = doc.get_object(*id).unwrap_or(&NULL),
            _ => return obj,
        }
    }
    &NULL
}

/// The dictionary at `key` of `dict`, references followed.
pub(super) fn dict_at<'a>(
    doc: &'a Document,
    dict: &'a Dictionary,
    key: &[u8],
) -> Option<&'a Dictionary> {
    dict.get(key)
        .ok()
        .and_then(|o| resolve(doc, o).as_dict().ok())
}

/// The name at `key` of `dict`, references followed.
pub(super) fn name_at<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a [u8]> {
    dict.get(key)
        .ok()
        .and_then(|o| resolve(doc, o).as_name().ok())
}

pub(super) fn number(obj: &Object) -> Option<f64> {
    match obj {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(f64::from(*r)),
        _ => None,
    }
}

/// An entry of a page, looked up in its ancestors too (like `MediaBox` or
/// `Resources`), references followed.
pub(super) fn inherited<'a>(
    doc: &'a Document,
    page: &'a Dictionary,
    key: &[u8],
) -> Option<&'a Object> {
    let mut dict = page;
    for _ in 0..MAX_HOPS {
        if let Ok(value) = dict.get(key) {
            return Some(resolve(doc, value));
        }
        dict = dict_at(doc, dict, b"Parent")?;
    }
    None
}

/// The decoded bytes of a stream, or [`MarkdownReason::Compression`] when it
/// uses a filter that cannot be decoded (the extractor would read the raw
/// bytes, while a viewer may decode them).
pub(super) fn stream_bytes(stream: &Stream) -> Result<Vec<u8>, MarkdownReason> {
    if !stream.dict.has(b"Filter") {
        return Ok(stream.content.clone());
    }
    match stream.filters() {
        Ok(filters) if filters.is_empty() => Ok(stream.content.clone()),
        Ok(_) => stream
            .decompressed_content()
            .map_err(|_| MarkdownReason::Compression),
        Err(_) => Err(MarkdownReason::Compression),
    }
}

/// The operations of a content stream, parsed like the extractor does (a
/// stream that is only partly valid yields the operations before the error).
pub(super) fn operations(bytes: &[u8]) -> Result<Vec<Operation>, MarkdownReason> {
    Content::decode(bytes)
        .map(|c| c.operations)
        .map_err(|_| MarkdownReason::Mismatch)
}

/// Whether `obj` holds a string anywhere.
pub(super) fn has_string(obj: &Object) -> bool {
    match obj {
        Object::String(..) => true,
        Object::Array(items) => items.iter().any(has_string),
        Object::Dictionary(d) => d.iter().any(|(_, v)| has_string(v)),
        Object::Stream(_) => true,
        _ => false,
    }
}
