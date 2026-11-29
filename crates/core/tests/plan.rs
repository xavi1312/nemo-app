//! Input and output planning tests, on real temporary directories.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use nemo_core::{Plan, PlanError, plan};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A fresh canonical temp directory, removed on drop.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("nemo-plan-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).expect("sandbox");
        Self(dir.canonicalize().expect("canonical"))
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }

    fn file(&self, relative: &str) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(&path, b"x").expect("write");
        path
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(
    sandbox: &Sandbox,
    inputs: &[PathBuf],
    output: &str,
    force: bool,
) -> Result<Plan, PlanError> {
    plan(inputs, &sandbox.path(output), &sandbox.0, force)
}

/// `(relative input, output relative to the sandbox)` for every planned file.
fn pairs(sandbox: &Sandbox, plan: &Plan) -> Vec<(String, String)> {
    plan.files
        .iter()
        .map(|f| {
            (
                slash(&f.relative_input),
                slash(f.output.strip_prefix(&sandbox.0).expect("inside sandbox")),
            )
        })
        .collect()
}

fn slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[test]
fn single_file_into_a_directory() {
    let s = Sandbox::new();
    let input = s.file("contract.docx");
    let plan = run(&s, &[input], "anon", false).expect("plans");
    assert_eq!(
        pairs(&s, &plan),
        [("contract.docx".into(), "anon/contract.md".into())]
    );
    assert_eq!(plan.report_path, s.path("anon/report.md"));
}

#[test]
fn single_file_into_an_exact_markdown_file() {
    let s = Sandbox::new();
    let input = s.file("contract.docx");
    let plan = run(&s, &[input], "contract.anon.md", false).expect("plans");
    assert_eq!(
        pairs(&s, &plan),
        [("contract.docx".into(), "contract.anon.md".into())]
    );
    assert_eq!(plan.report_path, s.path("contract.anon.report.md"));
}

#[test]
fn markdown_output_needs_exactly_one_file() {
    let s = Sandbox::new();
    let a = s.file("a.txt");
    let b = s.file("b.txt");
    s.file("docs/c.txt");
    assert!(matches!(
        run(&s, &[a, b], "out.md", false),
        Err(PlanError::MarkdownOutputNeedsOneFile)
    ));
    assert!(matches!(
        run(&s, &[s.path("docs")], "out.md", false),
        Err(PlanError::MarkdownOutputNeedsOneFile)
    ));
}

#[test]
fn a_directory_is_mirrored() {
    let s = Sandbox::new();
    s.file("docs/a/contract.docx");
    s.file("docs/notes.txt");
    let plan = run(&s, &[s.path("docs")], "anon", false).expect("plans");
    assert_eq!(
        pairs(&s, &plan),
        [
            ("docs/a/contract.docx".into(), "anon/a/contract.md".into()),
            ("docs/notes.txt".into(), "anon/notes.md".into()),
        ]
    );
}

#[test]
fn several_directories_get_one_subfolder_each() {
    let s = Sandbox::new();
    s.file("docs/a.txt");
    s.file("reports/b.txt");
    let plan = run(&s, &[s.path("docs"), s.path("reports")], "anon", false).expect("plans");
    assert_eq!(
        pairs(&s, &plan),
        [
            ("docs/a.txt".into(), "anon/docs/a.md".into()),
            ("reports/b.txt".into(), "anon/reports/b.md".into()),
        ]
    );
}

#[test]
fn files_and_a_directory_can_be_mixed() {
    let s = Sandbox::new();
    let invoice = s.file("invoice.pdf");
    s.file("reports/q1.csv");
    let plan = run(&s, &[invoice, s.path("reports")], "anon", false).expect("plans");
    assert_eq!(
        pairs(&s, &plan),
        [
            ("invoice.pdf".into(), "anon/invoice.md".into()),
            ("reports/q1.csv".into(), "anon/q1.md".into()),
        ]
    );
}

