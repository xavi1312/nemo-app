//! End-to-end tests of a run over temporary directories. Every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use nemo_core::{
    CancellationToken, Category, Detector, FileStatus, NoProgress, ProgressEvent, ProgressSink,
    Report, RunError, TermList, TermStats, TokenMap, extract_file, plan, run,
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("nemo-run-{}-{n}", std::process::id()));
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
        fs::read_to_string(self.path(relative)).expect("read output")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn process(
    s: &Sandbox,
    inputs: &[PathBuf],
    sink: &dyn ProgressSink,
    cancel: &CancellationToken,
) -> Result<Report, RunError> {
    process_with(s, inputs, sink, cancel, false)
}

fn process_with(
    s: &Sandbox,
    inputs: &[PathBuf],
    sink: &dyn ProgressSink,
    cancel: &CancellationToken,
    force: bool,
) -> Result<Report, RunError> {
    let plan = plan(inputs, &s.path("anon"), &s.0, force).expect("plans");
    let detector = Detector::new().expect("detector");
    let mut map = TokenMap::new();
    run(
        &plan,
        &detector,
        None,
        &mut map,
        &extract_file,
        cancel,
        sink,
    )
}

fn process_dir(s: &Sandbox) -> Report {
    process(s, &[s.path("docs")], &NoProgress, &CancellationToken::new()).expect("runs")
}

fn file<'a>(report: &'a Report, input: &str) -> &'a nemo_core::FileReport {
    report
        .files
        .iter()
        .find(|f| f.input.to_string_lossy().replace('\\', "/") == input)
        .expect("file in report")
}

#[test]
fn the_terms_list_protects_and_keeps_terms_in_every_file() {
    let s = Sandbox::new();
    s.write(
        "docs/a.txt",
        "Proyecto Zafiro con Laura García en Camino Real.".as_bytes(),
    );
    s.write("docs/b.txt", "Informe del PROYECTO ZAFIRO.".as_bytes());
    let terms = TermList::parse(
        "organization: Proyecto Zafiro\nperson: Quílez Inexistente\nkeep: Camino Real\n",
    )
    .expect("valid list");
    let plan = plan(&[s.path("docs")], &s.path("anon"), &s.0, false).expect("plans");
    let detector = Detector::new().expect("detector");
    let report = run(
        &plan,
        &detector,
        Some(&terms),
        &mut TokenMap::new(),
        &extract_file,
        &CancellationToken::new(),
        &NoProgress,
    )
    .expect("runs");

    assert_eq!(
        s.read("anon/a.md"),
        "[ORG_01] con [PERSON_01] en Camino Real.\n"
    );
    assert_eq!(s.read("anon/b.md"), "Informe del [ORG_01].\n");
    assert_eq!(
        report.terms,
        Some(TermStats {
            terms: 2,
            found: 1,
            replaced: 2,
            kept: 1
        })
    );
    // A detection kept by the list is not uncertain: it is not listed.
    assert!(file(&report, "docs/a.txt").uncertain.is_empty());
}

#[test]
fn a_run_without_terms_list_has_no_terms_stats() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Sin datos.");
    assert_eq!(process_dir(&s).terms, None);
}

#[test]
fn outputs_are_written_with_coherent_tokens_across_files() {
    let s = Sandbox::new();
    s.write(
        "docs/a.txt",
        "Firmado por Laura García, DNI 12345678Z.".as_bytes(),
    );
    s.write(
        "docs/b.txt",
        "Recibido por Laura García y Juan Pérez.".as_bytes(),
    );
    let report = process_dir(&s);

    assert_eq!(
        s.read("anon/a.md"),
        "Firmado por [PERSON_01], DNI [DNI_01].\n"
    );
    assert_eq!(
        s.read("anon/b.md"),
        "Recibido por [PERSON_01] y [PERSON_02].\n"
    );
    assert_eq!(file(&report, "docs/a.txt").status, FileStatus::Ok);
    assert_eq!(
        file(&report, "docs/a.txt").counts.get(&Category::Person),
        Some(&1)
    );
    assert_eq!(report.distinct.get(&Category::Person), Some(&2));
    assert_eq!(report.distinct.get(&Category::Identity), Some(&1));
}

