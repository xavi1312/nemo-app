//! Rewriting .odt files in their own format, through the public API.
//! Documents are built in memory; every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use nemo_core::{
    CancellationToken, Detector, FileStatus, Format, NoProgress, OutputMode, Removed, Report,
    TokenMap, analyze_plan, apply_plan, extract_bytes, extract_file, plan_with_mode, run,
};
use zip::write::SimpleFileOptions;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Every value of the fixture that must never reach an output, in any entry.
const FIXTURE_VALUES: &[&str] = &[
    "Laura",
    "Ferzogui",
    "ferzogui",
    "12345678Z",
    "5678Z",
    "87654321X",
    "Quirtelo",
    "quirtelo",
    "612 345 678",
    "612345678",
    "1971-03-12",
    "TGF1cmE",
];

const MIMETYPE: &str = "application/vnd.oasis.opendocument.text";
const DECL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>"#;
const NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:form="urn:oasis:names:tc:opendocument:xmlns:form:1.0" xmlns:script="urn:oasis:names:tc:opendocument:xmlns:script:1.0" xmlns:officeooo="http://openoffice.org/2009/office" xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0""#;

const UNTOUCHED: &str = r#"<text:p text:style-name="Standard">Texto sin datos.</text:p>"#;
const SPLIT_NAME: &str = r#"<text:p>Firma la <text:span text:style-name="T1">Sra. Laura Fer</text:span><text:span text:style-name="T2">zo&#173;gui</text:span> hoy.</text:p>"#;

fn font_faces() -> &'static str {
    r#"<office:font-face-decls><style:font-face style:name="Liberation Serif" svg:font-family="&apos;Liberation Serif&apos;" style:font-family-generic="roman" style:font-pitch="variable"/><style:font-face style:name="Ferzogui Sans" svg:font-family="&apos;Ferzogui Sans&apos;" style:font-family-generic="swiss"><svg:font-face-src><svg:font-face-uri xlink:href="Fonts/Ferzogui.ttf"/></svg:font-face-src></style:font-face></office:font-face-decls>"#
}

