//! Rewriting .docx files in their own format, through the public API.
//! Documents are built in memory; every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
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

/// Every value of the fixture that must never reach an output, in any part.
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
];

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" mc:Ignorable="w14""#;
const DECL: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

const UNTOUCHED: &str = r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Contrato de prueba</w:t></w:r></w:p>"#;
const SPLIT_NAME: &str = r#"<w:p><w:r><w:t xml:space="preserve">Firma la </w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">Sra. Laura Fer</w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t>zo&#173;gui</w:t></w:r><w:r><w:t xml:space="preserve"> hoy.</w:t></w:r></w:p>"#;

fn styles() -> String {
    format!(
        r#"{DECL}
<w:styles {W}><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:rPr><w:b/><w:sz w:val="32"/></w:rPr></w:style></w:styles>"#
    )
}

fn document() -> String {
    let image = r#"<w:p><w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="1905000" cy="952500"/><wp:docPr id="1" name="dni_laura_ferzogui.jpg" descr="Foto del DNI de Laura Ferzogui" title="Laura Ferzogui"><a:hlinkClick r:id="rId9"/></wp:docPr><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="0" name="Laura Ferzogui.jpg" descr="Laura Ferzogui"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId5"><a:extLst><a:ext uri="{28A0092B-C50C-407E-A947-70E740481C1C}"/></a:extLst></a:blip><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1905000" cy="952500"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;
    let body = [
        UNTOUCHED,
        SPLIT_NAME,
        // A DNI split across runs, with a comment around it.
        r#"<w:p><w:commentRangeStart w:id="0"/><w:r><w:t xml:space="preserve">DNI 1234</w:t></w:r><w:r><w:t>5678Z</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p>"#,
        // Tracked changes by a named author.
        r#"<w:p><w:del w:id="1" w:author="Laura Ferzogui" w:date="2024-01-01T00:00:00Z"><w:r><w:delText>Antes de Quirtelo</w:delText></w:r></w:del><w:ins w:id="2" w:author="Laura Ferzogui" w:date="2024-01-01T00:00:00Z"><w:r><w:t>Texto insertado.</w:t></w:r></w:ins></w:p>"#,
        // A field whose instruction holds an address, with a harmless result.
        r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> HYPERLINK "mailto:laura.ferzogui@example.com" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>escríbenos</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
        // An external hyperlink, a user bookmark and a content control.
        r#"<w:p><w:bookmarkStart w:id="7" w:name="Laura_Ferzogui"/><w:hyperlink r:id="rId6" w:tooltip="Ferzogui"><w:r><w:t>Web</w:t></w:r></w:hyperlink><w:bookmarkEnd w:id="7"/></w:p>"#,
        r#"<w:sdt><w:sdtPr><w:alias w:val="Ferzogui"/><w:tag w:val="Quirtelo"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>Texto en control.</w:t></w:r></w:p></w:sdtContent></w:sdt>"#,
        // Alternate content: the fallback is never read.
        r#"<w:p><w:r><mc:AlternateContent><mc:Choice Requires="w14"><w:t>Elegido</w:t></mc:Choice><mc:Fallback><w:t>Quirtelo</w:t></mc:Fallback></mc:AlternateContent></w:r></w:p>"#,
        // Text that is not in a paragraph is never analyzed.
        r#"<w:r><w:t>Quirtelo suelto</w:t></w:r>"#,
        image,
        r#"<w:p><w:r><w:t>Texto sin datos.</w:t></w:r></w:p>"#,
        r#"<w:sectPr><w:headerReference w:type="default" r:id="rId7"/><w:footerReference w:type="default" r:id="rId8"/><w:pgSz w:w="11906" w:h="16838"/></w:sectPr>"#,
    ]
    .concat();
    // A namespace declared by some other tool, with text in its URI.
    let ns = NS.replace(
        r#"mc:Ignorable="w14""#,
        r#"xmlns:lf="urn:laura-ferzogui" mc:Ignorable="w14 lf""#,
    );
    format!(r#"{DECL}<w:document {ns}><w:body>{body}</w:body></w:document>"#)
}

fn header() -> String {
    format!(
        r#"{DECL}<w:hdr {NS}><w:p><w:r><w:t xml:space="preserve">Tel. 612 345 678</w:t></w:r></w:p></w:hdr>"#
    )
}

fn footer() -> String {
    format!(
        r#"{DECL}<w:ftr {NS}><w:p><w:r><w:t xml:space="preserve">Página </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p></w:ftr>"#
    )
}

fn content_types() -> String {
    let o = |part: &str, ct: &str| format!(r#"<Override PartName="{part}" ContentType="{ct}"/>"#);
    let wml = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    [
        DECL.to_owned(),
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="jpeg" ContentType="image/jpeg"/><Default Extension="png" ContentType="image/png"/>"#.to_owned(),
        o("/word/document.xml", &format!("{wml}.document.main+xml")),
        o("/word/styles.xml", &format!("{wml}.styles+xml")),
        o("/word/settings.xml", &format!("{wml}.settings+xml")),
        o("/word/comments.xml", &format!("{wml}.comments+xml")),
        o("/word/header1.xml", &format!("{wml}.header+xml")),
        o("/word/footer1.xml", &format!("{wml}.footer+xml")),
        o("/docProps/core.xml", "application/vnd.openxmlformats-package.core-properties+xml"),
        o("/docProps/app.xml", "application/vnd.openxmlformats-officedocument.extended-properties+xml"),
        "</Types>".to_owned(),
    ]
    .concat()
}

/// A document with a value in every place Nemo must handle.
fn fixture() -> Vec<u8> {
    let rels = |items: &str| {
        format!(
            r#"{DECL}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{items}</Relationships>"#
        )
    };
    let root_rels = rels(&format!(
        r#"<Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="{REL}/extended-properties" Target="docProps/app.xml"/><Relationship Id="rId4" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail" Target="docProps/thumbnail.jpeg"/>"#
    ));
    let document_rels = rels(&format!(
        r#"<Relationship Id="rId1" Type="{REL}/styles" Target="styles.xml"/><Relationship Id="rId2" Type="{REL}/settings" Target="settings.xml"/><Relationship Id="rId3" Type="{REL}/comments" Target="comments.xml"/><Relationship Id="rId4" Type="{REL}/customXml" Target="../customXml/item1.xml"/><Relationship Id="rId5" Type="{REL}/image" Target="media/image1.jpeg"/><Relationship Id="rId6" Type="{REL}/hyperlink" Target="https://example.com/ferzogui" TargetMode="External"/><Relationship Id="rId7" Type="{REL}/header" Target="header1.xml"/><Relationship Id="rId8" Type="{REL}/footer" Target="footer1.xml"/><Relationship Id="rId9" Type="{REL}/hyperlink" Target="mailto:laura.ferzogui@example.com" TargetMode="External"/>"#
    ));
    let settings_rels = rels(&format!(
        r#"<Relationship Id="rId1" Type="{REL}/attachedTemplate" Target="file:///C:/Users/ferzogui/Plantilla.dotx" TargetMode="External"/>"#
    ));
    let settings = format!(
        r#"{DECL}<w:settings {NS}><w:zoom w:percent="100"/><w:attachedTemplate r:id="rId1"/><w:defaultTabStop w:val="708"/><w:docVars><w:docVar w:name="cliente" w:val="Laura Ferzogui"/></w:docVars><w:rsids><w:rsidRoot w:val="00AB12CD"/></w:rsids><w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/></w:compat><w14:docId w14:val="1A2B3C4D"/></w:settings>"#
    );
    let comments = format!(
        r#"{DECL}<w:comments {W}><w:comment w:id="0" w:author="Laura Ferzogui" w:initials="LF"><w:p><w:r><w:t>Revisar con Quirtelo</w:t></w:r></w:p></w:comment></w:comments>"#
    );
    let core = format!(
        r#"{DECL}<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>Laura Ferzogui</dc:creator></cp:coreProperties>"#
    );
    let app = format!(
        r#"{DECL}<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Company>Quirtelo Abogados</Company></Properties>"#
    );
    docx(&[
        ("[Content_Types].xml", content_types().as_bytes()),
        ("_rels/.rels", root_rels.as_bytes()),
        ("docProps/core.xml", core.as_bytes()),
        ("docProps/app.xml", app.as_bytes()),
        ("docProps/thumbnail.jpeg", b"JPEG of page 1: Laura Ferzogui"),
        ("word/document.xml", document().as_bytes()),
        ("word/_rels/document.xml.rels", document_rels.as_bytes()),
        ("word/styles.xml", styles().as_bytes()),
        ("word/settings.xml", settings.as_bytes()),
        ("word/_rels/settings.xml.rels", settings_rels.as_bytes()),
        ("word/comments.xml", comments.as_bytes()),
        ("word/header1.xml", header().as_bytes()),
        ("word/footer1.xml", footer().as_bytes()),
        ("word/media/image1.jpeg", b"JPEG bytes of a DNI: 87654321X"),
        ("customXml/item1.xml", b"<cliente>Laura Ferzogui</cliente>"),
    ])
}

fn docx(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, content) in files {
        zip.start_file(*path, SimpleFileOptions::default())
            .expect("start");
        zip.write_all(content).expect("write");
    }
    zip.finish().expect("finish").into_inner()
}

/// Every entry of a zip, decompressed.
fn entries(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("a zip");
    let mut out = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).expect("entry");
        let mut data = Vec::new();
        entry.read_to_end(&mut data).expect("reads");
        out.insert(entry.name().expect("name").into_owned(), data);
    }
    out
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("nemo-rewrite-docx-{}-{n}", std::process::id()));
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

