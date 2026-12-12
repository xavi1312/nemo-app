//! Reading a PDF's text exactly as the extractor does, remembering which
//! character code of which shown string each character comes from.
//!
//! The extractor (`extract/pdf.rs`) writes each page with `pdf-extract`'s
//! `PlainTextOutput`. [`PageReader`] receives the same calls and builds the
//! same text with the same arithmetic, so after the same normalization it is
//! byte for byte the analyzed text; each character also records its origin.

use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};

use pdf_extract::{Document, MediaBox, OutputDev, OutputError, Transform, output_doc_page};

use super::MarkdownReason;
use crate::extract::text::normalize_mapped;
use crate::rewrite::source::{Mapped, Sink, Src, join};

/// One character code shown on a page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Code {
    /// Where its decoded text starts in the decoded text of its string.
    pub text_start: usize,
    /// Length in bytes of its decoded text (0 when it decodes to nothing).
    pub text_len: usize,
    /// Its width as the extractor computed it (glyph space / 1000).
    pub width: f64,
}

impl Code {
    fn overlaps(&self, range: &Range<usize>) -> bool {
        self.text_len > 0
            && self.text_start < range.end
            && range.start < self.text_start + self.text_len
    }
}

/// The shown strings of a page, in the order the extractor shows them: each
/// `Tj` string and each string of a `TJ` array.
#[derive(Debug, Default)]
pub(super) struct PageText {
    pub strings: Vec<Vec<Code>>,
}

/// A document's text and where it comes from.
#[derive(Debug)]
pub(super) struct Reading {
    pub pages: Vec<PageText>,
    /// The normalized text. Origins: `part` is the page index, `node` the
    /// string index on that page and `offset` a byte of the string's decoded
    /// text.
    pub text: Mapped,
    /// Whether a code was shown that reads as no text, or as a character
    /// that is not printable: it would be drawn without being analyzed.
    pub unreadable: bool,
}

/// Reads every page like the extractor. `None` when a page cannot be read
/// (the extractor skips such pages, so they were never analyzed).
pub(super) fn read(doc: &Document) -> Option<Reading> {
    let numbers: Vec<u32> = catch_unwind(AssertUnwindSafe(|| {
        doc.get_pages().keys().copied().collect()
    }))
    .ok()?;
    let mut texts = Vec::with_capacity(numbers.len());
    let mut pages = Vec::with_capacity(numbers.len());
    let mut unreadable = false;
    for (index, number) in numbers.into_iter().enumerate() {
        let mut reader = PageReader::new(index);
        let result = catch_unwind(AssertUnwindSafe(|| {
            output_doc_page(doc, &mut reader, number)
        }));
        if !matches!(result, Ok(Ok(()))) {
            return None;
        }
        unreadable |= reader.unreadable;
        texts.push(reader.text);
        pages.push(PageText {
            strings: reader.strings,
        });
    }
    Some(Reading {
        text: normalize_mapped(&join(&texts, "\n\n")),
        pages,
        unreadable,
    })
}

/// Which codes of each string are removed, and which ones show text that is
/// in the analyzed text.
#[derive(Debug, Default)]
pub(super) struct PageMarks {
    pub removed: Vec<Vec<bool>>,
    pub visible: Vec<Vec<bool>>,
}

/// Marks the codes that show each value (byte ranges of the analyzed text).
/// A code with no text of its own between two removed codes of the same
/// string is removed too, so nothing of a value is left drawn under its bar.
pub(super) fn marks(
    reading: &Reading,
    values: &[Range<usize>],
) -> Result<Vec<PageMarks>, MarkdownReason> {
    let mut marks: Vec<PageMarks> = reading
        .pages
        .iter()
        .map(|page| PageMarks {
            removed: page.strings.iter().map(|s| vec![false; s.len()]).collect(),
            visible: page.strings.iter().map(|s| vec![false; s.len()]).collect(),
        })
        .collect();
    let text = reading.text.text();
    for (range, src) in reading.text.origins() {
        mark(reading, &mut marks, src, range.len(), |m| &mut m.visible)?;
    }
    for value in values {
        if value.start >= value.end || text.get(value.clone()).is_none() {
            return Err(MarkdownReason::Mismatch);
        }
        let pieces = reading.text.origins_in(value.clone());
        // Only whitespace the extractor added itself may have no origin.
        let mut at = value.start;
        for (range, _) in &pieces {
            if !text[at..range.start].chars().all(char::is_whitespace) {
                return Err(MarkdownReason::Mismatch);
            }
            at = range.end;
        }
        if !text[at..value.end].chars().all(char::is_whitespace) {
            return Err(MarkdownReason::Mismatch);
        }
        for (range, src) in pieces {
            mark(reading, &mut marks, src, range.len(), |m| &mut m.removed)?;
        }
    }
    for page in &mut marks {
        for (removed, visible) in page.removed.iter_mut().zip(&page.visible) {
            let first = removed.iter().position(|&r| r);
            let last = removed.iter().rposition(|&r| r);
            if let (Some(first), Some(last)) = (first, last) {
                for i in first..last {
                    if !visible[i] {
                        removed[i] = true;
                    }
                }
            }
        }
    }
    Ok(marks)
}

