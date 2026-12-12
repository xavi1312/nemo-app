//! End-to-end tests of `nemo process`, running the real binary. Every value
//! is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Values from the fixtures that must never appear in a report.
const FIXTURE_VALUES: &[&str] = &[
    "Laura",
    "Ferzogui",
    "12345678Z",
    "87654321X",
    "B12345674",
    "612 345 678",
    "12/03/1971",
    "00123456",
    "angina",
    "Moreno",
    "Ribas",
    "Navarro",
    "ES82",
    "example.com",
    "Inventada123",
    "Zorbaldo",
    "Quirtelo",
    "Pérez",
];

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("nemo-cli-{}-{n}", std::process::id()));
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

    /// Where `nemo` looks for the NER model with the environment of [`Self::nemo`].
    #[cfg(feature = "ner")]
    fn model_dir(&self) -> PathBuf {
        let data = self.path("userdata");
        let data = if cfg!(target_os = "macos") {
            data.join("Library").join("Application Support")
        } else {
            data
        };
        data.join("nemo").join("models").join("ner")
    }

    /// Where `nemo` looks for the OCR model with the environment of [`Self::nemo`].
    #[cfg(feature = "ocr")]
    fn ocr_model_dir(&self) -> PathBuf {
        self.model_dir_of("ocr")
    }

    #[cfg(feature = "ocr")]
    fn model_dir_of(&self, name: &str) -> PathBuf {
        let data = self.path("userdata");
        let data = if cfg!(target_os = "macos") {
            data.join("Library").join("Application Support")
        } else {
            data
        };
        data.join("nemo").join("models").join(name)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/input")
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("dir");
    for entry in fs::read_dir(from).expect("read dir").filter_map(Result::ok) {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy");
        }
    }
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("exit code")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn processing_the_fixtures_matches_the_snapshot() {
    let s = Sandbox::new();
    copy_dir(&fixtures(), &s.path("docs"));
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));

    let mut combined = String::new();
    for name in [
        "clientes.md",
        "config.md",
        "contrato.md",
        "informe-medico.md",
        "notas/sin-datos.md",
        "report.md",
    ] {
        combined.push_str(&format!(
            "===== {name} =====\n{}\n",
            s.read(&format!("anon/{name}"))
        ));
    }
    // The date and the version change on every run and every release; the
    // NER and OCR lines depend on the build (their values have their own tests).
    let filters = vec![
        (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2} UTC", "[DATE]"),
        (r"Version: \d+\.\d+\.\d+\S*", "Version: [VERSION]"),
        (r"NER: .*", "NER: [STATE]"),
        (r"OCR: .*", "OCR: [STATE]"),
    ];
    insta::with_settings!({filters => filters}, {
        insta::assert_snapshot!(combined);
    });
}

#[test]
fn the_report_never_contains_fixture_values() {
    let s = Sandbox::new();
    copy_dir(&fixtures(), &s.path("docs"));
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    let report = s.read("anon/report.md");
    for value in FIXTURE_VALUES {
        assert!(!report.contains(value), "report leaks {value:?}");
    }
    let terminal = format!("{}{}", String::from_utf8_lossy(&out.stdout), stderr(&out));
    for value in FIXTURE_VALUES {
        assert!(!terminal.contains(value), "terminal leaks {value:?}");
    }
}

#[test]
fn outputs_never_contain_replaceable_fixture_values() {
    let s = Sandbox::new();
    copy_dir(&fixtures(), &s.path("docs"));
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    // Values with a label or a checksum must always be replaced; uncertain
    // names (Zorbaldo, Quirtelo, Marta) are left for review on purpose.
    let replaced = [
        "Laura",
        "Ferzogui",
        "12345678Z",
        "87654321X",
        "B12345674",
        "612 345 678",
        "12/03/1971",
        "00123456",
        "angina",
        "Moreno",
        "Ribas",
        "Navarro",
        "ES82",
        "example.com",
        "Inventada123",
        "Pérez",
    ];
    for name in [
        "clientes.md",
        "config.md",
        "contrato.md",
        "informe-medico.md",
    ] {
        let text = s.read(&format!("anon/{name}"));
        for value in replaced {
            assert!(!text.contains(value), "{name} leaks {value:?}");
        }
    }
}

