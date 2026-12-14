//! ODT extraction: paragraphs, headings, lists, tables, headers, footers and
//! notes, read straight from the OpenDocument parts.
//!
//! The body and the notes are in `content.xml`; headers and footers are in
//! the master pages of `styles.xml`. The Markdown has the same shape as for
//! DOCX (the blocks and their rendering are shared with that extractor).
//! Comments (`office:annotation`) and text deleted with track changes (kept
//! in `text:tracked-changes`) are never read.

use std::collections::HashSet;

use quick_xml::NsReader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, ResolveResult};

use super::ExtractError;
use super::docx::{
    Block, Paragraph, TableState, finish_paragraph, finish_table, local, ref_content, render,
    text_content,
};
use super::zipguard::{GuardedZip, LIMITS};
use crate::rewrite::source::{Mapped, Sink, Src, push_char};

const FORMAT: &str = "odt";
pub(crate) const CONTENT: &str = "content.xml";
pub(crate) const STYLES: &str = "styles.xml";
pub(crate) const MANIFEST: &str = "META-INF/manifest.xml";
/// The parts whose text is extracted, in the order [`Src::part`] numbers
/// them.
pub(crate) const TEXT_PARTS: [&str; 2] = [CONTENT, STYLES];
/// The paragraph style that makes a paragraph a title. Internal style names
/// stay in English whatever the language of LibreOffice.
const TITLE_STYLE: &str = "Title";
/// Most spaces written for one `text:s`, so a forged count cannot exhaust
/// memory.
const MAX_SPACES: usize = 256;

pub(super) fn extract(bytes: &[u8]) -> Result<String, ExtractError> {
    extract_with::<String>(bytes).map(|(text, _)| text)
}

/// The text of [`extract`] (before normalization) with its source map, and
/// the names of the parts that [`Src::part`] indexes.
pub(crate) fn extract_mapped(bytes: &[u8]) -> Result<(Mapped, Vec<String>), ExtractError> {
    extract_with::<Mapped>(bytes)
}

fn extract_with<T: Sink>(bytes: &[u8]) -> Result<(T, Vec<String>), ExtractError> {
    let mut zip = GuardedZip::open(bytes, FORMAT, &LIMITS)?;
    if let Some(manifest) = zip.read(MANIFEST)?
        && encrypted(&manifest)?
    {
        return Err(ExtractError::Encrypted);
    }
    let content = zip
        .read(CONTENT)?
        .ok_or(ExtractError::Corrupt { format: FORMAT })?;
    let mut sections = parse_part::<T>(&content, 0, Section::Body)?;
    if let Some(styles) = zip.read(STYLES)? {
        sections.append(parse_part::<T>(&styles, 1, Section::Nowhere)?);
    }

    let mut out = render(&sections.body);
    for (title, blocks) in [
        ("Header", &sections.header),
        ("Footer", &sections.footer),
        ("Footnotes", &sections.footnotes),
        ("Endnotes", &sections.endnotes),
    ] {
        if !blocks.is_empty() {
            out.push_plain(&format!("\n\n## {title}\n\n"));
            out.append(&render(blocks));
        }
    }
    Ok((out, TEXT_PARTS.iter().map(|p| (*p).to_owned()).collect()))
}

/// True when the manifest says that some entry is encrypted (the document
/// has a password).
fn encrypted(manifest: &[u8]) -> Result<bool, ExtractError> {
    let mut reader = NsReader::from_reader(manifest);
    let mut buf = Vec::new();
    loop {
        let (resolved, event) = reader.read_resolved_event_into(&mut buf).map_err(corrupt)?;
        match event {
            Event::Start(ref e) | Event::Empty(ref e)
                if ns_of(&resolved) == Ns::Manifest && local(e) == "encryption-data" =>
            {
                return Ok(true);
            }
            Event::Eof => return Ok(false),
            _ => {}
        }
        buf.clear();
    }
}

/// The OpenDocument namespaces the readers tell apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ns {
    Office,
    Text,
    Table,
    Draw,
    Svg,
    Style,
    Form,
    Script,
    Math,
    Manifest,
    Fo,
    Number,
    Xlink,
    Xml,
    Dc,
    Meta,
    /// XHTML, which OpenDocument uses for RDFa metadata.
    Xhtml,
    Chart,
    /// LibreOffice extensions.
    Loext,
    /// Other namespaces of OpenDocument, LibreOffice, OpenOffice and the W3C
    /// that documents use (3D, extensions, events…).
    Known,
    Other,
}