/// The fixture rewritten as `out.docx`, and its report.
fn rewritten(s: &Sandbox) -> (Vec<u8>, Report) {
    let input = s.write("contrato.docx", &fixture());
    let (report, _) = process(s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(
        report.files[0].status.is_processed(),
        "{:?}",
        report.files[0].status
    );
    (fs::read(s.path("out.docx")).expect("output"), report)
}

#[test]
fn docx_is_rewritable() {
    assert!(nemo_core::rewritable(Format::Docx));
}

#[test]
fn no_fixture_value_reaches_any_part_of_the_output() {
    let s = Sandbox::new();
    let (bytes, _) = rewritten(&s);
    for (name, data) in entries(&bytes) {
        let data = text(&data);
        for value in FIXTURE_VALUES {
            assert!(
                !data.contains(value) && !name.contains(value),
                "{value:?} found in {name}"
            );
        }
    }
}

#[test]
fn a_value_split_across_runs_becomes_one_token_in_the_first_run() {
    let s = Sandbox::new();
    let (bytes, _) = rewritten(&s);
    let document = text(&entries(&bytes)["word/document.xml"]);
    // The first run of the name keeps its bold formatting and gets the
    // token; the second run (italic) loses its part of the value, including
    // the soft hyphen inside it.
    assert!(
        document.contains(
            r#"<w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">Sra. [PERSON_01]</w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t></w:t></w:r>"#
        ),
        "{document}"
    );
    assert!(
        document.contains(
            r#"<w:t xml:space="preserve">DNI [DNI_01]</w:t></w:r><w:r><w:t></w:t></w:r>"#
        ),
        "{document}"
    );
    assert!(!document.contains('\u{AD}'));
}

#[test]
fn removed_content_is_counted_by_kind() {
    let s = Sandbox::new();
    let (bytes, report) = rewritten(&s);
    let removed = &report.files[0].removed;
    assert_eq!(removed.get(&Removed::Metadata), Some(&1));
    assert_eq!(removed.get(&Removed::Comments), Some(&1));
    assert_eq!(removed.get(&Removed::TrackedDeletions), Some(&1));
    assert_eq!(removed.get(&Removed::Images), Some(&1));
    assert!(removed.get(&Removed::OtherParts).is_some_and(|n| *n >= 3));

    let parts = entries(&bytes);
    let names: BTreeSet<&str> = parts.keys().map(String::as_str).collect();
    for gone in [
        "docProps/core.xml",
        "docProps/app.xml",
        "docProps/thumbnail.jpeg",
        "word/comments.xml",
        "word/media/image1.jpeg",
        "customXml/item1.xml",
        "word/_rels/settings.xml.rels",
    ] {
        assert!(!names.contains(gone), "{gone} is still there");
    }
    let document = text(&parts["word/document.xml"]);
    for gone in [
        "commentReference",
        "commentRangeStart",
        "w:del ",
        "delText",
        "w:ins ",
        "author",
        "instrText",
        "w:hyperlink",
        "w:bookmarkStart",
        "w:sdtPr",
        "Fallback",
        "descr=",
        "title=",
        "hlinkClick",
        "extLst",
    ] {
        assert!(
            !document.contains(gone),
            "{gone} is still there: {document}"
        );
    }
    // Accepted insertions, field results and content control text stay.
    for kept in [
        "Texto insertado.",
        "escríbenos",
        "Web",
        "Texto en control.",
        "Elegido",
    ] {
        assert!(document.contains(kept), "{kept} is missing");
    }
    let settings = text(&parts["word/settings.xml"]);
    assert!(settings.contains(r#"<w:zoom w:percent="100"/>"#));
    assert!(settings.contains("compatibilityMode"));
    for gone in ["docVars", "attachedTemplate", "rsids", "docId"] {
        assert!(!settings.contains(gone), "{gone} is still in the settings");
    }
}

#[test]
fn an_image_becomes_a_blank_image_with_the_same_frame() {
    let s = Sandbox::new();
    let (bytes, _) = rewritten(&s);
    let parts = entries(&bytes);
    let document = text(&parts["word/document.xml"]);
    assert!(document.contains(r#"<wp:extent cx="1905000" cy="952500"/>"#));
    assert!(document.contains(r#"<a:ext cx="1905000" cy="952500"/>"#));
    assert!(
        document.contains(r#"<wp:docPr id="1" name=""/>"#),
        "{document}"
    );
    assert!(document.contains(r#"<pic:cNvPr id="0" name=""/>"#));
    assert!(document.contains(r#"<a:blip r:embed="rId5"/>"#));
    let rels = text(&parts["word/_rels/document.xml.rels"]);
    assert!(
        rels.contains(r#"Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/nemo-blank.png""#),
        "{rels}"
    );
    for gone in ["hyperlink", "comments", "customXml", "rId9", "TargetMode"] {
        assert!(!rels.contains(gone), "{gone} is still there: {rels}");
    }
    let blank = &parts["word/media/nemo-blank.png"];
    assert!(blank.starts_with(b"\x89PNG"));
    let types = text(&parts["[Content_Types].xml"]);
    assert!(types.contains(r#"<Default Extension="png" ContentType="image/png"/>"#));
    assert!(!types.contains("comments") && !types.contains("docProps"));
}

#[test]
fn the_rest_of_the_document_is_unchanged() {
    let s = Sandbox::new();
    let (bytes, _) = rewritten(&s);
    let parts = entries(&bytes);
    let names: Vec<&str> = parts.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        vec![
            "[Content_Types].xml",
            "_rels/.rels",
            "word/_rels/document.xml.rels",
            "word/document.xml",
            "word/footer1.xml",
            "word/header1.xml",
            "word/media/nemo-blank.png",
            "word/settings.xml",
            "word/styles.xml",
        ]
    );
    assert_eq!(text(&parts["word/styles.xml"]), styles());
    assert_eq!(text(&parts["word/footer1.xml"]), footer());
    let document = text(&parts["word/document.xml"]);
    assert!(document.contains(UNTOUCHED));
    assert!(document.contains(r#"mc:Ignorable="w14">"#), "{document}");
    assert!(document.contains(r#"<w:p><w:r><w:t>Texto sin datos.</w:t></w:r></w:p>"#));
    assert!(document.contains(r#"<w:headerReference w:type="default" r:id="rId7"/>"#));
    let root = text(&parts["_rels/.rels"]);
    assert!(root.contains(r#"Target="word/document.xml""#));
    assert!(!root.contains("docProps"));
}

#[test]
fn the_output_reads_back_as_the_markdown_output() {
    let s = Sandbox::new();
    let (bytes, _) = rewritten(&s);
    let input = s.path("contrato.docx");
    process(&s, &input, "out.md", OutputMode::Markdown);
    let markdown = fs::read_to_string(s.path("out.md")).expect("markdown");
    let back = extract_bytes(Format::Docx, &bytes, &CancellationToken::new(), &NoProgress)
        .expect("extracts")
        .text;
    assert_eq!(back, markdown);
    assert!(
        back.contains("[PERSON_01]") && back.contains("[DNI_01]") && back.contains("[PHONE_01]")
    );
}

#[test]
fn the_original_is_not_modified() {
    let s = Sandbox::new();
    let original = fixture();
    let input = s.write("contrato.docx", &original);
    process(&s, &input, "out.docx", OutputMode::KeepFormat);
    assert_eq!(fs::read(&input).expect("reads"), original);
}

#[test]
fn a_file_changed_after_the_analysis_fails_without_output_or_tokens() {
    let s = Sandbox::new();
    let input = s.write("contrato.docx", &fixture());
    let plan = plan_with_mode(
        std::slice::from_ref(&input),
        &s.path("out.docx"),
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
    let edited = document().replace("Texto sin datos.", "Texto cambiado.");
    let mut files: Vec<(&str, Vec<u8>)> = vec![("word/document.xml", edited.into_bytes())];
    files.push(("word/styles.xml", styles().into_bytes()));
    let borrowed: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    fs::write(&input, docx(&borrowed)).expect("edits");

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
    assert!(!s.path("out.docx").exists());
    assert!(map.is_empty());
}

/// A minimal docx with `body` and `rels` for the main document.
fn small_docx(body: &str, rels: &str, root_target: &str) -> Vec<u8> {
    let document = format!(r#"{DECL}<w:document {NS}><w:body>{body}</w:body></w:document>"#);
    let root = format!(
        r#"{DECL}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="{root_target}"/></Relationships>"#
    );
    let rels = format!(
        r#"{DECL}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#
    );
    docx(&[
        ("[Content_Types].xml", content_types().as_bytes()),
        ("_rels/.rels", root.as_bytes()),
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        ("word/other.xml", document.as_bytes()),
        ("word/charts/chart1.xml", b"<c:chart>Ferzogui</c:chart>"),
        ("word/media/image2.png", b"PNG Ferzogui"),
    ])
}

#[test]
fn a_main_document_that_is_not_the_extracted_part_fails() {
    let s = Sandbox::new();
    let body = "<w:p><w:r><w:t>Hola.</w:t></w:r></w:p>";
    let input = s.write("a.docx", &small_docx(body, "", "word/other.xml"));
    let (report, map) = process(&s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(
        matches!(&report.files[0].status, FileStatus::Failed { reason } if reason.contains("main document")),
        "{:?}",
        report.files[0].status
    );
    assert!(!s.path("out.docx").exists());
    assert!(map.is_empty());
}

#[test]
fn charts_and_legacy_images_become_blank_and_lose_their_text() {
    let s = Sandbox::new();
    let chart = r#"<w:p><w:r><w:drawing><wp:inline><wp:extent cx="500" cy="300"/><wp:docPr id="2" name="Ventas Ferzogui"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="rId3"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;
    let vml = r##"<w:p><w:r><w:pict><v:shapetype id="_x0000_t75"/><v:shape id="Firma Ferzogui" type="#_x0000_t75" alt="Ferzogui" href="https://example.com/ferzogui" o:gfxdata="UEsDBFerzogui" style="width:10pt"><v:imagedata r:id="rId4" o:title="Ferzogui"/></v:shape></w:pict></w:r></w:p>"##;
    let rels = format!(
        r#"<Relationship Id="rId3" Type="{REL}/chart" Target="charts/chart1.xml"/><Relationship Id="rId4" Type="{REL}/image" Target="media/image2.png"/>"#
    );
    let input = s.write(
        "a.docx",
        &small_docx(&format!("{chart}{vml}"), &rels, "word/document.xml"),
    );
    let (report, _) = process(&s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(
        report.files[0].status.is_processed(),
        "{:?}",
        report.files[0].status
    );
    let parts = entries(&fs::read(s.path("out.docx")).expect("output"));
    for (name, data) in &parts {
        assert!(!text(data).contains("erzogui"), "found in {name}");
    }
    let document = text(&parts["word/document.xml"]);
    assert!(document.contains(r#"<wp:extent cx="500" cy="300"/>"#));
    assert!(
        document.contains(r#"<a:ext cx="500" cy="300"/>"#),
        "{document}"
    );
    assert!(document.contains(r#"r:embed="rIdNemoBlank""#), "{document}");
    assert!(!document.contains("c:chart"));
    assert!(
        document.contains(r#"<v:imagedata r:id="rId4"/>"#),
        "{document}"
    );
    assert!(document.contains(r#"<v:shapetype id="_x0000_t75"/>"#));
    assert!(
        document.contains(r##"<v:shape type="#_x0000_t75" style="width:10pt">"##),
        "{document}"
    );
    let rels = text(&parts["word/_rels/document.xml.rels"]);
    assert!(
        rels.contains(r#"Id="rIdNemoBlank""#) && !rels.contains("chart"),
        "{rels}"
    );
    let removed = &report.files[0].removed;
    assert_eq!(removed.get(&Removed::Images), Some(&1));
    assert!(removed.get(&Removed::OtherParts).is_some_and(|n| *n >= 2));
}