/// Sets the flag chosen by `flags` on every code whose text overlaps `len`
/// bytes from `src`.
fn mark(
    reading: &Reading,
    marks: &mut [PageMarks],
    src: Src,
    len: usize,
    flags: impl Fn(&mut PageMarks) -> &mut Vec<Vec<bool>>,
) -> Result<(), MarkdownReason> {
    let codes = reading
        .pages
        .get(src.part)
        .and_then(|p| p.strings.get(src.node))
        .ok_or(MarkdownReason::Mismatch)?;
    let page = marks.get_mut(src.part).ok_or(MarkdownReason::Mismatch)?;
    let flags = flags(page)
        .get_mut(src.node)
        .ok_or(MarkdownReason::Mismatch)?;
    let range = src.offset..src.offset + len;
    for (code, flag) in codes.iter().zip(flags.iter_mut()) {
        if code.overlaps(&range) {
            *flag = true;
        }
    }
    Ok(())
}

/// The analyzed text without the characters of removed codes and without
/// whitespace: what a redacted copy must read as.
pub(super) fn kept_text(reading: &Reading, marks: &[PageMarks]) -> String {
    let text = reading.text.text();
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            continue;
        }
        let removed = reading.text.src_at(i).is_some_and(|src| {
            let codes = reading
                .pages
                .get(src.part)
                .and_then(|p| p.strings.get(src.node));
            let flags = marks.get(src.part).and_then(|m| m.removed.get(src.node));
            match (codes, flags) {
                (Some(codes), Some(flags)) => codes
                    .iter()
                    .zip(flags)
                    .any(|(code, &r)| r && code.overlaps(&(src.offset..src.offset + 1))),
                _ => false,
            }
        });
        if !removed {
            out.push(c);
        }
    }
    out
}

/// Non-whitespace characters of `text`.
pub(super) fn without_whitespace(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Whether `c` is text a reader sees: whitespace or a printable character.
/// Control and invisible format characters, private use code points, the
/// replacement character and noncharacters are not: what they draw is
/// unknown.
fn readable(c: char) -> bool {
    if c.is_whitespace() {
        return true;
    }
    let code = u32::from(c);
    !(c.is_control()
        || matches!(code, 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0xFEFF)
        || matches!(code, 0xE000..=0xF8FF | 0xF0000..)
        || matches!(code, 0xFDD0..=0xFDEF | 0xFFFD)
        || code & 0xFFFE == 0xFFFE)
}

/// `pdf-extract`'s `PlainTextOutput` (0.12.1), recording origins.
struct PageReader {
    page: usize,
    text: Mapped,
    strings: Vec<Vec<Code>>,
    /// Decoded bytes of the current string so far.
    decoded: usize,
    flip: [f64; 6],
    last_end: f64,
    last_y: f64,
    first_char: bool,
    unreadable: bool,
}

impl PageReader {
    fn new(page: usize) -> Self {
        Self {
            page,
            text: Mapped::default(),
            strings: Vec::new(),
            decoded: 0,
            flip: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            last_end: 100000.,
            last_y: 0.,
            first_char: false,
            unreadable: false,
        }
    }
}

impl OutputDev for PageReader {
    fn begin_page(
        &mut self,
        _page_num: u32,
        media_box: &MediaBox,
        _art_box: Option<(f64, f64, f64, f64)>,
    ) -> Result<(), OutputError> {
        self.flip = [1., 0., 0., -1., 0., media_box.ury - media_box.lly];
        Ok(())
    }

    fn end_page(&mut self) -> Result<(), OutputError> {
        Ok(())
    }

    fn output_character(
        &mut self,
        trm: &Transform,
        width: f64,
        _spacing: f64,
        font_size: f64,
        char: &str,
    ) -> Result<(), OutputError> {
        // The same operations, in the same order, as `PlainTextOutput`
        // (`trm.post_transform(&flip_ctm)` and `trm.transform_vector`), so
        // the floating-point results and the text are identical.
        let f = self.flip;
        let x = trm.m31 * f[0] + trm.m32 * f[2] + f[4];
        let y = trm.m31 * f[1] + trm.m32 * f[3] + f[5];
        let vx = font_size * trm.m11 + font_size * trm.m21;
        let vy = font_size * trm.m12 + font_size * trm.m22;
        let size = (vx * vy).sqrt();
        if self.first_char {
            if (y - self.last_y).abs() > size * 1.5 {
                self.text.push_plain("\n");
            }
            if x < self.last_end && (y - self.last_y).abs() > size * 0.5 {
                self.text.push_plain("\n");
            }
            if x > self.last_end + size * 0.1 {
                self.text.push_plain(" ");
            }
        }
        if char.is_empty() || !char.chars().all(readable) {
            self.unreadable = true;
        }
        if self.strings.is_empty() {
            self.strings.push(Vec::new());
        }
        let node = self.strings.len() - 1;
        self.text.push_src(
            char,
            Some(Src {
                part: self.page,
                node,
                offset: self.decoded,
            }),
        );
        if let Some(codes) = self.strings.last_mut() {
            codes.push(Code {
                text_start: self.decoded,
                text_len: char.len(),
                width,
            });
        }
        self.decoded += char.len();
        self.first_char = false;
        self.last_y = y;
        self.last_end = x + width * size;
        Ok(())
    }

    fn begin_word(&mut self) -> Result<(), OutputError> {
        self.first_char = true;
        self.strings.push(Vec::new());
        self.decoded = 0;
        Ok(())
    }

    fn end_word(&mut self) -> Result<(), OutputError> {
        Ok(())
    }

    fn end_line(&mut self) -> Result<(), OutputError> {
        Ok(())
    }
}
