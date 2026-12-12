//! How a run writes PDFs with `--keep-format`: which ones are redacted, which
//! ones come out as Markdown and with which name, and what reaches the map.
//! The PDF redactor is injected, so these tests do not depend on how the
//! redaction itself is done. Every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use nemo_core::{
    BLACKED_OUT_MARK, CancellationToken, Category, Detector, Extracted, FileReport, FileStatus,
    MarkdownReason, NoProgress, OutputMode, PdfJob, PdfOutcome, PdfRedactError, Plan, RedactError,
    RedactedPdf, Removed, Report, RunError, TokenMap, analyze_plan, apply_plan_with, extract_file,
    plan_with_mode, run_with,
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("nemo-kfpdf-{}-{n}", std::process::id()));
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

    fn read(&self, relative: &str) -> Vec<u8> {
        fs::read(self.path(relative)).expect("read output")
    }

    /// Names in a directory of the sandbox, sorted.
    fn names(&self, relative: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.path(relative))
            .expect("dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A minimal PDF with one page per entry, each with the given lines of text.
fn pdf(pages: &[&[&str]]) -> Vec<u8> {
    let page_count = pages.len();
    let font_id = 3 + 2 * page_count;
    let mut objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {page_count} >>",
            (0..page_count)
                .map(|i| format!("{} 0 R", 3 + 2 * i))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    ];
    for (i, lines) in pages.iter().enumerate() {
        let content_id = 4 + 2 * i;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_id} 0 R \
             /Resources << /Font << /F1 {font_id} 0 R >> >> >>"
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
    let mut out: Vec<u8> = b"%PDF-1.4\n".to_vec();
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

/// A PDF with a valid DNI and a DNI with a wrong letter (an uncertain value).
fn pdf_with_id() -> Vec<u8> {
    pdf(&[&["Titular: DNI 12345678Z", "Otro: DNI 12345678A"]])
}

/// What an injected redactor was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asked {
    original: PathBuf,
    text: String,
    values: Vec<String>,
}

type Answer = Box<dyn Fn(&PdfJob<'_>) -> Result<PdfOutcome, PdfRedactError> + Sync>;

/// A redactor that records its jobs and answers with `answer`.
struct Recording {
    jobs: Mutex<Vec<Asked>>,
    answer: Answer,
}

impl Recording {
    fn new(
        answer: impl Fn(&PdfJob<'_>) -> Result<PdfOutcome, PdfRedactError> + Sync + 'static,
    ) -> Self {
        Self {
            jobs: Mutex::new(Vec::new()),
            answer: Box::new(answer),
        }
    }

    fn redact(
        &self,
        job: &PdfJob<'_>,
        _: &CancellationToken,
    ) -> Result<PdfOutcome, PdfRedactError> {
        self.jobs.lock().expect("lock").push(Asked {
            original: job.original.to_path_buf(),
            text: job.text.to_owned(),
            values: job
                .values
                .iter()
                .map(|range| job.text[range.clone()].to_owned())
                .collect(),
        });
        (self.answer)(job)
    }

    fn jobs(&self) -> Vec<Asked> {
        self.jobs.lock().expect("lock").clone()
    }
}

const FAKE_PDF: &[u8] = b"%PDF-1.4 redacted";

fn fake_pdf() -> Recording {
    Recording::new(|_| {
        Ok(PdfOutcome::Redacted(RedactedPdf {
            bytes: FAKE_PDF.to_vec(),
            removed: BTreeMap::from([(Removed::Annotations, 2)]),
        }))
    })
}

fn markdown_only(reason: MarkdownReason) -> Recording {
    Recording::new(move |_| Ok(PdfOutcome::Markdown(reason)))
}

fn plan_of(s: &Sandbox, inputs: &[PathBuf], output: &str, force: bool, mode: OutputMode) -> Plan {
    plan_with_mode(inputs, &s.path(output), &s.0, force, mode).expect("plans")
}

fn run_keep(plan: &Plan, redactor: &Recording, map: &mut TokenMap) -> Report {
    try_run_keep(plan, redactor, map, &CancellationToken::new()).expect("runs")
}

fn try_run_keep(
    plan: &Plan,
    redactor: &Recording,
    map: &mut TokenMap,
    cancel: &CancellationToken,
) -> Result<Report, RunError> {
    let detector = Detector::new().expect("detector");
    run_with(
        plan,
        &detector,
        None,
        map,
        &extract_file,
        &|job, cancel| redactor.redact(job, cancel),
        cancel,
        &NoProgress,
    )
}

fn file<'a>(report: &'a Report, input: &str) -> &'a FileReport {
    report
        .files
        .iter()
        .find(|f| f.input.to_string_lossy().replace('\\', "/") == input)
        .expect("file in report")
}

