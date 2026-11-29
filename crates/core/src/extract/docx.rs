//! DOCX extraction: paragraphs, headings, lists, tables, headers, footers and
//! notes, read straight from the WordprocessingML parts.

use std::collections::HashMap;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use super::zipguard::{GuardedZip, LIMITS};
use super::{ExtractError, table};

const FORMAT: &str = "docx";

/// Parts appended after the body, as `(heading, file name prefix)`.
const EXTRA_PARTS: &[(&str, &str)] = &[
    ("Header", "word/header"),
    ("Footer", "word/footer"),
    ("Footnotes", "word/footnotes"),
    ("Endnotes", "word/endnotes"),
];

pub(super) fn extract(bytes: &[u8]) -> Result<String, ExtractError> {
    let mut zip = GuardedZip::open(bytes, FORMAT, &LIMITS)?;
    let document = zip
        .read("word/document.xml")?
        .ok_or(ExtractError::Corrupt { format: FORMAT })?;
    let headings = match zip.read("word/styles.xml")? {
        Some(styles) => heading_styles(&styles)?,
        None => HashMap::new(),
    };

    let mut out = render(&parse_part(&document, &headings)?);
    let mut names = zip.names();
    names.sort();
    for (title, prefix) in EXTRA_PARTS {
        let mut blocks = Vec::new();
        for name in names
            .iter()
            .filter(|n| n.starts_with(prefix) && n.ends_with(".xml"))
        {
            if let Some(part) = zip.read(name)? {
                blocks.extend(parse_part(&part, &headings)?);
            }
        }
        if !blocks.is_empty() {
            out.push_str(&format!("\n\n## {title}\n\n"));
            out.push_str(&render(&blocks));
        }
    }
    Ok(out)
}

#[derive(Debug, PartialEq)]
enum Block {
    Paragraph(String),
    Heading(u8, String),
    ListItem(u8, String),
    Table(String),
}

fn render(blocks: &[Block]) -> String {
    let mut out = String::new();
    for (i, block) in blocks.iter().enumerate() {
        if i > 0 {
            let tight = matches!(
                (&blocks[i - 1], block),
                (Block::ListItem(..), Block::ListItem(..))
            );
            out.push_str(if tight { "\n" } else { "\n\n" });
        }
        match block {
            Block::Paragraph(text) => out.push_str(text),
            Block::Heading(level, text) => {
                out.push_str(&"#".repeat(usize::from(*level)));
                out.push(' ');
                out.push_str(text);
            }
            Block::ListItem(level, text) => {
                out.push_str(&"  ".repeat(usize::from(*level)));
                out.push_str("- ");
                out.push_str(text);
            }
            Block::Table(markdown) => out.push_str(markdown.trim_end()),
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
struct Paragraph {
    text: String,
    heading: Option<u8>,
    list_level: Option<u8>,
}

#[derive(Default)]
struct TableState {
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: Vec<String>,
}

/// Parses a body, header, footer or notes part into blocks.
///
/// Paragraphs can nest (a text box inside a run holds its own paragraphs),
/// so they are kept on a stack: an inner paragraph becomes its own block and
/// the outer one keeps all of its text. The `mc:Fallback` branch of
/// `mc:AlternateContent` repeats the `mc:Choice` content and is skipped.
fn parse_part(xml: &[u8], headings: &HashMap<String, u8>) -> Result<Vec<Block>, ExtractError> {
    let mut reader = Reader::from_reader(xml);
    let mut blocks = Vec::new();
    let mut paragraphs: Vec<Paragraph> = Vec::new();
    let mut tables: Vec<TableState> = Vec::new();
    let mut in_text = false;
    let mut in_num = false;
    let mut fallback_depth = 0usize;
    let mut buf = Vec::new();
    loop {
        let event = reader.read_event_into(&mut buf).map_err(corrupt)?;
        if fallback_depth > 0 {
            match &event {
                Event::Start(e) if local(e) == "Fallback" => fallback_depth += 1,
                Event::End(e) if AsRef::<str>::as_ref(&e.local_name()) == "Fallback" => {
                    fallback_depth -= 1;
                }
                Event::Eof => return Ok(blocks),
                _ => {}
            }
            buf.clear();
            continue;
        }
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(event, Event::Empty(_));
                match local(e).as_str() {
                    "Fallback" if !empty => fallback_depth = 1,
                    "p" if !empty => paragraphs.push(Paragraph::default()),
                    "t" if !empty => in_text = true,
                    "tab" => push_text(&mut paragraphs, "\t"),
                    "br" | "cr" => push_text(&mut paragraphs, "\n"),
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
                            t.row.clear();
                        }
                    }
                    "tc" if !empty => {
                        if let Some(t) = tables.last_mut() {
                            t.cell.clear();
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(ref e) if in_text => push_text(&mut paragraphs, &e.xml10_content()),
            Event::GeneralRef(ref e) if in_text => {
                let name = e.xml10_content();
                let resolved = quick_xml::escape::unescape(&format!("&{name};"))
                    .map(|s| s.into_owned())
                    .unwrap_or_default();
                push_text(&mut paragraphs, &resolved);
            }
            Event::End(ref e) => match AsRef::<str>::as_ref(&e.local_name()) {
                "t" => in_text = false,
                "numPr" => in_num = false,
                "p" => {
                    if let Some(p) = paragraphs.pop() {
                        finish_paragraph(p, &mut tables, &mut blocks);
                    }
                }
                "tc" => {
                    if let Some(t) = tables.last_mut() {
                        let cell = t.cell.join(" ");
                        t.row.push(cell);
                    }
                }
                "tr" => {
                    if let Some(t) = tables.last_mut() {
                        let row = std::mem::take(&mut t.row);
                        t.rows.push(row);
                    }
                }
                "tbl" => {
                    if let Some(t) = tables.pop() {
                        finish_table(t, &mut tables, &mut blocks);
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

fn push_text(paragraphs: &mut [Paragraph], text: &str) {
    if let Some(p) = paragraphs.last_mut() {
        p.text.push_str(text);
    }
}

fn finish_paragraph(p: Paragraph, tables: &mut [TableState], blocks: &mut Vec<Block>) {
    let text = p.text.trim().to_owned();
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
fn finish_table(t: TableState, tables: &mut [TableState], blocks: &mut Vec<Block>) {
    if let Some(parent) = tables.last_mut() {
        let text: Vec<String> = t
            .rows
            .into_iter()
            .flatten()
            .filter(|c| !c.is_empty())
            .collect();
        if !text.is_empty() {
            parent.cell.push(text.join(" "));
        }
        return;
    }
    let markdown = table::render(&t.rows);
    if !markdown.is_empty() {
        blocks.push(Block::Table(markdown));
    }
}

fn local(e: &BytesStart<'_>) -> String {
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
