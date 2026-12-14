//! DOCX extraction: paragraphs, headings, lists, tables, headers, footers and
//! notes, read straight from the WordprocessingML parts.

use std::collections::HashMap;

use quick_xml::Reader;
use quick_xml::events::{BytesRef, BytesStart, BytesText, Event};

use super::zipguard::{GuardedZip, LIMITS};
use super::{ExtractError, table};
use crate::rewrite::source::{Mapped, Sink, Src, join, trim, trim_end};

const FORMAT: &str = "docx";

/// Parts appended after the body, as `(heading, file name prefix)`.
const EXTRA_PARTS: &[(&str, &str)] = &[
    ("Header", "word/header"),
    ("Footer", "word/footer"),
    ("Footnotes", "word/footnotes"),
    ("Endnotes", "word/endnotes"),
];

pub(super) fn extract(bytes: &[u8]) -> Result<String, ExtractError> {
    extract_with::<String>(bytes).map(|(text, _)| text)
}

/// The text of [`extract`] (before normalization) with its source map, and
/// the names of the parts that [`Src::part`] indexes.
pub(crate) fn extract_mapped(bytes: &[u8]) -> Result<(Mapped, Vec<String>), ExtractError> {
    extract_with::<Mapped>(bytes)
}

/// The parts whose text is extracted, in the order they are read: the body
/// first, then headers, footers, footnotes and endnotes.
pub(crate) fn text_parts(names: &[String]) -> Vec<String> {
    let mut sorted = names.to_vec();
    sorted.sort();
    let mut parts = vec![DOCUMENT.to_owned()];
    for (_, prefix) in EXTRA_PARTS {
        parts.extend(
            sorted
                .iter()
                .filter(|n| n.starts_with(prefix) && n.ends_with(".xml"))
                .cloned(),
        );
    }
    parts
}

const DOCUMENT: &str = "word/document.xml";

fn extract_with<T: Sink>(bytes: &[u8]) -> Result<(T, Vec<String>), ExtractError> {
    let mut zip = GuardedZip::open(bytes, FORMAT, &LIMITS)?;
    let parts = text_parts(&zip.names());
    let document = zip
        .read(DOCUMENT)?
        .ok_or(ExtractError::Corrupt { format: FORMAT })?;
    let headings = match zip.read("word/styles.xml")? {
        Some(styles) => heading_styles(&styles)?,
        None => HashMap::new(),
    };

    let mut out = render(&parse_part::<T>(&document, &headings, 0)?);
    let mut index = 1;
    for (title, prefix) in EXTRA_PARTS {
        let mut blocks = Vec::new();
        while let Some(name) = parts.get(index).filter(|n| n.starts_with(prefix)) {
            if let Some(part) = zip.read(name)? {
                blocks.extend(parse_part::<T>(&part, &headings, index)?);
            }
            index += 1;
        }
        if !blocks.is_empty() {
            out.push_plain(&format!("\n\n## {title}\n\n"));
            out.append(&render(&blocks));
        }
    }
    Ok((out, parts))
}

/// A block of a part, rendered by [`render`]. Shared with the ODT extractor,
/// so both formats give the same Markdown.
#[derive(Debug, PartialEq)]
pub(super) enum Block<T> {
    Paragraph(T),
    Heading(u8, T),
    ListItem(u8, T),
    Table(T),
}

pub(super) fn render<T: Sink>(blocks: &[Block<T>]) -> T {
    let mut out = T::default();
    for (i, block) in blocks.iter().enumerate() {
        if i > 0 {
            let tight = matches!(
                (&blocks[i - 1], block),
                (Block::ListItem(..), Block::ListItem(..))
            );
            out.push_plain(if tight { "\n" } else { "\n\n" });
        }
        match block {
            Block::Paragraph(text) => out.append(text),
            Block::Heading(level, text) => {
                out.push_plain(&"#".repeat(usize::from(*level)));
                out.push_plain(" ");
                out.append(text);
            }
            Block::ListItem(level, text) => {
                out.push_plain(&"  ".repeat(usize::from(*level)));
                out.push_plain("- ");
                out.append(text);
            }
            Block::Table(markdown) => out.append(&trim_end(markdown)),
        }
    }
    out
}

/// Style id → heading level, from built-in names ("heading 1", "Title"),
/// which stay in English whatever the language of Word.
fn heading_styles(xml: &[u8]) -> Result<HashMap<String, u8>, ExtractError> {
    let mut reader = Reader::from_reader(xml);
    let mut map = HashMap::new();
    let mut current: Option<String> = None;
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf).map_err(corrupt)? {
            Event::Start(e) | Event::Empty(e) => match local(&e).as_str() {
                "style" => current = attr(&e, "w:styleId"),
                "name" => {
                    if let (Some(id), Some(name)) = (&current, attr(&e, "w:val"))
                        && let Some(level) = heading_level_from_name(&name)
                    {
                        map.insert(id.clone(), level);
                    }
                }
                "outlineLvl" => {
                    if let (Some(id), Some(level)) = (&current, outline_level(&e)) {
                        map.entry(id.clone()).or_insert(level);
                    }
                }
                _ => {}
            },
            Event::Eof => return Ok(map),
            _ => {}
        }
        buf.clear();
    }
}

