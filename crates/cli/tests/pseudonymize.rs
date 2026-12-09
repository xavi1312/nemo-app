//! End-to-end tests of `process --pseudonymize` and `revert`. Every value is
//! invented. The password always comes from NEMO_PASSWORD: the interactive
//! prompt needs a terminal.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
const PASSWORD: &str = "una frase de prueba inventada";

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("nemo-pseudo-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).expect("sandbox");
        Self(dir.canonicalize().expect("canonical"))
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }

    fn write(&self, relative: &str, content: &str) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, content).expect("write");
    }

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.path(relative)).expect("read")
    }

    fn nemo(&self, password: Option<&str>, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nemo"));
        // The user data directory is inside the sandbox: no installed model.
        let data = self.0.join("userdata");
        command
            .args(args)
            .current_dir(&self.0)
            .env("HOME", &data)
            .env("XDG_DATA_HOME", &data)
            .env("LOCALAPPDATA", &data)
            .env_remove("NEMO_PASSWORD");
        if let Some(password) = password {
            command.env("NEMO_PASSWORD", password);
        }
        command.output().expect("runs nemo")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("exit code")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn fixture(name: &str) -> String {
    fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/input")
            .join(name),
    )
    .expect("fixture")
}

fn pseudonymize(s: &Sandbox, input: &str, output: &str) -> Output {
    s.nemo(
        Some(PASSWORD),
        &[
            "process",
            "--input",
            input,
            "--output",
            output,
            "--pseudonymize",
            "--map",
            "secret.map",
        ],
    )
}

#[test]
fn process_then_revert_gives_back_the_original_text() {
    let s = Sandbox::new();
    s.write("docs/informe-medico.txt", &fixture("informe-medico.txt"));
    s.write("docs/contrato.md", &fixture("contrato.md"));
    let out = pseudonymize(&s, "docs", "anon");
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert!(!s.read("anon/informe-medico.md").contains("Ferzogui"));

    let out = s.nemo(
        Some(PASSWORD),
        &["revert", "--map", "secret.map", "--input", "anon"],
    );
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(
        s.read("anon/informe-medico.reverted.md"),
        fixture("informe-medico.txt")
    );
    assert_eq!(s.read("anon/contrato.reverted.md"), fixture("contrato.md"));
}

#[test]
fn a_second_run_with_the_same_map_keeps_the_tokens() {
    let s = Sandbox::new();
    s.write("first/a.txt", "Firmado por Laura García.");
    s.write("second/b.txt", "Pagado por Juan Pérez a Laura García.");
    assert_eq!(code(&pseudonymize(&s, "first", "anon1")), 0);
    let out = pseudonymize(&s, "second", "anon2");
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(s.read("anon1/a.md"), "Firmado por [PERSON_01].\n");
    assert_eq!(
        s.read("anon2/b.md"),
        "Pagado por [PERSON_02] a [PERSON_01].\n"
    );
}

#[test]
fn the_map_never_holds_values_in_clear_text_and_the_report_hides_its_path() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "Firmado por Laura García, DNI 12345678Z.");
    assert_eq!(code(&pseudonymize(&s, "docs", "anon")), 0);
    let map = fs::read(s.path("secret.map")).expect("map");
    for value in ["Laura", "García", "12345678Z"] {
        assert!(
            !map.windows(value.len()).any(|w| w == value.as_bytes()),
            "map leaks {value}"
        );
    }
    let report = s.read("anon/report.md");
    assert!(
        report.contains("- Mode: pseudonymize (map used)"),
        "{report}"
    );
    assert!(!report.contains("secret.map"));
}

#[test]
fn a_wrong_password_stops_before_writing_anything() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "Firmado por Laura García.");
    assert_eq!(code(&pseudonymize(&s, "docs", "anon")), 0);
    let out = s.nemo(
        Some("otra"),
        &[
            "process",
            "--input",
            "docs",
            "--output",
            "anon2",
            "--pseudonymize",
            "--map",
            "secret.map",
        ],
    );
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("wrong password"), "{}", stderr(&out));
    assert!(!s.path("anon2").exists());
}

#[test]
fn pseudonymize_and_map_need_each_other() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "hola");
    let only_flag = s.nemo(
        Some(PASSWORD),
        &[
            "process",
            "--input",
            "docs",
            "--output",
            "anon",
            "--pseudonymize",
        ],
    );
    assert_eq!(code(&only_flag), 1);
    let only_map = s.nemo(
        Some(PASSWORD),
        &[
            "process", "--input", "docs", "--output", "anon", "--map", "m.map",
        ],
    );
    assert_eq!(code(&only_map), 1);
}

