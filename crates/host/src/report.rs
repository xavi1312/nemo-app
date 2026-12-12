//! Renders the core [`Report`] as Markdown. The report may be uploaded to an
//! LLM along with the outputs, so it never contains detected values: only
//! types, counts, locations and contexts already masked by the core.

use std::fmt::Write;
use std::path::Path;

use nemo_core::{Category, FileReport, FileStatus, Format, MarkdownReason, Removed, Report};

/// What the report header shows about the run.
pub struct Header {
    pub date: String,
    pub mode: &'static str,
    /// Whether a map is kept, so the outputs can be reverted: the report then
    /// says which ones cannot.
    pub pseudonymized: bool,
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

/// Renders `report` as the Markdown of `report.md`.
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
    if report.terms.is_some() {
        out.push_str("- Terms list: used\n");
    }

    summary(&mut out, report, header.ocr_on);
    review(&mut out, report, header);
    files(&mut out, report);
    errors(&mut out, report);
    removed(&mut out, report);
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
    if let Some(terms) = &report.terms {
        out.push_str("\n| Terms list | Count |\n|---|---|\n");
        let rows = [
            ("Terms found", terms.found),
            ("Terms not found", terms.not_found()),
            ("Replaced by the list", terms.replaced),
            ("Left as is by the list", terms.kept),
        ];
        for (label, n) in rows {
            let _ = writeln!(out, "| {label} | {n} |");
        }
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

fn review(out: &mut String, report: &Report, header: &Header) {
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

    if header.ocr_on {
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

    pdf_notes(out, report, header.pseudonymized);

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

/// PDFs that kept their format when asked to, and what that means: the ones
/// that came out as Markdown and why, and, when a map is kept, the ones that
/// cannot be reverted.
fn pdf_notes(out: &mut String, report: &Report, pseudonymized: bool) {
    let markdown: Vec<(&FileReport, MarkdownReason)> = report
        .files
        .iter()
        .filter_map(|f| f.markdown_reason.map(|reason| (f, reason)))
        .collect();
    if !markdown.is_empty() {
        out.push_str("\n### PDF files written as Markdown\n\n");
        for (file, reason) in markdown {
            let output = file.output.as_deref().map(slash).unwrap_or_default();
            let _ = writeln!(
                out,
                "- {}: written as {output} instead of a PDF because {}.",
                slash(&file.input),
                reason.as_str()
            );
        }
    }
    let blacked_out: Vec<&FileReport> = report.files.iter().filter(|f| f.blacked_out).collect();
    if pseudonymized && !blacked_out.is_empty() {
        let n = blacked_out.len();
        let _ = write!(
            out,
            "\n### PDF files that cannot be reverted\n\n{n} PDF {} can't be undone: values are \
             blacked out and not saved in the map.\n\n",
            plural(n, "file", "files")
        );
        for file in blacked_out {
            let _ = writeln!(out, "- {}", slash(&file.input));
        }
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

/// What was removed from outputs rewritten in their own format: kinds and
/// counts only, never the content.
fn removed(out: &mut String, report: &Report) {
    let files: Vec<&FileReport> = report
        .files
        .iter()
        .filter(|f| !f.removed.is_empty())
        .collect();
    if files.is_empty() {
        return;
    }
    out.push_str(
        "\n## Removed from outputs\n\nParts that Nemo does not analyze are removed from \
         outputs that keep the original format.\n\n",
    );
    for file in files {
        let items: Vec<String> = file
            .removed
            .iter()
            .map(|(kind, n)| match kind {
                Removed::Metadata | Removed::Encryption => kind.as_str().to_owned(),
                _ => format!("{n} {}", removed_noun(*kind, *n)),
            })
            .collect();
        let _ = writeln!(out, "- {}: {}", slash(&file.input), items.join(", "));
    }
}

/// `comment` or `comments`… for a count of removed items.
fn removed_noun(kind: Removed, n: usize) -> &'static str {
    match kind {
        Removed::Comments => plural(n, "comment", "comments"),
        Removed::TrackedDeletions => plural(n, "tracked deletion", "tracked deletions"),
        Removed::Images => plural(n, "image", "images"),
        Removed::OtherParts => plural(n, "other part", "other parts"),
        Removed::Annotations => plural(n, "annotation", "annotations"),
        Removed::FormFields => plural(n, "form field", "form fields"),
        Removed::Bookmarks => plural(n, "bookmark", "bookmarks"),
        Removed::Attachments => plural(n, "attachment", "attachments"),
        Removed::Scripts => plural(n, "script", "scripts"),
        Removed::Metadata | Removed::Encryption => kind.as_str(),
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn header() -> Header {
        Header {
            date: "2026-01-01".to_owned(),
            mode: "anonymize",
            pseudonymized: false,
            options: vec!["--keep-format"],
            ner: "off".to_owned(),
            ocr: "off".to_owned(),
            ocr_on: false,
            inputs: vec!["docs".to_owned()],
        }
    }

    fn file(input: &str, removed: BTreeMap<Removed, usize>) -> FileReport {
        FileReport {
            input: input.into(),
            output: Some(input.into()),
            status: FileStatus::Ok,
            counts: BTreeMap::new(),
            uncertain: Vec::new(),
            renamed_from: None,
            skipped_parts: 0,
            ocr_pages: 0,
            format: Some(Format::Docx),
            removed,
            markdown_reason: None,
            blacked_out: false,
        }
    }

    fn report(files: Vec<FileReport>) -> Report {
        Report {
            version: "0",
            files,
            distinct: BTreeMap::new(),
            terms: None,
        }
    }

    #[test]
    fn removed_parts_are_listed_by_kind_and_count() {
        let removed = BTreeMap::from([
            (Removed::Metadata, 1),
            (Removed::Comments, 3),
            (Removed::Images, 2),
            (Removed::OtherParts, 1),
        ]);
        let text = render(
            &report(vec![
                file("a.docx", removed),
                file("b.docx", BTreeMap::new()),
            ]),
            &header(),
        );
        assert!(text.contains("## Removed from outputs"), "{text}");
        assert!(
            text.contains("- a.docx: metadata, 3 comments, 2 images, 1 other part\n"),
            "{text}"
        );
        assert!(!text.contains("- b.docx:"), "{text}");
        assert!(text.contains("- Options: --keep-format"), "{text}");
    }

    #[test]
    fn without_removals_there_is_no_removed_section() {
        let text = render(&report(vec![file("a.docx", BTreeMap::new())]), &header());
        assert!(!text.contains("Removed from outputs"), "{text}");
    }

    fn pdf(input: &str, output: &str) -> FileReport {
        FileReport {
            output: Some(output.into()),
            format: Some(Format::Pdf),
            ..file(input, BTreeMap::new())
        }
    }

    fn blacked_out(input: &str) -> FileReport {
        FileReport {
            blacked_out: true,
            ..pdf(input, input)
        }
    }

    fn fell_back(input: &str, output: &str, reason: MarkdownReason) -> FileReport {
        FileReport {
            markdown_reason: Some(reason),
            ..pdf(input, output)
        }
    }

    #[test]
    fn a_pdf_written_as_markdown_says_so_with_its_reason() {
        let text = render(
            &report(vec![
                fell_back("a.pdf", "a.md", MarkdownReason::ScannedPages),
                fell_back("b.pdf", "b-2.md", MarkdownReason::Font),
                blacked_out("c.pdf"),
            ]),
            &header(),
        );
        assert!(text.contains("### PDF files written as Markdown"), "{text}");
        assert!(
            text.contains(
                "- a.pdf: written as a.md instead of a PDF because it has scanned pages.\n"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "- b.pdf: written as b-2.md instead of a PDF because it uses a font Nemo cannot redact.\n"
            ),
            "{text}"
        );
        assert!(!text.contains("- c.pdf: written as"), "{text}");
        // Anonymizing keeps no map, so nothing is said about reverting.
        assert!(!text.contains("can't be undone"), "{text}");
    }

    #[test]
    fn pseudonymizing_counts_the_pdfs_that_cannot_be_reverted() {
        let pseudonymized = Header {
            mode: "pseudonymize (map used)",
            pseudonymized: true,
            ..header()
        };
        let one = render(
            &report(vec![
                blacked_out("a.pdf"),
                fell_back("b.pdf", "b.md", MarkdownReason::Mismatch),
                file("c.docx", BTreeMap::new()),
            ]),
            &pseudonymized,
        );
        assert!(
            one.contains("### PDF files that cannot be reverted"),
            "{one}"
        );
        assert!(
            one.contains(
                "1 PDF file can't be undone: values are blacked out and not saved in the map."
            ),
            "{one}"
        );
        assert!(one.contains("\n- a.pdf\n"), "{one}");
        // A PDF written as Markdown carries tokens, so it can be reverted.
        assert!(!one.contains("- b.pdf\n"), "{one}");
        let two = render(
            &report(vec![blacked_out("a.pdf"), blacked_out("b.pdf")]),
            &pseudonymized,
        );
        assert!(two.contains("2 PDF files can't be undone"), "{two}");
        let none = render(
            &report(vec![file("c.docx", BTreeMap::new())]),
            &pseudonymized,
        );
        assert!(!none.contains("PDF files"), "{none}");
        assert!(!none.contains("can't be undone"), "{none}");
    }

    #[test]
    fn a_report_without_pdf_changes_has_no_pdf_sections() {
        let text = render(&report(vec![file("a.docx", BTreeMap::new())]), &header());
        assert!(!text.contains("written as Markdown"), "{text}");
        assert!(!text.contains("cannot be reverted"), "{text}");
    }
}