fn heading_level_from_name(name: &str) -> Option<u8> {
    let name = name.to_ascii_lowercase();
    if name == "title" {
        return Some(1);
    }
    let level: u8 = name.strip_prefix("heading ")?.trim().parse().ok()?;
    (1..=6).contains(&level).then_some(level)
}

fn outline_level(e: &BytesStart<'_>) -> Option<u8> {
    let level: u8 = attr(e, "w:val")?.parse().ok()?;
    (level < 6).then_some(level + 1)
}

#[derive(Default)]
pub(super) struct Paragraph<T> {
    pub(super) text: T,
    pub(super) heading: Option<u8>,
    pub(super) list_level: Option<u8>,
}

#[derive(Default)]
pub(super) struct TableState<T> {
    rows: Vec<Vec<T>>,
    row: Vec<T>,
    cell: Vec<T>,
}

impl<T: Sink> TableState<T> {
    pub(super) fn start_row(&mut self) {
        self.row.clear();
    }

    pub(super) fn start_cell(&mut self) {
        self.cell.clear();
    }

    /// The cell's paragraphs, joined with spaces, become one cell of the row.
    pub(super) fn end_cell(&mut self) {
        let cell = join(&self.cell, " ");
        self.row.push(cell);
    }

    pub(super) fn end_row(&mut self) {
        let row = std::mem::take(&mut self.row);
        self.rows.push(row);
    }
}

/// Tracks what every reader of a text part must agree on: which events are
/// inside an `mc:Fallback` (skipped), and the number of each text node (a
/// non-empty element named `t`, in document order, outside fallbacks). The
/// rewriter uses the same walker, so its node numbers match the source map.
#[derive(Debug, Default)]
pub(crate) struct Walker {
    fallback_depth: usize,
    text_nodes: usize,
}

impl Walker {
    /// True when `event` must be skipped because it is inside an
    /// `mc:Fallback`, which repeats the `mc:Choice` content (the fallback's
    /// own start and end are skipped too).
    pub(crate) fn skips(&mut self, event: &Event<'_>) -> bool {
        if self.fallback_depth > 0 {
            match event {
                Event::Start(e) if local(e) == "Fallback" => self.fallback_depth += 1,
                Event::End(e) if AsRef::<str>::as_ref(&e.local_name()) == "Fallback" => {
                    self.fallback_depth -= 1;
                }
                Event::Eof => return false,
                _ => {}
            }
            return true;
        }
        if let Event::Start(e) = event
            && local(e) == "Fallback"
        {
            self.fallback_depth = 1;
            return true;
        }
        false
    }

    /// How many text nodes were started so far.
    pub(crate) fn text_nodes(&self) -> usize {
        self.text_nodes
    }

    /// The number of the text node that `event` starts, if it starts one.
    /// Call it for every event that [`Self::skips`] lets through.
    pub(crate) fn text_node(&mut self, event: &Event<'_>) -> Option<usize> {
        match event {
            Event::Start(e) if local(e) == "t" => {
                self.text_nodes += 1;
                Some(self.text_nodes - 1)
            }
            _ => None,
        }
    }
}

/// Decoded text of a text event inside a text node.
pub(crate) fn text_content(e: &BytesText<'_>) -> String {
    e.xml10_content().into_owned()
}

/// Decoded text of an entity or character reference inside a text node;
/// unknown entities are dropped.
pub(crate) fn ref_content(e: &BytesRef<'_>) -> String {
    let name = e.xml10_content();
    quick_xml::escape::unescape(&format!("&{name};"))
        .map(|s| s.into_owned())
        .unwrap_or_default()
}

/// The text node being read: its part, number and decoded length so far.
struct TextNode {
    part: usize,
    node: usize,
    len: usize,
}

impl TextNode {
    fn push<T: Sink>(&mut self, paragraphs: &mut [Paragraph<T>], text: &str) {
        let src = Src {
            part: self.part,
            node: self.node,
            offset: self.len,
        };
        self.len += text.len();
        if let Some(p) = paragraphs.last_mut() {
            p.text.push_src(text, Some(src));
        }
    }
}

