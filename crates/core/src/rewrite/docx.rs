//! Rewriting a .docx in place.
//!
//! 1. The original is extracted again with its source map, and the text must
//!    be exactly the analyzed text.
//! 2. Each replacement is written where its text comes from: the token goes
//!    into the first text node holding part of the value (so it keeps that
//!    run's formatting) and the value is removed from every other node.
//! 3. Everything Nemo does not analyze is removed. The package keeps only the
//!    parts whose text is extracted (body, headers, footers, notes) and the
//!    parts that carry layout but no document text (styles, numbering,
//!    settings, fonts, theme, web settings). Every other part is dropped,
//!    and inside the kept parts:
//!    - a text node keeps only the characters that were analyzed, plus
//!      whitespace; text outside text nodes is dropped (except a few layout
//!      values such as image offsets);
//!    - tracked changes are accepted (insertions kept, deletions and moved-from
//!      text dropped), comments and their anchors removed;
//!    - images point to one blank image and keep their frame and size; their
//!      names, titles and descriptions (alt text) are removed. Other graphics
//!      (charts, diagrams, ink) become blank pictures of the same size;
//!    - field instructions are kept only when they are known to carry no
//!      text (`PAGE`, `TOC`…), and date pictures lose their digits;
//!      hyperlink targets, embedded objects, content
//!      control properties, custom XML, form-field data, symbols, user
//!      bookmarks and alternate (fallback) content are removed;
//!    - elements and attributes in namespaces Nemo does not know are removed,
//!      and so are attributes that hold free text (author, title, alt, VML
//!      shape names…) and declarations of namespaces outside the Office
//!      specifications;
//!    - relationships survive only when they point to a kept part, or to an
//!      image (then to the blank image);
//!    - style ids are replaced by generated ids, and style names, fonts, list
//!      number texts and theme names are kept only when they pass the
//!      allow-lists in [`super::values`]; in the layout parts every other
//!      value must be a number or a keyword, or it is removed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Write};

use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::name::{Namespace, QName, ResolveResult};
use quick_xml::{NsReader, Reader, Writer};
use zip::write::SimpleFileOptions;

use super::values::{self, Names, generated_bookmark, sanitize_field};
use super::{NodeKey, NodeText, Removed, RewriteError, Rewritten, locate_in, rebuild};
use crate::extract::docx::{self as extractor, Walker, local, ref_content, text_content};
use crate::extract::zipguard::{GuardedZip, LIMITS};
use crate::substitute::Replacement;

const FORMAT: &str = "docx";
const DOCUMENT: &str = "word/document.xml";
const CONTENT_TYPES: &str = "[Content_Types].xml";
const ROOT_RELS: &str = "_rels/.rels";
/// The blank image every picture points to: a 1×1 white PNG.
const BLANK_PART: &str = "word/media/nemo-blank.png";
pub(super) const BLANK_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xFF, 0xFF, 0x3F,
    0x00, 0x05, 0xFE, 0x02, 0xFE, 0xDC, 0xCC, 0x59, 0xE7, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

const IMAGE_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
const PICTURE_URI: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const MAIN_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";

/// Graphics kept as they are: pictures (their image is blanked), shapes,
/// groups and canvases (their text is in text nodes). Anything else (charts,
/// diagrams, ink, 3D models…) becomes a blank picture.
const KEPT_GRAPHICS: &[&str] = &[
    PICTURE_URI,
    "http://purl.oclc.org/ooxml/drawingml/picture",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingShape",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas",
];

/// Relationship types (by suffix) whose target part is kept, when it is one.
const TEXT_PART_RELS: &[&str] = &["/header", "/footer", "/footnotes", "/endnotes"];
const LAYOUT_PART_RELS: &[&str] = &[
    "/styles",
    "/stylesWithEffects",
    "/numbering",
    "/settings",
    "/webSettings",
    "/fontTable",
    "/theme",
];
const LAYOUT_PARTS: &[&str] = &[
    "word/styles.xml",
    "word/styleswitheffects.xml",
    "word/numbering.xml",
    "word/settings.xml",
    "word/websettings.xml",
    "word/fonttable.xml",
];

/// Attributes that can hold free text, removed from every element.
const TEXT_ATTRIBUTES: &[&str] = &[
    "author",
    "initials",
    "date",
    "dateUtc",
    "descr",
    "title",
    "alt",
    "href",
    "althref",
    "tooltip",
    "docLocation",
    "tgtFrame",
    "src",
    "string",
    "gfxdata",
];

/// Elements whose text content is a layout value, not document text.
const VALUE_ELEMENTS: &[&str] = &[
    "posOffset",
    "align",
    "pctWidth",
    "pctHeight",
    "pctPosHOffset",
    "pctPosVOffset",
];

/// Tracked-change markup removed with its content: formatting changes,
/// table changes and range markers, all of which carry an author.
const REVISION_MARKUP: &[&str] = &[
    "rPrChange",
    "pPrChange",
    "sectPrChange",
    "tblPrChange",
    "tblGridChange",
    "tcPrChange",
    "trPrChange",
    "tblPrExChange",
    "numberingChange",
    "cellIns",
    "cellMerge",
    "moveFromRangeStart",
    "moveFromRangeEnd",
    "moveToRangeStart",
    "moveToRangeEnd",
    "customXmlInsRangeStart",
    "customXmlInsRangeEnd",
    "customXmlDelRangeStart",
    "customXmlDelRangeEnd",
    "customXmlMoveFromRangeStart",
    "customXmlMoveFromRangeEnd",
    "customXmlMoveToRangeStart",
    "customXmlMoveToRangeEnd",
    "permStart",
    "permEnd",
];

/// Children of `w:settings` that are kept: layout and compatibility options.
/// Everything else (document variables, mail merge sources, the attached
/// template, protection hashes, revision ids…) is removed.
const SETTINGS_KEPT: &[&str] = &[
    "view",
    "zoom",
    "removePersonalInformation",
    "removeDateAndTime",
    "doNotDisplayPageBoundaries",
    "displayBackgroundShape",
    "printPostScriptOverText",
    "printFractionalCharacterWidth",
    "printFormsData",
    "embedTrueTypeFonts",
    "embedSystemFonts",
    "saveSubsetFonts",
    "saveFormsData",
    "mirrorMargins",
    "alignBordersAndEdges",
    "bordersDoNotSurroundHeader",
    "bordersDoNotSurroundFooter",
    "gutterAtTop",
    "hideSpellingErrors",
    "hideGrammaticalErrors",
    "proofState",
    "formsDesign",
    "linkStyles",
    "stylePaneFormatFilter",
    "stylePaneSortMethod",
    "documentType",
    "defaultTabStop",
    "autoHyphenation",
    "consecutiveHyphenLimit",
    "hyphenationZone",
    "doNotHyphenateCaps",
    "showEnvelope",
    "summaryLength",
    "clickAndTypeStyle",
    "defaultTableStyle",
    "evenAndOddHeaders",
    "bookFoldRevPrinting",
    "bookFoldPrinting",
    "bookFoldPrintingSheets",
    "drawingGridHorizontalSpacing",
    "drawingGridVerticalSpacing",
    "displayHorizontalDrawingGridEvery",
    "displayVerticalDrawingGridEvery",
    "doNotUseMarginsForDrawingGridOrigin",
    "drawingGridHorizontalOrigin",
    "drawingGridVerticalOrigin",
    "doNotShadeFormData",
    "noPunctuationKerning",
    "characterSpacingControl",
    "printTwoOnOne",
    "strictFirstAndLastChars",
    "savePreviewPicture",
    "doNotValidateAgainstSchema",
    "saveInvalidXml",
    "ignoreMixedContent",
    "alwaysShowPlaceholderText",
    "doNotDemarcateInvalidXml",
    "saveXmlDataOnly",
    "useXSLTWhenSaving",
    "showXMLTags",
    "alwaysMergeEmptyNamespace",
    "footnotePr",
    "endnotePr",
    "compat",
    "uiCompat97To2003",
    "themeFontLang",
    "clrSchemeMapping",
    "doNotIncludeSubdocsInStats",
    "doNotAutoCompressPictures",
    "forceUpgrade",
    "readModeInkLockDown",
    "shapeDefaults",
    "doNotEmbedSmartTags",
    "decimalSymbol",
    "listSeparator",
];
/// Removed settings that hold text written by someone (counted).
const SETTINGS_WITH_TEXT: &[&str] = &["docVars", "mailMerge", "attachedTemplate"];

