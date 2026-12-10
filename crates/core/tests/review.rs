//! Two-phase run and per-value review. Every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use nemo_core::{
    Analysis, Analyzed, ApplyError, CancellationToken, Category, Confidence, Decision, Detector,
    FileAnalysis, Hit, NoProgress, Plan, Report, TokenMap, ValueId, analyze_plan, apply_plan,
    commit_decisions, extract_file, find_occurrences, plan, preview_tokens, ready_analyses,
    ready_indices, replaced_by_default, review_values, run, set_ready_analyses,
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("nemo-review-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).expect("sandbox");
        Self(dir.canonicalize().expect("canonical"))
    }

    fn write(&self, relative: &str, content: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, content).expect("write");
    }

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.0.join(relative)).expect("read output")
    }

    fn plan(&self) -> Plan {
        plan(&[self.0.join("docs")], &self.0.join("anon"), &self.0, false).expect("plans")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const A: &str = "Firmado por Juan Pérez. DNI 12345678Z. Ayer vino Juan con el DNI 12345678A.";
const B: &str = "Recibido por JUAN PEREZ. Tel 612345678.";

fn sample() -> Sandbox {
    let s = Sandbox::new();
    s.write("docs/a.txt", A);
    s.write("docs/b.txt", B);
    s
}

fn analyze(s: &Sandbox) -> (Plan, Vec<FileAnalysis>) {
    let plan = s.plan();
    let detector = Detector::new().expect("detector");
    let analyses = analyze_plan(
        &plan,
        &detector,
        &extract_file,
        &CancellationToken::new(),
        &NoProgress,
    )
    .expect("analyzes");
    (plan, analyses)
}

fn apply_reviewed(
    plan: &Plan,
    files: Vec<FileAnalysis>,
    map: &mut TokenMap,
) -> Result<Report, ApplyError> {
    apply_plan(plan, files, map, &CancellationToken::new(), &NoProgress)
}

fn find<'a>(values: &'a [nemo_core::ReviewValue], text: &str) -> &'a nemo_core::ReviewValue {
    values
        .iter()
        .find(|v| v.value == text)
        .expect("value in review")
}

/// Runs the whole flow with `decision` applied, returning the report.
fn reviewed_report(s: &Sandbox, decision: &dyn Fn(&ValueId) -> Option<Decision>) -> Report {
    // Outputs of a previous flow in the same sandbox are in the way.
    let _ = fs::remove_dir_all(s.0.join("anon"));
    let (plan, mut files) = analyze(s);
    let mut analyses = ready_analyses(&files);
    commit_decisions(&mut analyses, decision);
    set_ready_analyses(&mut files, analyses).expect("sets");
    apply_reviewed(&plan, files, &mut TokenMap::new()).expect("applies")
}

#[test]
fn analyze_plan_writes_nothing() {
    let s = sample();
    let (_, files) = analyze(&s);
    assert_eq!(files.len(), 2);
    assert!(
        files
            .iter()
            .all(|f| matches!(f.outcome, Analyzed::Ready { .. }))
    );
    assert!(!s.0.join("anon").exists());
}

#[test]
fn analyze_plan_reports_unsupported_files_as_skipped() {
    let s = sample();
    s.write("docs/c.bin", "x");
    let (_, files) = analyze(&s);
    assert!(matches!(files[2].outcome, Analyzed::Skipped { .. }));
    assert_eq!(ready_indices(&files), vec![0, 1]);
}

#[test]
fn analyze_then_apply_matches_run() {
    let s = sample();
    s.write("docs/c.bin", "x");
    let plan = s.plan();
    let detector = Detector::new().expect("detector");
    let cancel = CancellationToken::new();
    let expected = run(
        &plan,
        &detector,
        None,
        &mut TokenMap::new(),
        &extract_file,
        &cancel,
        &NoProgress,
    )
    .expect("runs");
    let (out_a, out_b) = (s.read("anon/a.md"), s.read("anon/b.md"));
    fs::remove_dir_all(s.0.join("anon")).expect("clean");

    let (plan, files) = analyze(&s);
    let report = apply_reviewed(&plan, files, &mut TokenMap::new()).expect("applies");
    assert_eq!(report, expected);
    assert_eq!(s.read("anon/a.md"), out_a);
    assert_eq!(s.read("anon/b.md"), out_b);
}