#[test]
fn verbose_progress_shows_files_but_no_values() {
    let s = Sandbox::new();
    copy_dir(&fixtures(), &s.path("docs"));
    let out = s.nemo(&[
        "process",
        "--input",
        "docs",
        "--output",
        "anon",
        "--verbose",
    ]);
    assert_eq!(code(&out), 0);
    let err = stderr(&out);
    assert!(err.contains("[1/5] docs/clientes.csv"), "{err}");
    for value in FIXTURE_VALUES {
        assert!(!err.contains(value), "verbose output leaks {value:?}");
    }
}

#[test]
fn single_file_to_an_exact_markdown_path() {
    let s = Sandbox::new();
    s.write("contrato.txt", "Firmado por Laura García.".as_bytes());
    let out = s.nemo(&[
        "process",
        "--input",
        "contrato.txt",
        "--output",
        "contrato.anon.md",
    ]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(s.read("contrato.anon.md"), "Firmado por [PERSON_01].\n");
    assert!(s.path("contrato.anon.report.md").exists());
}

#[test]
fn failed_files_give_exit_code_2_and_the_run_continues() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"hola");
    s.write("docs/roto.docx", b"not a zip");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 2);
    assert!(s.path("anon/a.md").exists());
    assert!(
        s.read("anon/report.md")
            .contains("docs/roto.docx: corrupt or unreadable docx file")
    );
}

#[test]
fn pdfs_are_extracted_in_a_worker_process() {
    let s = Sandbox::new();
    s.write(
        "docs/carta.pdf",
        &pdf(&["Paciente: Laura Garcia", "DNI 12345678Z"]),
    );
    s.write("docs/escaneo.pdf", &pdf(&[]));
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    // The scanned PDF needs OCR, so the run completes with problems.
    assert_eq!(code(&out), 2, "stderr: {}", stderr(&out));
    let carta = s.read("anon/carta.md");
    assert!(
        carta.contains("[PERSON_01]") && carta.contains("[DNI_01]"),
        "{carta}"
    );
    assert!(!s.path("anon/escaneo.md").exists());
    assert!(
        s.read("anon/report.md")
            .contains("docs/escaneo.pdf: PDF without text, needs OCR.")
    );
}

#[test]
fn existing_output_needs_force() {
    let s = Sandbox::new();
    s.write("a.txt", b"hola");
    s.write("anon/old.md", b"x");
    let out = s.nemo(&["process", "--input", "a.txt", "--output", "anon"]);
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("--force"), "{}", stderr(&out));
    let out = s.nemo(&["process", "--input", "a.txt", "--output", "anon", "--force"]);
    assert_eq!(code(&out), 0);
}

#[test]
fn markdown_output_with_a_directory_is_rejected() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"hola");
    let out = s.nemo(&["process", "--input", "docs", "--output", "out.md"]);
    assert_eq!(code(&out), 1);
}

#[test]
fn a_document_output_file_needs_keep_format() {
    let s = Sandbox::new();
    s.write("a.docx", b"not read");
    let out = s.nemo(&["process", "--input", "a.docx", "--output", "a.anon.docx"]);
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("--keep-format"), "{}", stderr(&out));
    assert!(!s.path("a.anon.docx").exists());
}

#[test]
fn an_output_that_is_the_input_is_rejected_even_with_force() {
    let s = Sandbox::new();
    s.write("a.md", b"Laura Ferzogui");
    let out = s.nemo(&["process", "--input", "a.md", "--output", "a.md", "--force"]);
    assert_eq!(code(&out), 1);
    assert_eq!(s.read("a.md"), "Laura Ferzogui");
}

