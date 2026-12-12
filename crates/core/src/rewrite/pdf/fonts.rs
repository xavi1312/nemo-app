//! The fonts whose glyph codes Nemo can split and whose advances it knows.

use std::collections::HashMap;

use pdf_extract::{Dictionary, Document, Object};

use super::MarkdownReason;
use super::objects::{number, resolve};

/// The 14 standard fonts: viewers and the extractor know their widths.
const STANDARD: [&[u8]; 14] = [
    b"Courier",
    b"Courier-Bold",
    b"Courier-BoldOblique",
    b"Courier-Oblique",
    b"Helvetica",
    b"Helvetica-Bold",
    b"Helvetica-BoldOblique",
    b"Helvetica-Oblique",
    b"Symbol",
    b"Times-Bold",
    b"Times-BoldItalic",
    b"Times-Italic",
    b"Times-Roman",
    b"ZapfDingbats",
];

/// Most entries a `/W` array may define (every two-byte code).
const MAX_CID_WIDTHS: usize = 0x10000;

/// A font that text can be redacted in.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Font {
    /// Codes take two bytes (Type0 with Identity-H) instead of one.
    two_bytes: bool,
    widths: Widths,
}

#[derive(Debug, Clone, PartialEq)]
enum Widths {
    /// `/FirstChar`, `/Widths` and the descriptor's `/MissingWidth`.
    Simple {
        first: i64,
        widths: Vec<f64>,
        missing: f64,
    },
    /// A standard font without widths: the extractor's built-in metrics.
    Standard,
    /// A CID font's `/W` and `/DW`.
    Cid {
        widths: HashMap<u32, f64>,
        default: f64,
    },
}

impl Font {
    /// Bytes per character code.
    pub fn code_len(&self) -> usize {
        if self.two_bytes { 2 } else { 1 }
    }

    /// Width of `code` in glyph space / 1000, or `None` when only the
    /// extractor knows it (standard fonts).
    pub fn width(&self, code: u32) -> Option<f64> {
        match &self.widths {
            Widths::Simple {
                first,
                widths,
                missing,
            } => {
                let index = i64::from(code) - first;
                let width = usize::try_from(index)
                    .ok()
                    .and_then(|i| widths.get(i))
                    .unwrap_or(missing);
                Some(width / 1000.)
            }
            Widths::Standard => None,
            Widths::Cid { widths, default } => {
                Some(widths.get(&code).copied().unwrap_or(*default) / 1000.)
            }
        }
    }
}

/// The font of a font dictionary, or [`MarkdownReason::Font`] when its codes
/// cannot be split or its advances are unknown: Type3 fonts, composite fonts
/// with an encoding other than Identity-H (vertical writing included), and
/// non-standard simple fonts without widths.
pub(super) fn font(doc: &Document, dict: &Dictionary) -> Result<Font, MarkdownReason> {
    let name = |key: &[u8]| {
        dict.get(key)
            .ok()
            .and_then(|o| resolve(doc, o).as_name().ok())
    };
    match name(b"Subtype") {
        Some(b"Type3") => Err(MarkdownReason::Font),
        Some(b"Type0") => {
            if name(b"Encoding") != Some(b"Identity-H") {
                return Err(MarkdownReason::Font);
            }
            let descendant = dict
                .get(b"DescendantFonts")
                .ok()
                .and_then(|o| resolve(doc, o).as_array().ok())
                .and_then(|a| a.first())
                .and_then(|o| resolve(doc, o).as_dict().ok())
                .ok_or(MarkdownReason::Font)?;
            let default = descendant
                .get(b"DW")
                .ok()
                .and_then(|o| number(resolve(doc, o)))
                .unwrap_or(1000.);
            let widths = match descendant.get(b"W") {
                Ok(w) => cid_widths(doc, resolve(doc, w)).ok_or(MarkdownReason::Font)?,
                Err(_) => HashMap::new(),
            };
            Ok(Font {
                two_bytes: true,
                widths: Widths::Cid { widths, default },
            })
        }
        _ => {
            let int = |key: &[u8]| {
                dict.get(key)
                    .ok()
                    .and_then(|o| resolve(doc, o).as_i64().ok())
            };
            let widths = dict
                .get(b"Widths")
                .ok()
                .and_then(|o| resolve(doc, o).as_array().ok());
            let widths = match (int(b"FirstChar"), int(b"LastChar"), widths) {
                (Some(first), Some(last), Some(widths)) => {
                    let widths: Option<Vec<f64>> =
                        widths.iter().map(|w| number(resolve(doc, w))).collect();
                    let widths = widths.ok_or(MarkdownReason::Font)?;
                    if i64::try_from(widths.len()).ok() != last.checked_sub(first).map(|n| n + 1) {
                        return Err(MarkdownReason::Font);
                    }
                    let missing = dict
                        .get(b"FontDescriptor")
                        .ok()
                        .and_then(|o| resolve(doc, o).as_dict().ok())
                        .and_then(|d| d.get(b"MissingWidth").ok())
                        .and_then(|o| number(resolve(doc, o)))
                        .unwrap_or(0.);
                    Widths::Simple {
                        first,
                        widths,
                        missing,
                    }
                }
                _ if name(b"BaseFont").is_some_and(|n| STANDARD.contains(&n)) => Widths::Standard,
                _ => return Err(MarkdownReason::Font),
            };
            Ok(Font {
                two_bytes: false,
                widths,
            })
        }
    }
}

