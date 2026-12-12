//! Redacting PDFs in their own format (black bars), through the public API.
//! PDFs are built in memory; every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used, clippy::panic)]

use std::ops::Range;

use nemo_core::{
    CancellationToken, Format, MarkdownReason, NoProgress, RedactError, RedactedPdf, Redaction,
    Removed, extract_bytes, redact_pdf,
};
use pdf_extract::content::Content;
use pdf_extract::{
    Document, EncryptionState, EncryptionVersion, MediaBox, Object, OutputDev, OutputError,
    Permissions, StringFormat, Transform, output_doc_page,
};

/// Every value of the fixtures that must never reach an output.
const VALUES: &[&str] = &[
    "Laura",
    "Inventada",
    "12345678Z",
    "612345678",
    "laura.inventada@example.com",
];

// ---------------------------------------------------------------------------
// PDF builder
// ---------------------------------------------------------------------------

/// A PDF assembled object by object.
#[derive(Default)]
struct Pdf {
    objects: Vec<Option<Vec<u8>>>,
}

impl Pdf {
    /// Reserves an object number, to be filled with [`Pdf::set`].
    fn reserve(&mut self) -> usize {
        self.objects.push(None);
        self.objects.len()
    }

    fn set(&mut self, id: usize, body: impl Into<Vec<u8>>) {
        self.objects[id - 1] = Some(body.into());
    }

    fn add(&mut self, body: impl Into<Vec<u8>>) -> usize {
        let id = self.reserve();
        self.set(id, body);
        id
    }

    /// A stream whose dictionary holds `dict` (without `<<`, `>>` or the
    /// length).
    fn stream(&mut self, dict: &str, data: &[u8]) -> usize {
        let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        self.add(body)
    }

    fn finish(&self, root: usize, trailer_extra: &str) -> Vec<u8> {
        let mut out: Vec<u8> = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in self.objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(object.as_deref().unwrap_or(b"null"));
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", self.objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root {root} 0 R {trailer_extra} >>\nstartxref\n{xref}\n%%EOF\n",
                self.objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }
}

/// One page: its content, and extra entries for its resources and its own
/// dictionary.
struct Page<'a> {
    content: &'a [u8],
    resources: &'a str,
    extra: &'a str,
}

fn page(content: &str) -> Page<'_> {
    Page {
        content: content.as_bytes(),
        resources: "",
        extra: "",
    }
}

const HELVETICA: &str =
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";

/// A simple TrueType font with its own widths (not a standard font).
fn widths_font() -> String {
    let widths: Vec<String> = (32..=126)
        .map(|c| (400 + (c % 7) * 50).to_string())
        .collect();
    format!(
        "<< /Type /Font /Subtype /TrueType /BaseFont /InventedSerif /FirstChar 32 /LastChar 126 \
         /Widths [{}] /Encoding /WinAnsiEncoding >>",
        widths.join(" ")
    )
}

const TO_UNICODE: &str = "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\n\
endcodespacerange\n1 beginbfrange\n<0001> <005F> <0020>\nendbfrange\nendcmap\n\
CMapName currentdict /CMap defineresource pop\nend\nend";

/// A Type0 font with Identity-H: CID `c - 0x1F` shows ASCII `c`. `encoding`
/// is its `/Encoding` and `widths` its descendant's `/W`.
fn type0_font(pdf: &mut Pdf, encoding: &str, widths: &str) -> usize {
    type0_font_with(pdf, encoding, widths, Some(TO_UNICODE.as_bytes()), "")
}

/// [`type0_font`] with its own `/ToUnicode` content (or none) and extra
/// entries for the descendant font.
fn type0_font_with(
    pdf: &mut Pdf,
    encoding: &str,
    widths: &str,
    to_unicode: Option<&[u8]>,
    cid_extra: &str,
) -> usize {
    let descriptor = pdf.add(
        "<< /Type /FontDescriptor /FontName /InventedSans /Flags 32 /FontBBox [0 -200 1000 800] \
         /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 >>",
    );
    let cid = pdf.add(format!(
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /InventedSans /CIDSystemInfo \
         << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {descriptor} 0 R \
         /DW 1000 /W {widths} {cid_extra} >>"
    ));
    let to_unicode = match to_unicode {
        Some(cmap) => format!("/ToUnicode {} 0 R", pdf.stream("", cmap)),
        None => String::new(),
    };
    pdf.add(format!(
        "<< /Type /Font /Subtype /Type0 /BaseFont /InventedSans /Encoding {encoding} \
         /DescendantFonts [{cid} 0 R] {to_unicode} >>"
    ))
}

/// `text` in the Type0 font: a hex string of two-byte codes.
fn cid_hex(text: &str) -> String {
    let codes: String = text
        .chars()
        .map(|c| format!("{:04X}", c as u32 - 0x1F))
        .collect();
    format!("<{codes}>")
}

/// Builds a document with fonts `/F1` (Helvetica), `/F2` (own widths) and
/// `/F3` (Type0, Identity-H) on every page, plus `catalog` entries.
fn document(pdf: &mut Pdf, pages: &[Page<'_>], catalog: &str, trailer: &str) -> Vec<u8> {
    let f1 = pdf.add(HELVETICA);
    let f2 = pdf.add(widths_font());
    let widths = format!("[1 [{}]]", vec!["500"; 95].join(" "));
    let f3 = type0_font(pdf, "/Identity-H", &widths);
    let root = pdf.reserve();
    let tree = pdf.reserve();
    let mut kids = Vec::new();
    for p in pages {
        let contents = pdf.stream("", p.content);
        kids.push(pdf.add(format!(
            "<< /Type /Page /Parent {tree} 0 R /MediaBox [0 0 612 792] /Contents {contents} 0 R \
             /Resources << /Font << /F1 {f1} 0 R /F2 {f2} 0 R /F3 {f3} 0 R >> {} >> {} >>",
            p.resources, p.extra
        )));
    }
    let kids: Vec<String> = kids.iter().map(|k| format!("{k} 0 R")).collect();
    pdf.set(
        tree,
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            pages.len()
        ),
    );
    pdf.set(
        root,
        format!("<< /Type /Catalog /Pages {tree} 0 R {catalog} >>"),
    );
    pdf.finish(root, trailer)
}