#[test]
fn collisions_get_a_suffix_even_when_only_the_case_differs() {
    let s = Sandbox::new();
    s.file("docs/Contract.txt");
    s.file("docs/contract.docx");
    let plan = run(&s, &[s.path("docs")], "anon", false).expect("plans");
    assert_eq!(
        pairs(&s, &plan),
        [
            ("docs/Contract.txt".into(), "anon/Contract.md".into()),
            ("docs/contract.docx".into(), "anon/contract-2.md".into()),
        ]
    );
    assert_eq!(plan.files[0].renamed_from, None);
    assert_eq!(
        plan.files[1].renamed_from.as_deref().map(slash),
        Some("contract.md".into())
    );
}

#[test]
fn the_report_name_is_reserved() {
    let s = Sandbox::new();
    let input = s.file("report.txt");
    let plan = run(&s, &[input], "anon", false).expect("plans");
    assert_eq!(
        pairs(&s, &plan),
        [("report.txt".into(), "anon/report-2.md".into())]
    );
}

#[test]
fn hidden_files_and_folders_are_ignored() {
    let s = Sandbox::new();
    s.file("docs/.DS_Store");
    s.file("docs/.git/config");
    s.file("docs/a.txt");
    let plan = run(&s, &[s.path("docs")], "anon", false).expect("plans");
    assert_eq!(
        pairs(&s, &plan),
        [("docs/a.txt".into(), "anon/a.md".into())]
    );
}

#[test]
fn nested_output_and_input_are_rejected() {
    let s = Sandbox::new();
    s.file("docs/a.txt");
    assert!(matches!(
        run(&s, &[s.path("docs")], "docs/anon", false),
        Err(PlanError::Nested { .. })
    ));
    s.file("anon/inside.txt");
    assert!(matches!(
        run(&s, &[s.path("anon/inside.txt")], "anon", true),
        Err(PlanError::Nested { .. })
    ));
}

#[test]
fn a_non_empty_output_needs_force() {
    let s = Sandbox::new();
    let input = s.file("a.txt");
    s.file("anon/old.md");
    assert!(matches!(
        run(&s, std::slice::from_ref(&input), "anon", false),
        Err(PlanError::OutputNotEmpty { .. })
    ));
    assert!(run(&s, std::slice::from_ref(&input), "anon", true).is_ok());
    fs::create_dir_all(s.path("empty")).expect("dir");
    assert!(run(&s, &[input], "empty", false).is_ok());
}

#[test]
fn an_existing_markdown_output_needs_force() {
    let s = Sandbox::new();
    let input = s.file("a.txt");
    s.file("out.md");
    assert!(matches!(
        run(&s, std::slice::from_ref(&input), "out.md", false),
        Err(PlanError::OutputNotEmpty { .. })
    ));
    assert!(run(&s, &[input], "out.md", true).is_ok());
}

#[test]
fn missing_inputs_are_rejected() {
    let s = Sandbox::new();
    assert!(matches!(
        run(&s, &[s.path("nope.txt")], "anon", false),
        Err(PlanError::InputNotFound { .. })
    ));
    assert!(matches!(
        run(&s, &[], "anon", false),
        Err(PlanError::NoInputs)
    ));
}

#[test]
fn inputs_outside_the_base_are_shown_relative_without_the_home() {
    let s = Sandbox::new();
    let input = s.file("far/away/a.txt");
    let base = s.path("here");
    fs::create_dir_all(&base).expect("dir");
    let plan = plan(&[input], &s.path("anon"), &base, false).expect("plans");
    assert_eq!(slash(&plan.files[0].relative_input), "../far/away/a.txt");
}

#[test]
fn an_input_that_is_the_report_path_is_rejected() {
    // With --force, writing the report would destroy this input.
    let s = Sandbox::new();
    let input = s.file("out.report.md");
    assert!(matches!(
        run(&s, &[input], "out.md", true),
        Err(PlanError::ReportWouldReplaceInput { .. })
    ));
}
