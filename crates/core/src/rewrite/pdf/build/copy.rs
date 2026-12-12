//! Typed copies of the objects a page is drawn with. Each kind of object
//! keeps only the entries a viewer needs to draw it, and no string that is
//! not needed to draw: an entry holding anything else (a private key, a
//! description, a name of the font's family) is left behind and counted.

use pdf_extract::{Dictionary, Object, Stream, StringFormat};

use super::super::Removed;
use super::super::objects::{name_at, resolve, stream_bytes};
use super::{Builder, GRAPHICS_STATE};

/// What an object is used as, which decides the entries copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in super::super) enum Kind {
    /// Numbers, booleans, names, null and arrays of them.
    Plain,
    /// A dictionary of plain values (filter parameters, CIE parameters).
    PlainDict,
    /// A font resource (simple or composite).
    Font,
    /// The `DescendantFonts` array of a composite font.
    Descendants,
    /// A CIDFont.
    Descendant,
    /// A font descriptor.
    Descriptor,
    /// An embedded font program.
    FontFile,
    /// The `Encoding` of a simple font.
    Encoding,
    /// The `CIDSystemInfo` of a CIDFont.
    SystemInfo,
    /// A `ToUnicode` CMap.
    CMap,
    /// A name or a stream of plain data (`CIDToGIDMap`, an indexed lookup).
    Data,
    /// A colour space.
    ColorSpace,
    /// The ICC profile stream of an `ICCBased` colour space.
    Icc,
    /// The lookup table of an `Indexed` colour space.
    Lookup,
    /// The colorant names of a `DeviceN` colour space.
    Colorants,
    /// A function or an array of functions.
    Functions,
    /// A function.
    Function,
    /// A shading.
    Shading,
    /// A shading pattern.
    ShadingPattern,
    /// A graphics state parameter dictionary.
    GraphicsState,
    /// A transparency group.
    Group,
}

/// Deepest nesting copied; deeper objects are left behind.
const MAX_DEPTH: usize = 32;

/// Entries left behind without being counted: they draw nothing and are
/// common in ordinary files.
const SILENT: &[&[u8]] = &[
    b"Length",
    b"Parent",
    b"P",
    b"StructParent",
    b"StructParents",
    b"CIDSet",
    b"CharSet",
    b"FontFamily",
    b"Lang",
];

use Kind::{Plain, PlainDict};

const FILTERS: [(&[u8], Kind); 2] = [(b"Filter", Plain), (b"DecodeParms", PlainDict)];

const SIMPLE_FONT: &[(&[u8], Kind)] = &[
    (b"Type", Plain),
    (b"Subtype", Plain),
    (b"BaseFont", Plain),
    (b"Name", Plain),
    (b"FirstChar", Plain),
    (b"LastChar", Plain),
    (b"Widths", Plain),
    (b"FontDescriptor", Kind::Descriptor),
    (b"Encoding", Kind::Encoding),
    (b"ToUnicode", Kind::CMap),
];

const COMPOSITE_FONT: &[(&[u8], Kind)] = &[
    (b"Type", Plain),
    (b"Subtype", Plain),
    (b"BaseFont", Plain),
    // A name; an embedded CMap is not read by the extractor.
    (b"Encoding", Plain),
    (b"DescendantFonts", Kind::Descendants),
    (b"ToUnicode", Kind::CMap),
];

const CID_FONT: &[(&[u8], Kind)] = &[
    (b"Type", Plain),
    (b"Subtype", Plain),
    (b"BaseFont", Plain),
    (b"CIDSystemInfo", Kind::SystemInfo),
    (b"FontDescriptor", Kind::Descriptor),
    (b"DW", Plain),
    (b"W", Plain),
    (b"DW2", Plain),
    (b"W2", Plain),
    (b"CIDToGIDMap", Kind::Data),
];

const DESCRIPTOR: &[(&[u8], Kind)] = &[
    (b"Type", Plain),
    (b"FontName", Plain),
    (b"FontStretch", Plain),
    (b"FontWeight", Plain),
    (b"Flags", Plain),
    (b"FontBBox", Plain),
    (b"ItalicAngle", Plain),
    (b"Ascent", Plain),
    (b"Descent", Plain),
    (b"Leading", Plain),
    (b"CapHeight", Plain),
    (b"XHeight", Plain),
    (b"StemV", Plain),
    (b"StemH", Plain),
    (b"AvgWidth", Plain),
    (b"MaxWidth", Plain),
    (b"MissingWidth", Plain),
    (b"FontFile", Kind::FontFile),
    (b"FontFile2", Kind::FontFile),
    (b"FontFile3", Kind::FontFile),
];