fn simple(pages: &[Page<'_>]) -> Vec<u8> {
    document(&mut Pdf::default(), pages, "", "")
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn analyze(bytes: &[u8]) -> String {
    extract_bytes(Format::Pdf, bytes, &CancellationToken::new(), &NoProgress)
        .expect("extracts")
        .text
}

/// Every occurrence of each value in `text`, sorted.
fn ranges(text: &str, values: &[&str]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = values
        .iter()
        .flat_map(|v| text.match_indices(v).map(|(i, m)| i..i + m.len()))
        .collect();
    out.sort_by_key(|r| r.start);
    out
}

fn redact(bytes: &[u8], values: &[&str]) -> Redaction {
    let text = analyze(bytes);
    let found = ranges(&text, values);
    assert_eq!(
        found.len(),
        values.len(),
        "every value is in the text: {text:?}"
    );
    redact_pdf(bytes, &text, &found).expect("redacts")
}

fn redacted(bytes: &[u8], values: &[&str]) -> RedactedPdf {
    match redact(bytes, values) {
        Redaction::Pdf(pdf) => pdf,
        other => panic!("expected a pdf, got {other:?}"),
    }
}

fn reason(bytes: &[u8], text: &str) -> MarkdownReason {
    match redact_pdf(bytes, text, &[]).expect("no error") {
        Redaction::Markdown(reason) => reason,
        Redaction::Pdf(_) => panic!("expected markdown"),
    }
}

fn no_whitespace(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The analyzed text without the values, ignoring whitespace.
fn expected_text(bytes: &[u8], values: &[&str]) -> String {
    let mut text = analyze(bytes);
    for v in values {
        text = text.replace(v, "");
    }
    no_whitespace(&text)
}

/// Every string, name and (decompressed) stream of every object of a PDF,
/// and the raw file, concatenated.
fn everything(bytes: &[u8]) -> Vec<u8> {
    fn walk(obj: &Object, out: &mut Vec<u8>) {
        match obj {
            Object::String(s, _) | Object::Name(s) => {
                out.extend_from_slice(s);
                out.push(b'\n');
            }
            Object::Array(items) => items.iter().for_each(|o| walk(o, out)),
            Object::Dictionary(d) => d.iter().for_each(|(k, v)| {
                out.extend_from_slice(k);
                out.push(b'\n');
                walk(v, out);
            }),
            Object::Stream(s) => {
                s.dict.iter().for_each(|(k, v)| {
                    out.extend_from_slice(k);
                    walk(v, out);
                });
                out.extend_from_slice(&s.decompressed_content().unwrap_or(s.content.clone()));
                out.push(b'\n');
            }
            _ => {}
        }
    }
    let doc = Document::load_mem(bytes).expect("loads the output");
    let mut out = bytes.to_vec();
    for obj in doc.objects.values() {
        walk(obj, &mut out);
    }
    walk(&Object::Dictionary(doc.trailer.clone()), &mut out);
    out
}

fn assert_no_values(bytes: &[u8]) {
    let all = everything(bytes);
    for v in VALUES {
        assert!(
            !all.windows(v.len()).any(|w| w == v.as_bytes()),
            "{v} is still in the output"
        );
    }
}

/// Characters of the first page with their origin in page space.
#[derive(Default)]
struct Glyphs(Vec<(String, f64, f64)>);

impl OutputDev for Glyphs {
    fn begin_page(
        &mut self,
        _: u32,
        _: &MediaBox,
        _: Option<(f64, f64, f64, f64)>,
    ) -> Result<(), OutputError> {
        Ok(())
    }
    fn end_page(&mut self) -> Result<(), OutputError> {
        Ok(())
    }
    fn output_character(
        &mut self,
        trm: &Transform,
        _: f64,
        _: f64,
        _: f64,
        c: &str,
    ) -> Result<(), OutputError> {
        self.0.push((c.to_owned(), trm.m31, trm.m32));
        Ok(())
    }
    fn begin_word(&mut self) -> Result<(), OutputError> {
        Ok(())
    }
    fn end_word(&mut self) -> Result<(), OutputError> {
        Ok(())
    }
    fn end_line(&mut self) -> Result<(), OutputError> {
        Ok(())
    }
}

fn glyphs(bytes: &[u8]) -> Vec<(String, f64, f64)> {
    let doc = Document::load_mem(bytes).expect("loads");
    let mut out = Glyphs::default();
    output_doc_page(&doc, &mut out, 1).expect("reads page 1");
    out.0
}

/// Positions of the glyphs that show `marker` (one character per glyph).
fn positions_from(glyphs: &[(String, f64, f64)], marker: &str) -> Vec<(f64, f64)> {
    let text: String = glyphs.iter().map(|g| g.0.as_str()).collect();
    let at = text.find(marker).expect("marker is shown");
    let index = text[..at].chars().count();
    glyphs[index..index + marker.chars().count()]
        .iter()
        .map(|g| (g.1, g.2))
        .collect()
}

fn assert_same_positions(before: &[(f64, f64)], after: &[(f64, f64)]) {
    assert_eq!(before.len(), after.len());
    for (b, a) in before.iter().zip(after) {
        assert!(
            (b.0 - a.0).abs() < 0.01 && (b.1 - a.1).abs() < 0.01,
            "moved from {b:?} to {a:?}"
        );
    }
}

/// The filled polygons drawn on the first page, as lists of points.
fn bars(bytes: &[u8]) -> Vec<Vec<(f64, f64)>> {
    let doc = Document::load_mem(bytes).expect("loads");
    let page = *doc.get_pages().get(&1).expect("page 1");
    let content = Content::decode(&doc.get_page_content(page).expect("content")).expect("decodes");
    let num = |o: &Object| match o {
        Object::Integer(i) => *i as f64,
        Object::Real(r) => f64::from(*r),
        _ => panic!("not a number"),
    };
    let mut out = Vec::new();
    let mut path = Vec::new();
    for op in content.operations {
        match op.operator.as_str() {
            "m" | "l" => path.push((num(&op.operands[0]), num(&op.operands[1]))),
            "re" => {
                let (x, y) = (num(&op.operands[0]), num(&op.operands[1]));
                let (w, h) = (num(&op.operands[2]), num(&op.operands[3]));
                path.extend([(x, y), (x + w, y), (x + w, y + h), (x, y + h)]);
            }
            "h" => {}
            "f" | "F" | "f*" => out.push(std::mem::take(&mut path)),
            _ => path.clear(),
        }
    }
    out
}

fn x_range(bar: &[(f64, f64)]) -> (f64, f64) {
    let xs = bar.iter().map(|p| p.0);
    (
        xs.clone().fold(f64::MAX, f64::min),
        xs.fold(f64::MIN, f64::max),
    )
}

fn y_range(bar: &[(f64, f64)]) -> (f64, f64) {
    let ys = bar.iter().map(|p| p.1);
    (
        ys.clone().fold(f64::MAX, f64::min),
        ys.fold(f64::MIN, f64::max),
    )
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.05
}

// ---------------------------------------------------------------------------
// Redaction
// ---------------------------------------------------------------------------

#[test]
fn values_in_one_string_are_removed_and_covered_by_bars() {
    let bytes = simple(&[page(
        "BT /F1 12 Tf 72 720 Td (Nombre: Laura Inventada tiene DNI 12345678Z.) Tj ET",
    )]);
    let values = ["Laura Inventada", "12345678Z"];
    let out = redacted(&bytes, &values);

    assert_eq!(
        no_whitespace(&analyze(&out.bytes)),
        expected_text(&bytes, &values)
    );
    assert_no_values(&out.bytes);

    // The text after each value does not move.
    let before = glyphs(&bytes);
    let after = glyphs(&out.bytes);
    assert_same_positions(
        &positions_from(&before, " tiene"),
        &positions_from(&after, " tiene"),
    );

    // One bar per value, from the start of its first glyph to the end of
    // its last one, from below the baseline to the body height.
    let bars = bars(&out.bytes);
    assert_eq!(bars.len(), 2, "{bars:?}");
    let start = |marker: &str| positions_from(&before, marker)[0];
    let (x0, x1) = x_range(&bars[0]);
    assert!(close(x0, start("Laura").0), "{x0}");
    assert!(close(x1, start(" tiene").0), "{x1}");
    let (y0, y1) = y_range(&bars[0]);
    assert!(
        close(y0, 720.0 - 0.2 * 12.0) && close(y1, 720.0 + 0.8 * 12.0),
        "{y0} {y1}"
    );
    let (x0, x1) = x_range(&bars[1]);
    assert!(close(x0, start("12345678Z").0), "{x0}");
    assert!(close(x1, start(".").0), "{x1}");
}

#[test]
fn a_value_split_across_strings_and_inside_a_kerned_array_is_removed() {
    let bytes = simple(&[page(
        "BT /F1 12 Tf 72 720 Td (Nombre: Lau) Tj (ra Inventada fin) Tj 0 -20 Td \
         [(Tel\\351fono: 612) -30 (34) 120 (5678 y nada) 40 (m\\341s)] TJ ET",
    )]);
    let values = ["Laura Inventada", "612345678"];
    let out = redacted(&bytes, &values);

    assert_eq!(
        no_whitespace(&analyze(&out.bytes)),
        expected_text(&bytes, &values)
    );
    assert_no_values(&out.bytes);
    let before = glyphs(&bytes);
    let after = glyphs(&out.bytes);
    assert_same_positions(
        &positions_from(&before, " fin"),
        &positions_from(&after, " fin"),
    );
    assert_same_positions(
        &positions_from(&before, " y nada"),
        &positions_from(&after, " y nada"),
    );
    assert_eq!(bars(&out.bytes).len(), 2);
}

#[test]
fn a_value_on_two_lines_gets_one_bar_per_line() {
    let bytes = simple(&[page(
        "BT /F1 12 Tf 14 TL 72 720 Td (Nombre: Laura) Tj T* (Inventada vive aqu\\355) Tj ET",
    )]);
    let values = ["Laura\nInventada"];
    let out = redacted(&bytes, &values);

    assert_eq!(
        no_whitespace(&analyze(&out.bytes)),
        expected_text(&bytes, &values)
    );
    assert_no_values(&out.bytes);
    let bars = bars(&out.bytes);
    assert_eq!(bars.len(), 2, "{bars:?}");
    assert!(close(y_range(&bars[0]).0, 720.0 - 2.4));
    assert!(close(y_range(&bars[1]).0, 706.0 - 2.4));
    assert!(close(x_range(&bars[1]).0, 72.0));
}

#[test]
fn a_value_in_a_two_byte_font_is_removed() {
    let content = format!(
        "BT /F3 10 Tf 72 700 Td {} Tj ET",
        cid_hex("Contacto laura.inventada@example.com hoy")
    );
    let bytes = simple(&[page(&content)]);
    let values = ["laura.inventada@example.com"];
    let out = redacted(&bytes, &values);

    assert_eq!(
        no_whitespace(&analyze(&out.bytes)),
        expected_text(&bytes, &values)
    );
    assert_no_values(&out.bytes);
    let before = glyphs(&bytes);
    let after = glyphs(&out.bytes);
    assert_same_positions(
        &positions_from(&before, " hoy"),
        &positions_from(&after, " hoy"),
    );
    let bars = bars(&out.bytes);
    assert_eq!(bars.len(), 1);
    let (x0, x1) = x_range(&bars[0]);
    assert!(close(x1 - x0, 27.0 * 5.0), "{x0} {x1}");
}

#[test]
fn spacing_and_scaling_keep_the_following_text_in_place() {
    let bytes = simple(&[page(
        "BT /F2 11 Tf 1.5 Tc 4 Tw 80 Tz 72 700 Td (Firma: Laura Inventada y m\\341s texto) Tj ET",
    )]);
    let values = ["Laura Inventada"];
    let out = redacted(&bytes, &values);

    assert_no_values(&out.bytes);
    let before = glyphs(&bytes);
    let after = glyphs(&out.bytes);
    assert_same_positions(
        &positions_from(&before, " y m"),
        &positions_from(&after, " y m"),
    );
    let bar = &bars(&out.bytes)[0];
    assert!(close(x_range(bar).0, positions_from(&before, "Laura")[0].0));
}

#[test]
fn rotated_text_gets_a_rotated_bar() {
    let bytes = simple(&[page(
        "BT /F1 12 Tf 0 1 -1 0 300 200 Tm (DNI 12345678Z fin) Tj ET",
    )]);
    let out = redacted(&bytes, &["12345678Z"]);
    assert_no_values(&out.bytes);
    let bar = &bars(&out.bytes)[0];
    // The text runs upwards: the bar is tall and narrow.
    let (x0, x1) = x_range(bar);
    let (y0, y1) = y_range(bar);
    assert!(close(x1 - x0, 12.0), "{x0} {x1}");
    assert!(y1 - y0 > 50.0, "{y0} {y1}");
}

#[test]
fn values_on_several_pages_are_removed() {
    let bytes = simple(&[
        page("BT /F1 12 Tf 72 720 Td (P\\341gina uno de Laura Inventada) Tj ET"),
        page("BT /F1 12 Tf 72 720 Td (Su DNI es 12345678Z) Tj ET"),
    ]);
    let values = ["Laura Inventada", "12345678Z"];
    let out = redacted(&bytes, &values);
    assert_eq!(
        no_whitespace(&analyze(&out.bytes)),
        expected_text(&bytes, &values)
    );
    assert_no_values(&out.bytes);
}

#[test]
fn the_original_is_not_modified() {
    let bytes = simple(&[page("BT /F1 12 Tf 72 720 Td (DNI 12345678Z) Tj ET")]);
    let copy = bytes.clone();
    let _ = redacted(&bytes, &["12345678Z"]);
    assert_eq!(bytes, copy);
}

// ---------------------------------------------------------------------------
// What the extractor does not read
// ---------------------------------------------------------------------------

#[test]
fn parts_the_extractor_does_not_read_are_removed_and_counted() {
    let mut pdf = Pdf::default();
    let info = pdf.add("<< /Author (Laura Inventada) /Title (DNI 12345678Z) >>");
    let xmp = pdf.stream(
        "/Type /Metadata /Subtype /XML",
        b"<x:xmpmeta><dc:creator>Laura Inventada</dc:creator></x:xmpmeta>",
    );
    let outline_root = pdf.reserve();
    let item2 = pdf.reserve();
    let item1 = pdf.add(format!(
        "<< /Title (Laura Inventada) /Parent {outline_root} 0 R /Next {item2} 0 R >>"
    ));
    pdf.set(
        item2,
        format!("<< /Title (12345678Z) /Parent {outline_root} 0 R /Prev {item1} 0 R >>"),
    );
    pdf.set(
        outline_root,
        format!("<< /Type /Outlines /First {item1} 0 R /Last {item2} 0 R /Count 2 >>"),
    );
    let field = pdf.add(
        "<< /FT /Tx /T (nombre) /V (Laura Inventada) /Type /Annot /Subtype /Widget /Rect [0 0 10 10] >>",
    );
    let note = pdf.add("<< /Type /Annot /Subtype /Text /Rect [0 0 10 10] /Contents (612345678) >>");
    let file = pdf.stream("/Type /EmbeddedFile", b"laura.inventada@example.com");
    let filespec = pdf.add(format!(
        "<< /Type /Filespec /F (Laura.txt) /EF << /F {file} 0 R >> >>"
    ));
    let js = pdf.add("<< /S /JavaScript /JS (app.alert\\('Laura Inventada'\\)) >>");
    let tree = pdf.add("<< /Type /StructTreeRoot /K << /S /P /ActualText (Laura Inventada) >> >>");
    let thumb = pdf.stream(
        "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
        b"\x80",
    );
    let image = pdf.stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
        b"\x10",
    );
    let page_extra = format!(
        "/Annots [{field} 0 R {note} 0 R] /Thumb {thumb} 0 R /Metadata {xmp} 0 R /PieceInfo << /Invented << /Private (612345678) >> >>"
    );
    let resources = format!("/XObject << /Im1 {image} 0 R >>");
    let content = "/Span << /ActualText (Laura Inventada) >> BDC BT /F1 12 Tf 72 720 Td (Texto visible) Tj ET EMC \
         q 10 0 0 10 50 50 cm /Im1 Do Q \
         q 10 0 0 10 80 50 cm BI /W 1 /H 1 /CS /G /BPC 8 ID \x55 EI Q";
    let catalog = format!(
        "/Metadata {xmp} 0 R /Outlines {outline_root} 0 R /AcroForm << /Fields [{field} 0 R] >> \
         /Names << /EmbeddedFiles << /Names [(Laura.txt) {filespec} 0 R] >> >> \
         /OpenAction {js} 0 R /StructTreeRoot {tree} 0 R /MarkInfo << /Marked true >>"
    );
    let bytes = document(
        &mut pdf,
        &[Page {
            content: content.as_bytes(),
            resources: &resources,
            extra: &page_extra,
        }],
        &catalog,
        &format!("/Info {info} 0 R"),
    );

    // Nothing to black out: the parts are removed anyway.
    let out = redacted(&bytes, &[]);
    assert_no_values(&out.bytes);
    assert_eq!(no_whitespace(&analyze(&out.bytes)), "Textovisible");
    let count = |kind| out.removed.get(&kind).copied().unwrap_or(0);
    assert!(count(Removed::Metadata) >= 2, "{:?}", out.removed);
    assert_eq!(count(Removed::Annotations), 1, "{:?}", out.removed);
    assert_eq!(count(Removed::FormFields), 1, "{:?}", out.removed);
    assert_eq!(count(Removed::Bookmarks), 2, "{:?}", out.removed);
    assert_eq!(count(Removed::Attachments), 1, "{:?}", out.removed);
    assert_eq!(count(Removed::Scripts), 1, "{:?}", out.removed);
    assert_eq!(count(Removed::Images), 2, "{:?}", out.removed);
    assert!(count(Removed::OtherParts) >= 2, "{:?}", out.removed);
    assert_eq!(count(Removed::Encryption), 0);

    let doc = Document::load_mem(&out.bytes).expect("loads");
    assert!(doc.trailer.get(b"Info").is_err());
    let content = doc
        .get_page_content(*doc.get_pages().get(&1).expect("page"))
        .expect("content");
    let ops = Content::decode(&content).expect("decodes").operations;
    assert!(
        !ops.iter()
            .any(|op| ["Do", "BI", "BDC", "EMC"].contains(&op.operator.as_str()))
    );
}

#[test]
fn a_form_without_text_is_kept_without_its_images() {
    let mut pdf = Pdf::default();
    let image = pdf.stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
        b"\x10",
    );
    let form = pdf.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /XObject << /Im1 {image} 0 R >> >> \
             /Metadata << /Author (Laura Inventada) >>"
        ),
        b"0 0 1 rg 0 0 50 50 re f q 10 0 0 10 0 0 cm /Im1 Do Q",
    );
    let resources = format!("/XObject << /Fm1 {form} 0 R >>");
    let bytes = document(
        &mut pdf,
        &[Page {
            content: b"q /Fm1 Do Q BT /F1 12 Tf 72 720 Td (DNI 12345678Z) Tj ET",
            resources: &resources,
            extra: "",
        }],
        "",
        "",
    );
    let out = redacted(&bytes, &["12345678Z"]);
    assert_no_values(&out.bytes);
    assert_eq!(out.removed.get(&Removed::Images), Some(&1));

    let doc = Document::load_mem(&out.bytes).expect("loads");
    let content = doc
        .get_page_content(*doc.get_pages().get(&1).expect("page"))
        .expect("content");
    let ops = Content::decode(&content).expect("decodes").operations;
    assert!(
        ops.iter().any(|op| op.operator == "Do"),
        "the form is drawn"
    );
    let forms: Vec<_> = doc
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .filter(|s| s.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Form"))
        .collect();
    assert_eq!(forms.len(), 1);
    let inside = Content::decode(&forms[0].decompressed_content().expect("plain")).expect("ops");
    assert!(inside.operations.iter().any(|op| op.operator == "re"));
    assert!(!inside.operations.iter().any(|op| op.operator == "Do"));
}