pub(super) fn rewrite(
    original: &[u8],
    text: &str,
    replacements: &[Replacement],
) -> Result<Rewritten, RewriteError> {
    let (raw, parts) = extractor::extract_mapped(original)?;
    let nodes = locate_in(&raw, text, replacements)?;
    Package::open(original, parts)?.rewrite(&nodes)
}

/// How many things of each kind were removed.
#[derive(Debug, Default)]
struct Tally {
    tracked: usize,
    images: usize,
    other: usize,
    comment_refs: HashSet<String>,
}

/// A relationship of a kept part.
#[derive(Debug)]
struct Rel {
    id: String,
    kind: String,
    target: String,
    external: bool,
}

/// What happens to a relationship in the output.
enum RelFate {
    Keep,
    Blank,
    Drop,
}

/// The kind of a kept XML part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartKind {
    /// A part whose text is extracted: its index in the source map.
    Text(usize),
    Settings,
    Layout,
}

struct Package<'a> {
    zip: GuardedZip<'a>,
    names: Vec<String>,
    /// Lower-cased name → name, to resolve relationship targets.
    by_lower: HashMap<String, String>,
    /// Kept XML parts and their kind.
    kept: HashMap<String, PartKind>,
}

impl<'a> Package<'a> {
    fn open(original: &'a [u8], parts: Vec<String>) -> Result<Self, RewriteError> {
        let zip = GuardedZip::open(original, FORMAT, &LIMITS)?;
        let names = zip.names();
        let by_lower = names
            .iter()
            .map(|n| (n.to_lowercase(), n.clone()))
            .collect();
        let mut kept: HashMap<String, PartKind> = parts
            .into_iter()
            .enumerate()
            .map(|(i, name)| (name, PartKind::Text(i)))
            .collect();
        for name in &names {
            let lower = name.to_lowercase();
            if kept.contains_key(name) {
                continue;
            }
            if lower == "word/settings.xml" {
                kept.insert(name.clone(), PartKind::Settings);
            } else if LAYOUT_PARTS.contains(&lower.as_str()) || is_theme(&lower) {
                kept.insert(name.clone(), PartKind::Layout);
            }
        }
        Ok(Self {
            zip,
            names,
            by_lower,
            kept,
        })
    }

    fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, RewriteError> {
        Ok(self.zip.read(name)?)
    }

    /// The part a relationship target points to, if it exists.
    fn resolve(&self, source: &str, target: &str) -> Option<String> {
        let path = resolve_target(source, target)?;
        self.by_lower.get(&path.to_lowercase()).cloned()
    }

    fn rewrite(mut self, nodes: &HashMap<NodeKey, NodeText>) -> Result<Rewritten, RewriteError> {
        let mut tally = Tally::default();
        let mut metadata = false;
        let root_rels = self.root_rels(&mut metadata)?;
        let content_types = self.read(CONTENT_TYPES)?;

        let families = match self.by_lower.get("word/fonttable.xml").cloned() {
            Some(name) => self
                .read(&name)?
                .map(|xml| values::font_families(&xml))
                .unwrap_or_default(),
            None => HashMap::new(),
        };
        let mut layout_names = Names::new(families);

        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        let mut blank_used = false;
        let names = self.names.clone();
        for name in &names {
            let Some(kind) = self.kept.get(name).copied() else {
                continue;
            };
            let Some(xml) = self.read(name)? else {
                continue;
            };
            let rels = self.rels(name)?;
            let mut fates: HashMap<String, RelFate> = HashMap::new();
            for rel in &rels {
                fates.insert(rel.id.clone(), self.fate(name, rel));
            }
            let kept_ids: HashSet<String> = fates
                .iter()
                .filter(|(_, f)| !matches!(f, RelFate::Drop))
                .map(|(id, _)| id.clone())
                .collect();
            let blank_id = unused_id(&rels);
            let mut scrub = Scrub {
                kind,
                nodes,
                rels: &kept_ids,
                blank_id: &blank_id,
                blank_used: false,
                dropped: false,
                emptied: false,
                tally: &mut tally,
                names: &mut layout_names,
            };
            let out = scrub.run(&xml)?;
            let part_blank = scrub.blank_used;
            files.push((name.clone(), out));
            let rels_xml = rels_xml(name, &rels, &fates, part_blank.then_some(&blank_id));
            blank_used |= part_blank || fates.values().any(|f| matches!(f, RelFate::Blank));
            if let Some(rels_xml) = rels_xml {
                files.push((rels_path(name), rels_xml.into_bytes()));
            }
        }

        tally.other += layout_names.replaced;
        let comments = self.count_comments()?;
        let mut media = 0;
        let mut comment_parts = false;
        for name in &self.names {
            let lower = name.to_lowercase();
            if name.ends_with('/')
                || self.kept.contains_key(name)
                || name == CONTENT_TYPES
                || lower == ROOT_RELS
                || lower.ends_with(".rels")
            {
                continue;
            }
            if lower.starts_with("docprops/") {
                metadata = true;
            } else if lower.starts_with("word/media/") {
                media += 1;
            } else if lower.starts_with("word/comments") || lower == "word/people.xml" {
                comment_parts = true;
            } else {
                tally.other += 1;
            }
        }

        let mut removed = BTreeMap::new();
        if metadata {
            removed.insert(Removed::Metadata, 1);
        }
        let comments = comments.max(tally.comment_refs.len());
        let comments = if comments == 0 && comment_parts {
            1
        } else {
            comments
        };
        let images = if tally.images > 0 {
            tally.images
        } else {
            media
        };
        for (kind, n) in [
            (Removed::Comments, comments),
            (Removed::TrackedDeletions, tally.tracked),
            (Removed::Images, images),
            (Removed::OtherParts, tally.other),
        ] {
            if n > 0 {
                removed.insert(kind, n);
            }
        }

        let kept_names: Vec<&String> = files.iter().map(|(n, _)| n).collect();
        let types = content_types_xml(content_types.as_deref(), &kept_names, blank_used)?;
        let bytes = write_zip(types, root_rels, files, blank_used)?;
        Ok(Rewritten { bytes, removed })
    }

