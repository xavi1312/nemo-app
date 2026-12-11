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
    assert!(report.contains("a.docx: metadata, 1 comments"), "{report}");
    for value in FIXTURE_VALUES {
        assert!(!report.contains(value), "{value:?} found in the report");
    }
}