#[test]
fn keep_format_writes_other_formats_as_markdown_and_says_so_in_the_report() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"DNI 12345678Z");
    let out = s.nemo(&[
        "process",
        "--input",
        "docs",
        "--output",
        "anon",
        "--keep-format",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = s.read("anon/a.md");
    assert!(
        !text.contains("12345678Z") && text.contains("_01]"),
        "{text}"
    );
    assert!(s.read("anon/report.md").contains("--keep-format"));
}

/// An .odt with a body paragraph, a header and a footnote, each holding an
/// invented value.
fn odt_fixture() -> Vec<u8> {
    use std::io::Write;
    const NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0""#;
    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-content {NS}><office:body><office:text><text:h text:outline-level="1">Contrato</text:h><text:p>Firmado por Laura Ferzogui, DNI 12345678Z.<text:note text:note-class="footnote"><text:note-citation>1</text:note-citation><text:note-body><text:p>Testigo con DNI 87654321X.</text:p></text:note-body></text:note></text:p></office:text></office:body></office:document-content>"#
    );
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-styles {NS}><office:master-styles><style:master-page style:name="Standard"><style:header><text:p>Expediente del DNI 11111111H</text:p></style:header></style:master-page></office:master-styles></office:document-styles>"#
    );
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in [
        ("mimetype", "application/vnd.oasis.opendocument.text"),
        ("content.xml", content.as_str()),
        ("styles.xml", styles.as_str()),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .expect("start");
        zip.write_all(data.as_bytes()).expect("write");
    }
    zip.finish().expect("finish").into_inner()
}

#[test]
fn an_odt_is_written_as_markdown_with_its_values_replaced() {
    let s = Sandbox::new();
    s.write("docs/contrato.odt", &odt_fixture());
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = s.read("anon/contrato.md");
    for value in ["Laura", "Ferzogui", "12345678Z", "87654321X", "11111111H"] {
        assert!(!text.contains(value), "{value:?} in {text}");
    }
    assert!(text.starts_with("# Contrato\n"), "{text}");
    assert!(text.contains("## Header\n"), "{text}");
    assert!(text.contains("## Footnotes\n"), "{text}");
    assert!(text.contains("[DNI_03]"), "{text}");
    let report = s.read("anon/report.md");
    assert!(report.contains("contrato.odt"), "{report}");
    assert!(!report.contains("Ferzogui") && !report.contains("12345678Z"));
}

#[test]
fn keep_format_writes_an_odt_as_an_odt() {
    let s = Sandbox::new();
    s.write("docs/contrato.odt", &odt_fixture());
    let out = s.nemo(&[
        "process",
        "--input",
        "docs",
        "--output",
        "anon",
        "--keep-format",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(!s.path("anon/contrato.md").exists());
    let bytes = fs::read(s.path("anon/contrato.odt")).expect("output");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.starts_with("PK"), "not a zip");
    assert!(s.read("anon/report.md").contains("--keep-format"));
}

#[test]
fn nested_output_is_rejected() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"hola");
    let out = s.nemo(&["process", "--input", "docs", "--output", "docs/anon"]);
    assert_eq!(code(&out), 1);
    assert!(!s.path("docs/anon").exists());
}

#[test]
fn bad_arguments_exit_with_1_and_version_with_0() {
    let s = Sandbox::new();
    assert_eq!(code(&s.nemo(&["process", "--output", "anon"])), 1);
    assert_eq!(code(&s.nemo(&["no-such-command"])), 1);
    let version = s.nemo(&["--version"]);
    assert_eq!(code(&version), 0);
    assert!(String::from_utf8_lossy(&version.stdout).starts_with("nemo "));
}

/// A minimal PDF with one page of Helvetica text, or no text at all.
fn pdf(lines: &[&str]) -> Vec<u8> {
    let mut stream = String::new();
    if !lines.is_empty() {
        stream.push_str("BT /F1 12 Tf 72 720 Td 14 TL ");
        for line in lines {
            stream.push_str(&format!("({line}) Tj T* "));
        }
        stream.push_str("ET");
    }
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
    ];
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

#[test]
fn a_report_that_would_replace_an_input_is_explained() {
    let s = Sandbox::new();
    s.write("out.report.md", b"original document");
    let out = s.nemo(&[
        "process",
        "--input",
        "out.report.md",
        "--output",
        "out.md",
        "--force",
    ]);
    assert_eq!(code(&out), 1);
    assert!(
        stderr(&out).contains("would replace the input"),
        "{}",
        stderr(&out)
    );
    assert_eq!(s.read("out.report.md"), "original document");
}

