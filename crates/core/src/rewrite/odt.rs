//! Rewriting a .odt in place.
//!
//! 1. The original is extracted again with its source map, and the text must
//!    be exactly the analyzed text.
//! 2. Each replacement is written where its text comes from: the token goes
//!    into the first text node holding part of the value (so it keeps that
//!    span's formatting) and the value is removed from every other node.
//! 3. Everything Nemo does not analyze is removed. The package is rebuilt
//!    with only `mimetype` (first and stored, as the format requires),
//!    `content.xml`, `styles.xml`, a new `META-INF/manifest.xml` and, when an
//!    image was blanked, one blank image. Metadata (`meta.xml`,
//!    `manifest.rdf`), settings, the thumbnail, macros, embedded objects,
//!    pictures and any other entry are dropped. Inside the two kept parts:
//!    - a text node keeps only the characters that were analyzed, plus
//!      white space;
//!    - comments are removed, tracked changes accepted (the record of
//!      changes, with deleted text and authors, is removed);
//!    - images point to one blank image and keep their frame and size; their
//!      names, titles and descriptions are removed. Embedded objects, plug-ins
//!      and floating frames become the blank image too;
//!    - forms, scripts, event listeners, links, reference marks, index marks,
//!      user bookmarks, variable and user field declarations are removed, and
//!      fields that are not page numbers or counts are replaced by the text
//!      they show (which was analyzed);
//!    - elements and attributes in namespaces Nemo does not know are removed,
//!      and so are stored values (`office:value`, `text:date-value`…) and
//!      attributes that hold free text;
//!    - style names become generated names unless they are LibreOffice
//!      built-in names, fonts pass the font allow-list or become the generic
//!      font of their family, ids and names of lists, tables, sections and
//!      notes become generated ids, list labels keep only symbols, and every
//!      other attribute value must be a number, a keyword, a colour or
//!      drawing geometry, or it is removed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Write};

use quick_xml::events::{BytesDecl, BytesStart, BytesText, Event};
use quick_xml::{NsReader, Writer};
use zip::write::SimpleFileOptions;

use super::docx::BLANK_PNG;
use super::values::{self, Names};
use super::{NodeKey, NodeText, Removed, RewriteError, Rewritten, locate_in, rebuild};
use crate::extract::docx::{local, ref_content, text_content};
use crate::extract::odt::{self as extractor, MANIFEST, Ns, Walker, attr, ns_of, ns_of_uri};
use crate::extract::zipguard::{GuardedZip, LIMITS};
use crate::substitute::Replacement;

const FORMAT: &str = "odt";
const MIMETYPE_ENTRY: &str = "mimetype";
const MIMETYPE: &str = "application/vnd.oasis.opendocument.text";
/// The blank image every picture points to: a 1×1 white PNG.
const BLANK_PART: &str = "Pictures/nemo-blank.png";
const XLINK: &str = "http://www.w3.org/1999/xlink";
/// The prefixes OpenDocument, LibreOffice and OpenOffice write for their
/// namespaces: elements and attributes under any other prefix are removed.
const PREFIXES: &[&str] = &[
    "office",
    "style",
    "text",
    "table",
    "draw",
    "fo",
    "xlink",
    "dc",
    "meta",
    "number",
    "svg",
    "chart",
    "dr3d",
    "math",
    "form",
    "script",
    "config",
    "presentation",
    "anim",
    "smil",
    "db",
    "manifest",
    "ooo",
    "ooow",
    "oooc",
    "dom",
    "xforms",
    "xsd",
    "xsi",
    "rpt",
    "of",
    "xhtml",
    "grddl",
    "officeooo",
    "tableooo",
    "drawooo",
    "calcext",
    "loext",
    "field",
    "formx",
    "css3t",
];

const MANIFEST_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
/// Entries that hold document metadata.
const METADATA_ENTRIES: &[&str] = &["meta.xml", "manifest.rdf"];

/// Elements of the text namespace that are kept (their attributes are still
/// checked). Any other element of that namespace is a field or a mark: a
/// field is replaced by the text it shows, a mark is removed.
const KEPT_TEXT: &[&str] = &[
    "p",
    "h",
    "span",
    "s",
    "tab",
    "line-break",
    "soft-page-break",
    "list",
    "list-item",
    "list-header",
    "numbered-paragraph",
    "number",
    "section",
    "note",
    "note-citation",
    "note-body",
    "page-number",
    "page-count",
    "chapter",
    "word-count",
    "character-count",
    "paragraph-count",
    "table-count",
    "image-count",
    "object-count",
    "sequence-decls",
    "sequence-decl",
    "sequence",
    "sequence-ref",
    "note-ref",
    "bookmark",
    "bookmark-start",
    "bookmark-end",
    "bookmark-ref",
    "ruby",
    "ruby-base",
    "ruby-text",
    "table-of-content",
    "illustration-index",
    "table-index",
    "object-index",
    "user-index",
    "alphabetical-index",
    "bibliography",
    "index-body",
    "index-title",
    "index-title-template",
    "index-source-styles",
    "index-source-style",
    "list-style",
    "list-level-style-number",
    "list-level-style-bullet",
    "list-level-style-image",
    "list-level-properties",
    "list-level-label-alignment",
    "outline-style",
    "outline-level-style",
    "notes-configuration",
    "note-continuation-notice-forward",
    "note-continuation-notice-backward",
    "linenumbering-configuration",
    "linenumbering-separator",
    "bibliography-configuration",
    "sort-key",
    "page-sequence",
    "page",
];