fn no_temp_files(s: &Sandbox, dir: &str) {
    let leftovers: Vec<String> = s
        .names(dir)
        .into_iter()
        .filter(|name| name.starts_with(".nemo-"))
        .collect();
    assert!(leftovers.is_empty(), "left behind: {leftovers:?}");
}

#[test]
fn a_redacted_pdf_is_written_as_pdf_and_reports_what_was_removed() {
    let s = Sandbox::new();
    let original = pdf_with_id();
    s.write("docs/a.pdf", &original);
    let redactor = fake_pdf();
    let plan = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    let report = run_keep(&plan, &redactor, &mut TokenMap::new());

    assert_eq!(s.read("anon/a.pdf"), FAKE_PDF);
    assert_eq!(s.names("anon"), ["a.pdf"]);
    let a = file(&report, "docs/a.pdf");
    assert_eq!(a.status, FileStatus::Ok);
    assert_eq!(a.output.as_deref(), Some(Path::new("a.pdf")));
    assert_eq!(a.removed, BTreeMap::from([(Removed::Annotations, 2)]));
    assert_eq!(a.markdown_reason, None);
    assert!(a.blacked_out);
    assert_eq!(a.counts.get(&Category::Identity), Some(&1));
    // The redactor got the original, the analyzed text and exactly the value
    // that Markdown mode would replace (the uncertain one is left alone).
    let jobs = redactor.jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].original, s.path("docs/a.pdf"));
    assert_eq!(jobs[0].values, ["12345678Z"]);
    assert!(jobs[0].text.contains("12345678A"));
    // The original is only read.
    assert_eq!(s.read("docs/a.pdf"), original);
    no_temp_files(&s, "anon");
}

#[test]
fn a_pdf_staged_by_the_redactor_is_renamed_into_place() {
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    let redactor = Recording::new(|job| {
        // The staging path is free, next to the output, and hidden.
        assert!(!job.staging.exists());
        fs::write(job.staging, FAKE_PDF).expect("stages");
        Ok(PdfOutcome::Staged {
            removed: BTreeMap::from([(Removed::Metadata, 1)]),
        })
    });
    let plan = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    let report = run_keep(&plan, &redactor, &mut TokenMap::new());

    assert_eq!(s.read("anon/a.pdf"), FAKE_PDF);
    assert_eq!(s.names("anon"), ["a.pdf"]);
    let a = file(&report, "docs/a.pdf");
    assert_eq!(a.removed, BTreeMap::from([(Removed::Metadata, 1)]));
    assert!(a.blacked_out);
}

#[test]
fn a_pdf_that_cannot_be_redacted_comes_out_as_markdown_like_in_markdown_mode() {
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    let redactor = markdown_only(MarkdownReason::Font);
    let keep = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    let report = run_keep(&keep, &redactor, &mut TokenMap::new());

    assert_eq!(s.names("anon"), ["a.md"]);
    let a = file(&report, "docs/a.pdf");
    assert_eq!(a.status, FileStatus::Ok);
    assert_eq!(a.output.as_deref(), Some(Path::new("a.md")));
    assert_eq!(a.markdown_reason, Some(MarkdownReason::Font));
    assert!(!a.blacked_out);
    assert!(a.removed.is_empty());
    // Byte for byte what Markdown mode writes for the same file.
    let markdown = plan_of(&s, &[s.path("docs")], "plain", false, OutputMode::Markdown);
    let plain = run_keep(&markdown, &fake_pdf(), &mut TokenMap::new());
    assert_eq!(s.read("anon/a.md"), s.read("plain/a.md"));
    assert_eq!(file(&plain, "docs/a.pdf").markdown_reason, None);
    assert_eq!(a.counts, file(&plain, "docs/a.pdf").counts);
    assert_eq!(a.uncertain, file(&plain, "docs/a.pdf").uncertain);
}

#[test]
fn markdown_mode_never_asks_for_a_redaction() {
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    let redactor = fake_pdf();
    let plan = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::Markdown);
    let report = run_keep(&plan, &redactor, &mut TokenMap::new());
    assert!(redactor.jobs().is_empty());
    assert_eq!(s.names("anon"), ["a.md"]);
    let a = file(&report, "docs/a.pdf");
    assert_eq!(a.markdown_reason, None);
    assert!(!a.blacked_out);
}