fn content() -> String {
    let styles = [
        r#"<style:style style:name="P1" style:family="paragraph" style:parent-style-name="Title"/>"#,
        r##"<style:style style:name="Laura" style:family="paragraph" style:parent-style-name="Standard" style:display-name="Estilo Laura"><style:text-properties style:font-name="Ferzogui Sans" fo:color="#112233" fo:language="es" fo:country="ES" style:text-line-through-text="Quirtelo" officeooo:rsid="0012ab34"/></style:style>"##,
        r#"<style:style style:name="Quirtelo" style:family="text"><style:text-properties fo:font-weight="bold" fo:country="Ferzogui" style:language-asian="Quirtelo"/></style:style>"#,
        r#"<style:style style:name="T1" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style>"#,
        r#"<style:style style:name="T2" style:family="text"><style:text-properties fo:font-style="italic"/></style:style>"#,
        r#"<style:style style:name="fr1" style:family="graphic"><style:graphic-properties fo:clip="rect(0in, 0in, 0in, 0in)" style:vertical-pos="from-top"/></style:style>"#,
        r#"<text:list-style style:name="L1"><text:list-level-style-bullet text:level="1" text:bullet-char="•" style:num-prefix="Sr. Quirtelo " style:num-suffix=")"/></text:list-style>"#,
    ]
    .concat();
    let body = [
        // Forms, tracked changes and user fields come first in a body.
        r#"<office:forms form:automatic-focus="false" form:apply-design-mode="false"><form:form form:name="Quirtelo"><form:text form:name="campo" form:current-value="Laura Ferzogui"/></form:form></office:forms>"#,
        r#"<text:tracked-changes><text:changed-region text:id="ct1"><text:deletion><office:change-info><dc:creator>Laura Ferzogui</dc:creator><dc:date>2024-01-01T00:00:00</dc:date></office:change-info><text:p>Antes de Quirtelo</text:p></text:deletion></text:changed-region><text:changed-region text:id="ct2"><text:insertion><office:change-info><dc:creator>Laura Ferzogui</dc:creator><dc:date>2024-01-01T00:00:00</dc:date></office:change-info></text:insertion></text:changed-region></text:tracked-changes>"#,
        r#"<text:user-field-decls><text:user-field-decl office:value-type="string" office:string-value="Laura Ferzogui" text:name="cliente"/></text:user-field-decls>"#,
        r#"<text:p text:style-name="P1">Contrato de prueba</text:p>"#,
        r#"<text:h text:outline-level="2" text:style-name="Laura">Partes</text:h>"#,
        SPLIT_NAME,
        // A DNI split around a comment.
        r#"<text:p>DNI 1234<office:annotation office:name="c1"><dc:creator>Laura Ferzogui</dc:creator><text:p>Llamar a Quirtelo</text:p></office:annotation><text:span text:style-name="Quirtelo">5678Z</text:span><office:annotation-end office:name="c1"/></text:p>"#,
        // A tracked deletion point and an accepted insertion.
        r#"<text:p>Antes<text:change text:change-id="ct1"/> <text:change-start text:change-id="ct2"/>Texto insertado.<text:change-end text:change-id="ct2"/></text:p>"#,
        // A link, a bookmark named by a person and a generated one.
        r#"<text:p><text:bookmark text:name="Laura_Ferzogui"/><text:a xlink:type="simple" xlink:href="mailto:laura.ferzogui@example.com" office:title="Ferzogui">escríbenos</text:a> <text:bookmark-start text:name="__RefHeading___Toc12_34"/>Web<text:bookmark-end text:name="__RefHeading___Toc12_34"/></text:p>"#,
        // Fields with stored values.
        r#"<text:p>Fecha: <text:date style:data-style-name="N37" text:date-value="1971-03-12" text:fixed="true">hoy</text:date>, cliente <text:user-field-get text:name="cliente">X</text:user-field-get>.</text:p>"#,
        r#"<text:list text:style-name="L1" xml:id="list123456789"><text:list-item><text:p>Punto uno</text:p></text:list-item></text:list>"#,
        r#"<table:table table:name="Clientes Quirtelo" table:style-name="Laura"><table:table-column/><table:table-row><table:table-cell office:value-type="float" office:value="612345678"><text:p>Tel. 612 345 678</text:p></table:table-cell></table:table-row></table:table>"#,
        // An image with alternative text.
        r#"<text:p><draw:frame draw:style-name="fr1" draw:name="Foto Laura Ferzogui" text:anchor-type="as-char" svg:width="2in" svg:height="1in"><draw:image xlink:href="Pictures/foto.jpg" xlink:type="simple" xlink:show="embed" xlink:actuate="onLoad"/><svg:title>Laura Ferzogui</svg:title><svg:desc>DNI de Laura Ferzogui</svg:desc></draw:frame></text:p>"#,
        // An embedded object with its replacement image.
        r#"<text:p><draw:frame draw:name="Objeto Quirtelo" text:anchor-type="as-char" svg:width="3in" svg:height="2in"><draw:object xlink:href="./Object 1" xlink:type="simple" xlink:show="embed" xlink:actuate="onLoad"/><draw:image xlink:href="./ObjectReplacements/Object 1" xlink:type="simple" xlink:show="embed" xlink:actuate="onLoad"><office:binary-data>TGF1cmE=</office:binary-data></draw:image></draw:frame></text:p>"#,
        r#"<text:p>Cuerpo<text:note text:id="ftn1" text:note-class="footnote"><text:note-citation>1</text:note-citation><text:note-body><text:p>Nota con DNI 87654321X.</text:p></text:note-body></text:note></text:p>"#,
        // A vendor namespace with text in its URI and attribute.
        r#"<text:p lf:autor="Laura Ferzogui">Fin.</text:p>"#,
        UNTOUCHED,
    ]
    .concat();
    format!(
        r#"{DECL}<office:document-content {NS} xmlns:lf="urn:laura-ferzogui" office:version="1.3"><office:scripts><office:event-listeners><script:event-listener script:language="ooo:script" script:event-name="dom:load" xlink:href="vnd.sun.star.script:Standard.Quirtelo.Main"/></office:event-listeners></office:scripts>{}<office:automatic-styles>{styles}</office:automatic-styles><office:body><office:text>{body}</office:text></office:body></office:document-content>"#,
        font_faces()
    )
}

const FOOTER: &str = r#"<style:footer><text:p>Página <text:page-number text:select-page="current">1</text:page-number></text:p></style:footer>"#;
const PAGE_LAYOUT: &str = r#"<style:page-layout style:name="pm1"><style:page-layout-properties fo:page-width="8.5in" fo:page-height="11in" style:print-orientation="portrait"/></style:page-layout>"#;

fn styles() -> String {
    format!(
        r#"{DECL}<office:document-styles {NS} office:version="1.3">{}<office:styles><style:style style:name="Standard" style:family="paragraph" style:class="text"/><style:style style:name="Title" style:family="paragraph" style:parent-style-name="Standard"><style:text-properties fo:font-size="28pt" fo:font-weight="bold"/></style:style><style:style style:name="Estilo_20_Quirtelo" style:display-name="Estilo Quirtelo" style:family="paragraph"/><number:date-style style:name="N37"><number:day/><number:text>/</number:text><number:month/><number:text> de Quirtelo </number:text><number:year/></number:date-style></office:styles><office:automatic-styles>{PAGE_LAYOUT}</office:automatic-styles><office:master-styles><style:master-page style:name="Standard" style:page-layout-name="pm1"><style:header><text:p>Tel. 612 345 678</text:p></style:header>{FOOTER}</style:master-page></office:master-styles></office:document-styles>"#,
        font_faces()
    )
}

fn manifest() -> String {
    let entry = |path: &str, kind: &str| {
        format!(
            r#"<manifest:file-entry manifest:full-path="{path}" manifest:media-type="{kind}"/>"#
        )
    };
    [
        format!(
            r#"{DECL}<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">"#
        ),
        format!(
            r#"<manifest:file-entry manifest:full-path="/" manifest:version="1.3" manifest:media-type="{MIMETYPE}"/>"#
        ),
        entry("content.xml", "text/xml"),
        entry("styles.xml", "text/xml"),
        entry("meta.xml", "text/xml"),
        entry("settings.xml", "text/xml"),
        entry("Thumbnails/thumbnail.png", "image/png"),
        entry("Pictures/foto.jpg", "image/jpeg"),
        entry("Object 1/content.xml", "text/xml"),
        entry("Object 1/", "application/vnd.oasis.opendocument.chart"),
        entry("ObjectReplacements/Object 1", "application/x-openoffice-gdimetafile"),
        entry("Basic/Standard/Quirtelo.xml", "text/xml"),
        "</manifest:manifest>".to_owned(),
    ]
    .concat()
}