fn encrypted(user_password: &str) -> Vec<u8> {
    encrypted_with(user_password, false)
}

/// A PDF encrypted with RC4: 128-bit (V2), or 40-bit (V1) when `old`.
fn encrypted_with(user_password: &str, old: bool) -> Vec<u8> {
    let plain = simple(&[page(
        "BT /F1 12 Tf 72 720 Td (Cifrado: Laura Inventada) Tj ET",
    )]);
    let mut doc = Document::load_mem(&plain).expect("loads");
    doc.trailer.set(
        "ID",
        Object::Array(vec![
            Object::String(b"0123456789abcdef".to_vec(), StringFormat::Literal),
            Object::String(b"0123456789abcdef".to_vec(), StringFormat::Literal),
        ]),
    );
    let info = doc.add_object(Object::Dictionary({
        let mut info = pdf_extract::Dictionary::new();
        info.set(
            "Author",
            Object::String(b"Laura Inventada 12345678Z".to_vec(), StringFormat::Literal),
        );
        info
    }));
    doc.trailer.set("Info", Object::Reference(info));
    let version = if old {
        EncryptionVersion::V1 {
            document: &doc,
            owner_password: "propietario",
            user_password,
            permissions: Permissions::PRINTABLE,
        }
    } else {
        EncryptionVersion::V2 {
            document: &doc,
            owner_password: "propietario",
            user_password,
            key_length: 128,
            permissions: Permissions::PRINTABLE,
        }
    };
    let state = EncryptionState::try_from(version).expect("encryption state");
    doc.encrypt(&state).expect("encrypts");
    let mut out = Vec::new();
    doc.save_to(&mut out).expect("saves");
    out
}

