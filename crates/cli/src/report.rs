//! Terminal output of `nemo process`. The Markdown report itself is rendered
//! by `nemo-host`.

use std::fmt::Write;

use nemo_core::{Category, Report};
use std::collections::BTreeMap;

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
    if let Some(terms) = &report.terms {
        let _ = writeln!(
            out,
            "Terms list: {} found, {} not found, {} replaced, {} left as is.",
            terms.found,
            terms.not_found(),
            terms.replaced,
            terms.kept
        );
    }
    let _ = writeln!(out, "Report: {report_path}");
    out
}

fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}
