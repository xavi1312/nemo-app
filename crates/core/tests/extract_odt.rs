//! ODT extraction tests. Documents are built in memory; every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::io::Write;
use std::path::Path;

use nemo_core::{CancellationToken, ExtractError, Format, NoProgress, extract_bytes};
use zip::write::SimpleFileOptions;

const NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/""#;

/// Builds an .odt (a zip) from `(path, content)` pairs.
fn odt(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("mimetype", SimpleFileOptions::default())
        .expect("start");
    zip.write_all(b"application/vnd.oasis.opendocument.text")
        .expect("write");
    for (path, content) in files {
        zip.start_file(*path, SimpleFileOptions::default())
            .expect("start");
        zip.write_all(content.as_bytes()).expect("write");
    }
    zip.finish().expect("finish").into_inner()
}

fn content_with(styles: &str, body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-content {NS}><office:automatic-styles>{styles}</office:automatic-styles><office:body><office:text>{body}</office:text></office:body></office:document-content>"#
    )
}

fn content(body: &str) -> String {
    content_with("", body)
}

fn p(text: &str) -> String {
    format!("<text:p>{text}</text:p>")
}

fn extract(bytes: &[u8]) -> Result<String, ExtractError> {
    extract_bytes(Format::Odt, bytes, &CancellationToken::new(), &NoProgress).map(|e| e.text)
}

fn extract_body(body: &str) -> String {
    extract(&odt(&[("content.xml", &content(body))])).expect("extracts")
}

#[test]
fn odt_files_are_recognized_by_extension() {
    assert_eq!(Format::from_path(Path::new("a.ODT")), Some(Format::Odt));
    assert_eq!(Format::Odt.name(), "odt");
}

#[test]
fn paragraphs_spans_and_spacing_elements() {
    let body = format!(
        "{}{}",
        p(r#"Pérez <text:span>&amp; Hijos</text:span><text:tab/>a<text:line-break/>b &#241;"#),
        p("Dos <text:s text:c=\"2\"/>espacios\u{AD} y\n   saltos")
    );
    assert_eq!(
        extract_body(&body),
        "Pérez & Hijos\ta\nb ñ\n\nDos   espacios y saltos\n"
    );
}

#[test]
fn headings_come_from_outline_levels_and_the_title_style() {
    let styles = r#"<style:style style:name="P1" style:family="paragraph" style:parent-style-name="Title"/>"#;
    let body = r#"<text:p text:style-name="Title">Contrato</text:p><text:p text:style-name="P1">Anexo</text:p><text:h text:outline-level="2">Partes</text:h><text:h>Sin nivel</text:h><text:h text:outline-level="9">Profundo</text:h><text:p text:style-name="Subtitle">Normal</text:p>"#;
    let out = extract(&odt(&[("content.xml", &content_with(styles, body))])).expect("extracts");
    assert_eq!(
        out,
        "# Contrato\n\n# Anexo\n\n## Partes\n\n# Sin nivel\n\n###### Profundo\n\nNormal\n"
    );
}

#[test]
fn lists_are_nested_by_depth() {
    let body = format!(
        "<text:list><text:list-item>{}<text:list><text:list-item>{}</text:list-item></text:list></text:list-item><text:list-item>{}</text:list-item></text:list>{}",
        p("Uno"),
        p("Uno punto uno"),
        p("Dos"),
        p("Fin")
    );
    assert_eq!(
        extract_body(&body),
        "- Uno\n  - Uno punto uno\n- Dos\n\nFin\n"
    );
}

#[test]
fn tables_render_and_nested_tables_are_flattened_into_their_cell() {
    let inner = format!(
        "<table:table><table:table-row><table:table-cell>{}</table:table-cell><table:table-cell>{}</table:table-cell></table:table-row></table:table>",
        p("Ana"),
        p("12345678Z")
    );
    let body = format!(
        "<table:table><table:table-column/><table:table-header-rows><table:table-row><table:table-cell>{}</table:table-cell><table:table-cell>{}</table:table-cell></table:table-row></table:table-header-rows><table:table-row><table:table-cell>{}</table:table-cell><table:table-cell>{inner}</table:table-cell></table:table-row><table:table-row><table:table-cell table:number-columns-spanned=\"2\">{}</table:table-cell><table:covered-table-cell/></table:table-row></table:table>",
        p("Campo"),
        p("Valor"),
        p("Titular"),
        p("Unida")
    );
    assert_eq!(
        extract_body(&body),
        "| Campo | Valor |\n|---|---|\n| Titular | Ana 12345678Z |\n| Unida |  |\n"
    );
}

#[test]
fn text_boxes_are_own_paragraphs_and_keep_the_surrounding_text() {
    let body = r#"<text:p>Antes <draw:frame draw:name="Marco1"><svg:title>Titulo oculto</svg:title><svg:desc>Descripcion oculta</svg:desc><draw:text-box><text:p>Caja</text:p></draw:text-box></draw:frame>después</text:p>"#;
    assert_eq!(extract_body(body), "Caja\n\nAntes después\n");
}

#[test]
fn images_and_their_alternative_text_are_not_read() {
    let body = r#"<text:p>Foto<draw:frame><draw:image><office:binary-data>QUJD</office:binary-data><text:p>Texto alternativo</text:p></draw:image></draw:frame></text:p>"#;
    assert_eq!(extract_body(body), "Foto\n");
}

#[test]
fn headers_footers_and_notes_follow_the_body() {
    let body = format!(
        "{}{}",
        p(
            r#"Cuerpo<text:note text:note-class="footnote"><text:note-citation>1</text:note-citation><text:note-body><text:p>Nota con DNI 12345678Z.</text:p></text:note-body></text:note> sigue."#
        ),
        p(
            r#"Más<text:note text:note-class="endnote"><text:note-citation>i</text:note-citation><text:note-body><text:p>Final.</text:p></text:note-body></text:note>"#
        )
    );
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-styles {NS}><office:styles><style:style style:name="Title" style:family="paragraph"/></office:styles><office:master-styles><style:master-page style:name="Standard"><style:header><text:p>Bufete Inventado</text:p></style:header><style:header-first><text:p>Primera</text:p></style:header-first><style:footer><text:p>Página <text:page-number>1</text:page-number></text:p></style:footer></style:master-page></office:master-styles></office:document-styles>"#
    );
    let out = extract(&odt(&[
        ("content.xml", &content(&body)),
        ("styles.xml", &styles),
    ]))
    .expect("extracts");
    assert_eq!(
        out,
        "Cuerpo sigue.\n\nMás\n\n## Header\n\nBufete Inventado\n\nPrimera\n\n## Footer\n\nPágina 1\n\n\
         ## Footnotes\n\nNota con DNI 12345678Z.\n\n## Endnotes\n\nFinal.\n"
    );
}

