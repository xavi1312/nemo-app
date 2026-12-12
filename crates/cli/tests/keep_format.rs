//! End-to-end test of `nemo process --keep-format` with a .docx, running the
//! real binary. Every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use zip::write::SimpleFileOptions;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Values of the fixture that must never appear in the output.
const FIXTURE_VALUES: &[&str] = &["Laura", "Ferzogui", "12345678Z", "5678Z", "Quirtelo"];

const DECL: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("nemo-cli-keep-{}-{n}", std::process::id()));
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

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.path(relative)).expect("read")
    }

    /// Runs `nemo` with `args`, from inside the sandbox. The user data
    /// directory is inside the sandbox too, so no installed model is used.
    fn nemo(&self, args: &[&str]) -> Output {
        let data = self.path("userdata");
        Command::new(env!("CARGO_BIN_EXE_nemo"))
            .args(args)
            .current_dir(&self.0)
            .env("HOME", &data)
            .env("XDG_DATA_HOME", &data)
            .env("LOCALAPPDATA", &data)
            .output()
            .expect("runs nemo")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn docx(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, content) in files {
        zip.start_file(*path, SimpleFileOptions::default())
            .expect("start");
        zip.write_all(content.as_bytes()).expect("write");
    }
    zip.finish().expect("finish").into_inner()
}

/// A contract with a split DNI, a comment and document properties.
fn fixture() -> Vec<u8> {
    let rels = |items: String| {
        format!(
            r#"{DECL}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{items}</Relationships>"#
        )
    };
    let document = format!(
        r#"{DECL}<w:document {W}><w:body><w:p><w:r><w:t xml:space="preserve">Firma la Sra. </w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>Laura Ferzogui</w:t></w:r><w:r><w:t xml:space="preserve">, con DNI 1234</w:t></w:r><w:r><w:t>5678Z.</w:t></w:r><w:r><w:commentReference w:id="0"/></w:r></w:p></w:body></w:document>"#
    );
    let comments = format!(
        r#"{DECL}<w:comments {W}><w:comment w:id="0" w:author="Laura Ferzogui"><w:p><w:r><w:t>Llamar a Quirtelo</w:t></w:r></w:p></w:comment></w:comments>"#
    );
    let core = format!(
        r#"{DECL}<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>Laura Ferzogui</dc:creator></cp:coreProperties>"#
    );
    let types = format!(
        r#"{DECL}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#
    );
    docx(&[
        ("[Content_Types].xml", &types),
        (
            "_rels/.rels",
            &rels(format!(
                r#"<Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>"#
            )),
        ),
        ("docProps/core.xml", &core),
        ("word/document.xml", &document),
        (
            "word/_rels/document.xml.rels",
            &rels(format!(
                r#"<Relationship Id="rId1" Type="{REL}/comments" Target="comments.xml"/>"#
            )),
        ),
        ("word/comments.xml", &comments),
    ])
}

#[test]
fn keep_format_rewrites_a_docx_without_values_and_reports_what_was_removed() {
    let s = Sandbox::new();
    let original = fixture();
    s.write("a.docx", &original);
    let out = s.nemo(&[
        "process",
        "--input",
        "a.docx",
        "--output",
        "a.anon.docx",
        "--keep-format",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(s.path("a.docx")).expect("original"), original);

    let bytes = fs::read(s.path("a.anon.docx")).expect("output");
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("a zip");
    let mut document = String::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).expect("entry");
        let name = entry.name().expect("name").into_owned();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).expect("reads");
        let data = String::from_utf8_lossy(&data).into_owned();
        for value in FIXTURE_VALUES {
            assert!(!data.contains(value), "{value:?} found in {name}");
        }
        if name == "word/document.xml" {
            document = data;
        }
    }
    assert!(document.contains("[PERSON_01]"), "{document}");
    assert!(document.contains("[DNI_01]"), "{document}");

    let report = s.read("a.anon.report.md");
    assert!(report.contains("## Removed from outputs"), "{report}");
    assert!(report.contains("a.docx: metadata, 1 comment"), "{report}");
    for value in FIXTURE_VALUES {
        assert!(!report.contains(value), "{value:?} found in the report");
    }
}