#[test]
fn a_pdf_encrypted_with_an_empty_password_comes_out_unencrypted() {
    let bytes = encrypted("");
    assert!(bytes.windows(8).any(|w| w == b"/Encrypt"));
    let out = redacted(&bytes, &["Laura Inventada"]);
    assert_eq!(out.removed.get(&Removed::Encryption), Some(&1));
    assert!(!out.bytes.windows(8).any(|w| w == b"/Encrypt"));
    let doc = Document::load_mem(&out.bytes).expect("loads");
    assert!(!doc.is_encrypted() && !doc.was_encrypted());
    assert_no_values(&out.bytes);
    assert_eq!(no_whitespace(&analyze(&out.bytes)), "Cifrado:");
}

#[test]
fn a_password_protected_pdf_is_an_error() {
    let bytes = encrypted("secreto");
    assert_eq!(redact_pdf(&bytes, "x", &[]), Err(RedactError::Encrypted));
}

#[test]
fn a_file_that_is_not_a_pdf_is_an_error() {
    assert_eq!(
        redact_pdf(b"not a pdf at all", "x", &[]),
        Err(RedactError::Corrupt)
    );
}

// ---------------------------------------------------------------------------
// PDFs that come out as Markdown
// ---------------------------------------------------------------------------

#[test]
fn a_type3_font_comes_out_as_markdown() {
    let mut pdf = Pdf::default();
    let glyph = pdf.stream("", b"500 0 0 0 500 700 d1 0 0 500 700 re f");
    let font = pdf.add(format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
         /CharProcs << /a {glyph} 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> \
         /FirstChar 97 /LastChar 97 /Widths [500] >>"
    ));
    // A later `/Font` entry replaces the page's fonts.
    let resources = format!("/Font << /T3 {font} 0 R >>");
    let bytes = document(
        &mut pdf,
        &[Page {
            content: b"BT /T3 12 Tf 72 720 Td (aaa) Tj ET",
            resources: &resources,
            extra: "",
        }],
        "",
        "",
    );
    assert_eq!(reason(&bytes, "aaa\n"), MarkdownReason::Font);
}