const FONT_FILE: &[(&[u8], Kind)] = &[
    (b"Length1", Plain),
    (b"Length2", Plain),
    (b"Length3", Plain),
    (b"Subtype", Plain),
    FILTERS[0],
    FILTERS[1],
];

const ENCODING: &[(&[u8], Kind)] = &[
    (b"Type", Plain),
    (b"BaseEncoding", Plain),
    (b"Differences", Plain),
];

const ICC: &[(&[u8], Kind)] = &[
    (b"N", Plain),
    (b"Range", Plain),
    (b"Alternate", Kind::ColorSpace),
    FILTERS[0],
    FILTERS[1],
];

const FUNCTION: &[(&[u8], Kind)] = &[
    (b"FunctionType", Plain),
    (b"Domain", Plain),
    (b"Range", Plain),
    (b"Size", Plain),
    (b"BitsPerSample", Plain),
    (b"Order", Plain),
    (b"Encode", Plain),
    (b"Decode", Plain),
    (b"C0", Plain),
    (b"C1", Plain),
    (b"N", Plain),
    (b"Bounds", Plain),
    (b"Functions", Kind::Functions),
    FILTERS[0],
    FILTERS[1],
];

const SHADING: &[(&[u8], Kind)] = &[
    (b"ShadingType", Plain),
    (b"ColorSpace", Kind::ColorSpace),
    (b"Background", Plain),
    (b"BBox", Plain),
    (b"AntiAlias", Plain),
    (b"Coords", Plain),
    (b"Domain", Plain),
    (b"Function", Kind::Functions),
    (b"Extend", Plain),
    (b"Matrix", Plain),
    (b"BitsPerCoordinate", Plain),
    (b"BitsPerComponent", Plain),
    (b"BitsPerFlag", Plain),
    (b"Decode", Plain),
    (b"VerticesPerRow", Plain),
    FILTERS[0],
    FILTERS[1],
];

const SHADING_PATTERN: &[(&[u8], Kind)] = &[
    (b"Type", Plain),
    (b"PatternType", Plain),
    (b"Matrix", Plain),
    (b"Shading", Kind::Shading),
    (b"ExtGState", Kind::GraphicsState),
];

const GROUP: &[(&[u8], Kind)] = &[
    (b"Type", Plain),
    (b"S", Plain),
    (b"I", Plain),
    (b"K", Plain),
    (b"CS", Kind::ColorSpace),
];

impl<'a> Builder<'a> {
    /// A copy of `obj` used as `kind`.
    pub(in super::super) fn copy_as(&mut self, obj: &'a Object, kind: Kind) -> Object {
        self.typed(obj, kind, 0)
    }

    fn typed(&mut self, obj: &'a Object, kind: Kind, depth: usize) -> Object {
        if depth > MAX_DEPTH {
            return self.left_behind();
        }
        let Object::Reference(id) = obj else {
            return self.build(obj, kind, depth);
        };
        let Ok(target) = self.src.get_object(*id) else {
            return Object::Null;
        };
        // Small values are copied in place; what may be a stream, or is
        // shared, is copied once.
        if matches!(
            kind,
            Plain | PlainDict | Kind::SystemInfo | Kind::Colorants | Kind::Descendants
        ) || matches!(kind, Kind::Functions) && target.as_array().is_ok()
        {
            return self.typed(target, kind, depth + 1);
        }
        if let Some(new) = self.copied.get(&(*id, kind)) {
            return Object::Reference(*new);
        }
        let new = self.out.new_object_id();
        self.copied.insert((*id, kind), new);
        let copy = self.typed(target, kind, depth + 1);
        self.out.objects.insert(new, copy);
        Object::Reference(new)
    }