#[test]
fn apply_plan_rejects_analyses_that_do_not_match_the_plan() {
    let s = sample();
    let (plan, mut files) = analyze(&s);
    files.reverse();
    let result = apply_reviewed(&plan, files, &mut TokenMap::new());
    assert!(matches!(result, Err(ApplyError::AnalysesMismatch)));
    let (plan, mut files) = analyze(&s);
    files.pop();
    let result = apply_reviewed(&plan, files, &mut TokenMap::new());
    assert!(matches!(result, Err(ApplyError::AnalysesMismatch)));
    assert!(!s.0.join("anon").exists());
}

#[test]
fn set_ready_analyses_rejects_a_different_count() {
    let s = sample();
    let (_, mut files) = analyze(&s);
    let result = set_ready_analyses(&mut files, Vec::new());
    assert!(matches!(result, Err(ApplyError::AnalysesMismatch)));
}

#[test]
fn set_ready_analyses_rejects_analyses_in_another_order() {
    let s = sample();
    let (_, mut files) = analyze(&s);
    let mut analyses = ready_analyses(&files);
    assert_eq!(analyses.len(), 2);
    analyses.swap(0, 1);
    let before = ready_analyses(&files);
    let result = set_ready_analyses(&mut files, analyses);
    assert!(matches!(result, Err(ApplyError::AnalysesMismatch)));
    let after = ready_analyses(&files);
    assert!(
        before.iter().zip(&after).all(|(a, b)| a.text == b.text),
        "nothing changes"
    );
}