// --- Terms list -------------------------------------------------------------

#[test]
fn the_terms_list_protects_and_keeps_terms_and_reports_only_counts() {
    let s = Sandbox::new();
    s.write(
        "docs/a.txt",
        "Proyecto Zafiro con Laura García en Camino Real.".as_bytes(),
    );
    s.write(
        "terms.txt",
        "# invented\norganization: Proyecto Zafiro\nperson: Quílez Inexistente\nkeep: Camino Real\n"
            .as_bytes(),
    );
    let out = s.nemo(&[
        "process",
        "--input",
        "docs",
        "--output",
        "anon",
        "--terms",
        "terms.txt",
    ]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(
        s.read("anon/a.md"),
        "[ORG_01] con [PERSON_01] en Camino Real.\n"
    );
    let report = s.read("anon/report.md");
    assert!(report.contains("- Terms list: used\n"), "{report}");
    for row in [
        "| Terms found | 1 |",
        "| Terms not found | 1 |",
        "| Replaced by the list | 1 |",
        "| Left as is by the list | 1 |",
    ] {
        assert!(report.contains(row), "missing {row:?} in {report}");
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("Terms list: 1 found, 1 not found, 1 replaced, 1 left as is."),
        "{stdout}"
    );
    let shown = format!("{report}{stdout}{}", stderr(&out));
    for value in ["Zafiro", "Quílez", "terms.txt"] {
        assert!(!shown.contains(value), "leaks {value:?}");
    }
}

#[test]
fn without_terms_list_the_report_does_not_mention_it() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Sin datos.");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert!(!s.read("anon/report.md").contains("Terms list"));
    assert!(!String::from_utf8_lossy(&out.stdout).contains("Terms list"));
}

#[test]
fn an_invalid_terms_list_stops_before_writing_and_hides_the_value() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Texto.");
    s.write(
        "terms.txt",
        "person: Ana Zorbaldo\nZorbaldo Quílez\n".as_bytes(),
    );
    let out = s.nemo(&[
        "process",
        "--input",
        "docs",
        "--output",
        "anon",
        "--terms",
        "terms.txt",
    ]);
    assert_eq!(code(&out), 1);
    let err = stderr(&out);
    assert!(err.contains("line 2"), "{err}");
    assert!(!err.contains("Zorbaldo"), "{err}");
    assert!(!s.path("anon").exists());
}

#[test]
fn a_terms_list_cannot_be_inside_the_output_or_an_input() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Texto.");
    s.write("anon/terms.txt", b"keep: x1\n");
    let inside = s.nemo(&[
        "process",
        "--input",
        "docs",
        "--output",
        "anon",
        "--force",
        "--terms",
        "anon/terms.txt",
    ]);
    assert_eq!(code(&inside), 1);
    assert!(
        stderr(&inside).contains("inside --output"),
        "{}",
        stderr(&inside)
    );
    s.write("terms.txt", b"keep: x1\n");
    let as_input = s.nemo(&[
        "process",
        "--input",
        "terms.txt",
        "--output",
        "out",
        "--terms",
        "terms.txt",
    ]);
    assert_eq!(code(&as_input), 1);
    assert!(
        stderr(&as_input).contains("cannot be an input"),
        "{}",
        stderr(&as_input)
    );
}

#[test]
fn a_terms_list_inside_an_input_directory_is_not_processed() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "Ver Proyecto Zafiro.".as_bytes());
    s.write("docs/terms.txt", b"organization: Proyecto Zafiro\n");
    let out = s.nemo(&[
        "process",
        "--input",
        "docs",
        "--output",
        "anon",
        "--terms",
        "docs/terms.txt",
    ]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(s.read("anon/a.md"), "Ver [ORG_01].\n");
    assert!(!s.path("anon/terms.md").exists());
    assert!(!s.read("anon/report.md").contains("terms.txt"));
}

// --- NER activation ---------------------------------------------------------