#[test]
fn the_map_cannot_be_inside_the_output() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "hola");
    let out = s.nemo(
        Some(PASSWORD),
        &[
            "process",
            "--input",
            "docs",
            "--output",
            "anon",
            "--pseudonymize",
            "--map",
            "anon/secret.map",
        ],
    );
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("inside --output"), "{}", stderr(&out));
    assert!(!s.path("anon/secret.map").exists());
}

#[test]
fn an_empty_password_is_rejected() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "hola");
    let out = s.nemo(
        Some(""),
        &[
            "process",
            "--input",
            "docs",
            "--output",
            "anon",
            "--pseudonymize",
            "--map",
            "secret.map",
        ],
    );
    assert_eq!(code(&out), 1);
}

#[test]
fn revert_reports_unknown_tokens_without_values() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "Firmado por Laura García.");
    assert_eq!(code(&pseudonymize(&s, "docs", "anon")), 0);
    s.write("answer.md", "Según [PERSON_01], ver también [PERSON_07].");
    let out = s.nemo(
        Some(PASSWORD),
        &["revert", "--map", "secret.map", "--input", "answer.md"],
    );
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(
        s.read("answer.reverted.md"),
        "Según Laura García, ver también [PERSON_07]."
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("1 unknown token: [PERSON_07]"), "{stdout}");
    assert!(!stdout.contains("Laura"));
}

#[test]
fn revert_never_overwrites_and_skips_non_text_files() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "Firmado por Laura García.");
    assert_eq!(code(&pseudonymize(&s, "docs", "anon")), 0);
    s.write("answer.md", "[PERSON_01]");
    s.write("answer.reverted.md", "previous result");
    s.write("data.csv", "a,b");
    let out = s.nemo(
        Some(PASSWORD),
        &[
            "revert",
            "--map",
            "secret.map",
            "--input",
            "answer.md",
            "--input",
            "data.csv",
        ],
    );
    assert_eq!(code(&out), 2);
    assert_eq!(s.read("answer.reverted.md"), "previous result");
    assert!(
        stderr(&out).contains("never overwritten"),
        "{}",
        stderr(&out)
    );
    assert!(stderr(&out).contains("not a text file"), "{}", stderr(&out));
}

#[test]
fn revert_into_an_output_directory() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "Firmado por Laura García.");
    assert_eq!(code(&pseudonymize(&s, "docs", "anon")), 0);
    let out = s.nemo(
        Some(PASSWORD),
        &[
            "revert",
            "--map",
            "secret.map",
            "--input",
            "anon/a.md",
            "--output",
            "back",
        ],
    );
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(s.read("back/a.md"), "Firmado por Laura García.\n");
}

#[test]
fn a_map_in_use_by_another_run_is_refused() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "Firmado por Laura García.");
    s.write("secret.map.lock", "");
    let out = pseudonymize(&s, "docs", "anon");
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("in use"), "{}", stderr(&out));
    assert!(!s.path("anon").exists());
}

#[test]
fn the_lock_is_released_after_a_run() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "Firmado por Laura García.");
    assert_eq!(code(&pseudonymize(&s, "docs", "anon")), 0);
    assert!(!s.path("secret.map.lock").exists());
    // A second run can take the lock again.
    assert_eq!(code(&pseudonymize(&s, "docs", "anon2")), 0);
}

#[test]
fn the_map_cannot_be_an_input_or_the_report() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "hola");
    let as_input = s.nemo(
        Some(PASSWORD),
        &[
            "process",
            "--input",
            "docs",
            "--output",
            "anon",
            "--pseudonymize",
            "--map",
            "docs/a.txt",
        ],
    );
    assert_eq!(code(&as_input), 1);
    assert!(
        stderr(&as_input).contains("cannot be an input"),
        "{}",
        stderr(&as_input)
    );

    let as_report = s.nemo(
        Some(PASSWORD),
        &[
            "process",
            "--input",
            "docs/a.txt",
            "--output",
            "out.md",
            "--pseudonymize",
            "--map",
            "out.report.md",
        ],
    );
    assert_eq!(code(&as_report), 1);
    assert!(!s.path("out.md").exists());
}

#[test]
fn revert_with_a_missing_map_fails() {
    let s = Sandbox::new();
    s.write("answer.md", "[PERSON_01]");
    let out = s.nemo(
        Some(PASSWORD),
        &["revert", "--map", "nope.map", "--input", "answer.md"],
    );
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("not found"), "{}", stderr(&out));
    assert!(!s.path("answer.reverted.md").exists());
}