    /// The package relationships, reduced to the main document. Fails when
    /// the main document is not the part whose text was extracted.
    fn root_rels(&mut self, metadata: &mut bool) -> Result<String, RewriteError> {
        let unsupported = RewriteError::Unsupported {
            format: FORMAT,
            reason: "the main document is not word/document.xml",
        };
        let rels = self.rels_of(ROOT_RELS)?;
        let mut main = None;
        for rel in &rels {
            if rel.kind.ends_with("/officeDocument") {
                if main.is_some() {
                    return Err(unsupported);
                }
                if rel.external || self.resolve("", &rel.target).as_deref() != Some(DOCUMENT) {
                    return Err(unsupported);
                }
                main = Some(rel);
            } else {
                *metadata = true;
            }
        }
        let Some(main) = main else {
            return Err(unsupported);
        };
        Ok(format!(
            "{XML_DECL}\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
             <Relationship Id=\"{}\" Type=\"{}\" Target=\"{DOCUMENT}\"/></Relationships>",
            escape(&main.id),
            escape(&main.kind)
        ))
    }

    fn rels(&mut self, part: &str) -> Result<Vec<Rel>, RewriteError> {
        let path = rels_path(part);
        match self.by_lower.get(&path.to_lowercase()).cloned() {
            Some(name) => self.rels_of(&name),
            None => Ok(Vec::new()),
        }
    }

    fn rels_of(&mut self, name: &str) -> Result<Vec<Rel>, RewriteError> {
        let Some(xml) = self.read(name)? else {
            return Ok(Vec::new());
        };
        let mut reader = Reader::from_reader(xml.as_slice());
        let mut buf = Vec::new();
        let mut rels = Vec::new();
        loop {
            match reader.read_event_into(&mut buf).map_err(|_| corrupt())? {
                Event::Start(e) | Event::Empty(e) if local(&e) == "Relationship" => {
                    let (Some(id), Some(kind), Some(target)) = (
                        attr_value(&e, "Id"),
                        attr_value(&e, "Type"),
                        attr_value(&e, "Target"),
                    ) else {
                        continue;
                    };
                    let external = attr_value(&e, "TargetMode")
                        .is_some_and(|m| m.eq_ignore_ascii_case("External"));
                    rels.push(Rel {
                        id,
                        kind,
                        target,
                        external,
                    });
                }
                Event::Eof => return Ok(rels),
                _ => {}
            }
            buf.clear();
        }
    }

    fn fate(&self, source: &str, rel: &Rel) -> RelFate {
        if rel.kind.ends_with("/image") {
            return RelFate::Blank;
        }
        if rel.external {
            return RelFate::Drop;
        }
        let Some(target) = self.resolve(source, &rel.target) else {
            return RelFate::Drop;
        };
        let wanted = match self.kept.get(&target) {
            Some(PartKind::Text(_)) => TEXT_PART_RELS,
            Some(PartKind::Settings | PartKind::Layout) => LAYOUT_PART_RELS,
            None => return RelFate::Drop,
        };
        if wanted.iter().any(|suffix| rel.kind.ends_with(suffix)) {
            RelFate::Keep
        } else {
            RelFate::Drop
        }
    }

    /// Comments in the comments part.
    fn count_comments(&mut self) -> Result<usize, RewriteError> {
        let Some(name) = self.by_lower.get("word/comments.xml").cloned() else {
            return Ok(0);
        };
        let Some(xml) = self.read(&name)? else {
            return Ok(0);
        };
        let mut reader = Reader::from_reader(xml.as_slice());
        let mut buf = Vec::new();
        let mut count = 0;
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e) | Event::Empty(e)) if local(&e) == "comment" => count += 1,
                Ok(Event::Eof) | Err(_) => return Ok(count),
                _ => {}
            }
            buf.clear();
        }
    }
}