pub(crate) fn ns_of(result: &ResolveResult<'_>) -> Ns {
    let ResolveResult::Bound(Namespace(uri)) = result else {
        return Ns::Other;
    };
    ns_of_uri(uri)
}

/// The namespace of a namespace URI.
pub(crate) fn ns_of_uri(uri: &str) -> Ns {
    match uri {
        "urn:oasis:names:tc:opendocument:xmlns:office:1.0" => Ns::Office,
        "urn:oasis:names:tc:opendocument:xmlns:text:1.0" => Ns::Text,
        "urn:oasis:names:tc:opendocument:xmlns:table:1.0" => Ns::Table,
        "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" => Ns::Draw,
        "urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" => Ns::Svg,
        "urn:oasis:names:tc:opendocument:xmlns:style:1.0" => Ns::Style,
        "urn:oasis:names:tc:opendocument:xmlns:form:1.0" => Ns::Form,
        "urn:oasis:names:tc:opendocument:xmlns:script:1.0" => Ns::Script,
        "http://www.w3.org/1998/Math/MathML" => Ns::Math,
        "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" => Ns::Manifest,
        "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" => Ns::Fo,
        "urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" => Ns::Number,
        "http://www.w3.org/1999/xlink" => Ns::Xlink,
        "http://www.w3.org/XML/1998/namespace" => Ns::Xml,
        "http://purl.org/dc/elements/1.1/" => Ns::Dc,
        "urn:oasis:names:tc:opendocument:xmlns:meta:1.0" => Ns::Meta,
        "http://www.w3.org/1999/xhtml" => Ns::Xhtml,
        "urn:oasis:names:tc:opendocument:xmlns:chart:1.0" => Ns::Chart,
        "urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0" => Ns::Loext,
        uri if KNOWN_NAMESPACES.contains(&uri) => Ns::Known,
        _ => Ns::Other,
    }
}

/// The URIs of the other namespaces in [`Ns::Known`]: exactly these, since a
/// URI that only looks like one could be any text.
const KNOWN_NAMESPACES: &[&str] = &[
    "urn:oasis:names:tc:opendocument:xmlns:dr3d:1.0",
    "urn:oasis:names:tc:opendocument:xmlns:config:1.0",
    "urn:oasis:names:tc:opendocument:xmlns:presentation:1.0",
    "urn:oasis:names:tc:opendocument:xmlns:animation:1.0",
    "urn:oasis:names:tc:opendocument:xmlns:smil-compatible:1.0",
    "urn:oasis:names:tc:opendocument:xmlns:database:1.0",
    "urn:oasis:names:tc:opendocument:xmlns:of:1.2",
    "urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0",
    "urn:openoffice:names:experimental:ooo-ms-interop:xmlns:field:1.0",
    "urn:openoffice:names:experimental:ooxml-odf-interop:xmlns:form:1.0",
    "http://openoffice.org/2004/office",
    "http://openoffice.org/2004/writer",
    "http://openoffice.org/2004/calc",
    "http://openoffice.org/2009/office",
    "http://openoffice.org/2009/table",
    "http://openoffice.org/2010/draw",
    "http://openoffice.org/2005/report",
    "http://www.w3.org/TR/css3-text/",
    "http://www.w3.org/2003/g/data-view#",
    "http://www.w3.org/2001/XMLSchema-instance",
    "http://www.w3.org/2001/XMLSchema",
    "http://www.w3.org/2002/xforms",
    "http://www.w3.org/2001/xml-events",
];

/// Elements skipped with all their content by every reader of a text part:
/// comments and the record of tracked changes (deleted text and the
/// author of each change).
pub(crate) fn skipped(ns: Ns, name: &str) -> bool {
    matches!(
        (ns, name),
        (Ns::Office, "annotation") | (Ns::Text, "tracked-changes")
    )
}

