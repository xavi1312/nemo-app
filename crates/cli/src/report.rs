//! Renders the core [`Report`] as Markdown. The report may be uploaded to an
//! LLM along with the outputs, so it never contains detected values: only
//! types, counts, locations and contexts already masked by the core.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

use nemo_core::{Category, FileReport, FileStatus, Format, Report};

/// What the report header shows about the run.
pub struct Header {
    pub date: String,
    pub mode: &'static str,
    pub options: Vec<&'static str>,
    /// Whether NER ran, and why not: `on (model 1)`, `off (--no-ner)`…
    pub ner: String,
    /// Whether OCR ran, and why not: `on (model 1)`, `off (--no-ocr)`…
    pub ocr: String,
    /// Whether OCR is on, which adds its lines to the summary and the review.
    pub ocr_on: bool,
    /// Inputs as given, relative to the working directory.
    pub inputs: Vec<String>,
}

const NOTICE: &str = "This tool reduces risk but does not guarantee anonymization. \
                      Review documents before sharing them.";

pub fn render(report: &Report, header: &Header) -> String {
    let mut out = String::from("# Nemo report\n\n");
    let _ = writeln!(out, "- Version: {} · {}", report.version, header.date);
    let _ = writeln!(out, "- Mode: {}", header.mode);
    if !header.options.is_empty() {
        let _ = writeln!(out, "- Options: {}", header.options.join(", "));
    }
    let _ = writeln!(out, "- NER: {}", header.ner);
    let _ = writeln!(out, "- OCR: {}", header.ocr);
    let _ = writeln!(out, "- Inputs: {}", header.inputs.join(", "));

    summary(&mut out, report, header.ocr_on);
    review(&mut out, report, header.ocr_on);
    files(&mut out, report);
    errors(&mut out, report);
    renamed(&mut out, report);

    let _ = write!(out, "\n---\n{NOTICE}\n");
    out
}

fn summary(out: &mut String, report: &Report, ocr_on: bool) {
    let counts = report.status_counts();
    out.push_str("\n## Summary\n\n| Files | Count |\n|---|---|\n");
    let rows = [
        ("Processed", counts.processed),
        ("Skipped", counts.skipped),
        ("Failed", counts.failed),
        ("Needs OCR", counts.needs_ocr),
    ];
    for (label, n) in rows {
        let _ = writeln!(out, "| {label} | {n} |");
    }
    if ocr_on {
        let _ = writeln!(out, "| Read with OCR | {} |", ocr_files(report).count());
    }

    let detections = report.detections();
    if detections.is_empty() {
        out.push_str("\nNo detections were replaced.\n");
        return;
    }
    out.push_str("\n| Category | Detections | Distinct |\n|---|---|---|\n");
    for (category, n) in &detections {
        let distinct = report.distinct.get(category).copied().unwrap_or(0);
        let _ = writeln!(out, "| {} | {n} | {distinct} |", category.as_str());
    }
    if let Some(people) = report.distinct.get(&Category::Person) {
        let files = report
            .files
            .iter()
            .filter(|f| f.counts.contains_key(&Category::Person))
            .count();
        let _ = writeln!(
            out,
            "\n{people} distinct {} in {files} {}.",
            plural(*people, "person", "people"),
            plural(files, "file", "files")
        );
    }
}

/// Files that had at least one page read with OCR.
fn ocr_files(report: &Report) -> impl Iterator<Item = &FileReport> {
    report.files.iter().filter(|f| f.ocr_pages > 0)
}

fn review(out: &mut String, report: &Report, ocr_on: bool) {
    out.push_str("\n## Needs review\n\n### Uncertain detections (not replaced)\n\n");
    let uncertain: Vec<(&FileReport, _)> = report
        .files
        .iter()
        .flat_map(|f| f.uncertain.iter().map(move |u| (f, u)))
        .collect();
    if uncertain.is_empty() {
        out.push_str("None.\n");
    } else {
        out.push_str("| File | Line:Col | Category | Reason | Context |\n|---|---|---|---|---|\n");
        for (file, item) in uncertain {
            let _ = writeln!(
                out,
                "| {} | {}:{} | {} | {} | \"{}\" |",
                cell(&slash(&file.input)),
                item.line,
                item.column,
                item.category.as_str(),
                cell(&item.reason),
                cell(&item.context)
            );
        }
    }

    out.push_str("\n### Special categories\n\n");
    let health = report
        .files
        .iter()
        .filter(|f| f.counts.contains_key(&Category::Health))
        .count();
    if health == 0 {
        out.push_str("None.\n");
    } else {
        let _ = writeln!(
            out,
            "- Health data detected in {health} {} (art. 9 GDPR). Review free text.",
            plural(health, "file", "files")
        );
    }

    if ocr_on {
        out.push_str("\n### Files read with OCR\n\n");
        let mut any = false;
        for file in ocr_files(report) {
            let _ = writeln!(
                out,
                "- {}: {} {} read with OCR. OCR can misread a character and hide a value from \
                 the detection; review the text.",
                slash(&file.input),
                file.ocr_pages,
                plural(file.ocr_pages, "page", "pages")
            );
            any = true;
        }
        if !any {
            out.push_str("None.\n");
        }
    }

    out.push_str("\n### Files without detections\n\n");
    let empty: Vec<&FileReport> = report
        .files
        .iter()
        .filter(|f| f.status.is_processed() && f.counts.is_empty() && f.uncertain.is_empty())
        .collect();
    if empty.is_empty() {
        out.push_str("None.\n");
    }
    for file in empty {
        let hint = if file.format == Some(Format::Pdf) {
            " (possibly scanned)"
        } else {
            ""
        };
        let _ = writeln!(out, "- {}{hint}", slash(&file.input));
    }
}