/// A document with a value in every place Nemo must handle.
fn fixture() -> Vec<u8> {
    let meta = format!(
        r#"{DECL}<office:document-meta {NS} office:version="1.3"><office:meta><meta:initial-creator>Laura Ferzogui</meta:initial-creator><dc:creator>Laura Ferzogui</dc:creator></office:meta></office:document-meta>"#
    );
    let settings = format!(
        r#"{DECL}<office:document-settings xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0"><office:settings><config:config-item-set config:name="ooo:configuration-settings"><config:config-item config:name="PrinterName" config:type="string">Impresora de Quirtelo</config:config-item></config:config-item-set></office:settings></office:document-settings>"#
    );
    odt(&[
        ("mimetype", MIMETYPE.as_bytes()),
        ("content.xml", content().as_bytes()),
        ("styles.xml", styles().as_bytes()),
        ("meta.xml", meta.as_bytes()),
        ("settings.xml", settings.as_bytes()),
        ("manifest.rdf", b"<rdf:RDF>Laura Ferzogui</rdf:RDF>"),
        ("Thumbnails/thumbnail.png", b"PNG Laura Ferzogui"),
        ("Pictures/foto.jpg", b"JPEG Laura Ferzogui"),
        ("Object 1/content.xml", b"<chart>Quirtelo</chart>"),
        ("ObjectReplacements/Object 1", b"Quirtelo"),
        ("Basic/Standard/Quirtelo.xml", b"<script>Quirtelo</script>"),
        ("Configurations2/accelerator/current.xml", b""),
        ("META-INF/manifest.xml", manifest().as_bytes()),
    ])
}

fn odt(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, content) in files {
        zip.start_file(*path, SimpleFileOptions::default())
            .expect("start");
        zip.write_all(content).expect("write");
    }
    zip.finish().expect("finish").into_inner()
}

/// Every entry of a zip, decompressed, in archive order.
fn entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("a zip");
    let mut out = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).expect("entry");
        let mut data = Vec::new();
        entry.read_to_end(&mut data).expect("reads");
        out.push((entry.name().expect("name").into_owned(), data));
    }
    out
}

fn parts(bytes: &[u8]) -> BTreeMap<String, String> {
    entries(bytes)
        .into_iter()
        .map(|(n, d)| (n, String::from_utf8_lossy(&d).into_owned()))
        .collect()
}

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("nemo-rewrite-odt-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).expect("sandbox");
        Self(dir.canonicalize().expect("canonical"))
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }

    fn write(&self, relative: &str, content: &[u8]) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(&path, content).expect("write");
        path
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Processes one file in `mode` into `output`.
fn process(s: &Sandbox, input: &Path, output: &str, mode: OutputMode) -> (Report, TokenMap) {
    let plan =
        plan_with_mode(&[input.to_path_buf()], &s.path(output), &s.0, false, mode).expect("plans");
    let detector = Detector::new().expect("detector");
    let mut map = TokenMap::new();
    let report = run(
        &plan,
        &detector,
        None,
        &mut map,
        &extract_file,
        &CancellationToken::new(),
        &NoProgress,
    )
    .expect("runs");
    (report, map)
}

/// The fixture rewritten as `out.odt`, and its report.
fn rewritten(s: &Sandbox) -> (Vec<u8>, Report) {
    let input = s.write("contrato.odt", &fixture());
    let (report, _) = process(s, &input, "out.odt", OutputMode::KeepFormat);
    assert!(
        report.files[0].status.is_processed(),
        "{:?}",
        report.files[0].status
    );
    (fs::read(s.path("out.odt")).expect("output"), report)
}

fn rewritten_parts() -> (BTreeMap<String, String>, Report) {
    let s = Sandbox::new();
    let (bytes, report) = rewritten(&s);
    (parts(&bytes), report)
}

fn assert_gone(xml: &str, items: &[&str]) {
    for gone in items {
        assert!(!xml.contains(gone), "{gone} is still there: {xml}");
    }
}

#[test]
fn odt_is_rewritable() {
    assert!(nemo_core::rewritable(Format::Odt));
}

#[test]
fn no_fixture_value_reaches_any_entry_of_the_output() {
    let s = Sandbox::new();
    let (bytes, _) = rewritten(&s);
    for (name, data) in entries(&bytes) {
        let data = String::from_utf8_lossy(&data);
        for value in FIXTURE_VALUES {
            assert!(
                !data.contains(value) && !name.contains(value),
                "{value:?} found in {name}"
            );
        }
    }
}