    fn build(&mut self, obj: &'a Object, kind: Kind, depth: usize) -> Object {
        let src = self.src;
        match (kind, obj) {
            (
                Plain,
                Object::Null
                | Object::Boolean(_)
                | Object::Integer(_)
                | Object::Real(_)
                | Object::Name(_),
            ) => obj.clone(),
            (Plain, Object::Array(items)) => Object::Array(
                items
                    .iter()
                    .map(|item| self.typed(item, Plain, depth + 1))
                    .collect(),
            ),
            (PlainDict, Object::Null) => Object::Null,
            (PlainDict, Object::Dictionary(dict)) => {
                let mut out = Dictionary::new();
                for (key, value) in dict.iter() {
                    if SILENT.contains(&key.as_slice()) {
                        continue;
                    }
                    let value = self.typed(value, Plain, depth + 1);
                    out.set(key.clone(), value);
                }
                Object::Dictionary(out)
            }
            (PlainDict, Object::Array(items)) => Object::Array(
                items
                    .iter()
                    .map(|item| self.typed(item, PlainDict, depth + 1))
                    .collect(),
            ),
            (Kind::Font, Object::Dictionary(dict)) => match name_at(src, dict, b"Subtype") {
                Some(b"Type0") => self.with(obj, COMPOSITE_FONT, depth),
                // Type3 glyphs are drawings of their own (see `resources`).
                Some(b"Type3") => self.left_behind(),
                _ => self.with(obj, SIMPLE_FONT, depth),
            },
            (Kind::Descendants, Object::Array(fonts)) => Object::Array(
                fonts
                    .iter()
                    .map(|font| self.typed(font, Kind::Descendant, depth + 1))
                    .collect(),
            ),
            (Kind::Descendant, _) => self.with(obj, CID_FONT, depth),
            (Kind::Descriptor, _) => self.with(obj, DESCRIPTOR, depth),
            (Kind::FontFile, Object::Stream(_)) => self.with(obj, FONT_FILE, depth),
            (Kind::Encoding | Kind::Data | Kind::Lookup, Object::Name(_)) => obj.clone(),
            (Kind::Encoding, _) => self.with(obj, ENCODING, depth),
            (Kind::Data | Kind::Lookup, Object::Stream(_)) => self.with(obj, &FILTERS, depth),
            // An indexed colour space's table: colour values, needed to draw.
            (Kind::Lookup, Object::String(..)) => obj.clone(),
            (Kind::SystemInfo, Object::Dictionary(dict)) => self.system_info(dict, depth),
            (Kind::CMap, Object::Stream(stream)) => match stream_bytes(stream) {
                Ok(bytes) => {
                    let mut stream = Stream::new(Dictionary::new(), clean_cmap(&bytes));
                    // Compression is only an optimization.
                    let _ = stream.compress();
                    Object::Stream(stream)
                }
                Err(_) => self.left_behind(),
            },
            (Kind::ColorSpace, Object::Name(_)) => obj.clone(),
            (Kind::ColorSpace, Object::Array(items)) => self.color_space(items, depth),
            (Kind::Icc, Object::Stream(_)) => self.with(obj, ICC, depth),
            (Kind::Colorants, Object::Array(names)) => Object::Array(
                names
                    .iter()
                    .enumerate()
                    .map(|(i, name)| self.colorant(name, i))
                    .collect(),
            ),
            (Kind::Functions, Object::Array(functions)) => Object::Array(
                functions
                    .iter()
                    .map(|function| self.typed(function, Kind::Function, depth + 1))
                    .collect(),
            ),
            (Kind::Functions | Kind::Function, _) => self.with(obj, FUNCTION, depth),
            (Kind::Shading, _) => self.with(obj, SHADING, depth),
            (Kind::ShadingPattern, _) => self.with(obj, SHADING_PATTERN, depth),
            (Kind::GraphicsState, Object::Dictionary(dict)) => {
                let mut out = Dictionary::new();
                for (key, value) in dict.iter() {
                    // A soft mask is only kept as a name (`/None`).
                    if GRAPHICS_STATE.contains(&key.as_slice()) || key == b"SMask" {
                        let value = self.typed(value, Plain, depth + 1);
                        if !matches!(value, Object::Null) {
                            out.set(key.clone(), value);
                        }
                    } else {
                        self.dropped(key);
                    }
                }
                Object::Dictionary(out)
            }
            (Kind::Group, _) => self.with(obj, GROUP, depth),
            _ => self.left_behind(),
        }
    }

    /// A dictionary or stream with only the `allowed` entries, each copied as
    /// its kind; a stream keeps its (still encoded) data.
    fn with(&mut self, obj: &'a Object, allowed: &[(&[u8], Kind)], depth: usize) -> Object {
        let (dict, content) = match obj {
            Object::Dictionary(dict) => (dict, None),
            Object::Stream(stream) => (&stream.dict, Some(&stream.content)),
            _ => return self.left_behind(),
        };
        let mut out = Dictionary::new();
        for (key, value) in dict.iter() {
            match allowed.iter().find(|(k, _)| *k == key.as_slice()) {
                Some(&(_, kind)) => {
                    let value = self.typed(value, kind, depth + 1);
                    if !matches!(value, Object::Null) {
                        out.set(key.clone(), value);
                    }
                }
                None => self.dropped(key),
            }
        }
        match content {
            Some(content) => Object::Stream(Stream::new(out, content.clone())),
            None => Object::Dictionary(out),
        }
    }