/// Sequences that LibreOffice creates (captions of illustrations, tables…).
const BUILT_IN_SEQUENCES: &[&str] = &["Illustration", "Table", "Text", "Drawing", "Figure"];

/// Text-namespace elements whose `text:name` names the element itself.
const NAMED_TEXT: &[&str] = &[
    "section",
    "table-of-content",
    "illustration-index",
    "table-index",
    "object-index",
    "user-index",
    "alphabetical-index",
    "bibliography",
    "index-title",
];

/// Drawing styles named with `draw:name` (references use the same name).
const DRAW_STYLES: &[&str] = &[
    "gradient",
    "hatch",
    "marker",
    "fill-image",
    "stroke-dash",
    "opacity",
];

/// Attributes (besides `…style-name`) whose value is a style name.
const STYLE_REFERENCES: &[&str] = &[
    "page-layout-name",
    "master-page-name",
    "next-page-layout-name",
    "fill-gradient-name",
    "fill-hatch-name",
    "fill-image-name",
    "opacity-name",
    "marker-start",
    "marker-end",
    "stroke-dash",
];

/// Attributes of the office, text and table namespaces that hold stored
/// values or free text written by someone.
const FREE_TEXT: &[&str] = &[
    "value",
    "value-type",
    "date-value",
    "time-value",
    "boolean-value",
    "string-value",
    "currency",
    "formula",
    "condition",
    "string-value-if-true",
    "string-value-if-false",
    "string-value-phonetic",
    "description",
    "label",
    "key1",
    "key2",
    "key1-phonetic",
    "key2-phonetic",
    "protection-key",
    "protection-key-digest-algorithm",
    "protection-key-digest-algorithm-2",
    "title",
    "target-frame-name",
    "name",
    "duration",
    "alias",
];

/// Drawing attributes whose value is geometry (paths, points, formulas).
const GEOMETRY: &[&str] = &[
    "d",
    "points",
    "viewBox",
    "transform",
    "enhanced-path",
    "modifiers",
    "formula",
    "glue-points",
    "text-areas",
    "clip",
];

/// Attributes whose value is a list of tokens (`0.5pt solid #000000`,
/// `super 58%`), with their most tokens. Any other attribute holds one
/// token.
const LISTS: &[(&str, usize)] = &[
    ("border", 3),
    ("border-top", 3),
    ("border-bottom", 3),
    ("border-left", 3),
    ("border-right", 3),
    ("border-line-width", 3),
    ("border-line-width-top", 3),
    ("border-line-width-bottom", 3),
    ("border-line-width-left", 3),
    ("border-line-width-right", 3),
    ("shadow", 4),
    ("text-shadow", 4),
    ("text-position", 2),
];

/// The classes of the paragraph styles that LibreOffice creates.
const STYLE_CLASSES: &[&str] = &["text", "chapter", "list", "index", "extra", "html"];

/// Values of `style:writing-mode`.
const WRITING_MODES: &[&str] = &[
    "lr-tb", "rl-tb", "tb-rl", "tb-lr", "lr", "rl", "tb", "bt-lr", "page",
];

/// Values of `fo:hyphenation-keep`.
const HYPHENATION_KEEP: &[&str] = &["auto", "page", "column", "spread", "always"];

/// The layers of drawings that LibreOffice creates.
const BUILT_IN_LAYERS: &[&str] = &[
    "layout",
    "background",
    "backgroundobjects",
    "controls",
    "measurelines",
];

/// The kinds of chart.
const CHART_CLASSES: &[&str] = &[
    "chart:line",
    "chart:area",
    "chart:circle",
    "chart:ring",
    "chart:scatter",
    "chart:radar",
    "chart:filled-radar",
    "chart:bar",
    "chart:stock",
    "chart:bubble",
    "chart:surface",
    "chart:gantt",
];

/// Attributes of the text namespace that are kept (when their value passes),
/// besides names, ids, styles and labels, which are checked on their own.
/// Any other attribute of the namespace is removed.
const TEXT_ATTRIBUTES: &[&str] = &[
    "anchor-type",
    "anchor-page-number",
    "outline-level",
    "is-list-header",
    "restart-numbering",
    "start-value",
    "level",
    "display",
    "display-levels",
    "protected",
    "continue-numbering",
    "consecutive-numbering",
    "note-class",
    "start-numbering-at",
    "footnotes-position",
    "number-position",
    "number-lines",
    "count-empty-lines",
    "count-in-text-boxes",
    "increment",
    "offset",
    "restart-on-page",
    "c",
    "tab-ref",
    "select-page",
    "page-adjust",
    "fixed",
    "display-outline-level",
    "separation-character",
    "reference-format",
    "index-scope",
    "relative-tab-stop-position",
    "use-index-marks",
    "use-index-source-styles",
    "use-outline-level",
    "copy-outline-levels",
    "use-caption",
    "caption-sequence-format",
    "use-objects",
    "use-graphics",
    "use-tables",
    "use-floating-frames",
    "use-draw-objects",
    "use-chart-objects",
    "use-math-objects",
    "use-spreadsheet-objects",
    "use-other-objects",
    "bullet-relative-size",
    "min-label-width",
    "min-label-distance",
    "space-before",
    "list-level-position-and-space-mode",
    "label-followed-by",
    "list-tab-stop-position",
    "main-entry",
    "combine-entries",
    "combine-entries-with-dash",
    "combine-entries-with-pp",
    "alphabetical-separators",
    "capitalize-entries",
    "ignore-case",
    "use-keys-as-entries",
    "sort-ascending",
    "sort-by-position",
    "sort-algorithm",
    "key",
    "numbered-entries",
    "bibliography-type",
    "bibliography-data-field",
    "dont-balance-text-columns",
    "global",
    "use-soft-page-breaks",
];