/// Elements whose content is not document text, so the extractor does not
/// read it: image titles and descriptions, the number of a note (repeated
/// from the note itself), templates of indexes, embedded images, objects,
/// forms, scripts and formulas.
pub(crate) fn ignored(ns: Ns, name: &str) -> bool {
    match ns {
        Ns::Svg => matches!(name, "title" | "desc"),
        Ns::Text => matches!(
            name,
            "note-citation"
                | "table-of-content-source"
                | "illustration-index-source"
                | "table-index-source"
                | "object-index-source"
                | "user-index-source"
                | "alphabetical-index-source"
                | "bibliography-source"
        ),
        Ns::Office => matches!(
            name,
            "binary-data" | "event-listeners" | "forms" | "scripts"
        ),
        Ns::Draw => matches!(
            name,
            "image" | "object" | "object-ole" | "plugin" | "applet"
        ),
        Ns::Form | Ns::Script | Ns::Math => true,
        _ => false,
    }
}

/// Tracks what every reader of a text part must agree on: which events are
/// skipped (see [`skipped`]), and the number of each text node. A text node
/// is a run of character data (text and entity references with no markup
/// between them), numbered in document order outside skipped content. The
/// rewriter uses the same walker, so its node numbers match the source map.
#[derive(Debug, Default)]
pub(crate) struct Walker {
    skip_depth: usize,
    in_text: bool,
    text_nodes: usize,
}

impl Walker {
    /// True when `event` must be skipped because it is, or is inside, an
    /// element that [`skipped`] names. `ns` is the namespace of the event's
    /// element.
    pub(crate) fn skips(&mut self, ns: Ns, event: &Event<'_>) -> bool {
        if self.skip_depth > 0 {
            match event {
                Event::Start(_) => self.skip_depth += 1,
                Event::End(_) => self.skip_depth -= 1,
                Event::Eof => return false,
                _ => {}
            }
            return true;
        }
        match event {
            Event::Start(e) if skipped(ns, &local(e)) => {
                self.skip_depth = 1;
                self.in_text = false;
                true
            }
            Event::Empty(e) if skipped(ns, &local(e)) => {
                self.in_text = false;
                true
            }
            _ => false,
        }
    }

    /// How many text nodes were started so far.
    pub(crate) fn text_nodes(&self) -> usize {
        self.text_nodes
    }

    /// The number of the text node that `event` starts, if it starts one.
    /// Call it for every event that [`Self::skips`] lets through: any event
    /// that is not character data ends the current node.
    pub(crate) fn text_node(&mut self, event: &Event<'_>) -> Option<usize> {
        match event {
            Event::Text(_) | Event::GeneralRef(_) => {
                if self.in_text {
                    return None;
                }
                self.in_text = true;
                self.text_nodes += 1;
                Some(self.text_nodes - 1)
            }
            _ => {
                self.in_text = false;
                None
            }
        }
    }
}

/// Where finished blocks go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Body,
    Header,
    Footer,
    Footnotes,
    Endnotes,
    /// Outside any text (styles.xml outside its master pages).
    Nowhere,
}

/// The blocks of a part, per section.
struct Sections<T> {
    body: Vec<Block<T>>,
    header: Vec<Block<T>>,
    footer: Vec<Block<T>>,
    footnotes: Vec<Block<T>>,
    endnotes: Vec<Block<T>>,
    nowhere: Vec<Block<T>>,
}

impl<T> Default for Sections<T> {
    fn default() -> Self {
        Self {
            body: Vec::new(),
            header: Vec::new(),
            footer: Vec::new(),
            footnotes: Vec::new(),
            endnotes: Vec::new(),
            nowhere: Vec::new(),
        }
    }
}

impl<T> Sections<T> {
    fn blocks(&mut self, section: Section) -> &mut Vec<Block<T>> {
        match section {
            Section::Body => &mut self.body,
            Section::Header => &mut self.header,
            Section::Footer => &mut self.footer,
            Section::Footnotes => &mut self.footnotes,
            Section::Endnotes => &mut self.endnotes,
            Section::Nowhere => &mut self.nowhere,
        }
    }

    fn append(&mut self, other: Self) {
        self.body.extend(other.body);
        self.header.extend(other.header);
        self.footer.extend(other.footer);
        self.footnotes.extend(other.footnotes);
        self.endnotes.extend(other.endnotes);
    }
}

/// A section being read (the body, a header, a footer or a note), with its
/// open tables and the depth of its open lists.
struct Scope<T> {
    section: Section,
    tables: Vec<TableState<T>>,
    lists: usize,
}

impl<T> Scope<T> {
    fn new(section: Section) -> Self {
        Self {
            section,
            tables: Vec::new(),
            lists: 0,
        }
    }
}