#[test]
fn a_composite_font_with_an_unknown_encoding_comes_out_as_markdown() {
    let mut pdf = Pdf::default();
    let font = type0_font(&mut pdf, "/UniJIS-UCS2-H", "[1 [500]]");
    let resources = format!("/Font << /F9 {font} 0 R >>");
    let bytes = document(
        &mut pdf,
        &[Page {
            content: b"BT /F9 12 Tf 72 720 Td <00210022> Tj ET",
            resources: &resources,
            extra: "",
        }],
        "",
        "",
    );
    assert_eq!(reason(&bytes, "AB\n"), MarkdownReason::Font);
}

#[test]
fn text_operators_the_extractor_does_not_read_come_out_as_markdown() {
    for op in ["(Laura Inventada) '", "1 2 (Laura Inventada) \""] {
        let content = format!("BT /F1 12 Tf 72 720 Td (Hola) Tj {op} ET");
        let bytes = simple(&[page(&content)]);
        assert_eq!(
            reason(&bytes, &analyze(&bytes)),
            MarkdownReason::TextOperator,
            "{op}"
        );
    }
}

#[test]
fn text_inside_a_form_comes_out_as_markdown() {
    let mut pdf = Pdf::default();
    let font = pdf.add(HELVETICA);
    let form = pdf.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 100] /Resources << /Font << /F1 {font} 0 R >> >>"
        ),
        b"BT /F1 12 Tf 10 10 Td (Laura Inventada) Tj ET",
    );
    let resources = format!("/XObject << /Fm1 {form} 0 R >>");
    let bytes = document(
        &mut pdf,
        &[Page {
            content: b"BT /F1 12 Tf 72 720 Td (Hola) Tj ET /Fm1 Do",
            resources: &resources,
            extra: "",
        }],
        "",
        "",
    );
    assert_eq!(
        reason(&bytes, &analyze(&bytes)),
        MarkdownReason::FormXObject
    );
}

#[test]
fn text_inside_a_form_or_pattern_nothing_draws_is_not_copied() {
    let mut pdf = Pdf::default();
    let font = pdf.add(HELVETICA);
    let form = pdf.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 100] /Resources << /Font << /F1 {font} 0 R >> >>"
        ),
        b"BT /F1 12 Tf 10 10 Td (Laura Inventada) Tj ET",
    );
    let pattern = pdf.stream(
        &format!(
            "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 100 100] /XStep 100 /YStep 100 \
             /Resources << /Font << /F1 {font} 0 R >> >>"
        ),
        b"BT /F1 12 Tf 10 10 Td (12345678Z) Tj ET",
    );
    let resources =
        format!("/XObject << /FmUnused {form} 0 R >> /Pattern << /PUnused {pattern} 0 R >>");
    let bytes = document(
        &mut pdf,
        &[Page {
            content: b"BT /F1 12 Tf 72 720 Td (Hola) Tj ET",
            resources: &resources,
            extra: "",
        }],
        "",
        "",
    );
    let out = redacted(&bytes, &[]);
    assert_no_values(&out.bytes);
    assert_eq!(no_whitespace(&analyze(&out.bytes)), "Hola");
    let all = everything(&out.bytes);
    assert!(!contains(&all, b"FmUnused") && !contains(&all, b"PUnused"));
    assert!(
        out.removed
            .get(&Removed::OtherParts)
            .is_some_and(|&n| n >= 2),
        "{:?}",
        out.removed
    );
}

#[test]
fn an_unknown_compression_comes_out_as_markdown() {
    let mut pdf = Pdf::default();
    // RunLength: copy the next 23 bytes, then end of data.
    let mut data = vec![22u8];
    data.extend_from_slice(b"BT /F1 12 Tf (Hola) Tj ");
    data.push(128);
    let compressed = pdf.stream("/Filter /RunLengthDecode", &data);
    // A later `/Contents` entry replaces the page's content.
    let extra = format!("/Contents {compressed} 0 R");
    let bytes = document(
        &mut pdf,
        &[Page {
            content: b"BT /F1 12 Tf 72 720 Td (Hola) Tj ET",
            resources: "",
            extra: &extra,
        }],
        "",
        "",
    );
    assert_eq!(reason(&bytes, "Hola\n"), MarkdownReason::Compression);
}