#[test]
fn a_single_pdf_output_file_comes_out_with_the_md_extension() {
    let s = Sandbox::new();
    let input = s.write("contract.pdf", &pdf_with_id());
    let plan = plan_of(
        &s,
        std::slice::from_ref(&input),
        "out/contract.anon.pdf",
        false,
        OutputMode::KeepFormat,
    );
    let report = run_keep(
        &plan,
        &markdown_only(MarkdownReason::Compression),
        &mut TokenMap::new(),
    );
    assert_eq!(s.names("out"), ["contract.anon.md"]);
    let contract = file(&report, "contract.pdf");
    assert_eq!(
        contract.output.as_deref(),
        Some(Path::new("contract.anon.md"))
    );
    assert_eq!(contract.markdown_reason, Some(MarkdownReason::Compression));
}

#[test]
fn the_markdown_name_follows_the_usual_collision_and_force_rules() {
    // A collision with another output renames, as it always did.
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    s.write("docs/a.md", "Notas de Ana.".as_bytes());
    let plan = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    let report = run_keep(
        &plan,
        &markdown_only(MarkdownReason::Font),
        &mut TokenMap::new(),
    );
    assert_eq!(s.names("anon"), ["a-2.md", "a.md"]);
    let pdf_report = file(&report, "docs/a.pdf");
    assert_eq!(pdf_report.status, FileStatus::Renamed);
    assert_eq!(pdf_report.output.as_deref(), Some(Path::new("a-2.md")));
    assert_eq!(pdf_report.renamed_from.as_deref(), Some(Path::new("a.md")));
    assert_eq!(
        file(&report, "docs/a.md").output.as_deref(),
        Some(Path::new("a.md"))
    );

    // With `--force`, an existing file under that name is replaced.
    let s = Sandbox::new();
    let input = s.write("contract.pdf", &pdf_with_id());
    s.write("out/contract.anon.md", b"old");
    let plan = plan_of(
        &s,
        std::slice::from_ref(&input),
        "out/contract.anon.pdf",
        true,
        OutputMode::KeepFormat,
    );
    run_keep(
        &plan,
        &markdown_only(MarkdownReason::Font),
        &mut TokenMap::new(),
    );
    let text = String::from_utf8(s.read("out/contract.anon.md")).expect("utf8");
    assert!(text.contains("[DNI_01]"), "{text}");
    assert!(!text.contains("12345678Z"), "{text}");
}

#[test]
fn with_force_a_pdf_written_as_markdown_removes_the_pdf_of_an_earlier_run() {
    // A single output file.
    let s = Sandbox::new();
    let input = s.write("contract.pdf", &pdf_with_id());
    s.write("out/contract.anon.pdf", b"old pdf");
    let plan = plan_of(
        &s,
        std::slice::from_ref(&input),
        "out/contract.anon.pdf",
        true,
        OutputMode::KeepFormat,
    );
    run_keep(
        &plan,
        &markdown_only(MarkdownReason::Font),
        &mut TokenMap::new(),
    );
    assert_eq!(s.names("out"), ["contract.anon.md"]);

    // An output directory.
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    s.write("anon/a.pdf", b"old pdf");
    let plan = plan_of(&s, &[s.path("docs")], "anon", true, OutputMode::KeepFormat);
    run_keep(
        &plan,
        &markdown_only(MarkdownReason::Font),
        &mut TokenMap::new(),
    );
    assert_eq!(s.names("anon"), ["a.md"]);
    assert_eq!(
        s.read("docs/a.pdf"),
        pdf_with_id(),
        "the input is untouched"
    );
}

/// Extracts every file like `extract_file` and then overrides what was read.
fn extractor_with(
    ocr_pages: usize,
    textless_pages: usize,
    skipped_parts: usize,
) -> impl Fn(
    &Path,
    &CancellationToken,
    &dyn nemo_core::ProgressSink,
) -> Result<Extracted, nemo_core::ExtractError>
+ Sync {
    move |path, cancel, progress| {
        let mut extracted = extract_file(path, cancel, progress)?;
        extracted.ocr_pages = ocr_pages;
        extracted.textless_pages = textless_pages;
        extracted.skipped_parts = skipped_parts;
        Ok(extracted)
    }
}