/// A paragraph being read, and whether its text ends with a space collapsed
/// from white space in the character data.
struct Para<T> {
    inner: Paragraph<T>,
    space: bool,
}

/// The text node being read: its part, number and decoded length so far.
struct TextNode {
    part: usize,
    node: usize,
    len: usize,
}

impl TextNode {
    /// Appends character data to the innermost paragraph. As OpenDocument
    /// says, each run of white space (space, tab, line break) is one space;
    /// spaces, tabs and line breaks written as elements are kept.
    fn push<T: Sink>(&mut self, paragraphs: &mut [Para<T>], text: &str) {
        let start = self.len;
        self.len += text.len();
        let Some(p) = paragraphs.last_mut() else {
            return;
        };
        for (i, c) in text.char_indices() {
            let src = Some(Src {
                part: self.part,
                node: self.node,
                offset: start + i,
            });
            if matches!(c, ' ' | '\t' | '\n' | '\r') {
                if !p.space {
                    push_char(&mut p.inner.text, ' ', src);
                    p.space = true;
                }
            } else {
                push_char(&mut p.inner.text, c, src);
                p.space = false;
            }
        }
    }
}

fn push_plain<T: Sink>(paragraphs: &mut [Para<T>], text: &str) {
    if let Some(p) = paragraphs.last_mut() {
        p.inner.text.push_plain(text);
        p.space = false;
    }
}