fn is_theme(lower: &str) -> bool {
    lower
        .strip_prefix("word/theme/theme")
        .and_then(|rest| rest.strip_suffix(".xml"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// `word/_rels/document.xml.rels` for `word/document.xml`.
fn rels_path(part: &str) -> String {
    match part.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{part}.rels"),
    }
}

/// Resolves a relationship target against its source part (`""` for the
/// package). Returns the part name, without a leading `/`.
fn resolve_target(source: &str, target: &str) -> Option<String> {
    let target = target.split(['#', '?']).next()?;
    let target = percent_decode(target)?;
    let mut segments: Vec<String> = Vec::new();
    let relative = match target.strip_prefix('/') {
        Some(absolute) => absolute.to_owned(),
        None => {
            if let Some((dir, _)) = source.rsplit_once('/') {
                segments.extend(dir.split('/').map(str::to_owned));
            }
            target
        }
    };
    for segment in relative.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            s => segments.push(s.to_owned()),
        }
    }
    (!segments.is_empty()).then(|| segments.join("/"))
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A relationship id not used by `rels`, for the blank image.
fn unused_id(rels: &[Rel]) -> String {
    let mut id = "rIdNemoBlank".to_owned();
    let mut n = 1;
    while rels.iter().any(|r| r.id == id) {
        n += 1;
        id = format!("rIdNemoBlank{n}");
    }
    id
}

/// The relationships of a kept part, or `None` when it has none left.
fn rels_xml(
    part: &str,
    rels: &[Rel],
    fates: &HashMap<String, RelFate>,
    blank_id: Option<&String>,
) -> Option<String> {
    let blank_target = blank_target(part);
    let mut items = String::new();
    for rel in rels {
        match fates.get(&rel.id) {
            Some(RelFate::Keep) => items.push_str(&format!(
                "<Relationship Id=\"{}\" Type=\"{}\" Target=\"{}\"/>",
                escape(&rel.id),
                escape(&rel.kind),
                escape(&rel.target)
            )),
            Some(RelFate::Blank) => items.push_str(&format!(
                "<Relationship Id=\"{}\" Type=\"{}\" Target=\"{blank_target}\"/>",
                escape(&rel.id),
                escape(&rel.kind)
            )),
            Some(RelFate::Drop) | None => {}
        }
    }
    if let Some(id) = blank_id {
        items.push_str(&format!(
            "<Relationship Id=\"{}\" Type=\"{IMAGE_REL}\" Target=\"{blank_target}\"/>",
            escape(id)
        ));
    }
    (!items.is_empty()).then(|| {
        format!(
            "{XML_DECL}\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{items}</Relationships>"
        )
    })
}

/// The blank image, relative to `part`.
fn blank_target(part: &str) -> String {
    let depth = part.matches('/').count().saturating_sub(1);
    format!("{}media/nemo-blank.png", "../".repeat(depth))
}

const XML_DECL: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;

/// `[Content_Types].xml` for the kept parts.
fn content_types_xml(
    original: Option<&[u8]>,
    kept: &[&String],
    blank: bool,
) -> Result<String, RewriteError> {
    let mut defaults: HashMap<String, String> = HashMap::new();
    let mut overrides: HashMap<String, String> = HashMap::new();
    if let Some(xml) = original {
        let mut reader = Reader::from_reader(xml);
        let mut buf = Vec::new();
        loop {
            match reader.read_event_into(&mut buf).map_err(|_| corrupt())? {
                Event::Start(e) | Event::Empty(e) => match local(&e).as_str() {
                    "Default" => {
                        if let (Some(ext), Some(ct)) =
                            (attr_value(&e, "Extension"), attr_value(&e, "ContentType"))
                        {
                            defaults.insert(ext.to_lowercase(), ct);
                        }
                    }
                    "Override" => {
                        if let (Some(part), Some(ct)) =
                            (attr_value(&e, "PartName"), attr_value(&e, "ContentType"))
                        {
                            let part = part.trim_start_matches('/').to_lowercase();
                            overrides.insert(part, ct);
                        }
                    }
                    _ => {}
                },
                Event::Eof => break,
                _ => {}
            }
            buf.clear();
        }
    }
    let rels = defaults.get("rels").map_or(
        "application/vnd.openxmlformats-package.relationships+xml",
        String::as_str,
    );
    let xml = defaults
        .get("xml")
        .map_or("application/xml", String::as_str);
    let mut out = format!(
        "{XML_DECL}\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"{}\"/><Default Extension=\"xml\" ContentType=\"{}\"/>",
        escape(rels),
        escape(xml)
    );
    if blank {
        out.push_str("<Default Extension=\"png\" ContentType=\"image/png\"/>");
    }
    for name in kept {
        if name.ends_with(".rels") {
            continue;
        }
        let ct = overrides.get(&name.to_lowercase()).map(String::as_str);
        let ct = if name.as_str() == DOCUMENT {
            // A macro-enabled document or a template saved as .docx keeps
            // nothing of either: it becomes a plain document.
            Some(MAIN_CONTENT_TYPE)
        } else {
            ct
        };
        if let Some(ct) = ct {
            out.push_str(&format!(
                "<Override PartName=\"/{}\" ContentType=\"{}\"/>",
                escape(name),
                escape(ct)
            ));
        }
    }
    out.push_str("</Types>");
    Ok(out)
}

fn write_zip(
    content_types: String,
    root_rels: String,
    files: Vec<(String, Vec<u8>)>,
    blank: bool,
) -> Result<Vec<u8>, RewriteError> {
    let build = || RewriteError::Build { format: FORMAT };
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut entries = vec![
        (CONTENT_TYPES.to_owned(), content_types.into_bytes()),
        (ROOT_RELS.to_owned(), root_rels.into_bytes()),
    ];
    entries.extend(files);
    if blank {
        entries.push((BLANK_PART.to_owned(), BLANK_PNG.to_vec()));
    }
    for (name, bytes) in entries {
        zip.start_file(name, options).map_err(|_| build())?;
        zip.write_all(&bytes).map_err(|_| build())?;
    }
    Ok(zip.finish().map_err(|_| build())?.into_inner())
}

/// Namespaces whose elements are kept (and then filtered by name).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ns {
    W,
    R,
    Wp,
    A,
    Pic,
    Wps,
    Mc,
    V,
    O,
    M,
    /// Other known namespaces with nothing to filter by name: Word 2010 and
    /// 2012 extensions, VML Word, drawing 2010, groups, canvases.
    Known,
    Xml,
    Unknown,
}