#[test]
fn text_that_does_not_match_the_analysis_comes_out_as_markdown() {
    let bytes = simple(&[page("BT /F1 12 Tf 72 720 Td (DNI 12345678Z) Tj ET")]);
    assert_eq!(reason(&bytes, "DNI 87654321X\n"), MarkdownReason::Mismatch);
}

#[test]
fn only_the_string_the_extractor_reads_is_kept_in_a_text_operator() {
    // The extractor reads the first operand; a viewer may draw the last.
    let bytes = simple(&[page(
        "BT /F1 12 Tf 72 720 Td (Hola) (Laura Inventada) Tj 0 -20 Td [(Adi\\363s)] (12345678Z) TJ ET",
    )]);
    let out = redacted(&bytes, &[]);
    assert_no_values(&out.bytes);
    assert_eq!(no_whitespace(&analyze(&out.bytes)), "HolaAdiós");
}

#[test]
fn an_unused_type3_font_is_not_copied() {
    let mut pdf = Pdf::default();
    let glyph = pdf.stream(
        "",
        b"500 0 0 0 500 700 d1 BI /W 1 /H 1 /CS /G /BPC 8 ID \x01 EI",
    );
    let font = pdf.add(format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
         /CharProcs << /a {glyph} 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> \
         /FirstChar 97 /LastChar 97 /Widths [500] /Name (Laura Inventada) >>"
    ));
    let resources = format!("/Font << /F1 {} 0 R /T3 {font} 0 R >>", font + 1);
    // `/F1` (the next object) is Helvetica: `document` adds it first.
    let bytes = document(
        &mut pdf,
        &[Page {
            content: b"BT /F1 12 Tf 72 720 Td (Hola) Tj ET",
            resources: &resources,
            extra: "",
        }],
        "",
        "",
    );
    let out = redacted(&bytes, &[]);
    assert_no_values(&out.bytes);
    let doc = Document::load_mem(&out.bytes).expect("loads");
    assert!(
        !doc.objects
            .values()
            .filter_map(|o| o.as_dict().ok())
            .any(|d| d.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Type3"))
    );
}

#[test]
fn a_pdf_encrypted_with_40_bit_rc4_and_an_empty_password_comes_out_unencrypted() {
    let bytes = encrypted_with("", true);
    let out = redacted(&bytes, &["Laura Inventada"]);
    assert_eq!(out.removed.get(&Removed::Encryption), Some(&1));
    assert!(!out.bytes.windows(8).any(|w| w == b"/Encrypt"));
    assert_no_values(&out.bytes);
}

// ---------------------------------------------------------------------------
// Glyphs that do not read as text
// ---------------------------------------------------------------------------

/// A page with Helvetica text and `shown` in the font `/F9`.
fn with_font(pdf: &mut Pdf, font: usize, shown: &str) -> Vec<u8> {
    let resources = format!("/Font << /F1 {} 0 R /F9 {font} 0 R >>", font + 1);
    let content = format!(
        "BT /F1 12 Tf 72 760 Td (Contrato de prueba) Tj ET BT /F9 12 Tf 72 700 Td {shown} Tj ET"
    );
    document(
        pdf,
        &[Page {
            content: content.as_bytes(),
            resources: &resources,
            extra: "",
        }],
        "",
        "",
    )
}

#[test]
fn a_composite_font_without_to_unicode_comes_out_as_markdown() {
    let mut pdf = Pdf::default();
    let font = type0_font_with(
        &mut pdf,
        "/Identity-H",
        "[1 [500]]",
        None,
        "/CIDToGIDMap /Identity",
    );
    let bytes = with_font(&mut pdf, font, &cid_hex("DNI 12345678Z"));
    assert_eq!(
        reason(&bytes, &analyze(&bytes)),
        MarkdownReason::UnreadableText
    );
}

#[test]
fn a_composite_font_whose_to_unicode_misses_codes_comes_out_as_markdown() {
    // Only space to '/' are mapped: the digits read as nothing.
    let partial = TO_UNICODE.replace("<0001> <005F> <0020>", "<0001> <0010> <0020>");
    let mut pdf = Pdf::default();
    let font = type0_font_with(
        &mut pdf,
        "/Identity-H",
        "[1 [500]]",
        Some(partial.as_bytes()),
        "",
    );
    let bytes = with_font(&mut pdf, font, &cid_hex("tel 612345678"));
    assert_eq!(
        reason(&bytes, &analyze(&bytes)),
        MarkdownReason::UnreadableText
    );
}

#[test]
fn a_simple_font_with_unknown_glyph_names_comes_out_as_markdown() {
    let mut pdf = Pdf::default();
    let font = pdf.add(
        "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+Invented /FirstChar 1 /LastChar 9 \
         /Widths [500 500 500 500 500 500 500 500 500] /Encoding << /Type /Encoding \
         /Differences [1 /g1 /g2 /g3 /g4 /g5 /g6 /g7 /g8 /g9] >> >>",
    );
    let bytes = with_font(&mut pdf, font, "<010203040506070809>");
    assert_eq!(
        reason(&bytes, &analyze(&bytes)),
        MarkdownReason::UnreadableText
    );
}

// ---------------------------------------------------------------------------
// Only what draws the page is copied
// ---------------------------------------------------------------------------

#[test]
fn unknown_font_entries_are_not_copied() {
    let mut pdf = Pdf::default();
    let private = pdf.stream("", b"BT (DNI 12345678Z de Laura Inventada) Tj ET");
    let font = pdf.add(format!(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /Private {private} 0 R >>"
    ));
    let bytes = with_font(&mut pdf, font, "(DNI 12345678Z)");
    let out = redacted(&bytes, &["12345678Z"]);
    assert_no_values(&out.bytes);
    assert_eq!(no_whitespace(&analyze(&out.bytes)), "ContratodepruebaDNI");
    assert!(
        out.removed
            .get(&Removed::OtherParts)
            .is_some_and(|&n| n >= 1)
    );
}