fn run_with_extractor(
    s: &Sandbox,
    extractor: &(
         impl Fn(
        &Path,
        &CancellationToken,
        &dyn nemo_core::ProgressSink,
    ) -> Result<Extracted, nemo_core::ExtractError>
         + Sync
     ),
    redactor: &Recording,
) -> Report {
    let plan = plan_of(s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    run_with(
        &plan,
        &Detector::new().expect("detector"),
        None,
        &mut TokenMap::new(),
        extractor,
        &|job, cancel| redactor.redact(job, cancel),
        &CancellationToken::new(),
        &NoProgress,
    )
    .expect("runs")
}

#[test]
fn a_pdf_with_scanned_or_unread_pages_comes_out_as_markdown_without_asking_the_redactor() {
    let cases = [
        (2, 0, 0, MarkdownReason::ScannedPages),
        (0, 1, 0, MarkdownReason::TextlessPages),
        (0, 0, 1, MarkdownReason::TextlessPages),
        // Scanned pages come first when both apply.
        (1, 1, 0, MarkdownReason::ScannedPages),
    ];
    for (ocr, textless, skipped, reason) in cases {
        let s = Sandbox::new();
        s.write("docs/a.pdf", &pdf_with_id());
        let redactor = fake_pdf();
        let report = run_with_extractor(&s, &extractor_with(ocr, textless, skipped), &redactor);
        assert!(redactor.jobs().is_empty(), "{reason:?}");
        assert_eq!(s.names("anon"), ["a.md"], "{reason:?}");
        let a = file(&report, "docs/a.pdf");
        assert_eq!(a.markdown_reason, Some(reason));
        assert!(!a.blacked_out);
        // The status still tells that OCR was used.
        let expected = if ocr > 0 {
            FileStatus::Ocr
        } else {
            FileStatus::Ok
        };
        assert_eq!(a.status, expected, "{reason:?}");
    }
}

#[test]
fn a_pdf_with_text_on_every_page_is_asked_to_the_redactor() {
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    let redactor = fake_pdf();
    run_with_extractor(&s, &extractor_with(0, 0, 0), &redactor);
    assert_eq!(redactor.jobs().len(), 1);
}

#[test]
fn a_pdf_with_black_bars_adds_nothing_to_the_map_and_other_files_still_do() {
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    s.write("docs/b.txt", "Otro titular: DNI 87654321X.".as_bytes());
    s.write("docs/c.docx", b"not a document");
    let plan = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    let mut map = TokenMap::new();
    let report = run_keep(&plan, &fake_pdf(), &mut map);

    // Only the text file's value is in the map; the PDF's valid value and
    // the uncertain one in its report context are not.
    let values: Vec<&str> = map.iter().map(|(_, entry)| entry.value.as_str()).collect();
    assert_eq!(values, ["87654321X"], "{values:?}");
    // Distinct values count like in any other file: the PDF's valid DNI and
    // the text file's one, although only the second has a token.
    assert_eq!(report.distinct.get(&Category::Identity), Some(&2));
    assert_eq!(
        s.read("anon/b.md"),
        b"Otro titular: DNI [DNI_01].\n".to_vec()
    );
    assert!(file(&report, "docs/a.pdf").blacked_out);
    // Its uncertain value is reported without adding tokens either, and the
    // value next to it shows as a neutral mark, not as a token that is not in
    // the output (and could be another value's token in the map).
    let uncertain = &file(&report, "docs/a.pdf").uncertain;
    assert_eq!(uncertain.len(), 1);
    let context = &uncertain[0].context;
    assert!(context.contains(BLACKED_OUT_MARK), "{context}");
    assert!(!context.contains("[DNI_"), "{context}");
}

#[test]
fn distinct_values_of_a_pdf_with_bars_are_counted_once_across_files() {
    let s = Sandbox::new();
    // The same DNI in a PDF, in a text file and again in another PDF.
    s.write(
        "docs/a.pdf",
        &pdf(&[&["Titular: DNI 12345678Z", "Otro: DNI 87654321X"]]),
    );
    s.write("docs/b.pdf", &pdf(&[&["Titular: DNI 12345678Z"]]));
    s.write("docs/c.txt", "Titular: DNI 12345678Z.".as_bytes());
    let plan = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    let only_pdfs = {
        let s2 = Sandbox::new();
        s2.write(
            "docs/a.pdf",
            &pdf(&[&["Titular: DNI 12345678Z", "Otro: DNI 87654321X"]]),
        );
        s2.write("docs/b.pdf", &pdf(&[&["Titular: DNI 12345678Z"]]));
        let plan = plan_of(
            &s2,
            &[s2.path("docs")],
            "anon",
            false,
            OutputMode::KeepFormat,
        );
        run_keep(&plan, &fake_pdf(), &mut TokenMap::new())
    };
    assert_eq!(only_pdfs.distinct.get(&Category::Identity), Some(&2));
    assert_eq!(only_pdfs.detections().get(&Category::Identity), Some(&3));
    let mut map = TokenMap::new();
    let report = run_keep(&plan, &fake_pdf(), &mut map);
    assert_eq!(report.distinct.get(&Category::Identity), Some(&2));
    assert_eq!(report.detections().get(&Category::Identity), Some(&4));
    // Only the text file's value has a token.
    assert_eq!(map.len(), 1);
}

#[test]
fn a_pdf_that_falls_back_to_markdown_goes_to_the_map_like_any_markdown_file() {
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    let plan = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    let mut map = TokenMap::new();
    let report = run_keep(&plan, &markdown_only(MarkdownReason::Font), &mut map);
    let values: Vec<&str> = map.iter().map(|(_, entry)| entry.value.as_str()).collect();
    assert_eq!(values, ["12345678Z"]);
    assert_eq!(report.distinct.get(&Category::Identity), Some(&1));
}

#[test]
fn a_failed_redaction_fails_only_that_file() {
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    s.write("docs/b.txt", "DNI 87654321X.".as_bytes());
    let redactor = Recording::new(|_| Err(PdfRedactError::Redact(RedactError::Encrypted)));
    let plan = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    let mut map = TokenMap::new();
    let report = run_keep(&plan, &redactor, &mut map);
    let a = file(&report, "docs/a.pdf");
    assert_eq!(
        a.status,
        FileStatus::Failed {
            reason: "this pdf file is protected by a password".to_owned()
        }
    );
    assert!(a.output.is_none());
    assert_eq!(s.names("anon"), ["b.md"]);
    assert_eq!(map.len(), 1);
    assert_eq!(report.status_counts().failed, 1);
    assert!(report.has_problems());
    no_temp_files(&s, "anon");

    let aborted = Recording::new(|_| {
        Err(PdfRedactError::Aborted {
            reason: "the PDF writer crashed",
        })
    });
    let s2 = Sandbox::new();
    s2.write("docs/a.pdf", &pdf_with_id());
    let plan = plan_of(
        &s2,
        &[s2.path("docs")],
        "anon",
        false,
        OutputMode::KeepFormat,
    );
    let report = run_keep(&plan, &aborted, &mut TokenMap::new());
    assert_eq!(
        file(&report, "docs/a.pdf").status,
        FileStatus::Failed {
            reason: "the PDF writer crashed".to_owned()
        }
    );
}

#[test]
fn a_cancelled_redaction_cancels_the_run_and_leaves_nothing_behind() {
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    let redactor = Recording::new(|_| Err(PdfRedactError::Cancelled));
    let plan = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    let mut map = TokenMap::new();
    let result = try_run_keep(&plan, &redactor, &mut map, &CancellationToken::new());
    assert!(matches!(result, Err(RunError::Cancelled)));
    assert!(map.is_empty());
    assert!(s.names("anon").is_empty(), "{:?}", s.names("anon"));
}

#[test]
fn a_staged_file_is_cleaned_up_when_the_redactor_gives_up() {
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    let redactor = Recording::new(|job| {
        fs::write(job.staging, b"half").expect("stages");
        Ok(PdfOutcome::Markdown(MarkdownReason::Mismatch))
    });
    let plan = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    run_keep(&plan, &redactor, &mut TokenMap::new());
    assert_eq!(s.names("anon"), ["a.md"]);
}

#[test]
fn the_two_phase_api_redacts_the_same_way() {
    let s = Sandbox::new();
    s.write("docs/a.pdf", &pdf_with_id());
    let plan = plan_of(&s, &[s.path("docs")], "anon", false, OutputMode::KeepFormat);
    let detector = Detector::new().expect("detector");
    let analyses = analyze_plan(
        &plan,
        &detector,
        &extract_file,
        &CancellationToken::new(),
        &NoProgress,
    )
    .expect("analyzes");
    let redactor = fake_pdf();
    let mut map = TokenMap::new();
    let report = apply_plan_with(
        &plan,
        analyses,
        &mut map,
        &|job, cancel| redactor.redact(job, cancel),
        &CancellationToken::new(),
        &NoProgress,
    )
    .expect("applies");
    assert_eq!(s.read("anon/a.pdf"), FAKE_PDF);
    assert!(map.is_empty());
    assert!(file(&report, "docs/a.pdf").blacked_out);
}