const ODT_NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0""#;

/// The same contract as an .odt: a split DNI, a comment and metadata.
fn odt_fixture() -> Vec<u8> {
    let content = format!(
        r#"{DECL}<office:document-content {ODT_NS}><office:body><office:text><text:p>Firma la Sra. <text:span>Laura Ferzogui</text:span>, con DNI 1234<office:annotation><dc:creator>Laura Ferzogui</dc:creator><text:p>Llamar a Quirtelo</text:p></office:annotation><text:span>5678Z.</text:span></text:p></office:text></office:body></office:document-content>"#
    );
    let meta = format!(
        r#"{DECL}<office:document-meta {ODT_NS}><office:meta><dc:creator>Laura Ferzogui</dc:creator></office:meta></office:document-meta>"#
    );
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, data) in [
        ("mimetype", "application/vnd.oasis.opendocument.text"),
        ("content.xml", content.as_str()),
        ("meta.xml", meta.as_str()),
    ] {
        zip.start_file(path, SimpleFileOptions::default())
            .expect("start");
        zip.write_all(data.as_bytes()).expect("write");
    }
    zip.finish().expect("finish").into_inner()
}

#[test]
fn keep_format_rewrites_an_odt_without_values_and_reports_what_was_removed() {
    let s = Sandbox::new();
    let original = odt_fixture();
    s.write("a.odt", &original);
    let out = s.nemo(&[
        "process",
        "--input",
        "a.odt",
        "--output",
        "a.anon.odt",
        "--keep-format",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(s.path("a.odt")).expect("original"), original);

    let bytes = fs::read(s.path("a.anon.odt")).expect("output");
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("a zip");
    let mut content = String::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).expect("entry");
        let name = entry.name().expect("name").into_owned();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).expect("reads");
        let data = String::from_utf8_lossy(&data).into_owned();
        for value in FIXTURE_VALUES {
            assert!(!data.contains(value), "{value:?} found in {name}");
        }
        if name == "content.xml" {
            content = data;
        }
    }
    assert!(content.contains("[PERSON_01]"), "{content}");
    assert!(content.contains("[DNI_01]"), "{content}");

    let report = s.read("a.anon.report.md");
    assert!(report.contains("a.odt: metadata, 1 comment"), "{report}");
    for value in FIXTURE_VALUES {
        assert!(!report.contains(value), "{value:?} found in the report");
    }
}

// --- PDF ----------------------------------------------------------------------

