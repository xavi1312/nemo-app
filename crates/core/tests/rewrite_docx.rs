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
    // Style ids are replaced by generated ids; nothing else in the styles
    // changes.
    let neutral = |xml: &str| xml.replace(r#""Heading1""#, r#""NemoStyle1""#);
    assert_eq!(text(&parts["word/styles.xml"]), neutral(&styles()));
    assert_eq!(text(&parts["word/footer1.xml"]), footer());
    let document = text(&parts["word/document.xml"]);
    assert!(document.contains(&neutral(UNTOUCHED)), "{document}");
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

/// Values planted in the layout parts (styles, numbering, theme, fonts), as
/// in the verifier's reproducer. None may reach the output.
const LAYOUT_VALUES: &[&str] = &[
    "12345678Z",
    "laura.inventada@example.com",
    "Laura",
    "Inventada",
    "Cliente",
    "Ttulo",
    "Propio",
    "Letra",
];
const A: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main""#;

fn layout_styles() -> String {
    format!(
        r#"{DECL}<w:styles {W}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:asciiTheme="minorHAnsi" w:hAnsi="Letra Laura 12345678Z"/><w:lang w:val="es-ES" w:eastAsia="en-US" w:bidi="ar-SA"/></w:rPr></w:rPrDefault></w:docDefaults><w:latentStyles w:defLockedState="0" w:count="376"><w:lsdException w:name="laura.inventada@example.com" w:uiPriority="9" w:qFormat="1"/></w:latentStyles><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style><w:style w:type="paragraph" w:styleId="Ttulo1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:link w:val="Ttulo1Car"/><w:pPr><w:outlineLvl w:val="0"/></w:pPr></w:style><w:style w:type="character" w:customStyle="1" w:styleId="Ttulo1Car"><w:name w:val="Título 1 Car"/><w:link w:val="Ttulo1"/></w:style><w:style w:type="paragraph" w:customStyle="1" w:styleId="Cliente"><w:name w:val="Cliente laura.inventada@example.com"/><w:aliases w:val="Laura Inventada,12345678Z"/><w:basedOn w:val="Normal"/></w:style><w:style w:type="character" w:customStyle="1" w:styleId="ClienteCar"><w:name w:val="Cliente 12345678Z Car"/></w:style><w:style w:type="paragraph" w:customStyle="1" w:styleId="Propio"><w:name w:val="Apartado de Laura"/><w:pPr><w:outlineLvl w:val="1"/></w:pPr></w:style></w:styles>"#
    )
}

/// A document whose styles, numbering, theme and fonts hold invented data.
fn layout_fixture() -> Vec<u8> {
    let body = r#"<w:p><w:pPr><w:pStyle w:val="Cliente"/></w:pPr><w:r><w:t>Datos del expediente</w:t></w:r></w:p><w:p><w:pPr><w:pStyle w:val="Ttulo1"/></w:pPr><w:r><w:t>Primer apartado</w:t></w:r></w:p><w:p><w:pPr><w:pStyle w:val="Propio"/></w:pPr><w:r><w:t>Segundo apartado</w:t></w:r></w:p><w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:rPr><w:rStyle w:val="ClienteCar"/><w:rFonts w:ascii="Letra Laura 12345678Z" w:hAnsi="Calibri"/></w:rPr><w:t>Primer punto</w:t></w:r></w:p>"#;
    let numbering = format!(
        r#"{DECL}<w:numbering {W}><w:abstractNum w:abstractNumId="0"><w:nsid w:val="5A3B1C2D"/><w:multiLevelType w:val="hybridMultilevel"/><w:name w:val="Lista de Laura Inventada"/><w:styleLink w:val="Cliente"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:pStyle w:val="Cliente"/><w:lvlText w:val="Laura Inventada 12345678Z - %1."/><w:lvlJc w:val="left"/></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="bullet"/><w:lvlText w:val="o"/><w:rPr><w:rFonts w:ascii="Courier New" w:hAnsi="Courier New"/></w:rPr></w:lvl><w:lvl w:ilvl="2"><w:numFmt w:val="decimal"/><w:lvlText w:val="%1.%2.%3)"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
    );
    let theme = format!(
        r#"{DECL}<a:theme {A} name="Tema de laura.inventada@example.com"><a:themeElements><a:clrScheme name="Colores 12345678Z"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1></a:clrScheme><a:fontScheme name="Fuentes de Laura"><a:majorFont><a:latin typeface="Letra Laura 12345678Z" panose="020F0302020204030204"/><a:ea typeface=""/><a:cs typeface=""/><a:font script="Jpan" typeface="游ゴシック Light"/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="Formato Laura"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst></a:fmtScheme></a:themeElements><a:custClrLst><a:custClr name="Azul de Laura Inventada"><a:srgbClr val="1F4E79"/></a:custClr></a:custClrLst></a:theme>"#
    );
    let fonts = format!(
        r#"{DECL}<w:fonts {W}><w:font w:name="Calibri"><w:panose1 w:val="020F0502020204030204"/><w:family w:val="swiss"/></w:font><w:font w:name="Letra Laura 12345678Z"><w:altName w:val="laura.inventada@example.com"/><w:family w:val="roman"/><w:pitch w:val="variable"/></w:font></w:fonts>"#
    );
    let rels = format!(
        r#"{DECL}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/styles" Target="styles.xml"/><Relationship Id="rId2" Type="{REL}/numbering" Target="numbering.xml"/><Relationship Id="rId3" Type="{REL}/theme" Target="theme/theme1.xml"/><Relationship Id="rId4" Type="{REL}/fontTable" Target="fontTable.xml"/></Relationships>"#
    );
    let document = format!(r#"{DECL}<w:document {NS}><w:body>{body}</w:body></w:document>"#);
    let root = format!(
        r#"{DECL}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/></Relationships>"#
    );
    docx(&[
        ("[Content_Types].xml", content_types().as_bytes()),
        ("_rels/.rels", root.as_bytes()),
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        ("word/styles.xml", layout_styles().as_bytes()),
        ("word/numbering.xml", numbering.as_bytes()),
        ("word/theme/theme1.xml", theme.as_bytes()),
        ("word/fontTable.xml", fonts.as_bytes()),
    ])
}

/// The layout fixture rewritten, its parts and its report.
fn layout_rewritten(s: &Sandbox) -> (Vec<u8>, BTreeMap<String, Vec<u8>>, Report) {
    let input = s.write("estilos.docx", &layout_fixture());
    let (report, _) = process(s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(
        report.files[0].status.is_processed(),
        "{:?}",
        report.files[0].status
    );
    let bytes = fs::read(s.path("out.docx")).expect("output");
    let parts = entries(&bytes);
    (bytes, parts, report)
}

#[test]
fn no_value_planted_in_the_layout_parts_reaches_the_output() {
    let s = Sandbox::new();
    let (_, parts, report) = layout_rewritten(&s);
    for name in [
        "word/styles.xml",
        "word/numbering.xml",
        "word/theme/theme1.xml",
        "word/fontTable.xml",
    ] {
        assert!(parts.contains_key(name), "{name} is missing");
    }
    for (name, data) in &parts {
        let data = text(data);
        for value in LAYOUT_VALUES {
            assert!(!data.contains(value), "{value:?} found in {name}: {data}");
        }
    }
    // Names, aliases, list names, theme names and fonts were replaced or
    // removed: the report says so.
    let removed = &report.files[0].removed;
    assert!(
        removed.get(&Removed::OtherParts).is_some_and(|n| *n >= 5),
        "{removed:?}"
    );
}

#[test]
fn list_numbers_keep_their_placeholders_punctuation_and_bullets() {
    let s = Sandbox::new();
    let (_, parts, _) = layout_rewritten(&s);
    let numbering = text(&parts["word/numbering.xml"]);
    assert!(
        numbering.contains(r#"<w:lvlText w:val="- %1."/>"#),
        "{numbering}"
    );
    assert!(
        numbering.contains(r#"<w:lvlText w:val="o"/>"#),
        "{numbering}"
    );
    assert!(numbering.contains(r#"<w:lvlText w:val="%1.%2.%3)"/>"#));
    assert!(!numbering.contains("<w:name "), "{numbering}");
    assert!(numbering.contains(r#"<w:nsid w:val="5A3B1C2D"/>"#));
}

#[test]
fn styles_get_neutral_ids_and_keep_built_in_names_and_headings() {
    let s = Sandbox::new();
    let (bytes, parts, _) = layout_rewritten(&s);
    let styles = text(&parts["word/styles.xml"]);
    for kept in [
        r#"<w:name w:val="heading 1"/>"#,
        r#"<w:name w:val="Normal"/>"#,
        r#"<w:outlineLvl w:val="1"/>"#,
        r#"<w:lang w:val="es-ES" w:eastAsia="en-US" w:bidi="ar-SA"/>"#,
    ] {
        assert!(styles.contains(kept), "{kept} is missing: {styles}");
    }
    for gone in ["w:aliases", "latentStyles", "lsdException"] {
        assert!(!styles.contains(gone), "{gone} is still there: {styles}");
    }
    // Every style id is generated, and every reference points to one.
    let ids: BTreeSet<String> = styles
        .split(r#"w:styleId=""#)
        .skip(1)
        .map(|rest| rest.split('"').next().expect("id").to_owned())
        .collect();
    assert_eq!(ids.len(), 6, "{styles}");
    assert!(ids.iter().all(|id| id.starts_with("NemoStyle")), "{ids:?}");
    let numbering = text(&parts["word/numbering.xml"]);
    let document = text(&parts["word/document.xml"]);
    for (name, xml) in [
        ("styles", &styles),
        ("numbering", &numbering),
        ("document", &document),
    ] {
        for tag in ["basedOn", "next", "link", "pStyle", "rStyle", "styleLink"] {
            for rest in xml.split(&format!(r#"<w:{tag} w:val=""#)).skip(1) {
                let id = rest.split('"').next().expect("id");
                assert!(ids.contains(id), "{tag} {id} in {name} is not a style");
            }
        }
    }
    // The headings read back as before.
    let cancel = CancellationToken::new();
    let before = extract_bytes(Format::Docx, &layout_fixture(), &cancel, &NoProgress)
        .expect("extracts")
        .text;
    let after = extract_bytes(Format::Docx, &bytes, &cancel, &NoProgress)
        .expect("extracts")
        .text;
    assert_eq!(after, before);
    assert!(after.contains("# Primer apartado"), "{after}");
    assert!(after.contains("## Segundo apartado"), "{after}");
}

#[test]
fn fonts_outside_the_allow_list_become_the_generic_font_of_their_family() {
    let s = Sandbox::new();
    let (_, parts, _) = layout_rewritten(&s);
    let fonts = text(&parts["word/fontTable.xml"]);
    assert!(fonts.contains(r#"<w:font w:name="Calibri">"#), "{fonts}");
    assert!(
        fonts.contains(r#"<w:font w:name="Times New Roman">"#),
        "{fonts}"
    );
    assert!(!fonts.contains("altName"), "{fonts}");
    let document = text(&parts["word/document.xml"]);
    assert!(
        document.contains(r#"<w:rFonts w:ascii="Times New Roman" w:hAnsi="Calibri"/>"#),
        "{document}"
    );
    let styles = text(&parts["word/styles.xml"]);
    assert!(
        styles.contains(r#"<w:rFonts w:asciiTheme="minorHAnsi" w:hAnsi="Times New Roman"/>"#),
        "{styles}"
    );
    let numbering = text(&parts["word/numbering.xml"]);
    assert!(numbering.contains(r#"<w:rFonts w:ascii="Courier New" w:hAnsi="Courier New"/>"#));
    let theme = text(&parts["word/theme/theme1.xml"]);
    for kept in [
        r#"<a:latin typeface="Times New Roman" panose="020F0302020204030204"/>"#,
        r#"<a:latin typeface="Calibri"/>"#,
        r#"<a:ea typeface=""/>"#,
        r#"<a:font script="Jpan" typeface="游ゴシック Light"/>"#,
        r#"name="Office Theme""#,
        r#"<a:clrScheme name="Office">"#,
        r#"<a:fontScheme name="Office">"#,
        r#"<a:fmtScheme name="Office">"#,
        r#"<a:srgbClr val="1F4E79"/>"#,
    ] {
        assert!(theme.contains(kept), "{kept} is missing: {theme}");
    }
}

#[test]
fn date_pictures_and_bare_field_arguments_lose_their_digits() {
    let s = Sandbox::new();
    let field = |instr: &str| {
        format!(
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve">{instr}</w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>hoy</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#
        )
    };
    let body = [
        field(r#" DATE \@ "612 345 678" "#),
        field(r#" DATE \@ "12345678M" "#),
        field(r#" DATE \@ "dd/MM/yyyy" "#),
        field(" PAGE 87654321 "),
        r#"<w:p><w:fldSimple w:instr=" DATE \@ &quot;99999999H&quot; "><w:r><w:t>hoy</w:t></w:r></w:fldSimple></w:p>"#.to_owned(),
    ]
    .concat();
    let input = s.write("a.docx", &small_docx(&body, "", "word/document.xml"));
    let (report, _) = process(&s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(
        report.files[0].status.is_processed(),
        "{:?}",
        report.files[0].status
    );
    let parts = entries(&fs::read(s.path("out.docx")).expect("output"));
    let document = text(&parts["word/document.xml"]);
    for gone in ["612", "345", "678", "12345678", "87654321", "99999999"] {
        assert!(!document.contains(gone), "{gone} found: {document}");
    }
    assert!(document.contains(r#"DATE \@ "dd/MM/yyyy""#), "{document}");
    assert!(document.contains(r#"DATE \@ "M""#), "{document}");
}

#[test]
fn drawing_position_values_keep_only_numbers_and_keywords() {
    let s = Sandbox::new();
    let anchor = |h: &str, v: &str| {
        format!(
            r#"<w:p><w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="1" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column">{h}</wp:positionH><wp:positionV relativeFrom="paragraph">{v}</wp:positionV><wp:extent cx="10" cy="10"/><wp:wrapNone/><wp:docPr id="3" name=""/></wp:anchor></w:drawing></w:r></w:p>"#
        )
    };
    let body = [
        anchor(
            "<wp:align>12345678Z</wp:align>",
            "<wp:posOffset>12700</wp:posOffset>",
        ),
        anchor(
            "<wp:align>center</wp:align>",
            "<wp:posOffset>Laura</wp:posOffset>",
        ),
    ]
    .concat();
    let input = s.write("a.docx", &small_docx(&body, "", "word/document.xml"));
    let (report, _) = process(&s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(
        report.files[0].status.is_processed(),
        "{:?}",
        report.files[0].status
    );
    let parts = entries(&fs::read(s.path("out.docx")).expect("output"));
    let document = text(&parts["word/document.xml"]);
    assert!(!document.contains("12345678Z"), "{document}");
    assert!(!document.contains("Laura"), "{document}");
    assert!(document.contains("<wp:posOffset>12700</wp:posOffset>"));
    assert!(document.contains("<wp:align>center</wp:align>"));
}

#[test]
fn language_values_keep_only_language_tags() {
    let s = Sandbox::new();
    let body = r#"<w:p><w:r><w:rPr><w:lang w:val="es-ES" w:eastAsia="LauraInv" w:bidi="ar-SA"/></w:rPr><w:t>Primera frase</w:t></w:r><w:r><w:rPr><w:lang w:val="es-Laura" w:eastAsia="zh-CN"/></w:rPr><w:t>Segunda frase</w:t></w:r><w:r><w:rPr><w:lang w:val="x-none"/></w:rPr><w:t>Tercera frase</w:t></w:r></w:p>"#;
    let input = s.write("a.docx", &small_docx(body, "", "word/document.xml"));
    let (report, _) = process(&s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(
        report.files[0].status.is_processed(),
        "{:?}",
        report.files[0].status
    );
    let parts = entries(&fs::read(s.path("out.docx")).expect("output"));
    let document = text(&parts["word/document.xml"]);
    assert!(!document.contains("Laura"), "{document}");
    for kept in [
        r#"w:val="es-ES""#,
        r#"w:bidi="ar-SA""#,
        r#"w:eastAsia="zh-CN""#,
        r#"w:val="x-none""#,
    ] {
        assert!(document.contains(kept), "{kept} missing: {document}");
    }
    let removed = &report.files[0].removed;
    assert!(
        removed.get(&Removed::OtherParts).is_some_and(|n| *n >= 2),
        "{removed:?}"
    );
}

#[test]
fn emptied_values_do_not_leave_elements_without_their_required_value() {
    let s = Sandbox::new();
    let anchor = |h: &str, v: &str| {
        format!(
            r#"<w:p><w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="1" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column">{h}</wp:positionH><wp:positionV relativeFrom="paragraph">{v}</wp:positionV><wp:extent cx="10" cy="10"/><wp:wrapNone/><wp:docPr id="3" name=""/></wp:anchor></w:drawing></w:r></w:p>"#
        )
    };
    let body = [
        anchor(
            "<wp:align>12345678Z</wp:align>",
            "<wp:posOffset>Laura</wp:posOffset>",
        ),
        r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>Primer punto</w:t></w:r></w:p>"#.to_owned(),
    ]
    .concat();
    let numbering = format!(
        r#"{DECL}<w:numbering {W}><w:abstractNum w:abstractNumId="0"><w:nsid w:val="Laura Inventada"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
    );
    let fonts = format!(
        r#"{DECL}<w:fonts {W}><w:font w:name="Calibri"><w:family w:val="swiss"/><w:sig w:usb0="E4002EFF" w:usb1="12345678Z" w:usb2="00000001" w:usb3="00000000" w:csb0="0000019F" w:csb1="00000000"/></w:font></w:fonts>"#
    );
    let rels = format!(
        r#"{DECL}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId2" Type="{REL}/numbering" Target="numbering.xml"/><Relationship Id="rId4" Type="{REL}/fontTable" Target="fontTable.xml"/></Relationships>"#
    );
    let document = format!(r#"{DECL}<w:document {NS}><w:body>{body}</w:body></w:document>"#);
    let root = format!(
        r#"{DECL}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/></Relationships>"#
    );
    let input = s.write(
        "a.docx",
        &docx(&[
            ("[Content_Types].xml", content_types().as_bytes()),
            ("_rels/.rels", root.as_bytes()),
            ("word/document.xml", document.as_bytes()),
            ("word/_rels/document.xml.rels", rels.as_bytes()),
            ("word/numbering.xml", numbering.as_bytes()),
            ("word/fontTable.xml", fonts.as_bytes()),
        ]),
    );
    let (report, _) = process(&s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(
        report.files[0].status.is_processed(),
        "{:?}",
        report.files[0].status
    );
    let parts = entries(&fs::read(s.path("out.docx")).expect("output"));
    for (name, data) in &parts {
        let data = text(data);
        for value in ["12345678Z", "Laura"] {
            assert!(!data.contains(value), "{value:?} found in {name}: {data}");
        }
    }
    // A position keeps a valid value instead of an empty one.
    let document = text(&parts["word/document.xml"]);
    assert!(
        document.contains("<wp:align>center</wp:align>"),
        "{document}"
    );
    assert!(
        document.contains("<wp:posOffset>0</wp:posOffset>"),
        "{document}"
    );
    // A property that lost its required value is removed whole.
    let numbering = text(&parts["word/numbering.xml"]);
    assert!(!numbering.contains("nsid"), "{numbering}");
    assert!(
        numbering.contains(r#"<w:lvlText w:val="%1."/>"#),
        "{numbering}"
    );
    let fonts = text(&parts["word/fontTable.xml"]);
    assert!(!fonts.contains("w:sig"), "{fonts}");
    assert!(fonts.contains(r#"<w:family w:val="swiss"/>"#), "{fonts}");
}

#[test]
fn shared_value_placement_keeps_the_docx_output() {
    // Pins the text placement that .docx shares with .odt: the token goes
    // into the first run of a split value, the other runs lose their part,
    // and text that was never analyzed is removed.
    let s = Sandbox::new();
    let body = r#"<w:p><w:r><w:t xml:space="preserve">DNI 1234</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>5678Z y fin.</w:t></w:r></w:p><w:r><w:t>Quirtelo suelto</w:t></w:r>"#;
    let input = s.write("a.docx", &small_docx(body, "", "word/document.xml"));
    let (report, _) = process(&s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(report.files[0].status.is_processed());
    let parts = entries(&fs::read(s.path("out.docx")).expect("output"));
    let document = text(&parts["word/document.xml"]);
    assert!(
        document.ends_with(r#"<w:body><w:p><w:r><w:t xml:space="preserve">DNI [DNI_01]</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve"> y fin.</w:t></w:r></w:p><w:r><w:t xml:space="preserve"> </w:t></w:r></w:body></w:document>"#),
        "{document}"
    );
}

#[test]
fn namespace_declarations_with_unknown_uris_are_removed() {
    let s = Sandbox::new();
    let body = r#"<w:p xmlns:x="http://schemas.openxmlformats.org/Quirtelo-12345678Z" xmlns:y="http://www.w3.org/ferzogui" xmlns:z="http://schemas.microsoft.com/office/Quirtelo"><w:r><w:t>Hola.</w:t></w:r></w:p>"#;
    let input = s.write("a.docx", &small_docx(body, "", "word/document.xml"));
    let (report, _) = process(&s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(report.files[0].status.is_processed());
    let parts = entries(&fs::read(s.path("out.docx")).expect("output"));
    let document = text(&parts["word/document.xml"]);
    for gone in [
        "Quirtelo",
        "12345678Z",
        "ferzogui",
        "xmlns:x",
        "xmlns:y",
        "xmlns:z",
    ] {
        assert!(!document.contains(gone), "{gone}: {document}");
    }
    assert!(document.contains("<w:t>Hola.</w:t>"), "{document}");
}

#[test]
fn namespace_prefixes_outside_the_allow_list_are_removed() {
    // A prefix is free text: these bind known URIs under invented names.
    let s = Sandbox::new();
    let body = r#"<w:p xmlns:quirtelo12345678Z="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:ferzogui="http://schemas.microsoft.com/office/word/2010/wordml" mc:Ignorable="ferzogui w14" quirtelo12345678Z:rsidR="00A1B2C3"><w:pPr><quirtelo12345678Z:jc w:val="center"/></w:pPr><w:r><w:t>Hola.</w:t></w:r></w:p>"#;
    let input = s.write("a.docx", &small_docx(body, "", "word/document.xml"));
    let (report, _) = process(&s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(
        report.files[0].status.is_processed(),
        "{:?}",
        report.files[0].status
    );
    let parts = entries(&fs::read(s.path("out.docx")).expect("output"));
    for (name, data) in &parts {
        let data = String::from_utf8_lossy(data);
        for gone in ["12345678Z", "quirtelo", "ferzogui"] {
            assert!(!data.contains(gone), "{gone} in {name}: {data}");
        }
    }
    let document = text(&parts["word/document.xml"]);
    assert!(
        document.contains(
            r#"<w:p mc:Ignorable="w14"><w:pPr></w:pPr><w:r><w:t>Hola.</w:t></w:r></w:p>"#
        ),
        "{document}"
    );
}

#[test]
fn text_under_a_prefix_outside_the_allow_list_is_not_kept() {
    let s = Sandbox::new();
    let body = r#"<w:p><w:r><w:t>Hola.</w:t><lauraInventada12345678Z:t xmlns:lauraInventada12345678Z="http://schemas.openxmlformats.org/wordprocessingml/2006/main">Adiós.</lauraInventada12345678Z:t></w:r></w:p>"#;
    let input = s.write("a.docx", &small_docx(body, "", "word/document.xml"));
    let (report, _) = process(&s, &input, "out.docx", OutputMode::KeepFormat);
    let Ok(bytes) = fs::read(s.path("out.docx")) else {
        assert!(!report.files[0].status.is_processed());
        return;
    };
    for (name, data) in entries(&bytes) {
        let data = String::from_utf8_lossy(&data);
        assert!(!data.contains("12345678Z"), "{name}: {data}");
    }
}

#[test]
fn markup_compatibility_lists_keep_only_kept_prefixes() {
    let s = Sandbox::new();
    let body = r#"<mc:AlternateContent><mc:Choice Requires="lauraInventada12345678Z wps"><w:p mc:MustUnderstand="quirtelo w14" mc:ProcessContent="w14:Ferzogui"><w:r><w:t>Hola.</w:t></w:r></w:p></mc:Choice><mc:Fallback><w:p><w:r><w:t>Hola.</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent>"#;
    let input = s.write("a.docx", &small_docx(body, "", "word/document.xml"));
    let (report, _) = process(&s, &input, "out.docx", OutputMode::KeepFormat);
    assert!(
        report.files[0].status.is_processed(),
        "{:?}",
        report.files[0].status
    );
    let parts = entries(&fs::read(s.path("out.docx")).expect("output"));
    let document = text(&parts["word/document.xml"]);
    for gone in [
        "12345678Z",
        "lauraInventada",
        "quirtelo",
        "Ferzogui",
        "ProcessContent",
    ] {
        assert!(!document.contains(gone), "{gone}: {document}");
    }
    assert!(
        document.contains(r#"<mc:Choice Requires="wps"><w:p mc:MustUnderstand="w14">"#),
        "{document}"
    );
}