#[test]
fn comments_are_not_extracted() {
    let body = r#"<text:p>Visible<office:annotation office:name="c1"><dc:creator>Zorbaldo Quirtelo</dc:creator><dc:date>2026-01-01T00:00:00</dc:date><text:p>Comentario secreto</text:p></office:annotation> texto<office:annotation-end office:name="c1"/>.</text:p>"#;
    assert_eq!(extract_body(body), "Visible texto.\n");
}

#[test]
fn tracked_deletions_are_not_extracted() {
    let body = r#"<text:tracked-changes><text:changed-region text:id="ct1"><text:deletion><office:change-info><dc:creator>Zorbaldo Quirtelo</dc:creator><dc:date>2026-01-01T00:00:00</dc:date></office:change-info><text:p>Texto borrado 87654321X</text:p></text:deletion></text:changed-region><text:changed-region text:id="ct2"><text:insertion><office:change-info><dc:creator>Zorbaldo Quirtelo</dc:creator></office:change-info></text:insertion></text:changed-region></text:tracked-changes><text:p>Antes<text:change text:change-id="ct1"/> <text:change-start text:change-id="ct2"/>insertado<text:change-end text:change-id="ct2"/>.</text:p>"#;
    assert_eq!(extract_body(body), "Antes insertado.\n");
}

#[test]
fn an_encrypted_document_is_reported_as_protected() {
    let manifest = r#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"><manifest:encryption-data manifest:checksum-type="SHA1/1K" manifest:checksum="AAAA"><manifest:algorithm manifest:algorithm-name="Blowfish CFB"/></manifest:encryption-data></manifest:file-entry></manifest:manifest>"#;
    let err = extract(&odt(&[
        ("META-INF/manifest.xml", manifest),
        ("content.xml", "\u{1}\u{2}not xml"),
    ]))
    .expect_err("encrypted");
    assert!(matches!(err, ExtractError::Encrypted), "{err:?}");
}

#[test]
fn a_plain_manifest_is_not_protected() {
    let manifest = r#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#;
    let out = extract(&odt(&[
        ("META-INF/manifest.xml", manifest),
        ("content.xml", &content(&p("Hola"))),
    ]))
    .expect("extracts");
    assert_eq!(out, "Hola\n");
}

#[test]
fn not_a_zip_or_without_content_is_corrupt() {
    let err = extract(b"this is not an odt").expect_err("corrupt");
    assert!(matches!(err, ExtractError::Corrupt { format: "odt" }));
    let err = extract(&odt(&[("styles.xml", "<a/>")])).expect_err("corrupt");
    assert!(matches!(err, ExtractError::Corrupt { format: "odt" }));
}

#[test]
fn oversized_entry_is_rejected() {
    // 61 MB of spaces compresses to a few KB: a small zip bomb.
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("content.xml", SimpleFileOptions::default())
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
fn too_many_zip_entries_is_rejected() {
    let names: Vec<String> = (0..2001).map(|i| format!("junk/{i}.xml")).collect();
    let mut files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "")).collect();
    let doc = content(&p("x"));
    files.push(("content.xml", &doc));
    let err = extract(&odt(&files)).expect_err("too many entries");
    assert!(matches!(err, ExtractError::TooLarge { .. }));
}

#[test]
fn a_forged_space_count_is_bounded() {
    let out = extract_body(r#"<text:p>a<text:s text:c="999999999"/>b</text:p>"#);
    assert!(out.len() < 1_000, "{} bytes", out.len());
    assert!(out.starts_with("a ") && out.ends_with("b\n"));
}
