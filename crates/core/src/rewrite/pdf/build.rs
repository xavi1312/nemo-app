//! The output document, built from an allow-list: only what is needed to
//! draw the pages is copied (page tree, page boxes, fonts, colour spaces,
//! graphics states, shadings, patterns and Form XObjects without text).
//! Everything else is left behind and counted per kind.

use std::collections::{BTreeMap, HashMap, HashSet};

use pdf_extract::xref::XrefType;
use pdf_extract::{Dictionary, Document, Object, ObjectId, Stream};

use super::content::clean_drawing;
use super::objects::{dict_at, inherited, name_at, operations, resolve, stream_bytes};
use super::{MarkdownReason, RedactError, Removed};

/// Graphics state entries copied; the rest (soft masks, transfer functions,
/// halftones, fonts) are not drawn safely or not read.
const GRAPHICS_STATE: &[&[u8]] = &[
    b"Type", b"LW", b"LC", b"LJ", b"ML", b"D", b"RI", b"OP", b"op", b"OPM", b"FL", b"SM", b"SA",
    b"BM", b"CA", b"ca", b"AIS", b"TK",
];

/// Catalog entries that are left behind without being counted: they hold
/// nothing of the document's content.
const CATALOG_SILENT: &[&[u8]] = &[
    b"Type",
    b"Pages",
    b"Version",
    b"Lang",
    b"PageLayout",
    b"PageMode",
    b"MarkInfo",
    b"ViewerPreferences",
    b"Extensions",
    b"NeedsRendering",
];

/// Page entries that are copied.
const PAGE_KEPT: &[&[u8]] = &[
    b"Type",
    b"Parent",
    b"MediaBox",
    b"CropBox",
    b"Rotate",
    b"Resources",
    b"Contents",
    b"Group",
    b"UserUnit",
];

/// Page entries that are left behind without being counted.
const PAGE_SILENT: &[&[u8]] = &[
    b"BleedBox",
    b"TrimBox",
    b"ArtBox",
    b"BoxColorInfo",
    b"StructParents",
    b"Tabs",
    b"Dur",
    b"Trans",
    b"PZ",
];

/// Entries of a Form XObject or tiling pattern that are copied (besides its
/// resources and its content).
const DRAWING: &[&[u8]] = &[
    b"Type",
    b"Subtype",
    b"FormType",
    b"BBox",
    b"Matrix",
    b"Group",
    b"PatternType",
    b"PaintType",
    b"TilingType",
    b"XStep",
    b"YStep",
];

/// Most outline items or name tree entries walked when counting.
const MAX_COUNTED: usize = 100_000;

/// The output document being built.
pub(super) struct Builder<'a> {
    src: &'a Document,
    out: Document,
    /// Objects of the original already copied, and their new number.
    copied: HashMap<ObjectId, ObjectId>,
    /// Form XObjects and tiling patterns already cleaned.
    drawings: HashMap<ObjectId, Result<ObjectId, MarkdownReason>>,
    removed: BTreeMap<Removed, usize>,
}

impl<'a> Builder<'a> {
    pub fn new(src: &'a Document) -> Self {
        let mut out = Document::new();
        out.version = src.version.clone();
        out.reference_table.cross_reference_type = XrefType::CrossReferenceTable;
        Self {
            src,
            out,
            copied: HashMap::new(),
            drawings: HashMap::new(),
            removed: BTreeMap::new(),
        }
    }

    pub fn count(&mut self, kind: Removed, n: usize) {
        if n > 0 {
            *self.removed.entry(kind).or_default() += n;
        }
    }

    /// A deep copy of `obj` into the output, without metadata or structure
    /// entries, and without images or drawings (only reached through
    /// [`Builder::resources`]).
    fn copy(&mut self, obj: &'a Object) -> Object {
        match obj {
            Object::Reference(id) => {
                if let Some(new) = self.copied.get(id) {
                    return Object::Reference(*new);
                }
                let new = self.out.new_object_id();
                self.copied.insert(*id, new);
                let copy = match self.src.get_object(*id) {
                    Ok(target) => self.copy(target),
                    Err(_) => Object::Null,
                };
                self.out.objects.insert(new, copy);
                Object::Reference(new)
            }
            Object::Array(items) => Object::Array(items.iter().map(|o| self.copy(o)).collect()),
            Object::Dictionary(dict) => Object::Dictionary(self.copy_dict(dict)),
            Object::Stream(stream) => {
                if matches!(
                    name_at(self.src, &stream.dict, b"Subtype"),
                    Some(b"Image" | b"Form" | b"PS")
                ) {
                    self.count(Removed::OtherParts, 1);
                    return Object::Null;
                }
                Object::Stream(Stream::new(
                    self.copy_dict(&stream.dict),
                    stream.content.clone(),
                ))
            }
            other => other.clone(),
        }
    }