#[test]
fn strings_not_needed_to_draw_are_not_copied() {
    let mut pdf = Pdf::default();
    let font = pdf.add(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding \
         /FontDescriptor << /FontName /Helvetica /Flags 32 /FontFamily (Laura Inventada) \
         /Style << /Panose (12345678Z) >> /CharSet (/Laura/Inventada) >> >>",
    );
    let tint = pdf.add("<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>");
    let resources = format!(
        "/Font << /F1 {font} 0 R >> /ColorSpace << /CS0 [/Separation (12345678Z) /DeviceGray {tint} 0 R] \
         /CS1 [/Separation /Gold /DeviceGray {tint} 0 R] >> /Properties << /MC0 << /Title (612345678) >> >>"
    );
    let bytes = document(
        &mut pdf,
        &[Page {
            content: b"/CS1 CS 1 SC BT /F1 12 Tf 72 720 Td (Hola) Tj ET",
            resources: &resources,
            extra: "",
        }],
        "",
        "",
    );
    let out = redacted(&bytes, &[]);
    assert_no_values(&out.bytes);
    assert_eq!(no_whitespace(&analyze(&out.bytes)), "Hola");
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn resources_the_content_never_selects_are_not_copied() {
    let mut pdf = Pdf::default();
    let shading = pdf.add(
        "<< /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 1 0] \
         /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >>",
    );
    let tint = pdf.add("<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>");
    let resources = format!(
        "/ColorSpace << /CSUsed [/Separation /Gold /DeviceGray {tint} 0 R] \
         /CSUnused [/Indexed /DeviceRGB 1 (12345678Z)] >> \
         /ExtGState << /GSUnused << /Type /ExtGState /CA 0.5 >> >> \
         /Shading << /ShUnused {shading} 0 R >> \
         /Pattern << /PUnused << /PatternType 2 /Shading {shading} 0 R >> >>"
    );
    let bytes = document(
        &mut pdf,
        &[Page {
            content: b"/CSUsed cs 1 sc 0 0 10 10 re f BT /F1 12 Tf 72 720 Td (Hola) Tj ET",
            resources: &resources,
            extra: "",
        }],
        "",
        "",
    );
    let out = redacted(&bytes, &[]);
    assert_no_values(&out.bytes);
    assert_eq!(no_whitespace(&analyze(&out.bytes)), "Hola");
    let all = everything(&out.bytes);
    assert!(
        contains(&all, b"CSUsed"),
        "the colour space drawn with is kept"
    );
    for unused in [
        &b"CSUnused"[..],
        b"GSUnused",
        b"ShUnused",
        b"PUnused",
        b"F2",
        b"F3",
    ] {
        assert!(
            !contains(&all, unused),
            "{} is copied",
            String::from_utf8_lossy(unused)
        );
    }
    // The unused colour space, graphics state, shading, pattern and fonts.
    assert!(
        out.removed
            .get(&Removed::OtherParts)
            .is_some_and(|&n| n >= 6),
        "{:?}",
        out.removed
    );
}

#[test]
fn resources_shared_by_pages_are_counted_once() {
    let resources = "/ColorSpace << /CSUnused [/Indexed /DeviceRGB 1 (12345678Z)] >>";
    let pages: Vec<Page<'_>> = (0..3)
        .map(|_| Page {
            content: b"BT /F1 12 Tf 72 720 Td (Hola) Tj ET",
            resources,
            extra: "",
        })
        .collect();
    // Each page has its own resources here, so each unused entry counts.
    let out = redacted(&simple(&pages), &[]);
    assert_no_values(&out.bytes);
    let each_page = out.removed.get(&Removed::OtherParts).copied();

    // The same resources dictionary, inherited by every page, counts once.
    let mut pdf = Pdf::default();
    let f1 = pdf.add(HELVETICA);
    let root = pdf.reserve();
    let tree = pdf.reserve();
    let kids: Vec<String> = (0..3)
        .map(|_| {
            let contents = pdf.stream("", b"BT /F1 12 Tf 72 720 Td (Hola) Tj ET");
            let kid = pdf.add(format!(
                "<< /Type /Page /Parent {tree} 0 R /MediaBox [0 0 612 792] /Contents {contents} 0 R >>"
            ));
            format!("{kid} 0 R")
        })
        .collect();
    pdf.set(
        tree,
        format!(
            "<< /Type /Pages /Kids [{}] /Count 3 /Resources << /Font << /F1 {f1} 0 R >> {resources} >> >>",
            kids.join(" ")
        ),
    );
    pdf.set(root, format!("<< /Type /Catalog /Pages {tree} 0 R >>"));
    let out = redacted(&pdf.finish(root, ""), &[]);
    assert_no_values(&out.bytes);
    assert_eq!(out.removed.get(&Removed::OtherParts), Some(&1));
    assert!(each_page.is_some_and(|n| n > 1), "{each_page:?}");
}

#[test]
fn images_and_shadings_drawn_by_a_page_are_not_read_as_content() {
    let mut pdf = Pdf::default();
    // JPEG data, which is no content stream: only Form XObjects and tiling
    // patterns are drawings.
    let image = pdf.stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray \
         /BitsPerComponent 8 /Filter /DCTDecode",
        b"\xff\xd8\xff\xe0 not a content stream ( \xff\xd9",
    );
    let shading = pdf.stream(
        "/ShadingType 4 /ColorSpace /DeviceGray /BitsPerCoordinate 8 /BitsPerComponent 8 \
         /BitsPerFlag 8 /Decode [0 1 0 1 0 1] /Filter /DCTDecode",
        b"\xff\xd8 ( \xff\xd9",
    );
    let resources = format!("/XObject << /Im1 {image} 0 R >> /Shading << /Sh1 {shading} 0 R >>");
    let bytes = document(
        &mut pdf,
        &[Page {
            content: b"q 10 0 0 10 50 50 cm /Im1 Do Q q /Sh1 sh Q BT /F1 12 Tf 72 720 Td (DNI 12345678Z) Tj ET",
            resources: &resources,
            extra: "",
        }],
        "",
        "",
    );
    let out = redacted(&bytes, &["12345678Z"]);
    assert_no_values(&out.bytes);
    assert_eq!(out.removed.get(&Removed::Images), Some(&1));
    assert!(
        contains(&everything(&out.bytes), b"Sh1"),
        "the shading is kept"
    );
}

#[test]
fn a_form_without_resources_keeps_what_it_draws_with_from_the_page() {
    let mut pdf = Pdf::default();
    // A form without its own resources draws with the page's.
    let form = pdf.stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
        b"/CSForm cs 1 sc 0 0 50 50 re f",
    );
    let tint = pdf.add("<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>");
    let resources = format!(
        "/XObject << /Fm1 {form} 0 R >> /ColorSpace << /CSForm [/Separation /Gold /DeviceGray {tint} 0 R] >>"
    );
    let bytes = document(
        &mut pdf,
        &[Page {
            content: b"q /Fm1 Do Q BT /F1 12 Tf 72 720 Td (Hola) Tj ET",
            resources: &resources,
            extra: "",
        }],
        "",
        "",
    );
    let out = redacted(&bytes, &[]);
    let all = everything(&out.bytes);
    assert!(contains(&all, b"Fm1"));
    assert!(contains(&all, b"CSForm"), "the form's colour space is kept");
}