/// LibreOffice extension attributes that are kept (when their value
/// passes). Any other one is removed.
const LOEXT_ATTRIBUTES: &[&str] = &[
    "contextual-spacing",
    "char-shading-value",
    "opacity",
    "margin-gutter",
    "hyphenation-no-caps",
    "hyphenation-no-last-word",
    "hyphenation-word-char-count",
    "hyphenation-zone",
    "showing-place-holder",
    "checkbox",
    "checked",
    "picture",
    "date",
    "plain-text",
    "combobox",
    "dropdown",
];

/// Elements whose image link points to the blank image.
const IMAGE_LINKS: &[(Ns, &str)] = &[
    (Ns::Style, "background-image"),
    (Ns::Draw, "fill-image"),
    (Ns::Text, "list-level-style-image"),
];

/// Attributes an element cannot do without: when one is removed, the element
/// is removed.
const REQUIRED: &[&str] = &[
    "family",
    "position",
    "level",
    "style",
    "d",
    "viewBox",
    "condition",
];

pub(super) fn rewrite(
    original: &[u8],
    text: &str,
    replacements: &[Replacement],
) -> Result<Rewritten, RewriteError> {
    let (raw, parts) = extractor::extract_mapped(original)?;
    let nodes = locate_in(&raw, text, replacements)?;
    rewrite_package(original, &parts, &nodes)
}

/// How many things of each kind were removed.
#[derive(Debug, Default)]
struct Tally {
    comments: usize,
    tracked: usize,
    images: usize,
    other: usize,
}

fn rewrite_package(
    original: &[u8],
    parts: &[String],
    nodes: &HashMap<NodeKey, NodeText>,
) -> Result<Rewritten, RewriteError> {
    let mut zip = GuardedZip::open(original, FORMAT, &LIMITS)?;
    let names = zip.names();
    if let Some(mimetype) = zip.read(MIMETYPE_ENTRY)?
        && mimetype.trim_ascii() != MIMETYPE.as_bytes()
    {
        return Err(RewriteError::Unsupported {
            format: FORMAT,
            reason: "not an OpenDocument text",
        });
    }
    let version = zip.read(MANIFEST)?.and_then(|m| manifest_version(&m));
    let mut xmls = Vec::new();
    for part in parts {
        if let Some(xml) = zip.read(part)? {
            xmls.push((part.clone(), xml));
        }
    }
    // A font name refers to the declaration of its own part first.
    let declared: Vec<HashMap<String, String>> =
        xmls.iter().map(|(_, xml)| font_families(xml)).collect();
    let mut layout_names = Names::new(HashMap::new());
    let mut tally = Tally::default();
    let mut blank = false;
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for (i, (name, xml)) in xmls.iter().enumerate() {
        let Some(part) = parts.iter().position(|p| p == name) else {
            continue;
        };
        let mut families = HashMap::new();
        for (j, other) in declared.iter().enumerate() {
            if j != i {
                families.extend(other.clone());
            }
        }
        families.extend(declared[i].clone());
        layout_names.set_families(families);
        let mut scrub = Scrub {
            part,
            nodes,
            tally: &mut tally,
            names: &mut layout_names,
            blank_used: false,
            font_faces: HashSet::new(),
            frames: Vec::new(),
            citation_label: false,
            notes: HashMap::new(),
            note_number: 0,
            value_open: false,
            spacers: Vec::new(),
        };
        let out = scrub.run(xml)?;
        blank |= scrub.blank_used;
        files.push((name.clone(), out));
    }
    tally.other += layout_names.replaced;

    let mut metadata = false;
    let mut media = 0;
    for name in &names {
        if name.ends_with('/') || name == MIMETYPE_ENTRY || name == MANIFEST || parts.contains(name)
        {
            continue;
        }
        if METADATA_ENTRIES.contains(&name.as_str()) {
            metadata = true;
        } else if name.starts_with("Pictures/") {
            media += 1;
        } else {
            tally.other += 1;
        }
    }

    let mut removed = BTreeMap::new();
    if metadata {
        removed.insert(Removed::Metadata, 1);
    }
    let images = if tally.images > 0 {
        tally.images
    } else {
        media
    };
    for (kind, n) in [
        (Removed::Comments, tally.comments),
        (Removed::TrackedDeletions, tally.tracked),
        (Removed::Images, images),
        (Removed::OtherParts, tally.other),
    ] {
        if n > 0 {
            removed.insert(kind, n);
        }
    }

    if blank {
        files.push((BLANK_PART.to_owned(), BLANK_PNG.to_vec()));
    }
    let manifest = manifest_xml(version.as_deref(), &files);
    let bytes = write_zip(manifest, files)?;
    Ok(Rewritten { bytes, removed })
}