    /// A colour space array, each element copied as what it is for its
    /// family. An unknown family is left behind.
    fn color_space(&mut self, items: &'a [Object], depth: usize) -> Object {
        use Kind::{ColorSpace, Colorants, Functions, Icc, Lookup};
        let family = items.first().map(|f| resolve(self.src, f).as_name());
        let elements: &[Kind] = match family {
            Some(Ok(b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK" | b"G" | b"RGB" | b"CMYK")) => {
                &[Plain]
            }
            Some(Ok(b"CalGray" | b"CalRGB" | b"Lab")) => &[Plain, PlainDict],
            Some(Ok(b"ICCBased")) => &[Plain, Icc],
            Some(Ok(b"Indexed" | b"I")) => &[Plain, ColorSpace, Plain, Lookup],
            Some(Ok(b"Pattern")) => &[Plain, ColorSpace],
            Some(Ok(b"Separation")) => &[Plain, Plain, ColorSpace, Functions],
            // A fifth element (attributes) is left behind.
            Some(Ok(b"DeviceN")) => &[Plain, Colorants, ColorSpace, Functions],
            _ => return self.left_behind(),
        };
        let separation = matches!(family, Some(Ok(b"Separation")));
        let mut out = Vec::with_capacity(elements.len());
        for (i, item) in items.iter().enumerate() {
            match elements.get(i) {
                // The colorant of a separation must be a name.
                Some(_) if separation && i == 1 => out.push(self.colorant(item, 0)),
                Some(&kind) => out.push(self.typed(item, kind, depth + 1)),
                None => {
                    self.left_behind();
                }
            }
        }
        Object::Array(out)
    }

    /// A colorant name; anything else (a string) is replaced by a made-up
    /// name, which a viewer draws with the alternate colour space.
    fn colorant(&mut self, obj: &'a Object, index: usize) -> Object {
        match resolve(self.src, obj) {
            Object::Name(name) => Object::Name(name.clone()),
            _ => {
                self.count(Removed::OtherParts, 1);
                Object::Name(format!("Colorant{index}").into_bytes())
            }
        }
    }

    /// `Registry` and `Ordering` are kept only when they are plain ASCII
    /// letters and digits (like `Adobe` and `Identity`).
    fn system_info(&mut self, dict: &'a Dictionary, depth: usize) -> Object {
        let mut out = Dictionary::new();
        for (key, replacement) in [
            (&b"Registry"[..], &b"Adobe"[..]),
            (b"Ordering", b"Identity"),
        ] {
            let value = dict.get(key).map(|v| resolve(self.src, v));
            let kept = match value {
                Ok(Object::String(s, _))
                    if !s.is_empty() && s.iter().all(u8::is_ascii_alphanumeric) =>
                {
                    s.clone()
                }
                Ok(_) => {
                    self.count(Removed::OtherParts, 1);
                    replacement.to_vec()
                }
                Err(_) => replacement.to_vec(),
            };
            out.set(key.to_vec(), Object::String(kept, StringFormat::Literal));
        }
        let supplement = match dict.get(b"Supplement") {
            Ok(value) => self.typed(value, Plain, depth + 1),
            Err(_) => Object::Integer(0),
        };
        out.set("Supplement", supplement);
        Object::Dictionary(out)
    }

    /// Counts an entry that is not copied.
    fn dropped(&mut self, key: &[u8]) {
        match key {
            b"Metadata" => self.count(Removed::Metadata, 1),
            key if SILENT.contains(&key) => {}
            _ => self.count(Removed::OtherParts, 1),
        }
    }

    /// Counts an object that is not copied.
    fn left_behind(&mut self) -> Object {
        self.count(Removed::OtherParts, 1);
        Object::Null
    }
}

/// A CMap program without its comments and with its literal strings emptied:
/// the mappings are hex strings, and neither comments nor literal strings (a
/// name, a registry) are needed to read it.
fn clean_cmap(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'%' => {
                while bytes.get(i).is_some_and(|b| !matches!(b, b'\n' | b'\r')) {
                    i += 1;
                }
            }
            b'(' => {
                let mut level = 0usize;
                while let Some(&b) = bytes.get(i) {
                    i += 1;
                    match b {
                        b'\\' => i += 1,
                        b'(' => level += 1,
                        b')' => {
                            level = level.saturating_sub(1);
                            if level == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                out.extend_from_slice(b"()");
            }
            _ => {
                out.push(byte);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::clean_cmap;

    #[test]
    fn cmap_comments_and_literal_strings_are_dropped() {
        let cmap = b"%!PS Invented\n/Registry (Inv\\)ented (x)) def\n1 beginbfchar <01> <0041> endbfchar % note\n";
        assert_eq!(
            clean_cmap(cmap),
            b"\n/Registry () def\n1 beginbfchar <01> <0041> endbfchar \n".to_vec()
        );
    }
}