#[test]
fn a_value_split_across_spans_becomes_one_token_in_the_first_span() {
    let (parts, _) = rewritten_parts();
    let content = &parts["content.xml"];
    // The first span keeps the token; the second loses its part of the
    // value, the soft hyphen included.
    assert!(
        content.contains(">Sra. [PERSON_01]</text:span><text:span text:style-name="),
        "{content}"
    );
    assert!(
        content.contains("\"></text:span> hoy.</text:p>"),
        "{content}"
    );
    assert!(
        content.contains("<text:p>DNI [DNI_01]<text:span"),
        "{content}"
    );
    assert!(!content.contains('\u{AD}'));
}

#[test]
fn removed_content_is_counted_by_kind() {
    let (_, report) = rewritten_parts();
    let removed = &report.files[0].removed;
    assert_eq!(removed.get(&Removed::Metadata), Some(&1));
    assert_eq!(removed.get(&Removed::Comments), Some(&1));
    assert_eq!(removed.get(&Removed::TrackedDeletions), Some(&1));
    assert_eq!(removed.get(&Removed::Images), Some(&1));
    // Settings, thumbnail, object, its replacement, macros, configuration,
    // forms, scripts, user fields, the link, the object frame…
    assert!(
        removed.get(&Removed::OtherParts).is_some_and(|n| *n >= 8),
        "{removed:?}"
    );
}

#[test]
fn metadata_is_removed() {
    let (parts, _) = rewritten_parts();
    assert!(!parts.contains_key("meta.xml"));
    assert!(!parts.contains_key("manifest.rdf"));
}

#[test]
fn comments_are_removed() {
    let (parts, _) = rewritten_parts();
    assert_gone(&parts["content.xml"], &["office:annotation", "dc:creator"]);
}

#[test]
fn tracked_changes_are_accepted() {
    let (parts, _) = rewritten_parts();
    let content = &parts["content.xml"];
    assert_gone(
        content,
        &["tracked-changes", "text:change", "Antes de", "change-info"],
    );
    assert!(
        content.contains("<text:p>Antes Texto insertado.</text:p>"),
        "{content}"
    );
}