/// The ODF version of the original manifest, when it is a plain version
/// number.
fn manifest_version(xml: &[u8]) -> Option<String> {
    let mut reader = NsReader::from_reader(xml);
    let mut buf = Vec::new();
    loop {
        let (resolved, event) = reader.read_resolved_event_into(&mut buf).ok()?;
        match event {
            Event::Start(ref e) | Event::Empty(ref e)
                if ns_of(&resolved) == Ns::Manifest && local(e) == "manifest" =>
            {
                let version = attr(&reader, e, Ns::Manifest, "version")?;
                let mut chars = version.chars();
                let plain = version.len() == 3
                    && chars.next().is_some_and(|c| c.is_ascii_digit())
                    && chars.next() == Some('.')
                    && chars.next().is_some_and(|c| c.is_ascii_digit());
                return plain.then_some(version);
            }
            Event::Eof => return None,
            _ => {}
        }
        buf.clear();
    }
}

/// Font name → its generic family (`roman`, `swiss`…), from the font face
/// declarations of a part.
fn font_families(xml: &[u8]) -> HashMap<String, String> {
    let mut reader = NsReader::from_reader(xml);
    let mut buf = Vec::new();
    let mut families = HashMap::new();
    loop {
        let Ok((resolved, event)) = reader.read_resolved_event_into(&mut buf) else {
            return families;
        };
        match event {
            Event::Start(ref e) | Event::Empty(ref e)
                if ns_of(&resolved) == Ns::Style && local(e) == "font-face" =>
            {
                if let (Some(name), Some(family)) = (
                    attr(&reader, e, Ns::Style, "name"),
                    attr(&reader, e, Ns::Style, "font-family-generic"),
                ) {
                    families.insert(name, family);
                }
            }
            Event::Eof => return families,
            _ => {}
        }
        buf.clear();
    }
}

fn manifest_xml(version: Option<&str>, files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let version = version
        .map(|v| format!(" manifest:version=\"{v}\""))
        .unwrap_or_default();
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<manifest:manifest xmlns:manifest=\"{MANIFEST_NS}\"{version}>\
         <manifest:file-entry manifest:full-path=\"/\"{version} manifest:media-type=\"{MIMETYPE}\"/>"
    );
    for (name, _) in files {
        let kind = if name.ends_with(".png") {
            "image/png"
        } else {
            "text/xml"
        };
        out.push_str(&format!(
            "<manifest:file-entry manifest:full-path=\"{name}\" manifest:media-type=\"{kind}\"/>"
        ));
    }
    out.push_str("</manifest:manifest>");
    out.into_bytes()
}