/// Writes an installed model with a valid manifest whose files are not a
/// real model: it passes the cheap checks and fails when loaded.
#[cfg(feature = "ner")]
fn install_fake_model(s: &Sandbox, version: &str) {
    let dir = s.model_dir();
    fs::create_dir_all(&dir).expect("model dir");
    let model = b"not a model";
    let tokenizer = b"not a tokenizer";
    fs::write(dir.join("model.onnx"), model).expect("model");
    fs::write(dir.join("tokenizer.json"), tokenizer).expect("tokenizer");
    let hash = "0".repeat(64);
    let manifest = format!(
        r#"{{"format": 1, "version": "{version}", "labels": ["O", "B-PER", "I-PER"],
            "source": "Invented test model", "license": "Invented-1.0",
            "special_tokens": {{"bos": 0, "eos": 2, "pad": 1}},
            "files": {{
                "model.onnx": {{"sha256": "{hash}", "size": {}}},
                "tokenizer.json": {{"sha256": "{hash}", "size": {}}}
            }}}}"#,
        model.len(),
        tokenizer.len()
    );
    fs::write(dir.join("manifest.json"), manifest).expect("manifest");
}

#[cfg(feature = "ner")]
fn hint_lines(output: &Output) -> usize {
    stderr(output)
        .lines()
        .filter(|line| line.contains("nemo model install"))
        .count()
}

#[cfg(feature = "ner")]
#[test]
fn without_a_model_ner_is_off_and_one_line_says_how_to_install_it() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "Firmado por Laura García.".as_bytes());
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(hint_lines(&out), 1, "stderr: {}", stderr(&out));
    assert!(
        stderr(&out).contains("no NER model installed"),
        "stderr: {}",
        stderr(&out)
    );
    let report = s.read("anon/report.md");
    assert!(
        report.contains("\n- NER: off (no model installed)\n"),
        "{report}"
    );
    assert_eq!(s.read("anon/a.md"), "Firmado por [PERSON_01].\n");
}

#[cfg(feature = "ner")]
#[test]
fn no_ner_turns_it_off_without_the_install_hint() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Nothing here.");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon", "--no-ner"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(hint_lines(&out), 0, "stderr: {}", stderr(&out));
    let report = s.read("anon/report.md");
    assert!(report.contains("\n- NER: off (--no-ner)\n"), "{report}");
    assert!(report.contains("- Options: --no-ner\n"), "{report}");
}

#[cfg(feature = "ner")]
#[test]
fn a_damaged_model_aborts_with_code_1_and_writes_nothing() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Nothing here.");
    fs::create_dir_all(s.model_dir()).expect("model dir");
    fs::write(s.model_dir().join("manifest.json"), "{").expect("manifest");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 1, "stderr: {}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("the NER model is damaged or incompatible"),
        "{err}"
    );
    assert!(
        err.contains("reinstall it with `nemo model install`"),
        "{err}"
    );
    assert!(!s.path("anon").exists());
}

#[cfg(feature = "ner")]
#[test]
fn an_incompatible_model_aborts_with_code_1() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Nothing here.");
    fs::create_dir_all(s.model_dir()).expect("model dir");
    fs::write(s.model_dir().join("manifest.json"), r#"{"format": 99}"#).expect("manifest");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 1, "stderr: {}", stderr(&out));
    assert!(
        stderr(&out).contains("the NER model is damaged or incompatible"),
        "stderr: {}",
        stderr(&out)
    );
}

#[cfg(feature = "ner")]
#[test]
fn a_model_that_fails_to_load_aborts_with_code_1() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Nothing here.");
    install_fake_model(&s, "7");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 1, "stderr: {}", stderr(&out));
    assert!(!s.path("anon").exists());
}

#[cfg(feature = "ner")]
#[test]
fn no_ner_ignores_a_damaged_model() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Nothing here.");
    fs::create_dir_all(s.model_dir()).expect("model dir");
    fs::write(s.model_dir().join("manifest.json"), "{").expect("manifest");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon", "--no-ner"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
}