    fn copy_dict(&mut self, dict: &'a Dictionary) -> Dictionary {
        let mut out = Dictionary::new();
        for (key, value) in dict.iter() {
            match key.as_slice() {
                b"Metadata" => self.count(Removed::Metadata, 1),
                b"PieceInfo" => self.count(Removed::OtherParts, 1),
                b"SMask" if resolve(self.src, value).as_name().is_err() => {
                    self.count(Removed::OtherParts, 1);
                }
                b"Parent" | b"P" | b"StructParent" | b"StructParents" | b"Length" => {}
                _ => out.set(key.clone(), self.copy(value)),
            }
        }
        out
    }

    /// The resources of a page or drawing for the output: fonts, colour
    /// spaces, shadings and graphics states are copied; patterns and Form
    /// XObjects are cleaned; images and marked-content properties are left
    /// behind (their `Do` is removed from the content).
    pub fn resources(&mut self, res: &'a Dictionary) -> Result<Dictionary, MarkdownReason> {
        let src = self.src;
        let mut out = Dictionary::new();
        for (key, value) in res.iter() {
            let Ok(entries) = resolve(src, value).as_dict() else {
                continue;
            };
            match key.as_slice() {
                b"Font" => {
                    // Type3 glyphs are drawings of their own; text in one
                    // was refused before, and an unused one is left behind.
                    let mut fonts = Dictionary::new();
                    for (name, font) in entries.iter() {
                        let dict = resolve(src, font).as_dict().ok();
                        if dict.and_then(|d| name_at(src, d, b"Subtype")) == Some(b"Type3") {
                            self.count(Removed::OtherParts, 1);
                            continue;
                        }
                        fonts.set(name.clone(), self.copy(font));
                    }
                    out.set(key.clone(), fonts);
                }
                b"ColorSpace" | b"Shading" => {
                    out.set(key.clone(), self.copy(value));
                }
                b"ExtGState" => {
                    let mut states = Dictionary::new();
                    for (name, state) in entries.iter() {
                        let Ok(state) = resolve(src, state).as_dict() else {
                            continue;
                        };
                        // The extractor ignores a font set this way.
                        if state.has(b"Font") {
                            return Err(MarkdownReason::Font);
                        }
                        let mut kept = Dictionary::new();
                        for (k, v) in state.iter() {
                            if GRAPHICS_STATE.contains(&k.as_slice()) {
                                kept.set(k.clone(), self.copy(v));
                            } else if k == b"SMask" && resolve(src, v).as_name().is_err() {
                                self.count(Removed::OtherParts, 1);
                            }
                        }
                        states.set(name.clone(), kept);
                    }
                    out.set(key.clone(), states);
                }
                b"Pattern" => {
                    let mut patterns = Dictionary::new();
                    for (name, pattern) in entries.iter() {
                        let copy = match (pattern, resolve(src, pattern)) {
                            (Object::Reference(id), Object::Stream(_)) => {
                                Object::Reference(self.drawing(*id, res)?)
                            }
                            (_, Object::Dictionary(_)) => self.copy(pattern),
                            _ => continue,
                        };
                        patterns.set(name.clone(), copy);
                    }
                    out.set(key.clone(), patterns);
                }
                b"XObject" => {
                    let mut forms = Dictionary::new();
                    for (name, xobject) in entries.iter() {
                        let (Object::Reference(id), Object::Stream(stream)) =
                            (xobject, resolve(src, xobject))
                        else {
                            continue;
                        };
                        if name_at(src, &stream.dict, b"Subtype") == Some(b"Form") {
                            forms.set(name.clone(), Object::Reference(self.drawing(*id, res)?));
                        }
                    }
                    out.set(key.clone(), forms);
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// A Form XObject or tiling pattern for the output, cleaned (see
    /// [`clean_drawing`]). `parent` holds the resources it was found in,
    /// which it uses when it has none of its own.
    fn drawing(
        &mut self,
        id: ObjectId,
        parent: &'a Dictionary,
    ) -> Result<ObjectId, MarkdownReason> {
        if let Some(done) = self.drawings.get(&id) {
            return *done;
        }
        let new = self.out.new_object_id();
        // Marked first, so a drawing that draws itself ends.
        self.drawings.insert(id, Ok(new));
        let result = self.clean(id, parent, new);
        if let Err(reason) = result {
            self.drawings.insert(id, Err(reason));
            return Err(reason);
        }
        Ok(new)
    }

    fn clean(
        &mut self,
        id: ObjectId,
        parent: &'a Dictionary,
        new: ObjectId,
    ) -> Result<(), MarkdownReason> {
        let src = self.src;
        let stream = src
            .get_object(id)
            .and_then(Object::as_stream)
            .map_err(|_| MarkdownReason::Mismatch)?;
        let ops = operations(&stream_bytes(stream)?)?;
        let own = dict_at(src, &stream.dict, b"Resources");
        let resources = match own {
            Some(own) => Some(self.resources(own)?),
            None => None,
        };
        let ops = clean_drawing(src, &ops, Some(own.unwrap_or(parent)), self)?;
        let mut dict = Dictionary::new();
        for (key, value) in stream.dict.iter() {
            if DRAWING.contains(&key.as_slice()) {
                dict.set(key.clone(), self.copy(value));
            }
        }
        if let Some(resources) = resources {
            dict.set("Resources", resources);
        }
        let content = pdf_extract::content::Content { operations: ops }
            .encode()
            .map_err(|_| MarkdownReason::Mismatch)?;
        let mut stream = Stream::new(dict, content);
        // Compression is only an optimization.
        let _ = stream.compress();
        self.out.objects.insert(new, Object::Stream(stream));
        Ok(())
    }

    /// Writes the output: one page per entry of `pages` (the original's
    /// page ids), with its resources and new content.
    pub fn finish(
        mut self,
        pages: &[ObjectId],
        built: Vec<(Dictionary, Vec<u8>)>,
        encrypted: bool,
    ) -> Result<(Vec<u8>, BTreeMap<Removed, usize>), RedactError> {
        let src = self.src;
        let tree = self.out.new_object_id();
        let mut kids = Vec::with_capacity(pages.len());
        let mut widgets = 0;
        for (&id, (resources, content)) in pages.iter().zip(built) {
            let page = src.get_dictionary(id).map_err(|_| RedactError::Build)?;
            let mut out = Dictionary::new();
            out.set("Type", Object::Name(b"Page".to_vec()));
            out.set("Parent", Object::Reference(tree));
            for key in [&b"MediaBox"[..], b"CropBox", b"Rotate"] {
                if let Some(value) = inherited(src, page, key) {
                    out.set(key.to_vec(), self.copy(value));
                }
            }
            for key in [&b"UserUnit"[..], b"Group"] {
                if let Ok(value) = page.get(key) {
                    out.set(key.to_vec(), self.copy(value));
                }
            }
            out.set("Resources", resources);
            let mut stream = Stream::new(Dictionary::new(), content);
            let _ = stream.compress();
            out.set("Contents", Object::Reference(self.out.add_object(stream)));
            widgets += self.count_page(page);
            kids.push(Object::Reference(self.out.add_object(out)));
        }
        let count = i64::try_from(kids.len()).map_err(|_| RedactError::Build)?;
        let mut node = Dictionary::new();
        node.set("Type", Object::Name(b"Pages".to_vec()));
        node.set("Kids", kids);
        node.set("Count", count);
        self.out.objects.insert(tree, Object::Dictionary(node));

        let mut catalog = Dictionary::new();
        catalog.set("Type", Object::Name(b"Catalog".to_vec()));
        catalog.set("Pages", Object::Reference(tree));
        let root = self.out.add_object(catalog);
        self.out.trailer.set("Root", Object::Reference(root));

        if let Ok(original) = src.catalog() {
            self.count_catalog(original, widgets);
        }
        if src.trailer.has(b"Info") {
            self.count(Removed::Metadata, 1);
        }
        if encrypted {
            self.count(Removed::Encryption, 1);
        }
        let mut bytes = Vec::new();
        self.out
            .save_to(&mut bytes)
            .map_err(|_| RedactError::Build)?;
        Ok((bytes, self.removed))
    }

    /// Counts what a page holds that is not copied; returns its form field
    /// widgets.
    fn count_page(&mut self, page: &Dictionary) -> usize {
        let src = self.src;
        let mut widgets = 0;
        for (key, value) in page.iter() {
            let key = key.as_slice();
            if PAGE_KEPT.contains(&key) || PAGE_SILENT.contains(&key) {
                continue;
            }
            match key {
                b"Annots" => {
                    let annots = resolve(src, value)
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    for annot in annots {
                        let subtype = resolve(src, annot)
                            .as_dict()
                            .ok()
                            .and_then(|a| name_at(src, a, b"Subtype"));
                        match subtype {
                            Some(b"Widget") => widgets += 1,
                            Some(b"FileAttachment") => self.count(Removed::Attachments, 1),
                            _ => self.count(Removed::Annotations, 1),
                        }
                    }
                }
                b"AA" => self.count(Removed::Scripts, 1),
                b"Metadata" => self.count(Removed::Metadata, 1),
                _ => self.count(Removed::OtherParts, 1),
            }
        }
        self.count(Removed::FormFields, widgets);
        widgets
    }

    /// Counts what the catalog holds that is not copied. `widgets` form
    /// fields were already counted on the pages.
    fn count_catalog(&mut self, catalog: &Dictionary, widgets: usize) {
        let src = self.src;
        for (key, value) in catalog.iter() {
            let key = key.as_slice();
            if CATALOG_SILENT.contains(&key) {
                continue;
            }
            let value = resolve(src, value);
            match key {
                b"Metadata" => self.count(Removed::Metadata, 1),
                b"Outlines" => {
                    let items = value
                        .as_dict()
                        .ok()
                        .and_then(|o| o.get(b"First").ok())
                        .map_or(0, |first| count_outline(src, first));
                    self.count(Removed::Bookmarks, items.max(1));
                }
                b"AcroForm" => {
                    if widgets == 0 {
                        let fields = value
                            .as_dict()
                            .ok()
                            .and_then(|f| f.get(b"Fields").ok())
                            .and_then(|f| resolve(src, f).as_array().ok())
                            .map_or(0, Vec::len);
                        self.count(Removed::FormFields, fields.max(1));
                    }
                }
                b"Names" => {
                    let Ok(names) = value.as_dict() else {
                        continue;
                    };
                    for (tree, entries) in names.iter() {
                        let n = count_names(src, resolve(src, entries)).max(1);
                        match tree.as_slice() {
                            b"EmbeddedFiles" => self.count(Removed::Attachments, n),
                            b"JavaScript" => self.count(Removed::Scripts, n),
                            _ => self.count(Removed::OtherParts, 1),
                        }
                    }
                }
                b"OpenAction" | b"AA" => self.count(Removed::Scripts, 1),
                b"AF" => self.count(Removed::Attachments, 1),
                _ => self.count(Removed::OtherParts, 1),
            }
        }
    }
}

/// Items of an outline, from its first item.
fn count_outline(doc: &Document, first: &Object) -> usize {
    let mut seen = HashSet::new();
    let mut pending = vec![first];
    let mut count = 0;
    while let Some(item) = pending.pop() {
        if let Object::Reference(id) = item
            && !seen.insert(*id)
        {
            continue;
        }
        let Ok(dict) = resolve(doc, item).as_dict() else {
            continue;
        };
        count += 1;
        if count >= MAX_COUNTED {
            break;
        }
        pending.extend(dict.get(b"Next").ok());
        pending.extend(dict.get(b"First").ok());
    }
    count
}

/// Entries of a name tree.
fn count_names(doc: &Document, tree: &Object) -> usize {
    let mut seen = HashSet::new();
    let mut pending = vec![tree];
    let mut count = 0;
    while let Some(node) = pending.pop() {
        if let Object::Reference(id) = node
            && !seen.insert(*id)
        {
            continue;
        }
        let Ok(dict) = resolve(doc, node).as_dict() else {
            continue;
        };
        if let Some(names) = dict
            .get(b"Names")
            .ok()
            .and_then(|n| resolve(doc, n).as_array().ok())
        {
            count += names.len() / 2;
        }
        if let Some(kids) = dict
            .get(b"Kids")
            .ok()
            .and_then(|k| resolve(doc, k).as_array().ok())
        {
            pending.extend(kids);
        }
        if count >= MAX_COUNTED || seen.len() >= MAX_COUNTED {
            break;
        }
    }
    count
}
