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

    /// Runs `nemo` with `args`, from inside the sandbox.
    fn nemo(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_nemo"))
            .args(args)
            .current_dir(&self.0)
            .output()
            .expect("runs nemo")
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
    // The date and the version change on every run and every release.
    let filters = vec![
        (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2} UTC", "[DATE]"),
        (r"Version: \d+\.\d+\.\d+\S*", "Version: [VERSION]"),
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