#[cfg(feature = "ner")]
#[test]
fn the_model_is_not_loaded_when_no_file_can_be_analyzed() {
    let s = Sandbox::new();
    s.write("docs/photo.png", b"not text");
    install_fake_model(&s, "7");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    // Loading the fake model would exit with 1.
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    let report = s.read("anon/report.md");
    assert!(report.contains("\n- NER: on (model 7)\n"), "{report}");
}

#[test]
fn process_help_lists_no_ner() {
    let out = Sandbox::new().nemo(&["process", "--help"]);
    assert_eq!(code(&out), 0);
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("--no-ner"), "{help}");
}

/// With the real model, copied from `NEMO_NER_MODEL_DIR` into the sandbox.
#[cfg(feature = "ner")]
#[test]
#[ignore = "needs the real model: set NEMO_NER_MODEL_DIR"]
fn with_the_real_model_ner_is_on_and_finds_people() {
    let Some(source) = std::env::var_os("NEMO_NER_MODEL_DIR").map(PathBuf::from) else {
        eprintln!("skipped: NEMO_NER_MODEL_DIR is not set");
        return;
    };
    let s = Sandbox::new();
    copy_dir(&source, &s.model_dir());
    s.write(
        "docs/a.txt",
        "Ayer por la tarde, la abogada Marta Vilaró Esteve presentó el recurso.".as_bytes(),
    );
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(
        s.read("anon/a.md"),
        "Ayer por la tarde, la abogada [PERSON_01] presentó el recurso.\n"
    );
    assert!(s.read("anon/report.md").contains("\n- NER: on (model "));
}

// --- OCR activation ---------------------------------------------------------

/// Lines on stderr that suggest installing the OCR model.
fn ocr_hint_lines(output: &Output) -> usize {
    stderr(output)
        .lines()
        .filter(|line| line.contains("nemo model install ocr"))
        .count()
}

/// Writes an installed OCR model with a valid manifest whose files are not a
/// real model: it passes the cheap checks and fails when loaded.
#[cfg(feature = "ocr")]
fn install_fake_ocr_model(s: &Sandbox, version: &str) {
    let dir = s.ocr_model_dir();
    fs::create_dir_all(&dir).expect("model dir");
    let hash = "0".repeat(64);
    let mut files = Vec::new();
    for name in ["det.onnx", "rec.onnx", "dict.txt"] {
        let content = b"not a model";
        fs::write(dir.join(name), content).expect("model file");
        files.push(format!(
            r#""{name}": {{"sha256": "{hash}", "size": {}}}"#,
            content.len()
        ));
    }
    let manifest = format!(
        r#"{{"format": 1, "model": "ocr", "version": "{version}",
            "source": "Invented test model", "license": "Invented-1.0",
            "files": {{{}}}}}"#,
        files.join(", ")
    );
    fs::write(dir.join("manifest.json"), manifest).expect("manifest");
}

#[test]
fn images_are_skipped_without_ocr_and_do_not_change_the_exit_code() {
    let s = Sandbox::new();
    s.write("docs/notes.txt", b"Nothing here.");
    for name in ["a.png", "b.jpg", "c.jpeg", "d.tif", "e.tiff"] {
        s.write(&format!("docs/{name}"), b"not an image");
    }
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    let report = s.read("anon/report.md");
    for name in ["a.png", "b.jpg", "c.jpeg", "d.tif", "e.tiff"] {
        assert!(
            report.contains(&format!("- docs/{name}: image (OCR not available)\n")),
            "{report}"
        );
    }
    // Only the text file and the report were written.
    let mut written: Vec<String> = fs::read_dir(s.path("anon"))
        .expect("output dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    written.sort();
    assert_eq!(written, ["notes.md", "report.md"]);
    #[cfg(feature = "ocr")]
    assert_eq!(ocr_hint_lines(&out), 1, "stderr: {}", stderr(&out));
}

#[test]
fn without_a_model_the_header_says_ocr_is_off() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Nothing here.");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    let report = s.read("anon/report.md");
    #[cfg(feature = "ocr")]
    assert!(
        report.contains("\n- OCR: off (no model installed)\n"),
        "{report}"
    );
    #[cfg(not(feature = "ocr"))]
    assert!(
        report.contains("\n- OCR: off (not available on this platform)\n"),
        "{report}"
    );
    // Nothing needed OCR, so no hint, and the OCR sections stay out of the report.
    assert_eq!(ocr_hint_lines(&out), 0, "stderr: {}", stderr(&out));
    assert!(!report.contains("Read with OCR"), "{report}");
    assert!(!report.contains("Files read with OCR"), "{report}");
}