#[test]
fn uncertain_hits_are_located_and_shown_without_their_value() {
    let s = Sandbox::new();
    s.write(
        "docs/a.txt",
        "Primera línea.\nAyer vino Juan con Laura García y el DNI 12345678A.".as_bytes(),
    );
    let report = process_dir(&s);
    let uncertain = &file(&report, "docs/a.txt").uncertain;
    let juan = uncertain
        .iter()
        .find(|u| u.category == Category::Person)
        .expect("uncertain name");
    assert_eq!((juan.line, juan.column), (2, 11));
    assert_eq!(juan.reason, "low score: 2/4, no title or label");
    assert!(juan.context.contains("«?»"), "{}", juan.context);
    assert!(
        !juan.context.contains("Juan"),
        "value leaked: {}",
        juan.context
    );
    // Neighbouring personal data shows as tokens, never in clear text.
    assert!(
        !juan.context.contains("García"),
        "neighbour leaked: {}",
        juan.context
    );
    assert!(
        !juan.context.contains("12345678A"),
        "neighbour leaked: {}",
        juan.context
    );

    let dni = uncertain
        .iter()
        .find(|u| u.category == Category::Identity)
        .expect("uncertain dni");
    assert_eq!(dni.reason, "checksum failed: dni");
}

#[test]
fn failures_do_not_stop_the_run() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"Hola.");
    s.write("docs/broken.docx", b"not a zip");
    s.write("docs/old.doc", b"legacy");
    s.write("docs/z.txt", b"Adios.");
    let report = process_dir(&s);

    assert!(matches!(
        file(&report, "docs/broken.docx").status,
        FileStatus::Failed { .. }
    ));
    assert!(matches!(
        file(&report, "docs/old.doc").status,
        FileStatus::Skipped { .. }
    ));
    assert_eq!(file(&report, "docs/z.txt").status, FileStatus::Ok);
    assert_eq!(s.read("anon/z.md"), "Adios.\n");
    assert!(!s.path("anon/broken.md").exists());
    assert!(report.has_problems());
}

#[test]
fn scanned_pdf_needs_ocr_and_writes_no_output() {
    let s = Sandbox::new();
    s.write("docs/scan.pdf", &empty_pdf());
    let report = process_dir(&s);
    assert_eq!(file(&report, "docs/scan.pdf").status, FileStatus::NeedsOcr);
    assert!(!s.path("anon/scan.md").exists());
    assert!(report.has_problems());
}

#[test]
fn images_are_skipped_without_ocr_and_are_not_a_problem() {
    let s = Sandbox::new();
    for name in ["a.png", "b.JPG", "c.jpeg", "d.tif", "e.tiff"] {
        s.write(&format!("docs/{name}"), b"not really an image");
    }
    let report = process_dir(&s);
    assert_eq!(report.files.len(), 5);
    for file in &report.files {
        assert_eq!(
            file.status,
            FileStatus::Skipped {
                reason: "image (OCR not available)".to_owned()
            },
            "{:?}",
            file.input
        );
        assert!(file.output.is_none());
    }
    assert_eq!(report.status_counts().skipped, 5);
    assert!(!report.has_problems());
}

#[test]
fn a_file_read_with_ocr_has_status_ocr_and_counts_as_processed() {
    let s = Sandbox::new();
    s.write("docs/scan.pdf", b"%PDF-1.4");
    s.write("docs/plain.pdf", b"%PDF-1.4");
    let extractor = |path: &Path,
                     _: &CancellationToken,
                     _: &dyn ProgressSink|
     -> Result<nemo_core::Extracted, nemo_core::ExtractError> {
        let scanned = path.ends_with("scan.pdf");
        Ok(nemo_core::Extracted {
            text: "Firmado por Laura García.".to_owned(),
            needs_ocr: false,
            skipped_parts: 0,
            ocr_pages: if scanned { 2 } else { 0 },
            textless_pages: 0,
        })
    };
    let plan = plan(&[s.path("docs")], &s.path("anon"), &s.0, false).expect("plans");
    let detector = Detector::new().expect("detector");
    let mut map = TokenMap::new();
    let report = run(
        &plan,
        &detector,
        None,
        &mut map,
        &extractor,
        &CancellationToken::new(),
        &NoProgress,
    )
    .expect("runs");

    let scan = file(&report, "docs/scan.pdf");
    assert_eq!(scan.status, FileStatus::Ocr);
    assert_eq!(scan.ocr_pages, 2);
    assert!(scan.status.is_processed());
    assert!(scan.output.is_some());
    let plain = file(&report, "docs/plain.pdf");
    assert_eq!(plain.status, FileStatus::Ok);
    assert_eq!(plain.ocr_pages, 0);
    assert_eq!(report.status_counts().processed, 2);
    assert!(!report.has_problems());
}