fn ns_of(result: &ResolveResult<'_>) -> Ns {
    let ResolveResult::Bound(Namespace(uri)) = result else {
        return Ns::Unknown;
    };
    match *uri {
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
        | "http://purl.oclc.org/ooxml/wordprocessingml/main" => Ns::W,
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
        | "http://purl.oclc.org/ooxml/officeDocument/relationships" => Ns::R,
        "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
        | "http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing"
        | "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing" => Ns::Wp,
        "http://schemas.openxmlformats.org/drawingml/2006/main"
        | "http://purl.oclc.org/ooxml/drawingml/main" => Ns::A,
        "http://schemas.openxmlformats.org/drawingml/2006/picture"
        | "http://purl.oclc.org/ooxml/drawingml/picture" => Ns::Pic,
        "http://schemas.microsoft.com/office/word/2010/wordprocessingShape" => Ns::Wps,
        "http://schemas.openxmlformats.org/markup-compatibility/2006" => Ns::Mc,
        "urn:schemas-microsoft-com:vml" => Ns::V,
        "urn:schemas-microsoft-com:office:office" => Ns::O,
        "http://schemas.openxmlformats.org/officeDocument/2006/math"
        | "http://purl.oclc.org/ooxml/officeDocument/math" => Ns::M,
        "http://schemas.microsoft.com/office/word/2010/wordml"
        | "http://schemas.microsoft.com/office/word/2012/wordml"
        | "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup"
        | "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas"
        | "http://schemas.microsoft.com/office/drawing/2010/main"
        | "urn:schemas-microsoft-com:office:word" => Ns::Known,
        "http://www.w3.org/XML/1998/namespace" => Ns::Xml,
        _ => Ns::Unknown,
    }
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
    /// A field instruction: written at its end if it is safe.
    Instruction(BytesStart<'static>),
}

/// An open element that was written or unwrapped.
struct Open {
    local: String,
    written: bool,
}

/// A text node being read.
struct TextBuf {
    node: usize,
    start: BytesStart<'static>,
    text: String,
}

/// A field instruction being read.
struct InstrBuf {
    start: BytesStart<'static>,
    text: String,
}

/// Rewrites one kept XML part.
struct Scrub<'s, 't> {
    kind: PartKind,
    nodes: &'s HashMap<NodeKey, NodeText>,
    /// Relationship ids that stay (kept parts and images).
    rels: &'s HashSet<String>,
    blank_id: &'s str,
    blank_used: bool,
    /// Whether a layout value was removed from this part.
    dropped: bool,
    /// Whether a layout value was removed from the element being read.
    emptied: bool,
    tally: &'t mut Tally,
    names: &'t mut Names,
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
        let mut instr: Option<InstrBuf> = None;
        let mut state = State::default();
        loop {
            let (resolved, event) = reader
                .read_resolved_event_into(&mut buf)
                .map_err(|_| corrupt())?;
            let ns = ns_of(&resolved);
            if walker.skips(&event) {
                buf.clear();
                continue;
            }
            let text_node = walker.text_node(&event);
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
            if text.is_some() || instr.is_some() {
                match &event {
                    Event::Text(e) => {
                        let piece = text_content(e);
                        if let Some(t) = text.as_mut() {
                            t.text.push_str(&piece);
                        } else if let Some(i) = instr.as_mut() {
                            i.text.push_str(&piece);
                        }
                    }
                    Event::GeneralRef(e) => {
                        let piece = ref_content(e);
                        if let Some(t) = text.as_mut() {
                            t.text.push_str(&piece);
                        } else if let Some(i) = instr.as_mut() {
                            i.text.push_str(&piece);
                        }
                    }
                    Event::End(e) => {
                        if let Some(t) = text.take() {
                            self.write_text(&mut writer, t, e)?;
                        } else if let Some(i) = instr.take() {
                            self.write_instruction(&mut writer, i, e, &mut state)?;
                        }
                    }
                    // Comments, processing instructions and CDATA are not
                    // read by the extractor: dropped.
                    Event::Comment(_) | Event::PI(_) | Event::CData(_) => {}
                    _ => {
                        return Err(RewriteError::Unsupported {
                            format: FORMAT,
                            reason: "markup inside a text node",
                        });
                    }
                }
                buf.clear();
                continue;
            }
            match event {
                Event::Start(ref e) | Event::Empty(ref e) => {
                    let empty = matches!(event, Event::Empty(_));
                    let name = local(e);
                    if ns == Ns::Unknown || !values::prefix_kept(e.name().as_ref(), PREFIXES) {
                        skip = usize::from(!empty);
                        buf.clear();
                        continue;
                    }
                    if text_node.is_some() {
                        let start = self
                            .attributes(&reader, e, ns, &name)?
                            .unwrap_or_else(|| e.to_owned());
                        text = text_node.map(|node| TextBuf {
                            node,
                            start,
                            text: String::new(),
                        });
                        buf.clear();
                        continue;
                    }
                    state.in_style = open.last().is_some_and(|o| o.local == "style");
                    let action =
                        self.action(&reader, ns, &name, e, empty, open.len(), &mut state)?;
                    match action {
                        Action::Keep(start) => {
                            if empty {
                                write(&mut writer, Event::Empty(start))?;
                            } else {
                                write(&mut writer, Event::Start(start))?;
                                open.push(Open {
                                    local: name,
                                    written: true,
                                });
                            }
                        }
                        Action::Drop => skip = usize::from(!empty),
                        Action::Unwrap => {
                            if !empty {
                                open.push(Open {
                                    local: name,
                                    written: false,
                                });
                            }
                        }
                        Action::Replace(markup) => {
                            writer.get_mut().extend_from_slice(markup.as_bytes());
                            skip = usize::from(!empty);
                        }
                        Action::Instruction(start) => {
                            if empty {
                                write(&mut writer, Event::Empty(start))?;
                            } else {
                                instr = Some(InstrBuf {
                                    start,
                                    text: String::new(),
                                });
                            }
                        }
                    }
                }
                Event::End(ref e) => {
                    let Some(element) = open.pop() else {
                        return Err(corrupt());
                    };
                    if element.written {
                        write(&mut writer, Event::End(e.to_owned()))?;
                    }
                }
                Event::Text(ref e) => {
                    let value = text_content(e);
                    let parent = open.last().map(|o| o.local.as_str());
                    if value.trim().is_empty()
                        || parent.is_some_and(|p| {
                            VALUE_ELEMENTS.contains(&p) && values::drawing_value(p, &value)
                        })
                    {
                        write(&mut writer, Event::Text(e.to_owned()))?;
                    } else {
                        self.tally.other += 1;
                        // A position element keeps a valid value.
                        if let Some(p) = parent.filter(|p| VALUE_ELEMENTS.contains(p)) {
                            let default = values::drawing_default(p);
                            write(&mut writer, Event::Text(BytesText::new(default)))?;
                        }
                    }
                }
                Event::GeneralRef(ref e) => {
                    if !ref_content(e).trim().is_empty() {
                        self.tally.other += 1;
                    }
                }
                Event::CData(_) => self.tally.other += 1,
                Event::Decl(_) => {
                    write(
                        &mut writer,
                        Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), Some("yes"))),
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
        if self.dropped {
            self.tally.other += 1;
        }
        if let PartKind::Text(part) = self.kind {
            let total = walker.text_nodes();
            if self
                .nodes
                .keys()
                .any(|(p, node)| *p == part && *node >= total)
            {
                return Err(RewriteError::Unlocated);
            }
        }
        Ok(writer.into_inner())
    }

    fn write_text(
        &mut self,
        writer: &mut Writer<Vec<u8>>,
        t: TextBuf,
        end: &BytesEnd<'_>,
    ) -> Result<(), RewriteError> {
        let node = match self.kind {
            PartKind::Text(part) => self.nodes.get(&(part, t.node)),
            PartKind::Settings | PartKind::Layout => None,
        };
        let (new_text, unanalyzed) = rebuild(&t.text, node)?;
        if unanalyzed {
            self.tally.other += 1;
        }
        let mut start = t.start;
        if new_text != t.text && new_text.trim() != new_text {
            let attrs: Vec<(String, String)> = start
                .attributes()
                .filter_map(Result::ok)
                .filter(|a| a.key.as_ref() != "xml:space")
                .filter_map(|a| {
                    let value = a
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .ok()?;
                    Some((a.key.as_ref().to_owned(), value.into_owned()))
                })
                .collect();
            let mut rebuilt = BytesStart::new(start.name().as_ref().to_owned());
            for (key, value) in &attrs {
                rebuilt.push_attribute((key.as_str(), value.as_str()));
            }
            rebuilt.push_attribute(("xml:space", "preserve"));
            start = rebuilt;
        }
        write(writer, Event::Start(start))?;
        write(writer, Event::Text(BytesText::new(&new_text)))?;
        write(writer, Event::End(end.to_owned()))
    }

    fn write_instruction(
        &mut self,
        writer: &mut Writer<Vec<u8>>,
        i: InstrBuf,
        end: &BytesEnd<'_>,
        state: &mut State,
    ) -> Result<(), RewriteError> {
        match sanitize_field(&i.text) {
            Some((text, changed)) => {
                if changed {
                    self.count_field(state);
                }
                write(writer, Event::Start(i.start))?;
                let escaped = quick_xml::escape::partial_escape(&text);
                write(writer, Event::Text(BytesText::from_escaped(escaped)))?;
                write(writer, Event::End(end.to_owned()))
            }
            None => {
                self.count_field(state);
                Ok(())
            }
        }
    }

    /// Counts a removed field instruction once per field.
    fn count_field(&mut self, state: &mut State) {
        match state.fields.last_mut() {
            Some(counted) if *counted => {}
            Some(counted) => {
                *counted = true;
                self.tally.other += 1;
            }
            None => self.tally.other += 1,
        }
    }

    /// The attributes that stay, or `None` when all of them do. Fails closed:
    /// an attribute that cannot be read is removed.
    fn attributes<R>(
        &mut self,
        reader: &NsReader<R>,
        e: &BytesStart<'_>,
        ns: Ns,
        name: &str,
    ) -> Result<Option<BytesStart<'static>>, RewriteError> {
        let mut kept: Vec<(String, String)> = Vec::new();
        let mut changed = false;
        self.emptied = false;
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
            let mut value = value.into_owned();
            let keep = if key == "xmlns" || key.starts_with("xmlns:") {
                // Declarations of other namespaces are never used by what is
                // kept, and their URI could be any text.
                vendor_namespace(&value) && values::prefix_kept(&key, PREFIXES)
            } else if !values::prefix_kept(&key, PREFIXES) {
                false
            } else {
                let (resolved, local) = reader.resolver().resolve_attribute(attr.key);
                let local: &str = local.as_ref();
                let attr_ns = if key.contains(':') {
                    ns_of(&resolved)
                } else {
                    Ns::Known
                };
                // Markup compatibility lists name prefixes, which an author
                // chooses: only kept, declared ones stay. Lists of qualified
                // names also carry local names, so they go.
                let prefix_list = match (attr_ns, local) {
                    (Ns::Mc, "Ignorable" | "MustUnderstand") => true,
                    (Ns::Known, "Requires") => ns == Ns::Mc,
                    _ => false,
                };
                let qname_list = attr_ns == Ns::Mc
                    && matches!(
                        local,
                        "ProcessContent" | "PreserveElements" | "PreserveAttributes"
                    );
                if qname_list {
                    false
                } else if prefix_list {
                    let declared = ignorable_prefixes(reader, &value);
                    if declared != value {
                        changed = true;
                        value = declared;
                    }
                    !value.is_empty()
                } else {
                    // A VML shape's id is the name a person gave it; shape
                    // types keep theirs, which shapes refer to.
                    let vml_name = ns == Ns::V && name != "shapetype" && key == "id";
                    if attr_ns == Ns::Unknown || vml_name || TEXT_ATTRIBUTES.contains(&local) {
                        false
                    } else {
                        match self.value(ns, name, attr_ns, local, &value) {
                            Some(new) => {
                                if new != value {
                                    changed = true;
                                    value = new;
                                }
                                true
                            }
                            None => false,
                        }
                    }
                }
            };
            if keep {
                kept.push((key, value));
            } else {
                changed = true;
            }
        }
        if !changed {
            return Ok(None);
        }
        let mut start = BytesStart::new(e.name().as_ref().to_owned());
        for (key, value) in &kept {
            start.push_attribute((key.as_str(), value.as_str()));
        }
        Ok(Some(start))
    }

    /// The value an attribute keeps, or `None` to remove it: names pass
    /// their allow-lists or are replaced, and in the layout parts any other
    /// value must be a number or a keyword.
    fn value(
        &mut self,
        ns: Ns,
        element: &str,
        attr_ns: Ns,
        attr: &str,
        value: &str,
    ) -> Option<String> {
        match (ns, element, attr) {
            (Ns::W, "style", "styleId") => return Some(self.names.style_id(value)),
            (Ns::W, e, "val") if values::STYLE_REFERENCES.contains(&e) => {
                return Some(self.names.style_id(value));
            }
            (Ns::W, "name", "val") => return Some(self.names.style_name(value)),
            (Ns::W, "rFonts", "ascii" | "hAnsi" | "eastAsia" | "cs")
            | (Ns::W, "font", "name")
            | (Ns::M, "mathFont", "val") => return Some(self.names.font(value)),
            (Ns::A, e, "typeface") if values::THEME_FONTS.contains(&e) => {
                return Some(self.names.font(value));
            }
            (Ns::W, "lvlText", "val") => {
                let kept = values::level_text(value);
                if kept != value {
                    self.tally.other += 1;
                }
                return Some(kept);
            }
            (Ns::W, "fldSimple", "instr") => {
                // Unsafe instructions are unwrapped by `action`.
                let (kept, changed) = sanitize_field(value)?;
                if changed {
                    self.tally.other += 1;
                }
                return Some(kept);
            }
            (Ns::A, "theme" | "clrScheme" | "fontScheme" | "fmtScheme", "name") => {
                let neutral = if element == "theme" {
                    "Office Theme"
                } else {
                    "Office"
                };
                let (kept, changed) = values::theme_name(value, neutral);
                if changed {
                    self.tally.other += 1;
                }
                return Some(kept);
            }
            (Ns::A, _, "name") => {
                if !value.is_empty() {
                    self.tally.other += 1;
                }
                return None;
            }
            (Ns::A, "font", "script") if values::script_code(value) => {
                return Some(value.to_owned());
            }
            // Languages are checked in every part, the body included.
            (Ns::W, "lang" | "themeFontLang", "val" | "eastAsia" | "bidi") => {
                if values::language_tag(value) {
                    return Some(value.to_owned());
                }
                self.tally.other += 1;
                return None;
            }
            _ => {}
        }
        // Relationship ids are checked against the kept relationships.
        let layout = matches!(self.kind, PartKind::Layout | PartKind::Settings);
        if !layout
            || attr_ns == Ns::R
            || values::structural(value)
            || (attr == "uri" && vendor_namespace(value))
            || (attr == "style" && matches!(ns, Ns::V | Ns::O) && values::css(value))
        {
            return Some(value.to_owned());
        }
        self.dropped = true;
        self.emptied = true;
        None
    }

    /// Relationship ids an element refers to.
    fn rel_refs<R>(reader: &NsReader<R>, e: &BytesStart<'_>) -> Vec<String> {
        e.attributes()
            .filter_map(Result::ok)
            .filter(|a| {
                let key = a.key.as_ref();
                key.contains(':')
                    && !key.starts_with("xmlns")
                    && ns_of(&reader.resolver().resolve_attribute(a.key).0) == Ns::R
            })
            .filter_map(|a| {
                a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .ok()
                    .map(|v| v.into_owned())
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn action<R>(
        &mut self,
        reader: &NsReader<R>,
        ns: Ns,
        name: &str,
        e: &BytesStart<'_>,
        empty: bool,
        depth: usize,
        state: &mut State,
    ) -> Result<Action, RewriteError> {
        // Settings: only layout options stay.
        if self.kind == PartKind::Settings && depth == 1 {
            let kept =
                (ns == Ns::W && SETTINGS_KEPT.contains(&name)) || (ns == Ns::M && name == "mathPr");
            if !kept {
                if SETTINGS_WITH_TEXT.contains(&name) {
                    self.tally.other += 1;
                }
                return Ok(Action::Drop);
            }
        }
        match (ns, name) {
            (Ns::Mc, "Fallback") => return Ok(Action::Drop),
            (_, "extLst") => return Ok(Action::Drop),
            (Ns::W, "del" | "moveFrom" | "cellDel") => {
                if !empty || name == "cellDel" {
                    self.tally.tracked += 1;
                }
                return Ok(Action::Drop);
            }
            (Ns::W, "delText" | "delInstrText") => return Ok(Action::Drop),
            (Ns::W, "ins" | "moveTo") => {
                return Ok(if empty { Action::Drop } else { Action::Unwrap });
            }
            (Ns::W, n) if REVISION_MARKUP.contains(&n) => return Ok(Action::Drop),
            (Ns::W, "commentReference" | "commentRangeStart" | "commentRangeEnd") => {
                if let Some(id) = attr_value(e, "w:id") {
                    self.tally.comment_refs.insert(id);
                }
                return Ok(Action::Drop);
            }
            (Ns::W, "annotationRef") => return Ok(Action::Drop),
            // Style aliases and list names are free text; latent styles
            // only list Word's own styles and are optional.
            (Ns::W, "aliases") => {
                self.tally.other += 1;
                return Ok(Action::Drop);
            }
            (Ns::W, "name") if !state.in_style => {
                self.tally.other += 1;
                return Ok(Action::Drop);
            }
            (Ns::W, "latentStyles") => return Ok(Action::Drop),
            (Ns::W, "altName") => {
                if !attr_value(e, "w:val").is_some_and(|f| values::known_font(&f)) {
                    self.tally.other += 1;
                    return Ok(Action::Drop);
                }
            }
            (Ns::W, "sym" | "fldData" | "ffData" | "tblCaption" | "tblDescription")
            | (
                Ns::W,
                "altChunk" | "subDoc" | "control" | "objectEmbed" | "objectLink" | "movie"
                | "contentPart",
            )
            | (Ns::Known, "contentPart")
            | (Ns::O, "OLEObject" | "signatureline" | "ink" | "FieldCodes")
            | (Ns::V, "textpath")
            | (Ns::A, "videoFile" | "audioFile" | "quickTimeFile" | "wavAudioFile" | "audioCd") => {
                self.tally.other += 1;
                return Ok(Action::Drop);
            }
            (Ns::W, "bookmarkStart") => {
                let safe = attr_value(e, "w:name").is_some_and(|n| generated_bookmark(&n));
                if !safe {
                    return Ok(Action::Drop);
                }
                if let Some(id) = attr_value(e, "w:id") {
                    state.bookmarks.insert(id);
                }
            }
            (Ns::W, "bookmarkEnd") => {
                if !attr_value(e, "w:id").is_some_and(|id| state.bookmarks.contains(&id)) {
                    return Ok(Action::Drop);
                }
            }
            (Ns::W, "sdt" | "sdtContent" | "customXml" | "smartTag") => {
                return Ok(if empty { Action::Drop } else { Action::Unwrap });
            }
            (Ns::W, "sdtPr" | "sdtEndPr" | "customXmlPr" | "smartTagPr") => {
                return Ok(Action::Drop);
            }
            (Ns::W, "fldSimple") => {
                if !attr_value(e, "w:instr").is_some_and(|i| sanitize_field(&i).is_some()) {
                    self.tally.other += 1;
                    return Ok(if empty { Action::Drop } else { Action::Unwrap });
                }
            }
            (Ns::W, "hyperlink") => {
                let external = !Self::rel_refs(reader, e).is_empty();
                if external {
                    self.tally.other += 1;
                }
                let internal = attr_value(e, "w:anchor").is_some_and(|a| generated_bookmark(&a));
                if external || !internal {
                    return Ok(if empty { Action::Drop } else { Action::Unwrap });
                }
            }
            (Ns::W, "fldChar") => match attr_value(e, "w:fldCharType").as_deref() {
                Some("begin") => state.fields.push(false),
                Some("end") => {
                    state.fields.pop();
                }
                _ => {}
            },
            (Ns::W, "instrText") => {
                let start = self
                    .attributes(reader, e, ns, name)?
                    .unwrap_or_else(|| e.to_owned());
                return Ok(Action::Instruction(start));
            }
            (Ns::Wp, "extent") => {
                state.extent = (digits(attr_value(e, "cx")), digits(attr_value(e, "cy")));
            }
            (_, "docPr" | "cNvPr") => {
                let id = digits(attr_value(e, "id"));
                let qname = e.name().as_ref().to_owned();
                return Ok(Action::Replace(format!("<{qname} id=\"{id}\" name=\"\"/>")));
            }
            (Ns::A, "hlinkClick" | "hlinkHover" | "hlinkMouseOver") => return Ok(Action::Drop),
            (Ns::A, "graphicData") => {
                let uri = attr_value(e, "uri").unwrap_or_default();
                if !empty && !KEPT_GRAPHICS.contains(&uri.as_str()) {
                    self.tally.other += 1;
                    self.blank_used = true;
                    return Ok(Action::Replace(self.blank_picture(e, state)));
                }
            }
            (Ns::A, "blip") => {
                self.tally.images += 1;
                let refs = Self::rel_refs(reader, e);
                let Some(id) = refs.iter().find(|id| self.rels.contains(*id)) else {
                    return Ok(Action::Drop);
                };
                let prefix = e
                    .attributes()
                    .filter_map(Result::ok)
                    .find_map(|a| {
                        let key = a.key.as_ref();
                        let (prefix, _) = key.split_once(':')?;
                        (ns_of(&reader.resolver().resolve_attribute(a.key).0) == Ns::R)
                            .then(|| prefix.to_owned())
                    })
                    .unwrap_or_else(|| "r".to_owned());
                let qname = e.name().as_ref().to_owned();
                return Ok(Action::Replace(format!(
                    "<{qname} {prefix}:embed=\"{}\"/>",
                    escape(id)
                )));
            }
            (Ns::V, "imagedata") => self.tally.images += 1,
            _ => {}
        }
        // A reference to a removed part removes the element.
        if Self::rel_refs(reader, e)
            .iter()
            .any(|id| !self.rels.contains(id))
        {
            return Ok(Action::Drop);
        }
        let start = self
            .attributes(reader, e, ns, name)?
            .unwrap_or_else(|| e.to_owned());
        // A property that lost a value it requires is removed whole: the
        // properties of the layout parts are optional.
        if empty && ns == Ns::W && self.emptied {
            return Ok(Action::Drop);
        }
        Ok(Action::Keep(start))
    }

    /// A blank picture of the size of the current drawing, in place of a
    /// graphic Nemo does not read.
    fn blank_picture(&self, e: &BytesStart<'_>, state: &State) -> String {
        let qname = e.name().as_ref().to_owned();
        let (cx, cy) = &state.extent;
        format!(
            "<{qname} uri=\"{PICTURE_URI}\"><pic:pic xmlns:pic=\"{PICTURE_URI}\" \
             xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
             xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
             <pic:nvPicPr><pic:cNvPr id=\"0\" name=\"\"/><pic:cNvPicPr/></pic:nvPicPr>\
             <pic:blipFill><a:blip r:embed=\"{}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>\
             <pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
             <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></{qname}>",
            escape(self.blank_id)
        )
    }
}

/// State carried through a part.
#[derive(Debug, Default)]
struct State {
    /// Open complex fields: whether a removed instruction was counted.
    fields: Vec<bool>,
    /// Ids of the bookmarks kept.
    bookmarks: HashSet<String>,
    /// Size of the current drawing.
    extent: (String, String),
    /// Whether the current element is a child of `w:style`.
    in_style: bool,
}

fn write(writer: &mut Writer<Vec<u8>>, event: Event<'_>) -> Result<(), RewriteError> {
    writer
        .write_event(event)
        .map_err(|_| RewriteError::Build { format: FORMAT })
}

/// The prefixes Word and other Office Open XML writers use for the
/// namespaces in [`VENDOR_NAMESPACES`]: elements and attributes under any
/// other prefix are removed.
const PREFIXES: &[&str] = &[
    "w", "r", "m", "s", "sl", "mc", "ve", "wp", "wp14", "a", "a14", "a15", "a16", "pic", "c",
    "c14", "c15", "c16", "c16r2", "c16r3", "cx", "cx1", "cx2", "cx3", "cx4", "cx5", "cx6", "cx7",
    "cx8", "dgm", "dsp", "lc", "v", "o", "w10", "wne", "wx", "wo", "w14", "w15", "w16", "w16se",
    "w16cid", "w16cex", "w16sdtdh", "w16du", "w16sdtfl", "wps", "wpg", "wpc", "wpi", "aink",
    "am3d", "adec", "ahyp", "asvg", "thm15", "oel", "xsi", "xsd",
];

/// Namespaces of the Office Open XML and Microsoft Office specifications:
/// exactly these URIs, since one that only looks like them could be any
/// text.
fn vendor_namespace(uri: &str) -> bool {
    VENDOR_NAMESPACES.contains(&uri)
}

const VENDOR_NAMESPACES: &[&str] = &[
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    "http://schemas.openxmlformats.org/officeDocument/2006/math",
    "http://schemas.openxmlformats.org/officeDocument/2006/sharedTypes",
    "http://schemas.openxmlformats.org/markup-compatibility/2006",
    "http://schemas.openxmlformats.org/schemaLibrary/2006/main",
    "http://schemas.openxmlformats.org/drawingml/2006/main",
    "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
    "http://schemas.openxmlformats.org/drawingml/2006/picture",
    "http://schemas.openxmlformats.org/drawingml/2006/chart",
    "http://schemas.openxmlformats.org/drawingml/2006/diagram",
    "http://schemas.openxmlformats.org/drawingml/2006/lockedCanvas",
    "http://schemas.openxmlformats.org/drawingml/2006/compatibility",
    "http://purl.oclc.org/ooxml/wordprocessingml/main",
    "http://purl.oclc.org/ooxml/officeDocument/relationships",
    "http://purl.oclc.org/ooxml/officeDocument/math",
    "http://purl.oclc.org/ooxml/drawingml/main",
    "http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing",
    "http://purl.oclc.org/ooxml/drawingml/picture",
    "http://purl.oclc.org/ooxml/drawingml/chart",
    "urn:schemas-microsoft-com:vml",
    "urn:schemas-microsoft-com:office:office",
    "urn:schemas-microsoft-com:office:word",
    "http://schemas.microsoft.com/office/word",
    "http://schemas.microsoft.com/office/word/2006/wordml",
    "http://schemas.microsoft.com/office/word/2010/wordml",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingShape",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingInk",
    "http://schemas.microsoft.com/office/word/2012/wordml",
    "http://schemas.microsoft.com/office/word/2015/wordml/symex",
    "http://schemas.microsoft.com/office/word/2016/wordml/cid",
    "http://schemas.microsoft.com/office/word/2018/wordml",
    "http://schemas.microsoft.com/office/word/2018/wordml/cex",
    "http://schemas.microsoft.com/office/word/2020/wordml/sdtdatahash",
    "http://schemas.microsoft.com/office/word/2023/wordml/word16du",
    "http://schemas.microsoft.com/office/word/2024/wordml/sdtformatlock",
    "http://schemas.microsoft.com/office/drawing/2010/main",
    "http://schemas.microsoft.com/office/drawing/2012/main",
    "http://schemas.microsoft.com/office/drawing/2014/main",
    "http://schemas.microsoft.com/office/drawing/2014/chartex",
    "http://schemas.microsoft.com/office/drawing/2015/9/8/chartex",
    "http://schemas.microsoft.com/office/drawing/2015/10/21/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/9/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/10/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/11/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/12/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/13/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/14/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/ink",
    "http://schemas.microsoft.com/office/drawing/2016/SVG/main",
    "http://schemas.microsoft.com/office/drawing/2017/model3d",
    "http://schemas.microsoft.com/office/drawing/2017/decorative",
    "http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor",
    "http://schemas.microsoft.com/office/drawing/2008/diagram",
    "http://schemas.microsoft.com/office/drawing/2010/chart",
    "http://schemas.microsoft.com/office/drawing/2012/chart",
    "http://schemas.microsoft.com/office/drawing/2014/chart",
    "http://schemas.microsoft.com/office/thememl/2012/main",
    "http://schemas.microsoft.com/office/2019/extlst",
    "http://www.w3.org/XML/1998/namespace",
    "http://www.w3.org/2001/XMLSchema-instance",
    "http://www.w3.org/2001/XMLSchema",
];

/// The prefixes of a markup compatibility list (`mc:Ignorable`, `Requires`,
/// `mc:MustUnderstand`) that are kept and declared.
fn ignorable_prefixes<R>(reader: &NsReader<R>, list: &str) -> String {
    list.split_whitespace()
        .filter(|prefix| {
            if !values::prefix_kept(&format!("xmlns:{prefix}"), PREFIXES) {
                return false;
            }
            let probe = format!("{prefix}:x");
            match reader.resolver().resolve_attribute(QName(&probe)).0 {
                ResolveResult::Bound(Namespace(uri)) => vendor_namespace(uri),
                _ => false,
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The value if it is a non-negative integer, else `0`.
fn digits(value: Option<String>) -> String {
    value
        .filter(|v| !v.is_empty() && v.len() <= 20 && v.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or_else(|| "0".to_owned())
}

fn attr_value(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.try_get_attribute(name).ok().flatten().and_then(|a| {
        a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .ok()
            .map(|v| v.into_owned())
    })
}

fn escape(text: &str) -> String {
    quick_xml::escape::escape(text).into_owned()
}

fn corrupt() -> RewriteError {
    RewriteError::Extract(crate::extract::ExtractError::Corrupt { format: FORMAT })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_resolve_against_their_source() {
        assert_eq!(
            resolve_target("word/document.xml", "media/a%20b.png").as_deref(),
            Some("word/media/a b.png")
        );
        assert_eq!(
            resolve_target("word/document.xml", "/word/styles.xml").as_deref(),
            Some("word/styles.xml")
        );
        assert_eq!(
            resolve_target("word/theme/theme1.xml", "../media/x.png").as_deref(),
            Some("word/media/x.png")
        );
        assert_eq!(
            resolve_target("", "word/document.xml#frag").as_deref(),
            Some("word/document.xml")
        );
        assert_eq!(resolve_target("", "../x.xml"), None);
    }

    #[test]
    fn blank_targets_are_relative_to_the_part() {
        assert_eq!(blank_target("word/document.xml"), "media/nemo-blank.png");
        assert_eq!(
            blank_target("word/theme/theme1.xml"),
            "../media/nemo-blank.png"
        );
        assert_eq!(
            rels_path("word/theme/theme1.xml"),
            "word/theme/_rels/theme1.xml.rels"
        );
    }

    #[test]
    fn the_blank_image_is_a_valid_png() {
        let image = image::load_from_memory(BLANK_PNG).expect("decodes");
        assert_eq!((image.width(), image.height()), (1, 1));
    }
}
