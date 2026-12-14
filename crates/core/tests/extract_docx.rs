//! DOCX extraction tests. Documents are built in memory; every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::io::Write;

use nemo_core::{CancellationToken, ExtractError, Format, NoProgress, extract_bytes};
use zip::write::SimpleFileOptions;

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

/// Builds a .docx (a zip) from `(path, content)` pairs.
fn docx(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, content) in files {
        zip.start_file(*path, SimpleFileOptions::default())
            .expect("start");
        zip.write_all(content.as_bytes()).expect("write");
    }
    zip.finish().expect("finish").into_inner()
}

fn document(body: &str) -> String {
    format!(r#"<?xml version="1.0"?><w:document {W}><w:body>{body}</w:body></w:document>"#)
}

fn p(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

fn extract(bytes: &[u8]) -> Result<String, ExtractError> {
    extract_bytes(Format::Docx, bytes, &CancellationToken::new(), &NoProgress).map(|e| e.text)
}

#[test]
fn paragraphs_are_separated_by_blank_lines() {
    let body = format!("{}{}", p("Primer párrafo."), p("Segundo párrafo."));
    let out = extract(&docx(&[("word/document.xml", &document(&body))])).expect("extracts");
    assert_eq!(out, "Primer párrafo.\n\nSegundo párrafo.\n");
}

#[test]
fn runs_tabs_breaks_and_entities_are_kept() {
    let body = r#"<w:p><w:r><w:t xml:space="preserve">Pérez </w:t></w:r><w:r><w:t>&amp; Hijos</w:t><w:tab/><w:t>a</w:t><w:br/><w:t>b &#241;</w:t></w:r></w:p>"#;
    let out = extract(&docx(&[("word/document.xml", &document(body))])).expect("extracts");
    assert_eq!(out, "Pérez & Hijos\ta\nb ñ\n");
}

#[test]
fn headings_come_from_style_names_in_any_language() {
    // A Spanish Word names the style id "Ttulo1", but its built-in name is
    // still "heading 1".
    let styles = format!(
        r#"<w:styles {W}>
            <w:style w:styleId="Ttulo1"><w:name w:val="heading 1"/></w:style>
            <w:style w:styleId="Ttulo2"><w:name w:val="heading 2"/></w:style>
            <w:style w:styleId="Puesto"><w:name w:val="Title"/></w:style>
        </w:styles>"#
    );
    let body = format!(
        r#"<w:p><w:pPr><w:pStyle w:val="Puesto"/></w:pPr><w:r><w:t>Contrato</w:t></w:r></w:p>
           <w:p><w:pPr><w:pStyle w:val="Ttulo1"/></w:pPr><w:r><w:t>Partes</w:t></w:r></w:p>
           <w:p><w:pPr><w:pStyle w:val="Ttulo2"/></w:pPr><w:r><w:t>Arrendador</w:t></w:r></w:p>
           {}"#,
        p("Texto.")
    );
    let out = extract(&docx(&[
        ("word/document.xml", &document(&body)),
        ("word/styles.xml", &styles),
    ]))
    .expect("extracts");
    assert_eq!(out, "# Contrato\n\n# Partes\n\n## Arrendador\n\nTexto.\n");
}

#[test]
fn numbered_paragraphs_become_list_items() {
    let item = |level: u8, text: &str| {
        format!(
            r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#
        )
    };
    let body = format!("{}{}{}", item(0, "Uno"), item(1, "Uno A"), item(0, "Dos"));
    let out = extract(&docx(&[("word/document.xml", &document(&body))])).expect("extracts");
    assert_eq!(out, "- Uno\n  - Uno A\n- Dos\n");
}

#[test]
fn tables_become_markdown_tables() {
    let cell = |text: &str| format!("<w:tc>{}</w:tc>", p(text));
    let body = format!(
        "<w:tbl><w:tr>{}{}</w:tr><w:tr>{}<w:tc>{}{}</w:tc></w:tr></w:tbl>{}",
        cell("Nombre"),
        cell("DNI"),
        cell("Ana Zorbaldo"),
        p("12345678Z"),
        p("(titular)"),
        p("Fin.")
    );
    let out = extract(&docx(&[("word/document.xml", &document(&body))])).expect("extracts");
    assert_eq!(
        out,
        "| Nombre | DNI |\n|---|---|\n| Ana Zorbaldo | 12345678Z (titular) |\n\nFin.\n"
    );
}

#[test]
fn headers_footers_and_notes_are_extracted() {
    let part = |root: &str, inner: &str| format!(r#"<w:{root} {W}>{inner}</w:{root}>"#);
    let footnotes = part(
        "footnotes",
        &format!(
            r#"<w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>
               <w:footnote w:id="1">{}</w:footnote>"#,
            p("Nota con DNI 12345678Z.")
        ),
    );
    let out = extract(&docx(&[
        ("word/document.xml", &document(&p("Cuerpo."))),
        ("word/header1.xml", &part("hdr", &p("Bufete Inventado"))),
        ("word/footer1.xml", &part("ftr", &p("Página 1"))),
        ("word/footnotes.xml", &footnotes),
    ]))
    .expect("extracts");
    assert_eq!(
        out,
        "Cuerpo.\n\n## Header\n\nBufete Inventado\n\n## Footer\n\nPágina 1\n\n\
         ## Footnotes\n\nNota con DNI 12345678Z.\n"
    );
}

#[test]
fn not_a_zip_is_corrupt() {
    let err = extract(b"this is not a docx").expect_err("corrupt");
    assert!(matches!(err, ExtractError::Corrupt { format: "docx" }));
}

#[test]
fn zip_without_document_is_corrupt() {
    let err = extract(&docx(&[("other.xml", "<a/>")])).expect_err("corrupt");
    assert!(matches!(err, ExtractError::Corrupt { format: "docx" }));
}

#[test]
fn password_protected_office_file_is_reported() {
    // Encrypted Office files are OLE compound files, not zips.
    let mut ole = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    ole.extend_from_slice(&[0; 504]);
    let err = extract(&ole).expect_err("encrypted");
    assert!(matches!(err, ExtractError::Encrypted));
}

#[test]
fn too_many_zip_entries_is_rejected() {
    let names: Vec<String> = (0..2001).map(|i| format!("junk/{i}.xml")).collect();
    let mut files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "")).collect();
    let doc = document(&p("x"));
    files.push(("word/document.xml", &doc));
    let err = extract(&docx(&files)).expect_err("too many entries");
    assert!(matches!(err, ExtractError::TooLarge { .. }));
}

#[test]
fn oversized_entry_is_rejected() {
    // 61 MB of zeros compresses to a few KB: a small zip bomb.
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("word/document.xml", SimpleFileOptions::default())
        .expect("start");
    let chunk = vec![b' '; 1 << 20];
    for _ in 0..61 {
        zip.write_all(&chunk).expect("write");
    }
    let bytes = zip.finish().expect("finish").into_inner();
    let err = extract(&bytes).expect_err("too large");
    assert!(matches!(err, ExtractError::TooLarge { .. }));
}

#[test]
fn nested_tables_are_flattened_into_their_cell() {
    let inner = format!(
        "<w:tbl><w:tr><w:tc>{}</w:tc><w:tc>{}</w:tc></w:tr></w:tbl>",
        p("Ana"),
        p("12345678Z")
    );
    let body = format!(
        "<w:tbl><w:tr><w:tc>{}</w:tc><w:tc>{}</w:tc></w:tr><w:tr><w:tc>{}</w:tc><w:tc>{inner}</w:tc></w:tr></w:tbl>",
        p("Campo"),
        p("Valor"),
        p("Titular")
    );
    let out = extract(&docx(&[("word/document.xml", &document(&body))])).expect("extracts");
    assert_eq!(
        out,
        "| Campo | Valor |\n|---|---|\n| Titular | Ana 12345678Z |\n"
    );
}

#[test]
fn text_boxes_keep_the_surrounding_paragraph() {
    let body = r#"<w:p><w:r><w:t xml:space="preserve">Antes </w:t></w:r><w:r><w:pict><v:shape><v:textbox><w:txbxContent><w:p><w:r><w:t>Caja</w:t></w:r></w:p></w:txbxContent></v:textbox></v:shape></w:pict></w:r><w:r><w:t>después</w:t></w:r></w:p>"#;
    let out = extract(&docx(&[("word/document.xml", &document(body))])).expect("extracts");
    assert_eq!(out, "Caja\n\nAntes después\n");
}

#[test]
fn alternate_content_is_extracted_once() {
    let text_box = format!("<w:txbxContent>{}</w:txbxContent>", p("Caja"));
    let body = format!(
        "<w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"wps\"><w:drawing>{text_box}</w:drawing></mc:Choice><mc:Fallback><w:pict>{text_box}</w:pict></mc:Fallback></mc:AlternateContent></w:r></w:p>"
    );
    let out = extract(&docx(&[("word/document.xml", &document(&body))])).expect("extracts");
    assert_eq!(out, "Caja\n");
}

#[test]
fn a_table_that_would_render_too_many_cells_is_rejected() {
    // 1000 rows padded to the 50,001 cells of the first one: just over 50
    // million cells, from a couple of MB of XML.
    let wide: String = "<w:tc></w:tc>".repeat(50_001);
    let short = "<w:tr><w:tc></w:tc></w:tr>".repeat(999);
    let body = format!("<w:tbl><w:tr>{wide}</w:tr>{short}</w:tbl>");
    let err = extract(&docx(&[("word/document.xml", &document(&body))])).expect_err("too large");
    assert!(matches!(err, ExtractError::TooLarge { .. }));
}