#[test]
fn renamed_outputs_are_reported() {
    let s = Sandbox::new();
    s.write("docs/Nota.txt", b"uno");
    s.write("docs/nota.csv", b"a,b\n1,2\n");
    let report = process_dir(&s);
    let renamed = file(&report, "docs/nota.csv");
    assert_eq!(renamed.status, FileStatus::Renamed);
    assert_eq!(renamed.output.as_deref(), Some(Path::new("nota-2.md")));
    assert!(!report.has_problems());
}

#[derive(Default)]
struct CancelAfterFirstFile {
    token: CancellationToken,
    events: Mutex<Vec<ProgressEvent>>,
}

impl ProgressSink for CancelAfterFirstFile {
    fn event(&self, event: ProgressEvent) {
        if matches!(event, ProgressEvent::FileFinished { .. }) {
            self.token.cancel();
        }
        if let Ok(mut events) = self.events.lock() {
            events.push(event);
        }
    }
}

#[test]
fn cancelling_leaves_no_partial_output() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"uno");
    s.write("docs/b.txt", b"dos");
    s.write("docs/c.txt", b"tres");
    let sink = CancelAfterFirstFile::default();
    let result = process(&s, &[s.path("docs")], &sink, &sink.token.clone());
    assert!(matches!(result, Err(RunError::Cancelled)));
    assert!(
        s.path("anon/a.md").exists(),
        "the file in progress is finished"
    );
    assert!(!s.path("anon/b.md").exists());
    let leftovers: Vec<_> = fs::read_dir(s.path("anon"))
        .expect("output dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "a.md")
        .collect();
    assert!(leftovers.is_empty(), "partial files left: {leftovers:?}");
}

#[test]
fn progress_reports_every_file_without_values() {
    let s = Sandbox::new();
    s.write("docs/a.txt", "Firmado por Laura García.".as_bytes());
    s.write("docs/b.doc", b"x");
    let sink = CancelAfterFirstFile {
        token: CancellationToken::new(),
        ..CancelAfterFirstFile::default()
    };
    // A second token that is never cancelled, so the run completes.
    process(&s, &[s.path("docs")], &sink, &CancellationToken::new()).expect("runs");
    let events = sink.events.lock().expect("lock").clone();
    assert!(matches!(
        events.first(),
        Some(ProgressEvent::FileStarted {
            index: 1,
            total: 2,
            ..
        })
    ));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ProgressEvent::FileFinished { replaced: 1, .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ProgressEvent::FileFailed { .. }))
    );
    assert!(!format!("{events:?}").contains("García"));
}

/// A one-page PDF with no text, like a scan.
fn empty_pdf() -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>",
        "<< /Length 0 >>\nstream\n\nendstream",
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
fn a_file_that_cannot_be_written_fails_alone() {
    let s = Sandbox::new();
    s.write("docs/a.txt", b"uno");
    s.write("docs/sub/b.txt", b"dos");
    s.write("docs/z.txt", b"tres");
    // A file where the output needs a directory makes that one write fail.
    s.write("anon/sub", b"in the way");
    let report = process_with(
        &s,
        &[s.path("docs")],
        &NoProgress,
        &CancellationToken::new(),
        true,
    )
    .expect("the run goes on");
    assert!(matches!(
        file(&report, "docs/sub/b.txt").status,
        FileStatus::Failed { .. }
    ));
    assert_eq!(s.read("anon/z.md"), "tres\n");
    assert!(report.has_problems());
}

#[test]
fn very_long_file_names_can_still_be_written() {
    // The temporary file name must not be longer than the output name.
    let s = Sandbox::new();
    // 250 + ".txt" fits the usual 255-byte limit; a longer temp name would not.
    let name = format!("docs/{}.txt", "n".repeat(250));
    s.write(&name, b"hola");
    let report = process_dir(&s);
    assert_eq!(report.files[0].status, FileStatus::Ok);
}