#[test]
fn an_image_becomes_a_blank_image_with_the_same_frame_and_no_alternative_text() {
    let (parts, _) = rewritten_parts();
    let content = &parts["content.xml"];
    assert!(
        content.contains(r#"text:anchor-type="as-char" svg:width="2in" svg:height="1in""#),
        "{content}"
    );
    assert!(content.contains(r#"xlink:href="Pictures/nemo-blank.png""#));
    assert_gone(
        content,
        &["svg:title", "svg:desc", "draw:name", "Pictures/foto.jpg"],
    );
    assert!(!parts.contains_key("Pictures/foto.jpg"));
    assert!(parts["Pictures/nemo-blank.png"].starts_with("\u{FFFD}PNG"));
}

#[test]
fn the_thumbnail_is_removed() {
    let (parts, _) = rewritten_parts();
    assert!(!parts.keys().any(|n| n.starts_with("Thumbnails")));
}

#[test]
fn macros_and_scripts_are_removed() {
    let (parts, _) = rewritten_parts();
    assert!(!parts.keys().any(|n| n.starts_with("Basic")));
    assert!(!parts.keys().any(|n| n.starts_with("Configurations2")));
    assert_gone(
        &parts["content.xml"],
        &["office:scripts", "event-listener", "<script:", " script:"],
    );
}

#[test]
fn settings_are_removed() {
    let (parts, _) = rewritten_parts();
    assert!(!parts.contains_key("settings.xml"));
}

#[test]
fn embedded_objects_become_blank_images() {
    let (parts, _) = rewritten_parts();
    assert!(!parts.keys().any(|n| n.starts_with("Object")));
    let content = &parts["content.xml"];
    assert_gone(
        content,
        &["draw:object", "ObjectReplacements", "office:binary-data"],
    );
    assert!(
        content.contains(r#"svg:width="3in" svg:height="2in"><draw:image"#),
        "{content}"
    );
}

#[test]
fn forms_are_removed() {
    let (parts, _) = rewritten_parts();
    assert_gone(&parts["content.xml"], &["office:forms", "<form:", " form:"]);
}

#[test]
fn links_bookmarks_and_stored_field_values_are_removed() {
    let (parts, _) = rewritten_parts();
    let content = &parts["content.xml"];
    assert_gone(
        content,
        &[
            "text:a ",
            "mailto",
            "office:title",
            "text:bookmark text:name",
            "user-field",
            "date-value",
            "office:value",
            "office:string-value",
            "lf:",
            "urn:laura",
        ],
    );
    // A generated bookmark stays; the text of fields and links stays.
    assert!(content.contains(r#"<text:bookmark-start text:name="__RefHeading___Toc12_34"/>"#));
    for kept in ["escríbenos", "hoy", "Fecha: ", "Punto uno"] {
        assert!(content.contains(kept), "{kept} is missing: {content}");
    }
}

#[test]
fn the_rest_of_the_document_is_unchanged() {
    let s = Sandbox::new();
    let (bytes, _) = rewritten(&s);
    let parts = parts(&bytes);
    let names: Vec<&str> = parts.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        vec![
            "META-INF/manifest.xml",
            "Pictures/nemo-blank.png",
            "content.xml",
            "mimetype",
            "styles.xml",
        ]
    );
    let content = &parts["content.xml"];
    assert!(content.contains(UNTOUCHED), "{content}");
    assert!(content.contains("<text:p>Fin.</text:p>"), "{content}");
    let styles = &parts["styles.xml"];
    assert!(styles.contains(FOOTER), "{styles}");
    assert!(styles.contains(r#"<style:page-layout-properties fo:page-width="8.5in" fo:page-height="11in" style:print-orientation="portrait"/>"#), "{styles}");
    assert!(styles.contains(r#"<style:style style:name="Title" style:family="paragraph" style:parent-style-name="Standard"><style:text-properties fo:font-size="28pt" fo:font-weight="bold"/></style:style>"#));
}

#[test]
fn the_output_reads_back_as_the_markdown_output() {
    let s = Sandbox::new();
    let (bytes, _) = rewritten(&s);
    let input = s.path("contrato.odt");
    process(&s, &input, "out.md", OutputMode::Markdown);
    let markdown = fs::read_to_string(s.path("out.md")).expect("markdown");
    let back = extract_bytes(Format::Odt, &bytes, &CancellationToken::new(), &NoProgress)
        .expect("extracts")
        .text;
    assert_eq!(back, markdown);
    assert!(
        back.starts_with("# Contrato de prueba\n\n## Partes\n"),
        "{back}"
    );
    assert!(
        back.contains("[PERSON_01]") && back.contains("[DNI_01]") && back.contains("[PHONE_01]"),
        "{back}"
    );
}

#[test]
fn the_original_is_not_modified() {
    let s = Sandbox::new();
    let original = fixture();
    let input = s.write("contrato.odt", &original);
    process(&s, &input, "out.odt", OutputMode::KeepFormat);
    assert_eq!(fs::read(&input).expect("reads"), original);
}

#[test]
fn a_file_changed_after_the_analysis_fails_without_output_or_tokens() {
    let s = Sandbox::new();
    let input = s.write("contrato.odt", &fixture());
    let plan = plan_with_mode(
        std::slice::from_ref(&input),
        &s.path("out.odt"),
        &s.0,
        false,
        OutputMode::KeepFormat,
    )
    .expect("plans");
    let detector = Detector::new().expect("detector");
    let cancel = CancellationToken::new();
    let analyses =
        analyze_plan(&plan, &detector, &extract_file, &cancel, &NoProgress).expect("analyzes");
    // Someone edits the document before it is saved.
    let edited = content().replace("Texto sin datos.", "Texto cambiado.");
    fs::write(
        &input,
        odt(&[
            ("mimetype", MIMETYPE.as_bytes()),
            ("content.xml", edited.as_bytes()),
            ("styles.xml", styles().as_bytes()),
        ]),
    )
    .expect("edits");

    let mut map = TokenMap::new();
    let report = apply_plan(&plan, analyses, &mut map, &cancel, &NoProgress).expect("applies");
    match &report.files[0].status {
        FileStatus::Failed { reason } => {
            assert!(reason.contains("changed"), "{reason}");
            for value in FIXTURE_VALUES {
                assert!(!reason.contains(value));
            }
        }
        other => panic!("expected a failure, got {other:?}"),
    }
    assert!(!s.path("out.odt").exists());
    assert!(map.is_empty());
}

#[test]
fn the_mimetype_comes_first_and_is_stored() {
    let s = Sandbox::new();
    let (bytes, _) = rewritten(&s);
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes.as_slice())).expect("a zip");
    let mut first = archive.by_index(0).expect("entry");
    assert_eq!(first.name().expect("name"), "mimetype");
    assert_eq!(first.compression(), zip::CompressionMethod::Stored);
    let mut data = String::new();
    first.read_to_string(&mut data).expect("reads");
    assert_eq!(data, MIMETYPE);
    // The mimetype is readable at a fixed offset, as the format requires.
    assert_eq!(&bytes[30..38], b"mimetype");
    assert_eq!(&bytes[38..38 + MIMETYPE.len()], MIMETYPE.as_bytes());
}

#[test]
fn the_manifest_lists_exactly_the_kept_entries() {
    let (parts, _) = rewritten_parts();
    let manifest = &parts["META-INF/manifest.xml"];
    let listed: Vec<&str> = manifest
        .split("manifest:full-path=\"")
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .collect();
    assert_eq!(
        listed,
        vec!["/", "content.xml", "styles.xml", "Pictures/nemo-blank.png"]
    );
    assert!(manifest.contains(&format!(
        r#"manifest:full-path="/" manifest:version="1.3" manifest:media-type="{MIMETYPE}""#
    )));
    assert!(!manifest.contains("encryption"));
}

#[test]
fn style_font_and_list_names_are_neutral_and_headings_stay() {
    let (parts, _) = rewritten_parts();
    let content = &parts["content.xml"];
    let styles = &parts["styles.xml"];
    for xml in [content, styles] {
        // An unknown font becomes the generic font of its family; known
        // fonts and built-in style names stay.
        assert!(
            xml.contains(r#"<style:font-face style:name="Liberation Serif" svg:font-family="&apos;Liberation Serif&apos;" style:font-family-generic="roman" style:font-pitch="variable"/>"#),
            "{xml}"
        );
        assert!(
            xml.contains(r#"<style:font-face style:name="Arial" svg:font-family="Arial" style:font-family-generic="swiss">"#),
            "{xml}"
        );
        assert_gone(xml, &["Fonts/", "display-name", "Estilo"]);
    }
    assert!(content.contains(r#"style:font-name="Arial""#), "{content}");
    // The title's automatic style keeps its built-in parent.
    assert!(content.contains(r#"style:parent-style-name="Title"/>"#));
    assert!(content.contains(r#"style:parent-style-name="Standard""#));
    // Bullets keep their symbol; prefixes and suffixes keep only symbols.
    assert!(
        content.contains(r#"text:bullet-char="•" style:num-prefix=". " style:num-suffix=")""#),
        "{content}"
    );
    // Languages keep only real codes; free text in a property is removed.
    assert!(content.contains(r#"fo:language="es" fo:country="ES""#));
    assert_gone(content, &["line-through-text", "language-asian"]);
    assert!(content.contains(r##"fo:color="#112233""##));
    assert!(
        content.contains(r#"fo:clip="rect(0in, 0in, 0in, 0in)" style:vertical-pos="from-top""#)
    );
    // Date formats keep their separators only.
    assert!(
        styles
            .contains("<number:text>/</number:text><number:month/><number:text>   </number:text>"),
        "{styles}"
    );
}

/// A minimal .odt with `body` as its text.
fn small_odt(body: &str) -> Vec<u8> {
    let content = format!(
        r#"{DECL}<office:document-content {NS} office:version="1.3"><office:body><office:text>{body}</office:text></office:body></office:document-content>"#
    );
    odt(&[
        ("mimetype", MIMETYPE.as_bytes()),
        ("content.xml", content.as_bytes()),
    ])
}

#[test]
fn lower_case_names_of_frames_and_content_controls_are_removed() {
    let s = Sandbox::new();
    let body = r#"<text:p>Hola <draw:frame draw:name="quirtelo" draw:chain-next-name="quirtelo2" text:anchor-type="as-char" svg:width="1in" svg:height="1in"><draw:text-box><text:p>Caja</text:p></draw:text-box></draw:frame><loext:content-control loext:alias="quirtelo" loext:tag="quirtelo" loext:showing-place-holder="false">fin</loext:content-control></text:p>"#;
    let input = s.write("a.odt", &small_odt(body));
    let (report, _) = process(&s, &input, "out.odt", OutputMode::KeepFormat);
    assert!(report.files[0].status.is_processed());
    let parts = parts(&fs::read(s.path("out.odt")).expect("output"));
    let content = &parts["content.xml"];
    assert_gone(content, &["quirtelo"]);
    assert!(content.contains("<text:p>Caja</text:p>"), "{content}");
    assert!(
        content.contains(r#"loext:showing-place-holder="false">fin<"#),
        "{content}"
    );
}

/// A minimal .odt with automatic styles `auto`, `body` as its text and, when
/// given, `styles` as the content of its `styles.xml`.
fn styled_odt(auto: &str, body: &str, styles: Option<&str>) -> Vec<u8> {
    let content = format!(
        r#"{DECL}<office:document-content {NS} office:version="1.3"><office:automatic-styles>{auto}</office:automatic-styles><office:body><office:text>{body}</office:text></office:body></office:document-content>"#
    );
    let styles = styles.map(|s| {
        format!(r#"{DECL}<office:document-styles {NS} office:version="1.3">{s}</office:document-styles>"#)
    });
    let mut files = vec![
        ("mimetype", MIMETYPE.as_bytes()),
        ("content.xml", content.as_bytes()),
    ];
    if let Some(styles) = &styles {
        files.push(("styles.xml", styles.as_bytes()));
    }
    odt(&files)
}

/// `body` (with automatic styles `auto` and optional `styles.xml`) rewritten,
/// as its kept parts.
fn rewrite_small(auto: &str, body: &str, styles: Option<&str>) -> BTreeMap<String, String> {
    let s = Sandbox::new();
    let input = s.write("a.odt", &styled_odt(auto, body, styles));
    let (report, _) = process(&s, &input, "out.odt", OutputMode::KeepFormat);
    assert!(
        report.files[0].status.is_processed(),
        "{:?}",
        report.files[0].status
    );
    parts(&fs::read(s.path("out.odt")).expect("output"))
}

/// Every entry of the output, as one text.
fn all_entries(parts: &BTreeMap<String, String>) -> String {
    parts
        .iter()
        .map(|(name, data)| format!("{name}\n{data}\n"))
        .collect()
}

#[test]
fn namespace_declarations_with_unknown_uris_are_removed() {
    let body = r#"<text:p xmlns:x="urn:oasis:names:tc:opendocument:xmlns:Quirtelo-12345678Z-612345678">Hola.</text:p><text:p xmlns:y="http://www.w3.org/quirtelo/87654321X" y:a="1">Hola.</text:p><text:p xmlns:z="http://openoffice.org/Quirtelo%20Ferzogui"><z:e z:b="2">x</z:e>Adiós.</text:p>"#;
    let parts = rewrite_small("", body, None);
    let all = all_entries(&parts);
    assert_gone(
        &all,
        &[
            "12345678Z",
            "612345678",
            "87654321X",
            "Quirtelo",
            "quirtelo",
            "Ferzogui",
            "xmlns:x=",
            "xmlns:y=",
            "xmlns:z=",
        ],
    );
    let content = &parts["content.xml"];
    assert!(
        content.contains("<text:p>Hola.</text:p><text:p>Hola.</text:p><text:p>Adiós.</text:p>"),
        "{content}"
    );
}

#[test]
fn free_text_in_attributes_is_removed() {
    let auto = r#"<style:style style:name="P9" style:family="paragraph" style:class="quirtelo ferzogui" style:writing-mode="612345678"><style:paragraph-properties fo:border="0.5pt solid #000000" fo:hyphenation-keep="quirtelo"/><style:text-properties style:font-adornments="laura inventada" style:text-position="612345678" loext:char-shading-value="0" loext:foo="quirtelo"/></style:style><style:style style:name="P8" style:family="paragraph" style:class="text"><style:text-properties style:text-position="super 58%"/></style:style>"#;
    let body = r#"<text:p text:style-name="P9" xmlns:xhtml="http://www.w3.org/1999/xhtml" xhtml:about="urn:x" xhtml:property="foaf:phone" xhtml:content="+34 612 345 678" xhtml:datatype="xsd:string" xml:base="quirtelo" text:bar="612 345 678">Telefono.</text:p><text:p text:style-name="P8">Normal.</text:p><text:list><text:list-item text:start-value="612345678"><text:p>Uno</text:p></text:list-item></text:list><text:p><draw:custom-shape draw:layer="quirtelo" text:anchor-type="paragraph" svg:width="1in" svg:height="1in"><draw:enhanced-geometry draw:type="612345678" svg:viewBox="0 0 21600 21600" draw:enhanced-path="M 0 0 L 21600 21600 N"/></draw:custom-shape><draw:custom-shape draw:layer="layout" text:anchor-type="paragraph" svg:width="1in" svg:height="1in"><draw:enhanced-geometry draw:type="rectangle" svg:viewBox="0 0 21600 21600"/></draw:custom-shape></text:p><table:table table:name="T"><table:table-column/><table:table-row><table:table-cell table:content-validation-name="quirtelo"><text:p>Celda</text:p></table:table-cell></table:table-row></table:table>"#;
    let styles = r#"<office:styles><text:bibliography-configuration text:prefix="quirtelo" text:suffix="612345678" text:sort-by-position="true"/></office:styles>"#;
    let parts = rewrite_small(auto, body, Some(styles));
    let all = all_entries(&parts);
    assert_gone(
        &all,
        &[
            "612 345 678",
            "612345678",
            "inventada",
            "quirtelo",
            "ferzogui",
            "xhtml:",
            "xml:base",
            "text:bar",
            "loext:foo",
        ],
    );
    let content = &parts["content.xml"];
    // Values of the format stay.
    for kept in [
        r#"style:class="text""#,
        r#"style:text-position="super 58%""#,
        r##"fo:border="0.5pt solid #000000""##,
        r#"draw:layer="layout""#,
        r#"draw:type="rectangle""#,
        r#"svg:viewBox="0 0 21600 21600""#,
        r#"loext:char-shading-value="0""#,
    ] {
        assert!(content.contains(kept), "{kept}: {content}");
    }
    assert!(parts["styles.xml"].contains(r#"text:sort-by-position="true""#));
}

#[test]
fn a_conditional_section_keeps_its_text() {
    let body = r#"<text:section text:name="S2" text:condition="ooow:Quirtelo" text:display="condition"><text:p>Visible</text:p></text:section>"#;
    let s = Sandbox::new();
    let input = s.write("a.odt", &styled_odt("", body, None));
    let (report, _) = process(&s, &input, "out.odt", OutputMode::KeepFormat);
    assert!(report.files[0].status.is_processed());
    let parts = parts(&fs::read(s.path("out.odt")).expect("output"));
    let content = &parts["content.xml"];
    assert!(content.contains("<text:p>Visible</text:p>"), "{content}");
    assert_gone(content, &["Quirtelo", "text:condition"]);
    // The removed condition is counted once.
    assert_eq!(
        report.files[0].removed.get(&Removed::OtherParts),
        Some(&1),
        "{:?}",
        report.files[0].removed
    );
}

#[test]
fn spaces_written_as_elements_inside_a_value_go_with_it() {
    let body = r#"<text:p>Tel 612<text:s/>345<text:s/>678 y fin.</text:p><text:p>Hola<text:s text:c="2"/>mundo.</text:p>"#;
    let parts = rewrite_small("", body, None);
    let content = &parts["content.xml"];
    assert!(
        content.contains("<text:p>Tel [PHONE_01] y fin.</text:p>"),
        "{content}"
    );
    assert!(
        content.contains(r#"<text:p>Hola<text:s text:c="2"/>mundo.</text:p>"#),
        "{content}"
    );
}

#[test]
fn note_citations_keep_only_automatic_numbers() {
    let note = |citation: &str| {
        format!(
            r#"<text:note text:id="n" text:note-class="footnote">{citation}<text:note-body><text:p>Nota.</text:p></text:note-body></text:note>"#
        )
    };
    let body = format!(
        "<text:p>Uno{}, dos{}, tres{}.</text:p>",
        note("<text:note-citation>12Z4</text:note-citation>"),
        note("<text:note-citation>ii</text:note-citation>"),
        note(r#"<text:note-citation text:label="Q">Q</text:note-citation>"#),
    );
    let parts = rewrite_small("", &body, None);
    let content = &parts["content.xml"];
    assert_gone(content, &["12Z4", "text:label", ">Q<"]);
    assert!(
        content.contains("<text:note-citation>1</text:note-citation>"),
        "{content}"
    );
    assert!(
        content.contains("<text:note-citation>ii</text:note-citation>"),
        "{content}"
    );
    assert!(
        content.contains("<text:note-citation>3</text:note-citation>"),
        "{content}"
    );
}

#[test]
fn unknown_fonts_become_the_generic_font_declared_in_their_own_part() {
    let face = |name: &str, generic: &str| {
        format!(
            r#"<style:font-face style:name="{name}" svg:font-family="&apos;{name}&apos;" style:font-family-generic="{generic}"/>"#
        )
    };
    let decls = |faces: &[String]| {
        format!(
            "<office:font-face-decls>{}</office:font-face-decls>",
            faces.concat()
        )
    };
    let content_faces = decls(&[
        face("Quirtelo Sans", "swiss"),
        face("Quirtelo Mono", "modern"),
        face("Quirtelo Script", "script"),
        face("Quirtelo Deco", "decorative"),
        face("Quirtelo System", "system"),
    ]);
    let auto = format!(
        r#"{content_faces}<style:style style:name="P1" style:family="paragraph"><style:text-properties style:font-name="Quirtelo Sans"/></style:style>"#
    );
    let styles = decls(&[face("Quirtelo Sans", "roman")]);
    let s = Sandbox::new();
    // The font declarations come before the automatic styles.
    let content = format!(
        r#"{DECL}<office:document-content {NS} office:version="1.3">{auto}<office:body><office:text><text:p text:style-name="P1">Hola.</text:p></office:text></office:body></office:document-content>"#
    );
    let styles = format!(
        r#"{DECL}<office:document-styles {NS} office:version="1.3">{styles}</office:document-styles>"#
    );
    let input = s.write(
        "a.odt",
        &odt(&[
            ("mimetype", MIMETYPE.as_bytes()),
            ("content.xml", content.as_bytes()),
            ("styles.xml", styles.as_bytes()),
        ]),
    );
    let (report, _) = process(&s, &input, "out.odt", OutputMode::KeepFormat);
    assert!(report.files[0].status.is_processed());
    let parts = parts(&fs::read(s.path("out.odt")).expect("output"));
    let content = &parts["content.xml"];
    // Two fonts that become the same generic font are declared once.
    for expected in [
        r#"style:name="Arial" svg:font-family="Arial" style:font-family-generic="swiss""#,
        r#"style:name="Courier New" svg:font-family="&apos;Courier New&apos;" style:font-family-generic="modern""#,
        r#"style:name="Calibri" svg:font-family="Calibri" style:font-family-generic="script""#,
    ] {
        assert!(content.contains(expected), "{expected}: {content}");
    }
    assert_eq!(content.matches("<style:font-face ").count(), 3, "{content}");
    assert!(content.contains(r#"style:font-name="Arial""#), "{content}");
    assert!(
        parts["styles.xml"].contains(r#"style:name="Times New Roman""#),
        "{}",
        parts["styles.xml"]
    );
    assert_gone(&all_entries(&parts), &["Quirtelo"]);
}

#[test]
fn namespace_prefixes_outside_the_allow_list_are_removed() {
    // A prefix is free text: these bind known URIs under invented names.
    let body = r#"<text:p xmlns:quirtelo12345678Z="urn:oasis:names:tc:opendocument:xmlns:text:1.0" quirtelo12345678Z:style-name="P1">Hola.<quirtelo12345678Z:soft-page-break/></text:p><text:p xmlns:ns3="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><ns3:span>Adiós.</ns3:span></text:p>"#;
    let parts = rewrite_small("", body, None);
    let all = all_entries(&parts);
    assert_gone(&all, &["12345678Z", "quirtelo"]);
    let content = &parts["content.xml"];
    assert!(
        content.contains(r#"<text:p>Hola.</text:p><text:p xmlns:ns3="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><ns3:span>Adiós.</ns3:span></text:p>"#),
        "{content}"
    );
}

#[test]
fn text_under_a_prefix_outside_the_allow_list_is_not_kept() {
    let body = r#"<text:p>Hola.</text:p><lauraInventada12345678Z:p xmlns:lauraInventada12345678Z="urn:oasis:names:tc:opendocument:xmlns:text:1.0">Adiós.</lauraInventada12345678Z:p>"#;
    let s = Sandbox::new();
    let input = s.write("a.odt", &styled_odt("", body, None));
    let (report, _) = process(&s, &input, "out.odt", OutputMode::KeepFormat);
    let Ok(bytes) = fs::read(s.path("out.odt")) else {
        assert!(!report.files[0].status.is_processed());
        return;
    };
    assert_gone(&all_entries(&parts(&bytes)), &["12345678Z"]);
}