/// A `/W` array: `c [w1 w2 …]` gives widths from `c` on, `c1 c2 w` gives `w`
/// to every code from `c1` to `c2`.
fn cid_widths(doc: &Document, w: &Object) -> Option<HashMap<u32, f64>> {
    let items = w.as_array().ok()?;
    let mut widths = HashMap::new();
    let mut i = 0;
    while i < items.len() {
        let first = u32::try_from(resolve(doc, &items[i]).as_i64().ok()?).ok()?;
        match resolve(doc, items.get(i + 1)?) {
            Object::Array(list) => {
                for (j, width) in list.iter().enumerate() {
                    let code = first.checked_add(u32::try_from(j).ok()?)?;
                    widths.insert(code, number(resolve(doc, width))?);
                }
                i += 2;
            }
            last => {
                let last = u32::try_from(last.as_i64().ok()?).ok()?;
                let width = number(resolve(doc, items.get(i + 2)?))?;
                if last < first || (last - first) as usize >= MAX_CID_WIDTHS {
                    return None;
                }
                for code in first..=last {
                    widths.insert(code, width);
                }
                i += 3;
            }
        }
        if widths.len() > MAX_CID_WIDTHS {
            return None;
        }
    }
    Some(widths)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict(entries: Vec<(&str, Object)>) -> Dictionary {
        let mut d = Dictionary::new();
        for (k, v) in entries {
            d.set(k, v);
        }
        d
    }

    fn name(n: &str) -> Object {
        Object::Name(n.as_bytes().to_vec())
    }

    #[test]
    fn both_forms_of_cid_widths_are_read() {
        let doc = Document::new();
        let w = Object::Array(vec![
            1.into(),
            Object::Array(vec![600.into(), 700.into()]),
            10.into(),
            12.into(),
            Object::Real(250.0),
        ]);
        let cid = dict(vec![("DW", 900.into()), ("W", w)]);
        let font = font(
            &doc,
            &dict(vec![
                ("Subtype", name("Type0")),
                ("Encoding", name("Identity-H")),
                (
                    "DescendantFonts",
                    Object::Array(vec![Object::Dictionary(cid)]),
                ),
            ]),
        )
        .expect("supported");
        assert_eq!(font.code_len(), 2);
        assert_eq!(font.width(1), Some(0.6));
        assert_eq!(font.width(2), Some(0.7));
        assert_eq!(font.width(12), Some(0.25));
        assert_eq!(font.width(13), Some(0.9));
    }

    #[test]
    fn unsupported_fonts_are_refused() {
        let doc = Document::new();
        let refused = [
            dict(vec![("Subtype", name("Type3"))]),
            dict(vec![
                ("Subtype", name("Type0")),
                ("Encoding", name("Identity-V")),
            ]),
            dict(vec![
                ("Subtype", name("TrueType")),
                ("BaseFont", name("InventedSans")),
            ]),
            dict(vec![
                ("Subtype", name("TrueType")),
                ("FirstChar", 32.into()),
                ("LastChar", 33.into()),
                ("Widths", Object::Array(vec![500.into()])),
            ]),
        ];
        for d in refused {
            assert_eq!(font(&doc, &d), Err(MarkdownReason::Font), "{d:?}");
        }
    }

    #[test]
    fn simple_fonts_use_their_widths_or_the_missing_width() {
        let doc = Document::new();
        let f = font(
            &doc,
            &dict(vec![
                ("Subtype", name("TrueType")),
                ("FirstChar", 65.into()),
                ("LastChar", 66.into()),
                ("Widths", Object::Array(vec![500.into(), 250.into()])),
                (
                    "FontDescriptor",
                    Object::Dictionary(dict(vec![("MissingWidth", 300.into())])),
                ),
            ]),
        )
        .expect("supported");
        assert_eq!(f.width(66), Some(0.25));
        assert_eq!(f.width(70), Some(0.3));
        let standard = font(
            &doc,
            &dict(vec![
                ("Subtype", name("Type1")),
                ("BaseFont", name("Helvetica")),
            ]),
        )
        .expect("supported");
        assert_eq!(standard.code_len(), 1);
        assert_eq!(standard.width(65), None);
    }
}