#[test]
fn a_value_groups_case_accent_and_rule_variants_across_files() {
    let s = sample();
    let (_, files) = analyze(&s);
    let mut analyses = ready_analyses(&files);
    // A NER-like person hit on a third text, with another spelling.
    analyses.push(Analysis {
        text: "juan perez".to_owned(),
        hits: vec![Hit {
            start: 0,
            end: 10,
            value: "juan perez".to_owned(),
            rule_id: "ner_person",
            category: Category::Person,
            confidence: Confidence::Medium,
            reason: None,
        }],
    });
    let values = review_values(&analyses);
    let juan = find(&values, "Juan Pérez");
    assert_eq!(juan.occurrence_count(), 3);
    assert_eq!(juan.file_count(), 3);
    assert_eq!(juan.category, Category::Person);
    assert_eq!(
        juan.occurrences
            .iter()
            .map(|o| o.analysis)
            .collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    // The lone first name is a different, uncertain value.
    let lone = find(&values, "Juan");
    assert_eq!(lone.confidence, Confidence::Low);
    assert!(!replaced_by_default(lone));
    assert!(lone.reason.is_some());
    assert!(replaced_by_default(juan));
}

#[test]
fn values_are_sorted_low_first_then_by_category_and_value() {
    let s = sample();
    let (_, files) = analyze(&s);
    let values = review_values(&ready_analyses(&files));
    let confidences: Vec<_> = values.iter().map(|v| v.confidence).collect();
    let mut sorted = confidences.clone();
    sorted.sort();
    assert_eq!(confidences, sorted);
    assert_eq!(confidences.first(), Some(&Confidence::Low));
    assert!(confidences.iter().any(|c| *c > Confidence::Low));
    assert_eq!(values, review_values(&ready_analyses(&files)));
}

#[test]
fn replacing_an_uncertain_value_replaces_it_in_the_output() {
    let s = sample();
    let (plan, mut files) = analyze(&s);
    let mut analyses = ready_analyses(&files);
    let values = review_values(&analyses);
    let id = find(&values, "12345678A").id.clone();
    commit_decisions(&mut analyses, &|v| (*v == id).then_some(Decision::Replace));
    set_ready_analyses(&mut files, analyses).expect("sets");
    let report = apply_reviewed(&plan, files, &mut TokenMap::new()).expect("applies");
    assert!(!s.read("anon/a.md").contains("12345678A"));
    let file = &report.files[0];
    assert!(
        file.uncertain
            .iter()
            .all(|u| u.category != Category::Identity)
    );
}

#[test]
fn discarding_a_replaceable_value_removes_it_from_output_and_counts() {
    let s = sample();
    let (_, files) = analyze(&s);
    let values = review_values(&ready_analyses(&files));
    let id = find(&values, "12345678Z").id.clone();
    let baseline = reviewed_report(&s, &|_| None);
    assert!(!s.read("anon/a.md").contains("12345678Z"));
    let report = reviewed_report(&s, &|v| (*v == id).then_some(Decision::Discard));
    assert!(s.read("anon/a.md").contains("12345678Z"));
    let identity = |r: &Report| {
        r.detections()
            .get(&Category::Identity)
            .copied()
            .unwrap_or(0)
    };
    assert_eq!(identity(&report) + 1, identity(&baseline));
    assert!(report.files[0].uncertain.len() == baseline.files[0].uncertain.len());
}

#[test]
fn leaving_an_uncertain_value_keeps_it_listed() {
    let s = sample();
    let baseline = reviewed_report(&s, &|_| None);
    let report = reviewed_report(&s, &|_| Some(Decision::Leave));
    assert_eq!(report, baseline);
    assert!(s.read("anon/a.md").contains("12345678A"));
    assert!(!report.files[0].uncertain.is_empty());
}

#[test]
fn discarding_an_uncertain_value_removes_it_from_the_list() {
    let s = sample();
    let (_, files) = analyze(&s);
    let values = review_values(&ready_analyses(&files));
    let id = find(&values, "12345678A").id.clone();
    let baseline = reviewed_report(&s, &|_| None);
    let report = reviewed_report(&s, &|v| (*v == id).then_some(Decision::Discard));
    assert_eq!(
        report.files[0].uncertain.len() + 1,
        baseline.files[0].uncertain.len()
    );
}

#[test]
fn preview_tokens_match_what_apply_writes() {
    let s = sample();
    let (plan, mut files) = analyze(&s);
    let mut analyses = ready_analyses(&files);
    let values = review_values(&analyses);
    let lone = find(&values, "Juan").id.clone();
    let decision = |v: &ValueId| (*v == lone).then_some(Decision::Replace);
    let mut map = TokenMap::new();
    // A pre-existing entry must shift the numbering the same way.
    map.token_for("PERSON", Category::Person, "Ana Ruiz");
    let preview = preview_tokens(&analyses, &map, &decision);
    assert_eq!(map.len(), 1, "the map is not modified");

    commit_decisions(&mut analyses, &decision);
    set_ready_analyses(&mut files, analyses).expect("sets");
    apply_reviewed(&plan, files, &mut map).expect("applies");
    let out = format!("{}{}", s.read("anon/a.md"), s.read("anon/b.md"));
    for token in preview.values() {
        assert!(out.contains(token.as_str()), "{token} missing in {out}");
    }
    let juan = &preview[&lone];
    assert!(map.get(juan).is_some_and(|e| e.value == "Juan"));
    let perez = &preview[&find(&values, "Juan Pérez").id];
    assert!(map.get(perez).is_some_and(|e| e.value == "Juan Pérez"));
    assert_eq!(perez, "[PERSON_02]");
    // Every token the map gained is previewed.
    assert_eq!(map.len() - 1, preview.len());
}

#[test]
fn manual_hits_show_up_as_a_high_value() {
    let s = sample();
    s.write(
        "docs/c.txt",
        "Expediente Zorrilla-77 y otra vez expediente zorrilla-77.",
    );
    let (_, files) = analyze(&s);
    let mut analyses = ready_analyses(&files);
    let found = find_occurrences("Zorrilla-77", Category::Legal, &analyses).expect("finds");
    assert_eq!(found.occurrences(), 2);
    found.add_to(&mut analyses).expect("adds");
    let values = review_values(&analyses);
    let manual = find(&values, "Zorrilla-77");
    assert_eq!(manual.confidence, Confidence::High);
    assert_eq!(manual.occurrence_count(), 2);
    assert!(replaced_by_default(manual));
}