/// Writes the package: `mimetype` first and stored, so it can be read at a
/// fixed offset, then the manifest and the other entries.
fn write_zip(manifest: Vec<u8>, files: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>, RewriteError> {
    let build = || RewriteError::Build { format: FORMAT };
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file(MIMETYPE_ENTRY, stored)
        .map_err(|_| build())?;
    zip.write_all(MIMETYPE.as_bytes()).map_err(|_| build())?;
    let deflated =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut entries = vec![(MANIFEST.to_owned(), manifest)];
    entries.extend(files);
    for (name, bytes) in entries {
        zip.start_file(name, deflated).map_err(|_| build())?;
        zip.write_all(&bytes).map_err(|_| build())?;
    }
    Ok(zip.finish().map_err(|_| build())?.into_inner())
}

/// What happens to an element.
enum Action {
    /// Written, with these attributes.
    Keep(BytesStart<'static>),
    /// Removed with everything inside.
    Drop,
    /// Its tags are removed, its content stays.
    Unwrap,
    /// Replaced by this markup, its content removed.
    Replace(String),
}

/// An open element that was written or unwrapped.
struct Open {
    ns: Ns,
    local: String,
    written: bool,
}

/// A text node being read.
struct TextBuf {
    node: usize,
    text: String,
    /// The element the node is in.
    parent: Option<(Ns, String)>,
}

/// Rewrites one kept part.
struct Scrub<'s, 't> {
    /// Index of the part in the source map.
    part: usize,
    nodes: &'s HashMap<NodeKey, NodeText>,
    tally: &'t mut Tally,
    names: &'t mut Names,
    blank_used: bool,
    /// Font faces written in this part, by their new name: two unknown fonts
    /// can become the same generic font, which is declared once.
    font_faces: HashSet<String>,
    /// Open frames: whether a graphic of the frame was already blanked.
    frames: Vec<bool>,
    /// Whether the open note citation has a label of its own.
    citation_label: bool,
    /// Notes read so far, by class (footnotes, endnotes).
    notes: HashMap<String, usize>,
    /// The position of the open note among the notes of its class.
    note_number: usize,
    /// Whether the last text node written ends inside a replaced value.
    value_open: bool,
    /// Where spaces, tabs and line breaks written as elements since that
    /// node are in the output: they go if the value goes on after them.
    spacers: Vec<std::ops::Range<usize>>,
}

impl Scrub<'_, '_> {
    fn run(&mut self, xml: &[u8]) -> Result<Vec<u8>, RewriteError> {
        let mut reader = NsReader::from_reader(xml);
        let mut writer = Writer::new(Vec::with_capacity(xml.len()));
        let mut walker = Walker::default();
        let mut buf = Vec::new();
        let mut skip = 0usize;
        let mut open: Vec<Open> = Vec::new();
        let mut text: Option<TextBuf> = None;
        loop {
            let (resolved, event) = reader
                .read_resolved_event_into(&mut buf)
                .map_err(|_| corrupt())?;
            let ns = ns_of(&resolved);
            if walker.skips(ns, &event) {
                if let Some(t) = text.take() {
                    self.write_text(&mut writer, t)?;
                }
                if let Event::Start(e) | Event::Empty(e) = &event {
                    match (ns, local(e).as_str()) {
                        (Ns::Office, "annotation") => self.tally.comments += 1,
                        (Ns::Text, "deletion") => self.tally.tracked += 1,
                        _ => {}
                    }
                }
                buf.clear();
                continue;
            }
            let node = walker.text_node(&event);
            let continues =
                node.is_none() && matches!(event, Event::Text(_) | Event::GeneralRef(_));
            if !continues && let Some(t) = text.take() {
                self.write_text(&mut writer, t)?;
            }
            if skip > 0 {
                match event {
                    Event::Start(_) => skip += 1,
                    Event::End(_) => skip -= 1,
                    Event::Eof => return Err(corrupt()),
                    _ => {}
                }
                buf.clear();
                continue;
            }
            match event {
                Event::Text(ref e) => self.push_text(&mut text, node, &text_content(e), &open),
                Event::GeneralRef(ref e) => self.push_text(&mut text, node, &ref_content(e), &open),
                Event::Start(ref e) | Event::Empty(ref e) => {
                    let empty = matches!(event, Event::Empty(_));
                    let name = local(e);
                    match self.action(&reader, ns, &name, e, empty)? {
                        Action::Keep(start) => {
                            if empty {
                                let at = writer.get_ref().len();
                                write(&mut writer, Event::Empty(start))?;
                                if self.value_open
                                    && ns == Ns::Text
                                    && matches!(name.as_str(), "s" | "tab" | "line-break")
                                {
                                    self.spacers.push(at..writer.get_ref().len());
                                }
                            } else {
                                write(&mut writer, Event::Start(start))?;
                                if (ns, name.as_str()) == (Ns::Draw, "frame") {
                                    self.frames.push(false);
                                }
                                open.push(Open {
                                    ns,
                                    local: name,
                                    written: true,
                                });
                            }
                        }
                        Action::Drop => skip = usize::from(!empty),
                        Action::Unwrap => {
                            if !empty {
                                open.push(Open {
                                    ns,
                                    local: name,
                                    written: false,
                                });
                            }
                        }
                        Action::Replace(markup) => {
                            writer.get_mut().extend_from_slice(markup.as_bytes());
                            skip = usize::from(!empty);
                        }
                    }
                }
                Event::End(ref e) => {
                    let Some(element) = open.pop() else {
                        return Err(corrupt());
                    };
                    if element.written {
                        write(&mut writer, Event::End(e.to_owned()))?;
                        match (element.ns, element.local.as_str()) {
                            (Ns::Draw, "frame") => {
                                self.frames.pop();
                            }
                            (Ns::Text, "note-citation") => self.citation_label = false,
                            _ => {}
                        }
                    }
                }
                Event::CData(_) => self.tally.other += 1,
                Event::Decl(_) => {
                    write(
                        &mut writer,
                        Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)),
                    )?;
                }
                Event::Comment(_) | Event::PI(_) | Event::DocType(_) => {}
                Event::Eof => break,
            }
            buf.clear();
        }
        if !open.is_empty() {
            return Err(corrupt());
        }
        let total = walker.text_nodes();
        if self
            .nodes
            .keys()
            .any(|(p, node)| *p == self.part && *node >= total)
        {
            return Err(RewriteError::Unlocated);
        }
        Ok(writer.into_inner())
    }

    /// Starts a text node, or continues the one being read.
    fn push_text(
        &self,
        text: &mut Option<TextBuf>,
        node: Option<usize>,
        piece: &str,
        open: &[Open],
    ) {
        match (node, text.as_mut()) {
            (Some(node), _) => {
                *text = Some(TextBuf {
                    node,
                    text: piece.to_owned(),
                    parent: open.last().map(|o| (o.ns, o.local.clone())),
                });
            }
            (None, Some(t)) => t.text.push_str(piece),
            (None, None) => {}
        }
    }

    /// Writes a text node: the analyzed text with its values replaced. Two
    /// kinds of text are not analyzed but kept: the symbols of a number
    /// format (`/` in a date) and the automatic number of a note.
    fn write_text(&mut self, writer: &mut Writer<Vec<u8>>, t: TextBuf) -> Result<(), RewriteError> {
        let node = self.nodes.get(&(self.part, t.node));
        // A value that goes on in this node takes the spaces written as
        // elements before it.
        let continues = node
            .and_then(|n| n.edits.first())
            .is_some_and(|e| e.range.start == 0 && e.token.is_none());
        if continues {
            for spacer in self.spacers.drain(..).rev() {
                writer.get_mut().drain(spacer);
            }
        }
        self.spacers.clear();
        self.value_open = node
            .and_then(|n| n.edits.last())
            .is_some_and(|e| e.range.end >= t.text.len());
        let (mut new_text, unanalyzed) = rebuild(&t.text, node)?;
        let parent = t.parent.as_ref().map(|(ns, l)| (*ns, l.as_str()));
        match parent {
            Some((Ns::Number, "text" | "embedded-text" | "currency-symbol")) if node.is_none() => {
                new_text = t.text.chars().filter(|c| !c.is_alphanumeric()).collect();
                if new_text != t.text {
                    self.tally.other += 1;
                }
            }
            Some((Ns::Text, "note-citation")) if node.is_none() => {
                // The number LibreOffice gave the note stays; any other
                // mark becomes the note's position.
                new_text = if !self.citation_label && values::auto_note_number(&t.text) {
                    t.text
                } else {
                    self.tally.other += 1;
                    self.note_number.to_string()
                };
            }
            _ => {
                if unanalyzed {
                    self.tally.other += 1;
                }
            }
        }
        write(writer, Event::Text(BytesText::new(&new_text)))
    }

    fn action<R>(
        &mut self,
        reader: &NsReader<R>,
        ns: Ns,
        name: &str,
        e: &BytesStart<'_>,
        empty: bool,
    ) -> Result<Action, RewriteError> {
        if !values::prefix_kept(e.name().as_ref(), PREFIXES) {
            return Ok(Action::Drop);
        }
        let unwrap = if empty { Action::Drop } else { Action::Unwrap };
        match (ns, name) {
            (Ns::Other | Ns::Dc | Ns::Meta | Ns::Manifest | Ns::Xhtml, _) => {
                return Ok(Action::Drop);
            }
            (Ns::Draw, "layer") => {
                let built_in = attr(reader, e, Ns::Draw, "name")
                    .is_some_and(|n| BUILT_IN_LAYERS.contains(&n.as_str()));
                if !built_in {
                    return Ok(Action::Drop);
                }
            }
            (Ns::Text, "note") => {
                let class = attr(reader, e, Ns::Text, "note-class").unwrap_or_default();
                let count = self.notes.entry(class).or_default();
                *count += 1;
                self.note_number = *count;
            }
            (Ns::Form | Ns::Script | Ns::Math, _)
            | (Ns::Draw, "control")
            | (
                Ns::Text,
                "section-source" | "alphabetical-index-auto-mark-file" | "hidden-paragraph",
            )
            | (Ns::Table, "table-source" | "tracked-changes") => {
                self.tally.other += 1;
                return Ok(Action::Drop);
            }
            (Ns::Office, "forms" | "scripts" | "event-listeners")
            | (Ns::Text, "variable-decls" | "user-field-decls" | "dde-connection-decls") => {
                if !empty {
                    self.tally.other += 1;
                }
                return Ok(Action::Drop);
            }
            (Ns::Office, "annotation" | "annotation-end" | "binary-data" | "dde-source")
            | (Ns::Svg, "title" | "desc" | "font-face-src")
            | (Ns::Draw, "image-map")
            | (
                Ns::Text,
                "change"
                | "change-start"
                | "change-end"
                | "reference-mark"
                | "reference-mark-start"
                | "reference-mark-end",
            ) => return Ok(Action::Drop),
            (Ns::Draw, "image") => return Ok(self.blank(e, false)),
            (Ns::Draw, "object" | "object-ole" | "plugin" | "applet" | "floating-frame") => {
                self.tally.other += 1;
                return Ok(self.blank(e, true));
            }
            (Ns::Text | Ns::Draw, "a") => {
                if attr(reader, e, Ns::Xlink, "href").is_some_and(|h| !h.is_empty()) {
                    self.tally.other += 1;
                }
                return Ok(unwrap);
            }
            (Ns::Text, "bookmark" | "bookmark-start" | "bookmark-end") => {
                let generated = attr(reader, e, Ns::Text, "name")
                    .is_some_and(|n| values::odf_generated_bookmark(&n));
                if !generated {
                    return Ok(Action::Drop);
                }
            }
            (Ns::Text, "bookmark-ref") => {
                let generated = attr(reader, e, Ns::Text, "ref-name")
                    .is_some_and(|n| values::odf_generated_bookmark(&n));
                if !generated {
                    self.tally.other += 1;
                    return Ok(unwrap);
                }
            }
            (Ns::Text, "sequence" | "sequence-decl") => {
                let built_in = attr(reader, e, Ns::Text, "name")
                    .is_some_and(|n| BUILT_IN_SEQUENCES.contains(&n.as_str()));
                if !built_in {
                    self.tally.other += 1;
                    return Ok(if name == "sequence" {
                        unwrap
                    } else {
                        Action::Drop
                    });
                }
            }
            (Ns::Text, "note-citation") => {
                self.citation_label = attr(reader, e, Ns::Text, "label").is_some();
            }
            (Ns::Text, n) if n.ends_with("-mark-end") => return Ok(Action::Drop),
            (Ns::Text, n) if n.ends_with("-mark") || n.ends_with("-mark-start") => {
                // Index marks hold their entry text in attributes; a
                // bibliography mark shows its text, which was analyzed.
                self.tally.other += 1;
                return Ok(if n == "bibliography-mark" {
                    unwrap
                } else {
                    Action::Drop
                });
            }
            (Ns::Text, n) if !kept_text(n) => {
                self.tally.other += 1;
                return Ok(unwrap);
            }
            _ => {}
        }
        let Some(start) = self.attributes(reader, ns, name, e)? else {
            self.tally.other += 1;
            // A section shown on a condition keeps its text without it.
            return Ok(if (ns, name) == (Ns::Text, "section") {
                unwrap
            } else {
                Action::Drop
            });
        };
        if (ns, name) == (Ns::Style, "font-face") {
            let face = attr(reader, &start, Ns::Style, "name").unwrap_or_default();
            if !self.font_faces.insert(face) {
                return Ok(Action::Drop);
            }
        }
        Ok(Action::Keep(start))
    }

    /// A blank image in place of an image or an embedded object. Each frame
    /// counts one image, whatever the number of its alternatives.
    fn blank(&mut self, e: &BytesStart<'_>, object: bool) -> Action {
        self.blank_used = true;
        let counted = self.frames.last().copied().unwrap_or(false);
        if !object && !counted {
            self.tally.images += 1;
        }
        if let Some(frame) = self.frames.last_mut() {
            *frame = true;
        }
        let qname = e.name().as_ref().to_owned();
        let prefix = qname
            .split_once(':')
            .map(|(p, _)| format!("{p}:"))
            .unwrap_or_default();
        Action::Replace(format!(
            "<{prefix}image xmlns:xlink=\"{XLINK}\" xlink:href=\"{BLANK_PART}\" xlink:type=\"simple\" xlink:show=\"embed\" xlink:actuate=\"onLoad\"/>"
        ))
    }

    /// The element with the attributes that stay, or `None` when it lost an
    /// attribute it cannot do without. Fails closed: an attribute that
    /// cannot be read is removed.
    fn attributes<R>(
        &mut self,
        reader: &NsReader<R>,
        ns: Ns,
        element: &str,
        e: &BytesStart<'_>,
    ) -> Result<Option<BytesStart<'static>>, RewriteError> {
        let mut kept: Vec<(String, String)> = Vec::new();
        let mut changed = false;
        for attr in e.attributes() {
            let Ok(attr) = attr else {
                changed = true;
                continue;
            };
            let key = attr.key.as_ref().to_owned();
            let Ok(value) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) else {
                changed = true;
                continue;
            };
            let value = value.into_owned();
            let (new, required) = if key == "xmlns" || key.starts_with("xmlns:") {
                // A namespace Nemo does not know could be any text, and
                // nothing kept uses it.
                let kept = ns_of_uri(&value) != Ns::Other && values::prefix_kept(&key, PREFIXES);
                (kept.then(|| value.clone()), false)
            } else if !values::prefix_kept(&key, PREFIXES) {
                (None, false)
            } else {
                let (resolved, local) = reader.resolver().resolve_attribute(attr.key);
                let local: &str = local.as_ref();
                let attr_ns = ns_of(&resolved);
                (
                    self.value(ns, element, attr_ns, local, &value),
                    REQUIRED.contains(&local),
                )
            };
            match new {
                Some(new) => {
                    changed |= new != value;
                    kept.push((key, new));
                }
                None => {
                    if required {
                        return Ok(None);
                    }
                    changed = true;
                }
            }
        }
        if !changed {
            return Ok(Some(e.to_owned()));
        }
        let mut start = BytesStart::new(e.name().as_ref().to_owned());
        for (key, value) in &kept {
            start.push_attribute((key.as_str(), value.as_str()));
        }
        Ok(Some(start))
    }

    /// The value an attribute keeps, or `None` to remove it.
    fn value(
        &mut self,
        ns: Ns,
        element: &str,
        attr_ns: Ns,
        attr: &str,
        value: &str,
    ) -> Option<String> {
        let keep_if = |ok: bool| ok.then(|| value.to_owned());
        match (attr_ns, attr) {
            (
                Ns::Other
                | Ns::Dc
                | Ns::Meta
                | Ns::Form
                | Ns::Script
                | Ns::Manifest
                | Ns::Math
                | Ns::Xhtml,
                _,
            ) => None,
            // Names of styles and fonts, and references to them.
            (Ns::Style, "name") if (ns, element) == (Ns::Style, "font-face") => {
                Some(self.names.font(value))
            }
            (Ns::Style, "name") => Some(self.names.odf_style(value)),
            (Ns::Draw, "name") if ns == Ns::Draw && DRAW_STYLES.contains(&element) => {
                Some(self.names.odf_style(value))
            }
            (Ns::Draw, "name") if (ns, element) == (Ns::Draw, "layer") => {
                keep_if(BUILT_IN_LAYERS.contains(&value))
            }
            (Ns::Draw, "layer") => keep_if(BUILT_IN_LAYERS.contains(&value)),
            // Names given to frames and shapes, and links between frames.
            (Ns::Draw, "name" | "chain-next-name") => None,
            (Ns::Style | Ns::Draw, "display-name") => {
                let built_in = values::odf_built_in_style(value);
                if !built_in {
                    self.tally.other += 1;
                }
                keep_if(built_in)
            }
            (_, a) if a.ends_with("style-name") || STYLE_REFERENCES.contains(&a) => {
                Some(self.names.odf_style(value))
            }
            (_, "class-names" | "stroke-dash-names") => Some(
                value
                    .split_whitespace()
                    .map(|n| self.names.odf_style(n))
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            (Ns::Style, "font-name" | "font-name-asian" | "font-name-complex") => {
                Some(self.names.font(value))
            }
            (Ns::Svg | Ns::Fo, "font-family")
            | (Ns::Style, "font-family-asian" | "font-family-complex") => {
                Some(self.font_list(value))
            }
            // Names that were checked when the element was kept.
            (Ns::Text, "name")
                if ns == Ns::Text
                    && matches!(
                        element,
                        "bookmark"
                            | "bookmark-start"
                            | "bookmark-end"
                            | "sequence"
                            | "sequence-decl"
                    ) =>
            {
                Some(value.to_owned())
            }
            (Ns::Text, "ref-name") if (ns, element) == (Ns::Text, "bookmark-ref") => {
                Some(value.to_owned())
            }
            // Ids, and names given to lists, tables, sections and indexes.
            (Ns::Xml, "id")
            | (Ns::Text, "id" | "list-id" | "continue-list" | "ref-name")
            | (Ns::Draw, "id") => Some(self.names.odf_id(value)),
            (Ns::Table, "name") if (ns, element) == (Ns::Table, "table") => {
                Some(self.names.odf_id(value))
            }
            (Ns::Text, "name") if ns == Ns::Text && NAMED_TEXT.contains(&element) => {
                Some(self.names.odf_id(value))
            }
            // Languages, countries and scripts.
            (Ns::Fo | Ns::Number, "language")
            | (Ns::Style, "language-asian" | "language-complex") => {
                self.checked(value, values::language_code(value))
            }
            (Ns::Fo | Ns::Number, "country") | (Ns::Style, "country-asian" | "country-complex") => {
                self.checked(value, values::country_code(value))
            }
            (Ns::Fo | Ns::Number, "script") | (Ns::Style, "script-asian" | "script-complex") => {
                self.checked(value, values::script_code(value))
            }
            (Ns::Xml, "lang")
            | (Ns::Number, "rfc-language-tag")
            | (
                Ns::Style,
                "rfc-language-tag" | "rfc-language-tag-asian" | "rfc-language-tag-complex",
            ) => self.checked(value, values::language_tag(value)),
            (Ns::Xml, _) => None,
            // List labels keep their placeholders and symbols.
            (Ns::Text, "bullet-char") => {
                let kept = values::level_text(value);
                let kept = if kept.is_empty() {
                    "•".to_owned()
                } else {
                    kept
                };
                if kept != value {
                    self.tally.other += 1;
                }
                Some(kept)
            }
            (Ns::Style, "num-prefix" | "num-suffix" | "leader-text")
            | (Ns::Loext, "num-list-format") => {
                let kept = values::level_text(value);
                if kept != value {
                    self.tally.other += 1;
                }
                Some(kept)
            }
            (Ns::Style, "num-format") => self.checked(value, values::num_format(value)),
            // Linked images point to the blank image; other links go.
            (Ns::Xlink, "href") => {
                if IMAGE_LINKS.contains(&(ns, element)) {
                    self.blank_used = true;
                    self.tally.images += 1;
                    Some(BLANK_PART.to_owned())
                } else {
                    None
                }
            }
            (Ns::Office | Ns::Text | Ns::Table | Ns::Xlink, a) if FREE_TEXT.contains(&a) => None,
            (Ns::Text, a) if !TEXT_ATTRIBUTES.contains(&a) => None,
            (Ns::Loext, a) if LOEXT_ATTRIBUTES.contains(&a) => keep_if(values::odf_value(value)),
            (Ns::Loext | Ns::Known, _) => None,
            (Ns::Chart, "class") => keep_if(CHART_CLASSES.contains(&value)),
            // Free text written by someone.
            (Ns::Style, "font-adornments") | (Ns::Table, "content-validation-name") => None,
            (Ns::Style, "class") => keep_if(STYLE_CLASSES.contains(&value)),
            (Ns::Style, "writing-mode") => keep_if(WRITING_MODES.contains(&value)),
            (Ns::Fo, "hyphenation-keep") => keep_if(HYPHENATION_KEEP.contains(&value)),
            (Ns::Draw, "type") => keep_if(values::shape_type(value)),
            (Ns::Svg | Ns::Draw | Ns::Fo, a)
                if GEOMETRY.contains(&a) || a.starts_with("handle-") =>
            {
                keep_if(values::geometry(value) || values::odf_value(value))
            }
            (_, a) if let Some((_, max)) = LISTS.iter().find(|(name, _)| *name == a) => {
                keep_if(values::odf_list(value, *max))
            }
            _ => keep_if(values::odf_value(value)),
        }
    }

    /// `value` when `ok`, else `None`, counting what was removed.
    fn checked(&mut self, value: &str, ok: bool) -> Option<String> {
        if ok {
            return Some(value.to_owned());
        }
        if !value.is_empty() {
            self.tally.other += 1;
        }
        None
    }

    /// A list of font families (`'Liberation Serif', serif`), each passed
    /// through the font allow-list.
    fn font_list(&mut self, value: &str) -> String {
        value
            .split(',')
            .map(|font| {
                let font = font.trim().trim_matches(|c| c == '\'' || c == '"');
                let kept = self.names.font(font);
                if kept.contains(char::is_whitespace) {
                    format!("'{kept}'")
                } else {
                    kept
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Whether an element of the text namespace is kept (not a field or mark).
fn kept_text(name: &str) -> bool {
    KEPT_TEXT.contains(&name)
        || name.starts_with("index-entry-")
        || name.ends_with("-entry-template")
        || name.ends_with("-index-source")
        || matches!(name, "table-of-content-source" | "bibliography-source")
}

fn write(writer: &mut Writer<Vec<u8>>, event: Event<'_>) -> Result<(), RewriteError> {
    writer
        .write_event(event)
        .map_err(|_| RewriteError::Build { format: FORMAT })
}

fn corrupt() -> RewriteError {
    RewriteError::Extract(crate::extract::ExtractError::Corrupt { format: FORMAT })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_and_marks_are_not_kept_text() {
        for name in ["p", "span", "index-entry-text", "table-of-content-source"] {
            assert!(kept_text(name), "{name}");
        }
        for name in [
            "author-name",
            "user-field-get",
            "date",
            "a",
            "section-source",
        ] {
            assert!(!kept_text(name), "{name}");
        }
    }
}