#[test]
fn a_composite_font_keeps_only_what_draws_it() {
    let cmap = format!("%% Author: Laura Inventada\n{TO_UNICODE}");
    let mut pdf = Pdf::default();
    let cid_set = pdf.stream("", b"12345678Z");
    let font = type0_font_with(
        &mut pdf,
        "/Identity-H",
        &format!("[1 [{}]]", vec!["500"; 95].join(" ")),
        Some(cmap.as_bytes()),
        &format!(
            "/CIDToGIDMap /Identity /CIDSet {cid_set} 0 R /Private (612345678) \
             /CIDSystemInfo << /Registry (Lau ra) /Ordering (Identity) /Supplement 0 >>"
        ),
    );
    let bytes = with_font(&mut pdf, font, &cid_hex("Firma Laura Inventada hoy"));
    let out = redacted(&bytes, &["Laura Inventada"]);
    assert_no_values(&out.bytes);
    assert!(!everything(&out.bytes).windows(6).any(|w| w == b"Lau ra"));
    assert_eq!(
        no_whitespace(&analyze(&out.bytes)),
        "ContratodepruebaFirmahoy"
    );
}

// ---------------------------------------------------------------------------
// Invisible text
// ---------------------------------------------------------------------------

#[test]
fn a_page_whose_text_is_all_invisible_comes_out_as_markdown() {
    let mut pdf = Pdf::default();
    let image = pdf.stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
        b"\x10",
    );
    let resources = format!("/XObject << /Im1 {image} 0 R >>");
    let bytes = document(
        &mut pdf,
        &[
            page("BT /F1 12 Tf 72 720 Td (Primera p\\341gina) Tj ET"),
            Page {
                content: b"q 500 0 0 700 50 50 cm /Im1 Do Q BT 3 Tr /F1 12 Tf 72 720 Td (DNI 12345678Z) Tj ET",
                resources: &resources,
                extra: "",
            },
        ],
        "",
        "",
    );
    assert_eq!(
        reason(&bytes, &analyze(&bytes)),
        MarkdownReason::ScannedPages
    );
}

#[test]
fn a_page_with_visible_and_invisible_text_is_redacted() {
    let bytes = simple(&[page(
        "BT /F1 12 Tf 72 720 Td (Nombre Laura Inventada) Tj ET \
         q BT 3 Tr /F1 12 Tf 72 700 Td (DNI 12345678Z) Tj ET Q",
    )]);
    let out = redacted(&bytes, &["Laura Inventada", "12345678Z"]);
    assert_no_values(&out.bytes);
    assert_eq!(no_whitespace(&analyze(&out.bytes)), "NombreDNI");
}

// ---------------------------------------------------------------------------
// Regressions from the independent verification
// ---------------------------------------------------------------------------

#[test]
fn text_shown_without_a_font_is_never_written_as_pdf() {
    let bytes = simple(&[page(
        "BT /F1 12 Tf 72 760 Td (Contrato) Tj ET BT 72 700 Td (DNI 12345678Z) Tj ET",
    )]);
    assert!(matches!(
        redact_pdf(&bytes, "Contrato\n", &[]),
        Ok(Redaction::Markdown(_)) | Err(_)
    ));
}

#[test]
fn odd_elements_of_a_text_array_are_dropped() {
    let bytes = simple(&[page(
        "BT /F1 12 Tf 72 700 Td [(DNI ) /Foo (12345678Z) << /A (612345678) >>] TJ ET",
    )]);
    let out = redacted(&bytes, &["12345678Z"]);
    assert_no_values(&out.bytes);
    assert_eq!(no_whitespace(&analyze(&out.bytes)), "DNI");
}

#[test]
fn an_older_revision_of_the_file_is_not_copied() {
    let mut pdf = Pdf::default();
    let bytes = document(
        &mut pdf,
        &[page("BT /F1 12 Tf 72 700 Td (DNI 12345678Z) Tj ET")],
        "",
        "",
    );
    // An incremental update replaces the page content (the last object of
    // the page tree built by `document` is the page; its content precedes it).
    let doc = Document::load_mem(&bytes).expect("loads");
    let page = *doc.get_pages().get(&1).expect("page");
    let content = doc.get_page_contents(page)[0];
    let clean = b"BT /F1 12 Tf 72 700 Td (Texto limpio) Tj ET";
    let mut updated = bytes.clone();
    let offset = updated.len();
    updated.extend_from_slice(
        format!(
            "{} 0 obj
<< /Length {} >>
stream
",
            content.0,
            clean.len()
        )
        .as_bytes(),
    );
    updated.extend_from_slice(clean);
    updated.extend_from_slice(
        b"
endstream
endobj
",
    );
    let prev = String::from_utf8_lossy(&bytes)
        .rfind("startxref")
        .map(|i| {
            String::from_utf8_lossy(&bytes[i + 10..])
                .lines()
                .next()
                .unwrap_or("0")
                .trim()
                .to_owned()
        })
        .expect("startxref");
    let root = doc
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .expect("root")
        .0;
    let size = doc
        .trailer
        .get(b"Size")
        .and_then(Object::as_i64)
        .expect("size");
    let xref = updated.len();
    updated.extend_from_slice(
        format!(
            "xref
{} 1
{offset:010} 00000 n 
trailer
<< /Size {size} /Root {root} 0 R /Prev {prev} >>
startxref
{xref}
%%EOF
",
            content.0
        )
        .as_bytes(),
    );
    assert_eq!(no_whitespace(&analyze(&updated)), "Textolimpio");
    let out = redacted(&updated, &[]);
    assert_no_values(&out.bytes);
}

#[test]
fn pages_sharing_content_streams_in_another_order_are_redacted() {
    let mut pdf = Pdf::default();
    let f1 = pdf.add(HELVETICA);
    let a = pdf.stream("", b"BT /F1 12 Tf 72 700 Td (DNI 12345678Z) Tj ET");
    let b = pdf.stream("", b"BT /F1 12 Tf 72 600 Td (Tel 612345678) Tj ET");
    let root = pdf.reserve();
    let tree = pdf.reserve();
    let p1 = pdf.add(format!(
        "<< /Type /Page /Parent {tree} 0 R /Contents [{a} 0 R {b} 0 R] >>"
    ));
    let p2 = pdf.add(format!(
        "<< /Type /Page /Parent {tree} 0 R /Contents [{b} 0 R {a} 0 R] >>"
    ));
    pdf.set(
        tree,
        format!(
            "<< /Type /Pages /Kids [{p1} 0 R {p2} 0 R] /Count 2 /MediaBox [0 0 595 842] \
             /Resources << /Font << /F1 {f1} 0 R >> >> >>"
        ),
    );
    pdf.set(root, format!("<< /Type /Catalog /Pages {tree} 0 R >>"));
    let bytes = pdf.finish(root, "");
    let values = ["12345678Z", "612345678", "12345678Z", "612345678"];
    let text = analyze(&bytes);
    let found = ranges(&text, &["12345678Z", "612345678"]);
    assert_eq!(found.len(), values.len());
    let Ok(Redaction::Pdf(out)) = redact_pdf(&bytes, &text, &found) else {
        panic!("expected a pdf")
    };
    assert_no_values(&out.bytes);
    assert_eq!(no_whitespace(&analyze(&out.bytes)), "DNITelTelDNI");
}