/// Parses `content.xml` or `styles.xml` into blocks, per section. `section`
/// is where text outside headers, footers and notes goes.
///
/// Paragraphs can nest (a text box inside a paragraph holds its own
/// paragraphs, and so does a note), so they are kept on a stack: an inner
/// paragraph becomes its own block and the outer one keeps all of its text.
fn parse_part<T: Sink>(
    xml: &[u8],
    part: usize,
    section: Section,
) -> Result<Sections<T>, ExtractError> {
    let mut reader = NsReader::from_reader(xml);
    let mut out = Sections::default();
    let mut scopes: Vec<Scope<T>> = vec![Scope::new(section)];
    let mut paragraphs: Vec<Para<T>> = Vec::new();
    let mut titles: HashSet<String> = HashSet::from([TITLE_STYLE.to_owned()]);
    let mut text: Option<TextNode> = None;
    let mut ignore = 0usize;
    let mut walker = Walker::default();
    let mut buf = Vec::new();
    loop {
        let (resolved, event) = reader.read_resolved_event_into(&mut buf).map_err(corrupt)?;
        let ns = ns_of(&resolved);
        if walker.skips(ns, &event) {
            buf.clear();
            continue;
        }
        if let Some(node) = walker.text_node(&event) {
            text = Some(TextNode { part, node, len: 0 });
        }
        if ignore > 0 && !matches!(event, Event::Eof) {
            match event {
                Event::Start(_) => ignore += 1,
                Event::End(_) => ignore -= 1,
                _ => {}
            }
            buf.clear();
            continue;
        }
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(event, Event::Empty(_));
                let name = local(e);
                if ignored(ns, &name) {
                    if !empty {
                        ignore = 1;
                    }
                    buf.clear();
                    continue;
                }
                let scope = current(&mut scopes);
                match (ns, name.as_str()) {
                    (Ns::Text, "p" | "h") if !empty => {
                        let heading = if name == "h" {
                            Some(outline_level(&reader, e))
                        } else {
                            attr(&reader, e, Ns::Text, "style-name")
                                .filter(|s| titles.contains(s))
                                .map(|_| 1)
                        };
                        let list_level = scope
                            .lists
                            .checked_sub(1)
                            .map(|l| u8::try_from(l).unwrap_or(u8::MAX));
                        paragraphs.push(Para {
                            inner: Paragraph {
                                text: T::default(),
                                heading,
                                list_level,
                            },
                            space: false,
                        });
                    }
                    (Ns::Text, "s") => {
                        let count = attr(&reader, e, Ns::Text, "c")
                            .and_then(|c| c.parse::<usize>().ok())
                            .unwrap_or(1)
                            .min(MAX_SPACES);
                        push_plain(&mut paragraphs, &" ".repeat(count));
                    }
                    (Ns::Text, "tab") => push_plain(&mut paragraphs, "\t"),
                    (Ns::Text, "line-break") => push_plain(&mut paragraphs, "\n"),
                    (Ns::Text, "list") if !empty => scope.lists += 1,
                    (Ns::Text, "note") if !empty => {
                        let class = attr(&reader, e, Ns::Text, "note-class");
                        let section = if class.as_deref() == Some("endnote") {
                            Section::Endnotes
                        } else {
                            Section::Footnotes
                        };
                        scopes.push(Scope::new(section));
                    }
                    (Ns::Style, "header" | "header-left" | "header-first") if !empty => {
                        scopes.push(Scope::new(Section::Header));
                    }
                    (Ns::Style, "footer" | "footer-left" | "footer-first") if !empty => {
                        scopes.push(Scope::new(Section::Footer));
                    }
                    (Ns::Style, "style") => {
                        if attr(&reader, e, Ns::Style, "family").as_deref() == Some("paragraph")
                            && attr(&reader, e, Ns::Style, "parent-style-name").as_deref()
                                == Some(TITLE_STYLE)
                            && let Some(style) = attr(&reader, e, Ns::Style, "name")
                        {
                            titles.insert(style);
                        }
                    }
                    (Ns::Table, "table") if !empty => scope.tables.push(TableState::default()),
                    (Ns::Table, "table-row") if !empty => {
                        if let Some(t) = scope.tables.last_mut() {
                            t.start_row();
                        }
                    }
                    (Ns::Table, "table-cell" | "covered-table-cell") => {
                        if let Some(t) = scope.tables.last_mut() {
                            t.start_cell();
                            // An empty cell still takes its column.
                            if empty {
                                t.end_cell();
                            }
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
            Event::End(ref e) => {
                let name = AsRef::<str>::as_ref(&e.local_name()).to_owned();
                match (ns, name.as_str()) {
                    (Ns::Text, "p" | "h") => {
                        if let Some(p) = paragraphs.pop() {
                            let scope = current(&mut scopes);
                            finish_paragraph(p.inner, &mut scope.tables, out.blocks(scope.section));
                        }
                    }
                    (Ns::Text, "list") => {
                        let scope = current(&mut scopes);
                        scope.lists = scope.lists.saturating_sub(1);
                    }
                    (Ns::Text, "note")
                    | (
                        Ns::Style,
                        "header" | "header-left" | "header-first" | "footer" | "footer-left"
                        | "footer-first",
                    ) => {
                        if scopes.len() > 1 {
                            scopes.pop();
                        }
                    }
                    (Ns::Table, "table-cell" | "covered-table-cell") => {
                        if let Some(t) = current(&mut scopes).tables.last_mut() {
                            t.end_cell();
                        }
                    }
                    (Ns::Table, "table-row") => {
                        if let Some(t) = current(&mut scopes).tables.last_mut() {
                            t.end_row();
                        }
                    }
                    (Ns::Table, "table") => {
                        let scope = current(&mut scopes);
                        if let Some(t) = scope.tables.pop() {
                            finish_table(t, &mut scope.tables, out.blocks(scope.section))?;
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => return Ok(out),
            _ => {}
        }
        buf.clear();
    }
}

/// The innermost scope. The first one is never popped, so there is always
/// one.
fn current<T>(scopes: &mut Vec<Scope<T>>) -> &mut Scope<T> {
    if scopes.is_empty() {
        scopes.push(Scope::new(Section::Nowhere));
    }
    let last = scopes.len() - 1;
    &mut scopes[last]
}

/// Heading level of a `text:h`: its outline level, 1 when missing, at most 6.
fn outline_level<R>(reader: &NsReader<R>, e: &BytesStart<'_>) -> u8 {
    attr(reader, e, Ns::Text, "outline-level")
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(1)
        .clamp(1, 6)
}

/// The value of attribute `name` in namespace `ns`.
pub(crate) fn attr<R>(
    reader: &NsReader<R>,
    e: &BytesStart<'_>,
    ns: Ns,
    name: &str,
) -> Option<String> {
    e.attributes().filter_map(Result::ok).find_map(|a| {
        let (resolved, local) = reader.resolver().resolve_attribute(a.key);
        if ns_of(&resolved) != ns || AsRef::<str>::as_ref(&local) != name {
            return None;
        }
        a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .ok()
            .map(|v| v.into_owned())
    })
}

fn corrupt<E>(_: E) -> ExtractError {
    ExtractError::Corrupt { format: FORMAT }
}