#[test]
fn no_ocr_turns_it_off_and_is_listed_in_the_options() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Nothing here.");
    s.write("docs/a.png", b"not an image");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon", "--no-ocr"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    let report = s.read("anon/report.md");
    assert!(report.contains("\n- OCR: off (--no-ocr)\n"), "{report}");
    assert!(report.contains("- Options: --no-ocr\n"), "{report}");
    assert!(
        report.contains("docs/a.png: image (OCR not available)"),
        "{report}"
    );
    assert_eq!(ocr_hint_lines(&out), 0, "stderr: {}", stderr(&out));
}

#[test]
fn a_pdf_without_text_still_needs_ocr_with_exit_code_2_when_ocr_is_off() {
    let s = Sandbox::new();
    s.write("docs/escaneo.pdf", &pdf(&[]));
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon", "--no-ocr"]);
    assert_eq!(code(&out), 2, "stderr: {}", stderr(&out));
    assert_eq!(ocr_hint_lines(&out), 0, "stderr: {}", stderr(&out));
    let report = s.read("anon/report.md");
    assert!(
        report.contains("| docs/escaneo.pdf |  | needs OCR |"),
        "{report}"
    );
    assert!(!s.path("anon/escaneo.md").exists());

    // Without the flag and without a model it is the same, plus one hint.
    let s = Sandbox::new();
    s.write("docs/escaneo.pdf", &pdf(&[]));
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 2, "stderr: {}", stderr(&out));
    #[cfg(feature = "ocr")]
    assert_eq!(ocr_hint_lines(&out), 1, "stderr: {}", stderr(&out));
}

#[cfg(feature = "ocr")]
#[test]
fn a_damaged_ocr_model_aborts_with_code_1_and_writes_nothing() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Nothing here.");
    fs::create_dir_all(s.ocr_model_dir()).expect("model dir");
    fs::write(s.ocr_model_dir().join("manifest.json"), "{").expect("manifest");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 1, "stderr: {}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("the OCR model is damaged or incompatible"),
        "{err}"
    );
    assert!(
        err.contains("reinstall it with `nemo model install ocr`"),
        "{err}"
    );
    assert!(!s.path("anon").exists());

    let out = s.nemo(&["process", "--input", "docs", "--output", "anon", "--no-ocr"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
}

#[cfg(feature = "ocr")]
#[test]
fn a_model_that_fails_to_load_aborts_when_an_image_needs_it() {
    let s = Sandbox::new();
    s.write("docs/a.png", b"not an image");
    install_fake_ocr_model(&s, "7");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 1, "stderr: {}", stderr(&out));
    assert!(
        stderr(&out).contains("the OCR model is damaged or incompatible"),
        "stderr: {}",
        stderr(&out)
    );
}

#[cfg(feature = "ocr")]
#[test]
fn the_ocr_model_is_not_loaded_when_nothing_can_need_it() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Nothing here.");
    install_fake_ocr_model(&s, "7");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    // Loading the fake model would exit with 1.
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    let report = s.read("anon/report.md");
    assert!(report.contains("\n- OCR: on (model 7)\n"), "{report}");
    assert!(report.contains("| Read with OCR | 0 |"), "{report}");
    assert!(
        report.contains("### Files read with OCR\n\nNone.\n"),
        "{report}"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn a_pdf_with_text_does_not_load_the_ocr_model() {
    let s = Sandbox::new();
    s.write("docs/carta.pdf", &pdf(&["Paciente: Laura Garcia"]));
    install_fake_ocr_model(&s, "7");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert!(s.read("anon/carta.md").contains("[PERSON_01]"));
}

#[cfg(feature = "ocr")]
#[test]
fn a_scanned_pdf_with_a_model_that_cannot_load_fails_only_that_file() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Nothing here.");
    s.write("docs/escaneo.pdf", &pdf(&[]));
    install_fake_ocr_model(&s, "7");
    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 2, "stderr: {}", stderr(&out));
    let report = s.read("anon/report.md");
    assert!(
        report.contains("docs/escaneo.pdf: cannot load the OCR model"),
        "{report}"
    );
    assert!(s.path("anon/a.md").exists());
}