/// A minimal PDF with one page per entry, each with the given lines of
/// Helvetica text (an empty list is a page without text).
fn pdf(pages: &[&[&str]]) -> Vec<u8> {
    let count = pages.len();
    let font = 3 + 2 * count;
    let mut objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {count} >>",
            (0..count)
                .map(|i| format!("{} 0 R", 3 + 2 * i))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    ];
    for (i, lines) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
             /Resources << /Font << /F1 {font} 0 R >> >> >>",
            4 + 2 * i
        ));
        let mut stream = String::new();
        if !lines.is_empty() {
            stream.push_str("BT /F1 12 Tf 72 720 Td 14 TL ");
            for line in *lines {
                stream.push_str(&format!("({line}) Tj T* "));
            }
            stream.push_str("ET");
        }
        objects.push(format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }
    objects.push(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
    );
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Names (not paths) of the entries of a directory of the sandbox.
fn names(s: &Sandbox, relative: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(s.path(relative))
        .expect("dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn a_pdf_with_a_page_without_text_comes_out_as_markdown_with_the_planned_name() {
    let s = Sandbox::new();
    let original = pdf(&[&["Titular: DNI 12345678Z"], &[]]);
    s.write("a.pdf", &original);
    let out = s.nemo(&[
        "process",
        "--input",
        "a.pdf",
        "--output",
        "out/a.anon.pdf",
        "--keep-format",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(names(&s, "out"), ["a.anon.md", "a.anon.report.md"]);
    let text = s.read("out/a.anon.md");
    assert!(
        !text.contains("12345678Z") && text.contains("[DNI_01]"),
        "{text}"
    );
    assert_eq!(fs::read(s.path("a.pdf")).expect("original"), original);

    let report = s.read("out/a.anon.report.md");
    assert!(
        report.contains("### PDF files written as Markdown"),
        "{report}"
    );
    assert!(
        report.contains(
            "- a.pdf: written as a.anon.md instead of a PDF because it has pages without text."
        ),
        "{report}"
    );
    assert!(report.contains("| a.pdf | a.anon.md | ok |"), "{report}");
    assert!(!report.contains("12345678Z"), "{report}");
}

#[test]
fn the_markdown_name_of_a_pdf_follows_the_force_rule() {
    let s = Sandbox::new();
    s.write("a.pdf", &pdf(&[&["Titular: DNI 12345678Z"], &[]]));
    s.write("out/a.anon.md", b"old");
    let args = [
        "process",
        "--input",
        "a.pdf",
        "--output",
        "out/a.anon.pdf",
        "--keep-format",
    ];
    let refused = s.nemo(&args);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        stderr(&refused).contains("a.anon.md")
            && stderr(&refused).contains("written as Markdown")
            && stderr(&refused).contains("--force"),
        "{}",
        stderr(&refused)
    );
    assert_eq!(s.read("out/a.anon.md"), "old");
    let forced = s.nemo(&[&args[..], &["--force"]].concat());
    assert_eq!(forced.status.code(), Some(0), "{}", stderr(&forced));
    assert!(s.read("out/a.anon.md").contains("[DNI_01]"));
}

/// A text PDF goes through the redaction child. What the output is depends on
/// the redactor (a PDF with black bars, or Markdown when it cannot redact
/// safely), but never both, never a leftover, and never a value.
#[test]
fn a_text_pdf_is_redacted_in_a_child_and_leaves_exactly_one_output() {
    let s = Sandbox::new();
    let original = pdf(&[&["Titular: DNI 12345678Z"]]);
    s.write("a.pdf", &original);
    let out = s.nemo(&[
        "process",
        "--input",
        "a.pdf",
        "--output",
        "out/a.anon.pdf",
        "--keep-format",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(fs::read(s.path("a.pdf")).expect("original"), original);
    let files = names(&s, "out");
    assert!(
        files == ["a.anon.pdf", "a.anon.report.md"] || files == ["a.anon.md", "a.anon.report.md"],
        "{files:?}"
    );
    let output = fs::read(s.path(if files[0] == "a.anon.pdf" {
        "out/a.anon.pdf"
    } else {
        "out/a.anon.md"
    }))
    .expect("output");
    assert!(
        !String::from_utf8_lossy(&output).contains("12345678Z"),
        "the value is still in the output"
    );
    let report = s.read("out/a.anon.report.md");
    assert!(!report.contains("12345678Z"), "{report}");
    if files[0] == "a.anon.md" {
        assert!(
            report.contains("### PDF files written as Markdown"),
            "{report}"
        );
    } else {
        assert!(!report.contains("written as Markdown"), "{report}");
    }
}

/// Runs `nemo redact-worker` by hand, as the parent does.
fn redact_worker(s: &Sandbox, input: &[u8]) -> (String, bool) {
    use std::process::Stdio;
    let mut child = Command::new(env!("CARGO_BIN_EXE_nemo"))
        .args(["redact-worker", "a.pdf", "staging.tmp"])
        .current_dir(&s.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawns");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input)
        .expect("sends");
    let out = child.wait_with_output().expect("waits");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    // Nothing on stderr, so no document content can reach a terminal.
    assert!(out.stderr.is_empty(), "{}", stderr(&out));
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        s.path("staging.tmp").exists(),
    )
}

#[test]
fn the_redact_worker_answers_in_its_protocol() {
    let s = Sandbox::new();
    s.write("a.pdf", &pdf(&[&["Titular: DNI 12345678Z"]]));
    // The text the extractor reads, with the value's range in it.
    let text = "Titular: DNI 12345678Z\n";
    let start = text.find("12345678Z").expect("value");
    let request = format!("1\n{start} {}\n{text}", start + 9);
    let (line, staged) = redact_worker(&s, request.as_bytes());
    assert!(
        line.ends_with('\n') && line.lines().count() == 1,
        "{line:?}"
    );
    assert!(!line.contains("12345678Z"), "{line:?}");
    if line.starts_with("pdf") {
        assert!(staged, "a PDF answer without the PDF");
    } else {
        assert!(line.starts_with("markdown "), "{line:?}");
        assert!(!staged, "a Markdown answer leaves a file behind");
    }
}

#[test]
fn the_redact_worker_refuses_a_malformed_request_and_a_missing_original() {
    let s = Sandbox::new();
    s.write("a.pdf", &pdf(&[&["Titular: DNI 12345678Z"]]));
    assert_eq!(redact_worker(&s, b"nonsense").0, "error input\n");
    // A range past the text is refused before any PDF is read.
    let (line, staged) = redact_worker(&s, b"1\n90 99\nshort");
    assert_eq!(line, "error input\n");
    assert!(!staged);
    fs::remove_file(s.path("a.pdf")).expect("removes");
    assert_eq!(redact_worker(&s, b"0\n").0, "error read\n");
}

#[test]
fn pseudonymizing_keeps_a_pdf_that_came_out_as_markdown_revertible() {
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf(&[&["Titular: DNI 12345678Z"], &[]]));
    let mut command = Command::new(env!("CARGO_BIN_EXE_nemo"));
    let data = s.path("userdata");
    let out = command
        .args([
            "process",
            "--input",
            "docs",
            "--output",
            "anon",
            "--keep-format",
            "--pseudonymize",
            "--map",
            "secret.map",
        ])
        .current_dir(&s.0)
        .env("HOME", &data)
        .env("XDG_DATA_HOME", &data)
        .env("LOCALAPPDATA", &data)
        .env("NEMO_PASSWORD", "una frase de prueba inventada")
        .output()
        .expect("runs nemo");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = s.read("anon/a.md");
    assert!(text.contains("[DNI_01]"), "{text}");
    let report = s.read("anon/report.md");
    assert!(
        report.contains("### PDF files written as Markdown"),
        "{report}"
    );
    // Nothing was blacked out, so nothing is irreversible.
    assert!(!report.contains("can't be undone"), "{report}");

    let reverted = Command::new(env!("CARGO_BIN_EXE_nemo"))
        .args(["revert", "--map", "secret.map", "--input", "anon/a.md"])
        .current_dir(&s.0)
        .env("HOME", &data)
        .env("XDG_DATA_HOME", &data)
        .env("LOCALAPPDATA", &data)
        .env("NEMO_PASSWORD", "una frase de prueba inventada")
        .output()
        .expect("runs nemo");
    assert_eq!(reverted.status.code(), Some(0), "{}", stderr(&reverted));
    assert!(s.read("anon/a.reverted.md").contains("12345678Z"));
}

#[test]
fn markdown_mode_still_writes_a_pdf_as_markdown_and_needs_keep_format_for_a_pdf_output() {
    let s = Sandbox::new();
    s.write("a.pdf", &pdf(&[&["Titular: DNI 12345678Z"]]));
    let out = s.nemo(&["process", "--input", "a.pdf", "--output", "out"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(names(&s, "out"), ["a.md", "report.md"]);
    assert!(s.read("out/a.md").contains("[DNI_01]"));
    let report = s.read("out/report.md");
    assert!(!report.contains("PDF files"), "{report}");

    let refused = s.nemo(&["process", "--input", "a.pdf", "--output", "b.pdf"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        stderr(&refused).contains("--keep-format"),
        "{}",
        stderr(&refused)
    );
    assert!(!s.path("b.pdf").exists());
}
