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
    // NER line depends on the build (its values have their own tests).
    let filters = vec![
        (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2} UTC", "[DATE]"),
        (r"Version: \d+\.\d+\.\d+\S*", "Version: [VERSION]"),
        (r"NER: .*", "NER: [STATE]"),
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