fn files(out: &mut String, report: &Report) {
    let categories: Vec<Category> = report.detections().into_keys().collect();
    out.push_str("\n## Files\n\n| Input | Output | Status |");
    for category in &categories {
        let _ = write!(out, " {} |", category.as_str());
    }
    out.push_str("\n|---|---|---|");
    out.push_str(&"---|".repeat(categories.len()));
    out.push('\n');
    for file in &report.files {
        let output = file.output.as_deref().map(slash).unwrap_or_default();
        let _ = write!(
            out,
            "| {} | {} | {} |",
            cell(&slash(&file.input)),
            cell(&output),
            status(&file.status)
        );
        for category in &categories {
            let _ = write!(
                out,
                " {} |",
                file.counts.get(category).copied().unwrap_or(0)
            );
        }
        out.push('\n');
    }
}

fn errors(out: &mut String, report: &Report) {
    out.push_str("\n## Errors\n\n");
    let mut any = false;
    for file in &report.files {
        let input = slash(&file.input);
        match &file.status {
            FileStatus::Failed { reason } | FileStatus::Skipped { reason } => {
                let _ = writeln!(out, "- {input}: {reason}");
                any = true;
            }
            FileStatus::NeedsOcr => {
                let _ = writeln!(out, "- {input}: PDF without text, needs OCR.");
                any = true;
            }
            FileStatus::Ok | FileStatus::Renamed | FileStatus::Ocr => {}
        }
        if file.skipped_parts > 0 {
            let part = if file.format == Some(Format::Xlsx) {
                plural(file.skipped_parts, "sheet", "sheets")
            } else {
                plural(file.skipped_parts, "page", "pages")
            };
            let _ = writeln!(
                out,
                "- {input}: {} {part} could not be read and were left out.",
                file.skipped_parts
            );
            any = true;
        }
    }
    if !any {
        out.push_str("None.\n");
    }
}

fn renamed(out: &mut String, report: &Report) {
    let renamed: Vec<&FileReport> = report
        .files
        .iter()
        .filter(|f| f.renamed_from.is_some() && f.output.is_some())
        .collect();
    if renamed.is_empty() {
        return;
    }
    out.push_str("\n## Renamed\n\n");
    for file in renamed {
        let _ = writeln!(
            out,
            "- {} → {} (name already used)",
            slash(&file.input),
            file.output.as_deref().map(slash).unwrap_or_default()
        );
    }
}

fn status(status: &FileStatus) -> &'static str {
    match status {
        FileStatus::Ok => "ok",
        FileStatus::Renamed => "renamed",
        FileStatus::Ocr => "ocr",
        FileStatus::NeedsOcr => "needs OCR",
        FileStatus::Skipped { .. } => "skipped",
        FileStatus::Failed { .. } => "failed",
    }
}

/// Short summary for the terminal: counts only, never values.
pub fn terminal_summary(report: &Report, report_path: &str) -> String {
    let counts = report.status_counts();
    let mut out = format!(
        "Processed {} of {} {}: {} failed, {} need OCR, {} skipped.\n",
        counts.processed,
        report.files.len(),
        plural(report.files.len(), "file", "files"),
        counts.failed,
        counts.needs_ocr,
        counts.skipped
    );
    let detections: BTreeMap<Category, usize> = report.detections();
    if detections.is_empty() {
        out.push_str("No detections were replaced.\n");
    } else {
        let parts: Vec<String> = detections
            .iter()
            .map(|(c, n)| format!("{} {n}", c.as_str()))
            .collect();
        let _ = writeln!(out, "Replaced: {}.", parts.join(", "));
    }
    let uncertain: usize = report.files.iter().map(|f| f.uncertain.len()).sum();
    let _ = writeln!(out, "Uncertain detections to review: {uncertain}.");
    let _ = writeln!(out, "Report: {report_path}");
    out
}

fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

fn slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Escapes a value for a Markdown table cell.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}