#[test]
fn process_help_lists_no_ocr() {
    let out = Sandbox::new().nemo(&["process", "--help"]);
    assert_eq!(code(&out), 0);
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("--no-ocr"), "{help}");
}

/// A one-page PDF that is a full-page JPEG, like a scanner makes.
#[cfg(feature = "ocr")]
fn scanned_pdf(jpeg: &[u8], width: u32, height: u32) -> Vec<u8> {
    let (w_pt, h_pt) = (
        f64::from(width) * 72.0 / 300.0,
        f64::from(height) * 72.0 / 300.0,
    );
    let content = format!("q {w_pt} 0 0 {h_pt} 0 0 cm /Im0 Do Q");
    let mut image = format!(
        "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} \
         /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
        jpeg.len()
    )
    .into_bytes();
    image.extend_from_slice(jpeg);
    image.extend_from_slice(b"\nendstream");
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w_pt} {h_pt}] /Contents 4 0 R \
             /Resources << /XObject << /Im0 5 0 R >> >> >>"
        )
        .into_bytes(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
        .into_bytes(),
        image,
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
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

/// With the real model, copied from `NEMO_OCR_MODEL_DIR` into the sandbox. The
/// scan is the invented report in `crates/core/tests/fixtures/ocr/report.jpg`.
#[cfg(feature = "ocr")]
#[test]
#[ignore = "needs the real model: set NEMO_OCR_MODEL_DIR"]
fn with_the_real_model_images_and_scanned_pdfs_are_read_and_anonymized() {
    let Some(source) = std::env::var_os("NEMO_OCR_MODEL_DIR").map(PathBuf::from) else {
        eprintln!("skipped: NEMO_OCR_MODEL_DIR is not set");
        return;
    };
    let jpeg = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/tests/fixtures/ocr/report.jpg"),
    )
    .expect("fixture");
    let s = Sandbox::new();
    copy_dir(&source, &s.ocr_model_dir());
    s.write("docs/informe.jpg", &jpeg);
    s.write("docs/scan.pdf", &scanned_pdf(&jpeg, 2480, 3508));
    s.write("docs/carta.pdf", &pdf(&["Texto normal sin datos."]));

    let out = s.nemo(&["process", "--input", "docs", "--output", "anon"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(ocr_hint_lines(&out), 0, "stderr: {}", stderr(&out));
    for name in ["informe.md", "scan.md"] {
        let text = s.read(&format!("anon/{name}"));
        assert!(text.contains("[DNI_01]"), "{name}: {text}");
        assert!(text.contains("[IBAN_01]"), "{name}: {text}");
        assert!(text.contains("[EMAIL_01]"), "{name}: {text}");
        for value in ["12345678Z", "ES91 2100", "nuria.ferrer@example.com"] {
            assert!(!text.contains(value), "{name} still has {value}");
        }
    }
    let report = s.read("anon/report.md");
    assert!(report.contains("\n- OCR: on (model "), "{report}");
    assert!(
        report.contains("| docs/informe.jpg | informe.md | ocr |"),
        "{report}"
    );
    assert!(
        report.contains("| docs/scan.pdf | scan.md | ocr |"),
        "{report}"
    );
    assert!(
        report.contains("| docs/carta.pdf | carta.md | ok |"),
        "{report}"
    );
    assert!(report.contains("| Read with OCR | 2 |"), "{report}");
    assert!(
        report.contains("- docs/scan.pdf: 1 page read with OCR."),
        "{report}"
    );
    // The recognized text never reaches the report.
    for value in ["Puigdom", "12345678Z", "nuria", "ES91"] {
        assert!(!report.contains(value), "report has {value}");
    }
}
