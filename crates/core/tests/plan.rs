//! Input and output planning tests, on real temporary directories.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use nemo_core::{Format, OutputMode, Plan, PlanError, plan, plan_with_mode, rewritable};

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
        Err(PlanError::FileOutputNeedsOneFile)
    ));
    assert!(matches!(
        run(&s, &[s.path("docs")], "out.md", false),
        Err(PlanError::FileOutputNeedsOneFile)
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

/// True when the sandbox's file system ignores case, as on macOS and Windows.
fn case_insensitive(s: &Sandbox) -> bool {
    let probe = s.file("case-probe.txt");
    let other = s.path("CASE-PROBE.txt");
    let insensitive = other.exists();
    let _ = fs::remove_file(probe);
    insensitive
}

#[test]
fn a_single_output_that_is_the_input_is_rejected_even_with_force() {
    let s = Sandbox::new();
    let input = s.file("a.md");
    for force in [false, true] {
        assert!(matches!(
            run(&s, std::slice::from_ref(&input), "a.md", force),
            Err(PlanError::OutputIsInput { .. })
        ));
    }
    if case_insensitive(&s) {
        assert!(matches!(
            run(&s, std::slice::from_ref(&input), "A.md", true),
            Err(PlanError::OutputIsInput { .. })
        ));
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&input, s.path("link.md")).expect("symlink");
        assert!(matches!(
            run(&s, std::slice::from_ref(&input), "link.md", true),
            Err(PlanError::OutputIsInput { .. })
        ));
    }
    assert_eq!(fs::read(&input).expect("read"), b"x");
}

#[test]
fn an_output_inside_an_input_reached_through_another_case_is_rejected() {
    let s = Sandbox::new();
    s.file("docs/a.txt");
    if !case_insensitive(&s) {
        return;
    }
    assert!(matches!(
        run(&s, &[s.path("docs")], "DOCS/anon", true),
        Err(PlanError::Nested { .. })
    ));
    s.file("anon/inside.txt");
    assert!(matches!(
        run(&s, &[s.path("anon/inside.txt")], "ANON", true),
        Err(PlanError::Nested { .. })
    ));
}

#[test]
fn a_report_that_would_replace_an_input_through_another_case_is_rejected() {
    let s = Sandbox::new();
    let input = s.file("out.report.md");
    if !case_insensitive(&s) {
        return;
    }
    assert!(matches!(
        run(&s, &[input], "OUT.md", true),
        Err(PlanError::ReportWouldReplaceInput { .. })
    ));
}

#[test]
fn a_document_output_file_needs_keep_format() {
    let s = Sandbox::new();
    let input = s.file("contract.docx");
    assert!(matches!(
        run(&s, std::slice::from_ref(&input), "out.docx", false),
        Err(PlanError::OutputExtension { expected: "md" })
    ));
    assert!(matches!(
        run(&s, std::slice::from_ref(&input), "out.pdf", false),
        Err(PlanError::OutputExtension { expected: "md" })
    ));
    let kept = plan_with_mode(
        std::slice::from_ref(&input),
        &s.path("out.docx"),
        &s.0,
        false,
        OutputMode::KeepFormat,
    );
    if rewritable(Format::Docx) {
        let kept = kept.expect("plans");
        assert!(kept.files[0].keep_format);
        assert_eq!(kept.files[0].output, s.path("out.docx"));
    } else {
        assert!(matches!(
            kept,
            Err(PlanError::OutputExtension { expected: "md" })
        ));
    }
    // An input that cannot keep its format still needs `.md`.
    let text = s.file("notes.txt");
    assert!(matches!(
        plan_with_mode(
            &[text],
            &s.path("out.docx"),
            &s.0,
            false,
            OutputMode::KeepFormat
        ),
        Err(PlanError::OutputExtension { expected: "md" })
    ));
}

#[test]
fn keep_format_keeps_the_extension_of_rewritable_files_only() {
    let s = Sandbox::new();
    s.file("docs/a.docx");
    s.file("docs/b.txt");
    s.file("docs/c.pdf");
    s.file("docs/d.xlsx");
    let plan = plan_with_mode(
        &[s.path("docs")],
        &s.path("anon"),
        &s.0,
        false,
        OutputMode::KeepFormat,
    )
    .expect("plans");
    let outputs: Vec<(String, bool)> = plan
        .files
        .iter()
        .map(|f| (slash(&f.relative_output), f.keep_format))
        .collect();
    let docx = if rewritable(Format::Docx) {
        "a.docx"
    } else {
        "a.md"
    };
    let pdf = if rewritable(Format::Pdf) {
        "c.pdf"
    } else {
        "c.md"
    };
    assert_eq!(
        outputs,
        vec![
            (docx.to_owned(), rewritable(Format::Docx)),
            ("b.md".to_owned(), false),
            (pdf.to_owned(), rewritable(Format::Pdf)),
            ("d.md".to_owned(), false),
        ]
    );
    // The Markdown mode is unchanged.
    let markdown =
        nemo_core::plan(&[s.path("docs")], &s.path("anon2"), &s.0, false).expect("plans");
    assert!(markdown.files.iter().all(|f| !f.keep_format));
    assert!(
        markdown
            .files
            .iter()
            .all(|f| f.relative_output.extension().is_some_and(|e| e == "md"))
    );
}

#[test]
fn collision_suffixes_keep_the_output_extension() {
    let s = Sandbox::new();
    if !rewritable(Format::Docx) {
        return;
    }
    s.file("x/Contract.docx");
    s.file("y/contract.docx");
    let plan = plan_with_mode(
        &[s.path("x/Contract.docx"), s.path("y/contract.docx")],
        &s.path("anon"),
        &s.0,
        false,
        OutputMode::KeepFormat,
    )
    .expect("plans");
    let outputs: Vec<String> = plan
        .files
        .iter()
        .map(|f| slash(&f.relative_output))
        .collect();
    assert_eq!(outputs, vec!["Contract.docx", "contract-2.docx"]);
}

#[test]
fn keep_format_pdfs_are_planned_as_pdf_with_a_markdown_name_in_reserve() {
    let s = Sandbox::new();
    s.file("docs/a.pdf");
    s.file("docs/b.txt");
    s.file("docs/c.docx");
    let plan = plan_with_mode(
        &[s.path("docs")],
        &s.path("anon"),
        &s.0,
        false,
        OutputMode::KeepFormat,
    )
    .expect("plans");
    assert!(rewritable(Format::Pdf));
    let a = &plan.files[0];
    assert_eq!(slash(&a.relative_output), "a.pdf");
    assert!(a.keep_format);
    let fallback = a
        .fallback
        .as_ref()
        .expect("a keep-format pdf has a fallback");
    assert_eq!(slash(&fallback.relative_output), "a.md");
    assert_eq!(fallback.output, s.path("anon/a.md"));
    assert_eq!(fallback.renamed_from, None);
    // Only PDFs can end up as Markdown after planning.
    assert!(plan.files[1..].iter().all(|f| f.fallback.is_none()));
    // The Markdown mode is unchanged: no fallback anywhere.
    let markdown =
        nemo_core::plan(&[s.path("docs")], &s.path("anon2"), &s.0, false).expect("plans");
    assert!(markdown.files.iter().all(|f| f.fallback.is_none()));
}

#[test]
fn the_markdown_name_of_a_pdf_never_takes_a_name_another_output_has() {
    let s = Sandbox::new();
    s.file("docs/a.pdf");
    s.file("docs/A.md");
    s.file("docs/b.pdf");
    s.file("docs/c.pdf");
    s.file("docs/c.md");
    s.file("docs/c-2.md");
    s.file("docs/report.pdf");
    let plan = plan_with_mode(
        &[s.path("docs")],
        &s.path("anon"),
        &s.0,
        false,
        OutputMode::KeepFormat,
    )
    .expect("plans");
    let names: Vec<(String, Option<String>, Option<String>)> = plan
        .files
        .iter()
        .map(|f| {
            (
                slash(&f.relative_output),
                f.fallback.as_ref().map(|p| slash(&p.relative_output)),
                f.fallback
                    .as_ref()
                    .and_then(|p| p.renamed_from.as_deref().map(slash)),
            )
        })
        .collect();
    let some = |text: &str| Some(text.to_owned());
    // The planned outputs are what they always were; only the reserve moves.
    assert_eq!(
        names,
        vec![
            ("A.md".to_owned(), None, None),
            ("a.pdf".to_owned(), some("a-2.md"), some("a.md")),
            ("b.pdf".to_owned(), some("b.md"), None),
            ("c-2.md".to_owned(), None, None),
            ("c.md".to_owned(), None, None),
            ("c.pdf".to_owned(), some("c-3.md"), some("c.md")),
            // `report.md` is the name of the report.
            (
                "report.pdf".to_owned(),
                some("report-2.md"),
                some("report.md")
            ),
        ]
    );
}

#[test]
fn a_renamed_pdf_keeps_its_collision_in_its_markdown_name() {
    let s = Sandbox::new();
    let first = s.file("one/note.pdf");
    let second = s.file("two/note.pdf");
    let plan = plan_with_mode(
        &[first, second],
        &s.path("anon"),
        &s.0,
        false,
        OutputMode::KeepFormat,
    )
    .expect("plans");
    let second = &plan.files[1];
    assert_eq!(slash(&second.relative_output), "note-2.pdf");
    assert!(second.renamed_from.is_some());
    let fallback = second.fallback.as_ref().expect("fallback");
    assert_eq!(slash(&fallback.relative_output), "note-2.md");
    assert_eq!(
        fallback.renamed_from.as_deref().map(slash),
        Some("note.md".to_owned())
    );
}

#[test]
fn a_single_pdf_file_output_reserves_the_same_name_as_markdown() {
    let s = Sandbox::new();
    let input = s.file("contract.pdf");
    let plan = plan_with_mode(
        std::slice::from_ref(&input),
        &s.path("out/contract.anon.pdf"),
        &s.0,
        false,
        OutputMode::KeepFormat,
    )
    .expect("plans");
    let file = &plan.files[0];
    assert_eq!(file.output, s.path("out/contract.anon.pdf"));
    let fallback = file.fallback.as_ref().expect("fallback");
    assert_eq!(fallback.output, s.path("out/contract.anon.md"));
    assert_eq!(slash(&fallback.relative_output), "contract.anon.md");
    assert_eq!(fallback.renamed_from, None);
    // The report keeps its name.
    assert_eq!(plan.report_path, s.path("out/contract.anon.report.md"));
}

#[test]
fn a_single_pdf_output_is_refused_when_its_markdown_name_exists_unless_forced() {
    let s = Sandbox::new();
    let input = s.file("contract.pdf");
    s.file("out/contract.anon.md");
    let attempt = |force| {
        plan_with_mode(
            std::slice::from_ref(&input),
            &s.path("out/contract.anon.pdf"),
            &s.0,
            force,
            OutputMode::KeepFormat,
        )
    };
    let err = attempt(false).expect_err("refused");
    let PlanError::MarkdownNameTaken { path } = &err else {
        panic!("expected MarkdownNameTaken, got {err:?}");
    };
    assert_eq!(path, &s.path("out/contract.anon.md"));
    // It says what that name is for, and never shows content.
    let message = err.to_string();
    assert!(message.contains("contract.anon.md"), "{message}");
    assert!(
        message.contains("written as Markdown") && message.contains("keep its format"),
        "{message}"
    );
    assert!(attempt(true).is_ok());
}