/// Parses a body, header, footer or notes part into blocks.
///
/// Paragraphs can nest (a text box inside a run holds its own paragraphs),
/// so they are kept on a stack: an inner paragraph becomes its own block and
/// the outer one keeps all of its text. The `mc:Fallback` branch of
/// `mc:AlternateContent` repeats the `mc:Choice` content and is skipped.
fn parse_part<T: Sink>(
    xml: &[u8],
    headings: &HashMap<String, u8>,
    part: usize,
) -> Result<Vec<Block<T>>, ExtractError> {
    let mut reader = Reader::from_reader(xml);
    let mut blocks = Vec::new();
    let mut paragraphs: Vec<Paragraph<T>> = Vec::new();
    let mut tables: Vec<TableState<T>> = Vec::new();
    let mut text: Option<TextNode> = None;
    let mut in_num = false;
    let mut walker = Walker::default();
    let mut buf = Vec::new();
    loop {
        let event = reader.read_event_into(&mut buf).map_err(corrupt)?;
        if walker.skips(&event) {
            buf.clear();
            continue;
        }
        if let Some(node) = walker.text_node(&event) {
            text = Some(TextNode { part, node, len: 0 });
        }
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(event, Event::Empty(_));
                match local(e).as_str() {
                    "p" if !empty => paragraphs.push(Paragraph::default()),
                    "tab" => push_plain(&mut paragraphs, "\t"),
                    "br" | "cr" => push_plain(&mut paragraphs, "\n"),
                    "pStyle" => {
                        if let (Some(p), Some(id)) = (paragraphs.last_mut(), attr(e, "w:val")) {
                            p.heading = headings.get(&id).copied();
                        }
                    }
                    "outlineLvl" => {
                        if let Some(p) = paragraphs.last_mut() {
                            p.heading = outline_level(e).or(p.heading);
                        }
                    }
                    "numPr" => {
                        in_num = !empty;
                        if let Some(p) = paragraphs.last_mut() {
                            p.list_level.get_or_insert(0);
                        }
                    }
                    "ilvl" if in_num => {
                        let level = attr(e, "w:val").and_then(|v| v.parse().ok());
                        if let (Some(p), Some(level)) = (paragraphs.last_mut(), level) {
                            p.list_level = Some(level);
                        }
                    }
                    "tbl" if !empty => tables.push(TableState::default()),
                    "tr" if !empty => {
                        if let Some(t) = tables.last_mut() {
                            t.start_row();
                        }
                    }
                    "tc" if !empty => {
                        if let Some(t) = tables.last_mut() {
                            t.start_cell();
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(ref e) => {
                if let Some(node) = text.as_mut() {
                    node.push(&mut paragraphs, &text_content(e));
                }
            }
            Event::GeneralRef(ref e) => {
                if let Some(node) = text.as_mut() {
                    node.push(&mut paragraphs, &ref_content(e));
                }
            }
            Event::End(ref e) => match AsRef::<str>::as_ref(&e.local_name()) {
                "t" => text = None,
                "numPr" => in_num = false,
                "p" => {
                    if let Some(p) = paragraphs.pop() {
                        finish_paragraph(p, &mut tables, &mut blocks);
                    }
                }
                "tc" => {
                    if let Some(t) = tables.last_mut() {
                        t.end_cell();
                    }
                }
                "tr" => {
                    if let Some(t) = tables.last_mut() {
                        t.end_row();
                    }
                }
                "tbl" => {
                    if let Some(t) = tables.pop() {
                        finish_table(t, &mut tables, &mut blocks)?;
                    }
                }
                _ => {}
            },
            Event::Eof => return Ok(blocks),
            _ => {}
        }
        buf.clear();
    }
}

fn push_plain<T: Sink>(paragraphs: &mut [Paragraph<T>], text: &str) {
    if let Some(p) = paragraphs.last_mut() {
        p.text.push_plain(text);
    }
}

pub(super) fn finish_paragraph<T: Sink>(
    p: Paragraph<T>,
    tables: &mut [TableState<T>],
    blocks: &mut Vec<Block<T>>,
) {
    let text = trim(&p.text);
    if text.is_empty() {
        return;
    }
    if let Some(table) = tables.last_mut() {
        table.cell.push(text);
        return;
    }
    blocks.push(match (p.heading, p.list_level) {
        (Some(level), _) => Block::Heading(level, text),
        (None, Some(level)) => Block::ListItem(level, text),
        (None, None) => Block::Paragraph(text),
    });
}

/// Renders a finished table, or flattens it into the enclosing table's cell.
pub(super) fn finish_table<T: Sink>(
    t: TableState<T>,
    tables: &mut [TableState<T>],
    blocks: &mut Vec<Block<T>>,
) -> Result<(), ExtractError> {
    if let Some(parent) = tables.last_mut() {
        let text: Vec<T> = t
            .rows
            .into_iter()
            .flatten()
            .filter(|c| !c.is_empty())
            .collect();
        if !text.is_empty() {
            parent.cell.push(join(&text, " "));
        }
        return Ok(());
    }
    let markdown = table::render_with(&t.rows)?;
    if !markdown.is_empty() {
        blocks.push(Block::Table(markdown));
    }
    Ok(())
}

pub(crate) fn local(e: &BytesStart<'_>) -> String {
    AsRef::<str>::as_ref(&e.local_name()).to_owned()
}

fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.try_get_attribute(name).ok().flatten().and_then(|a| {
        a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .ok()
            .map(|v| v.into_owned())
    })
}

fn corrupt<E>(_: E) -> ExtractError {
    ExtractError::Corrupt { format: FORMAT }
}
