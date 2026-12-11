//! Source maps: text that remembers where each piece comes from in the
//! original file.
//!
//! Extractors that support rewriting build their text through [`Sink`]. A
//! plain `String` sink ignores origins (the normal Markdown path); a
//! [`Mapped`] sink records, for each byte, the text node of the original it
//! was copied from. Text that the extractor adds itself (Markdown syntax,
//! section headings, separators) has no origin.

use std::ops::Range;

/// Where a piece of text comes from: byte `offset` of the decoded text of
/// text node `node` (counted in document order) of part `part`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Src {
    pub part: usize,
    pub node: usize,
    pub offset: usize,
}

/// Text being built by an extractor.
pub(crate) trait Sink: Default {
    /// Appends `text`, copied from `src` onwards (or added by the extractor
    /// when `src` is `None`).
    fn push_src(&mut self, text: &str, src: Option<Src>);
    fn text(&self) -> &str;
    /// Origin of the byte at `index`, if it has one.
    fn src_at(&self, index: usize) -> Option<Src>;
    /// A copy of a byte range (on character boundaries).
    fn slice(&self, range: Range<usize>) -> Self;
    fn append(&mut self, other: &Self);

    fn push_plain(&mut self, text: &str) {
        self.push_src(text, None);
    }

    fn is_empty(&self) -> bool {
        self.text().is_empty()
    }
}

impl Sink for String {
    fn push_src(&mut self, text: &str, _src: Option<Src>) {
        self.push_str(text);
    }

    fn text(&self) -> &str {
        self
    }

    fn src_at(&self, _index: usize) -> Option<Src> {
        None
    }

    fn slice(&self, range: Range<usize>) -> Self {
        self.get(range).unwrap_or_default().to_owned()
    }

    fn append(&mut self, other: &Self) {
        self.push_str(other);
    }
}

/// A contiguous run of bytes copied from one text node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seg {
    start: usize,
    len: usize,
    src: Src,
}

/// Text with its source map.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Mapped {
    text: String,
    /// Sorted by `start`, never overlapping.
    segs: Vec<Seg>,
}

impl Mapped {
    fn add_seg(&mut self, start: usize, len: usize, src: Src) {
        if len == 0 {
            return;
        }
        if let Some(last) = self.segs.last_mut()
            && last.start + last.len == start
            && last.src.part == src.part
            && last.src.node == src.node
            && last.src.offset + last.len == src.offset
        {
            last.len += len;
            return;
        }
        self.segs.push(Seg { start, len, src });
    }

    /// Index of the first segment that ends after `index`.
    fn first_seg_after(&self, index: usize) -> usize {
        self.segs.partition_point(|s| s.start + s.len <= index)
    }

    /// Pieces of `range` that have an origin, in text order: the text range
    /// and the origin of its first byte.
    pub(crate) fn origins_in(&self, range: Range<usize>) -> Vec<(Range<usize>, Src)> {
        let mut out = Vec::new();
        for seg in &self.segs[self.first_seg_after(range.start)..] {
            if seg.start >= range.end {
                break;
            }
            let start = seg.start.max(range.start);
            let end = (seg.start + seg.len).min(range.end);
            if start < end {
                let src = Src {
                    offset: seg.src.offset + (start - seg.start),
                    ..seg.src
                };
                out.push((start..end, src));
            }
        }
        out
    }

    /// Every piece of text with an origin, in text order.
    pub(crate) fn origins(&self) -> impl Iterator<Item = (Range<usize>, Src)> + '_ {
        self.segs.iter().map(|s| (s.start..s.start + s.len, s.src))
    }

    /// Keeps the first `len` bytes (on a character boundary).
    pub(crate) fn truncate(&mut self, len: usize) {
        *self = self.slice(0..len);
    }
}

impl Sink for Mapped {
    fn push_src(&mut self, text: &str, src: Option<Src>) {
        let start = self.text.len();
        self.text.push_str(text);
        if let Some(src) = src {
            self.add_seg(start, text.len(), src);
        }
    }

    fn text(&self) -> &str {
        &self.text
    }

    fn src_at(&self, index: usize) -> Option<Src> {
        let seg = self.segs.get(self.first_seg_after(index))?;
        (seg.start <= index).then(|| Src {
            offset: seg.src.offset + (index - seg.start),
            ..seg.src
        })
    }

    fn slice(&self, range: Range<usize>) -> Self {
        let mut out = Self {
            text: self.text.get(range.clone()).unwrap_or_default().to_owned(),
            segs: Vec::new(),
        };
        for (piece, src) in self.origins_in(range.clone()) {
            out.add_seg(piece.start - range.start, piece.len(), src);
        }
        out
    }

    fn append(&mut self, other: &Self) {
        let shift = self.text.len();
        self.text.push_str(&other.text);
        for seg in &other.segs {
            self.add_seg(seg.start + shift, seg.len, seg.src);
        }
    }
}

/// Appends one character with its origin.
pub(crate) fn push_char<T: Sink>(out: &mut T, c: char, src: Option<Src>) {
    let mut buf = [0u8; 4];
    out.push_src(c.encode_utf8(&mut buf), src);
}

/// `str::trim`, keeping origins.
pub(crate) fn trim<T: Sink>(text: &T) -> T {
    let s = text.text();
    let start = s.len() - s.trim_start().len();
    let end = s.trim_end().len();
    if start >= end {
        return T::default();
    }
    text.slice(start..end)
}

/// `str::trim_end`, keeping origins.
pub(crate) fn trim_end<T: Sink>(text: &T) -> T {
    text.slice(0..text.text().trim_end().len())
}

/// `[T]::join`, keeping origins; the separator has none.
pub(crate) fn join<T: Sink>(items: &[T], separator: &str) -> T {
    let mut out = T::default();
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_plain(separator);
        }
        out.append(item);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(node: usize, offset: usize) -> Option<Src> {
        Some(Src {
            part: 0,
            node,
            offset,
        })
    }

    #[test]
    fn contiguous_pushes_merge_and_slices_keep_origins() {
        let mut m = Mapped::default();
        m.push_plain("# ");
        m.push_src("Ana", src(0, 0));
        m.push_src(" Ruiz", src(0, 3));
        m.push_src("X", src(1, 0));
        assert_eq!(m.segs.len(), 2);
        assert_eq!(m.src_at(0), None);
        assert_eq!(m.src_at(4), src(0, 2));
        assert_eq!(m.src_at(10), src(1, 0));
        let t = trim(&m.slice(2..7));
        assert_eq!(t.text(), "Ana R");
        assert_eq!(t.src_at(4), src(0, 4));
        let joined = join(&[t.clone(), t], " ");
        assert_eq!(joined.text(), "Ana R Ana R");
        assert_eq!(joined.src_at(5), None);
        assert_eq!(joined.src_at(6), src(0, 0));
        let at = |node, offset| Src {
            part: 0,
            node,
            offset,
        };
        assert_eq!(
            joined.origins_in(4..8),
            vec![(4..5, at(0, 4)), (6..8, at(0, 0))]
        );
    }
}
