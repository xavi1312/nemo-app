//! NER detections merged with the rules, through a fake recognizer. Every
//! value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

use nemo_core::detect::ner::{NerError, NerKind, NerSpan, Recognizer};
use nemo_core::{
    CancellationToken, Category, Confidence, DetectError, Detector, Hit, NoProgress, ProgressSink,
    RunError, TokenMap, analyze_text, apply, extract_file, plan, run, token_kind,
};

/// Returns a span for every occurrence of each needle.
struct Fake(Vec<(&'static str, NerKind, f32)>);

impl Recognizer for Fake {
    fn recognize(
        &mut self,
        text: &str,
        _cancel: &CancellationToken,
        _progress: &dyn ProgressSink,
    ) -> Result<Vec<NerSpan>, NerError> {
        let mut spans = Vec::new();
        for &(needle, kind, score) in &self.0 {
            for (start, _) in text.match_indices(needle) {
                spans.push(NerSpan {
                    start,
                    end: start + needle.len(),
                    kind,
                    score,
                });
            }
        }
        Ok(spans)
    }
}

/// Cancels the run from inside detection, as a cancel between windows does.
struct Cancelling;

impl Recognizer for Cancelling {
    fn recognize(
        &mut self,
        _text: &str,
        cancel: &CancellationToken,
        _progress: &dyn ProgressSink,
    ) -> Result<Vec<NerSpan>, NerError> {
        cancel.cancel();
        Err(NerError::Cancelled)
    }
}

struct Failing;

impl Recognizer for Failing {
    fn recognize(
        &mut self,
        _text: &str,
        _cancel: &CancellationToken,
        _progress: &dyn ProgressSink,
    ) -> Result<Vec<NerSpan>, NerError> {
        Err(NerError::Inference)
    }
}

fn detector(fake: Fake) -> Detector {
    Detector::new()
        .expect("detector")
        .with_recognizer(Box::new(fake))
}

fn detect(detector: &Detector, text: &str) -> Vec<Hit> {
    detector
        .detect(text, &CancellationToken::new(), &NoProgress)
        .expect("detects")
}

fn hit<'a>(hits: &'a [Hit], value: &str) -> &'a Hit {
    hits.iter()
        .find(|h| h.value == value)
        .unwrap_or_else(|| panic!("no hit {value:?} in {hits:?}"))
}

#[test]
fn a_confident_person_is_a_replaceable_person() {
    let d = detector(Fake(vec![("Arnau Pujolràs", NerKind::Person, 0.93)]));
    let hits = detect(&d, "Ho va dir Arnau Pujolràs ahir.");
    let h = hit(&hits, "Arnau Pujolràs");
    assert_eq!(h.rule_id, "ner_person");
    assert_eq!(h.category, Category::Person);
    assert_eq!(h.confidence, Confidence::Medium);
    assert_eq!(h.reason, None);
    assert_eq!(token_kind(h), "PERSON");
}

#[test]
fn an_unsure_person_or_organization_has_low_confidence() {
    let d = detector(Fake(vec![
        ("Quimet", NerKind::Person, 0.79),
        ("Fusteria Roure", NerKind::Organization, 0.5),
    ]));
    let hits = detect(&d, "Quimet treballa a Fusteria Roure.");
    for value in ["Quimet", "Fusteria Roure"] {
        let h = hit(&hits, value);
        assert_eq!(h.confidence, Confidence::Low);
        assert_eq!(h.reason.as_deref(), Some("low confidence"));
    }
    assert_eq!(hit(&hits, "Fusteria Roure").rule_id, "ner_org");
    assert_eq!(
        hit(&hits, "Fusteria Roure").category,
        Category::Organization
    );
}

#[test]
fn a_confident_organization_gets_an_org_token() {
    let d = detector(Fake(vec![("Fusteria Roure", NerKind::Organization, 0.9)]));
    let hits = detect(&d, "Treballa a Fusteria Roure.");
    let h = hit(&hits, "Fusteria Roure");
    assert_eq!(h.confidence, Confidence::Medium);
    assert_eq!(token_kind(h), "ORG");
}

#[test]
fn a_location_is_a_possible_location_never_replaced() {
    let d = detector(Fake(vec![("Pradell del Bosc", NerKind::Location, 0.99)]));
    let text = "Viu a Pradell del Bosc.";
    let hits = detect(&d, text);
    let h = hit(&hits, "Pradell del Bosc");
    assert_eq!(h.rule_id, "ner_location");
    assert_eq!(h.category, Category::Location);
    assert_eq!(h.category.as_str(), "location");
    assert_eq!(h.confidence, Confidence::Low);
    assert_eq!(h.reason.as_deref(), Some("possible location"));

    let analysis = analyze_text(&d, text, &CancellationToken::new(), &NoProgress).unwrap();
    let output = apply(&analysis, &mut TokenMap::new()).unwrap();
    assert_eq!(output.text, text);
}

#[test]
fn a_location_starting_with_an_organization_keyword_is_an_organization() {
    let d = detector(Fake(vec![(
        "Hospital Comarcal de Vallnova",
        NerKind::Location,
        0.91,
    )]));
    let text = "Ingressat a l'Hospital Comarcal de Vallnova.";
    let hits = detect(&d, text);
    let h = hit(&hits, "Hospital Comarcal de Vallnova");
    assert_eq!(h.rule_id, "ner_org");
    assert_eq!(h.category, Category::Organization);
    assert_eq!(h.confidence, Confidence::Medium);
    assert_eq!(h.reason, None);
    assert_eq!(token_kind(h), "ORG");

    let analysis = analyze_text(&d, text, &CancellationToken::new(), &NoProgress).unwrap();
    let output = apply(&analysis, &mut TokenMap::new()).unwrap();
    assert_eq!(output.text, "Ingressat a l'[ORG_01].");
}

#[test]
fn an_unsure_reclassified_location_is_a_low_confidence_organization() {
    let d = detector(Fake(vec![(
        "Fundació Serrallonga",
        NerKind::Location,
        0.79,
    )]));
    let hits = detect(&d, "Col·labora amb la Fundació Serrallonga.");
    let h = hit(&hits, "Fundació Serrallonga");
    assert_eq!(h.rule_id, "ner_org");
    assert_eq!(h.category, Category::Organization);
    assert_eq!(h.confidence, Confidence::Low);
    assert_eq!(h.reason.as_deref(), Some("low confidence"));
}

#[test]
fn organization_keywords_ignore_case_and_accents() {
    let d = detector(Fake(vec![
        ("CLINICA VALLFOSCA", NerKind::Location, 0.9),
        ("Ajuntament de Pradell", NerKind::Location, 0.9),
        ("Col·legi Sant Quirze del Riu", NerKind::Location, 0.9),
    ]));
    let hits = detect(
        &d,
        "CLINICA VALLFOSCA. Ajuntament de Pradell. Col·legi Sant Quirze del Riu.",
    );
    for value in [
        "CLINICA VALLFOSCA",
        "Ajuntament de Pradell",
        "Col·legi Sant Quirze del Riu",
    ] {
        let h = hit(&hits, value);
        assert_eq!(h.rule_id, "ner_org", "{value}");
        assert_eq!(h.category, Category::Organization, "{value}");
    }
}

#[test]
fn a_center_is_an_organization_only_as_a_known_phrase() {
    let d = detector(Fake(vec![
        ("Centro de Salud Vallnova", NerKind::Location, 0.9),
        ("Centre d’Atenció Primària Pradell", NerKind::Location, 0.9),
        ("CENTRO MÉDICO ROURE", NerKind::Location, 0.9),
    ]));
    let hits = detect(
        &d,
        "Centro de Salud Vallnova. Centre d’Atenció Primària Pradell. CENTRO MÉDICO ROURE.",
    );
    for value in [
        "Centro de Salud Vallnova",
        "Centre d’Atenció Primària Pradell",
        "CENTRO MÉDICO ROURE",
    ] {
        let h = hit(&hits, value);
        assert_eq!(h.rule_id, "ner_org", "{value}");
        assert_eq!(h.category, Category::Organization, "{value}");
    }
}

#[test]
fn a_location_stays_a_location_unless_it_starts_with_a_keyword_and_has_more_words() {
    let d = detector(Fake(vec![
        ("Barri del Hospital", NerKind::Location, 0.95),
        ("Hospital", NerKind::Location, 0.95),
        ("Generalitat de Catalunya", NerKind::Location, 0.95),
        ("Ministerio de Sanidad", NerKind::Location, 0.95),
        ("Centro de Vallnova", NerKind::Location, 0.95),
        ("Centre Històric de Pradell", NerKind::Location, 0.95),
        ("Hospital 12", NerKind::Location, 0.95),
    ]));
    let text = "Barri del Hospital. Hospital. Generalitat de Catalunya. Ministerio de Sanidad. \
                Centro de Vallnova. Centre Històric de Pradell. Hospital 12.";
    let hits = detect(&d, text);
    for value in [
        "Barri del Hospital",
        "Generalitat de Catalunya",
        "Ministerio de Sanidad",
        "Centro de Vallnova",
        "Centre Històric de Pradell",
        "Hospital 12",
    ] {
        let h = hit(&hits, value);
        assert_eq!(h.rule_id, "ner_location", "{value}");
        assert_eq!(h.category, Category::Location, "{value}");
        assert_eq!(h.confidence, Confidence::Low, "{value}");
        assert_eq!(h.reason.as_deref(), Some("possible location"), "{value}");
    }
    let alone = hits
        .iter()
        .find(|h| h.value == "Hospital" && h.start == text.find(". Hospital.").unwrap() + 2)
        .expect("lone keyword hit");
    assert_eq!(alone.rule_id, "ner_location");
}

#[test]
fn an_accepted_location_gets_a_location_token() {
    let d = detector(Fake(vec![("Pradell del Bosc", NerKind::Location, 0.99)]));
    let text = "Viu a Pradell del Bosc.";
    let mut analysis = analyze_text(&d, text, &CancellationToken::new(), &NoProgress).unwrap();
    for h in &mut analysis.hits {
        h.confidence = Confidence::Medium;
    }
    let output = apply(&analysis, &mut TokenMap::new()).unwrap();
    assert_eq!(output.text, "Viu a [LOCATION_01].");
}

#[test]
fn the_rule_wins_a_full_tie() {
    let d = detector(Fake(vec![(
        "pujol@example.com",
        NerKind::Organization,
        0.95,
    )]));
    let hits = detect(&d, "Escriu a pujol@example.com avui.");
    assert_eq!(hit(&hits, "pujol@example.com").rule_id, "email");
}

#[test]
fn a_longer_ner_person_covers_a_dictionary_name() {
    let text = "Signat: Laura Vilaplana Ferrer.";
    let rules_only = detect(&Detector::new().unwrap(), text);
    let d = detector(Fake(vec![("Laura Vilaplana Ferrer", NerKind::Person, 0.9)]));
    let hits = detect(&d, text);
    let h = hit(&hits, "Laura Vilaplana Ferrer");
    assert_eq!(h.confidence, Confidence::Medium);
    assert!(
        hits.iter()
            .filter(|h| h.category == Category::Person)
            .count()
            == 1,
        "rules alone found {rules_only:?}, merged {hits:?}"
    );
}

#[test]
fn the_same_person_from_a_rule_and_from_ner_shares_a_token() {
    let d = detector(Fake(vec![("Arnau Pujolràs", NerKind::Person, 0.9)]));
    let rules = Detector::new().unwrap();
    let mut map = TokenMap::new();
    let cancel = CancellationToken::new();

    // Found by the rules: the title makes the name certain.
    let titled = "El Sr. Arnau Pujolràs signa.";
    let rule_hits = detect(&rules, titled);
    assert_eq!(hit(&rule_hits, "Arnau Pujolràs").rule_id, "person_name");
    let first = analyze_text(&rules, titled, &cancel, &NoProgress).unwrap();
    let first = apply(&first, &mut map).unwrap();

    // Found by NER: without a title the rules alone are unsure.
    let plain = "Ho va signar Arnau Pujolràs ahir.";
    let ner_hits = detect(&d, plain);
    assert_eq!(hit(&ner_hits, "Arnau Pujolràs").rule_id, "ner_person");
    let second = analyze_text(&d, plain, &cancel, &NoProgress).unwrap();
    let second = apply(&second, &mut map).unwrap();

    assert_eq!(first.text, "El Sr. [PERSON_01] signa.");
    assert_eq!(second.text, "Ho va signar [PERSON_01] ahir.");
}

#[test]
fn cancelling_inside_detection_is_reported_as_cancelled() {
    let d = Detector::new()
        .unwrap()
        .with_recognizer(Box::new(Cancelling));
    let error = d
        .detect("Text.", &CancellationToken::new(), &NoProgress)
        .unwrap_err();
    assert!(matches!(error, DetectError::Cancelled));
}

#[test]
fn an_inference_failure_is_an_error_without_text() {
    let d = Detector::new().unwrap().with_recognizer(Box::new(Failing));
    let error = d
        .detect("Arnau Pujolràs", &CancellationToken::new(), &NoProgress)
        .unwrap_err();
    assert!(matches!(error, DetectError::Ner(NerError::Inference)));
    assert!(!error.to_string().contains("Arnau"));
}

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn sandbox() -> std::path::PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("nemo-detect-ner-{}-{n}", std::process::id()));
    fs::create_dir_all(dir.join("docs")).unwrap();
    dir.canonicalize().unwrap()
}

#[test]
fn a_cancel_during_detection_stops_the_run_and_writes_nothing() {
    let dir = sandbox();
    fs::write(dir.join("docs/a.txt"), "Arnau Pujolràs.").unwrap();
    let plan = plan(&[dir.join("docs")], &dir.join("anon"), &dir, false).unwrap();
    let d = Detector::new()
        .unwrap()
        .with_recognizer(Box::new(Cancelling));
    let result = run(
        &plan,
        &d,
        None,
        &mut TokenMap::new(),
        &extract_file,
        &CancellationToken::new(),
        &NoProgress,
    );
    assert!(matches!(result, Err(RunError::Cancelled)));
    assert!(!dir.join("anon/a.md").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn an_inference_failure_fails_only_that_file() {
    let dir = sandbox();
    fs::write(dir.join("docs/a.txt"), "Arnau Pujolràs.").unwrap();
    let plan = plan(&[dir.join("docs")], &dir.join("anon"), &dir, false).unwrap();
    let d = Detector::new().unwrap().with_recognizer(Box::new(Failing));
    let report = run(
        &plan,
        &d,
        None,
        &mut TokenMap::new(),
        &extract_file,
        &CancellationToken::new(),
        &NoProgress,
    )
    .unwrap();
    assert!(matches!(
        &report.files[0].status,
        nemo_core::FileStatus::Failed { reason } if reason == "named-entity recognition failed"
    ));
    assert!(!dir.join("anon/a.md").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn without_a_recognizer_there_is_no_model_version() {
    assert_eq!(Detector::new().unwrap().ner_model_version(), None);
}

#[cfg(feature = "ner")]
#[test]
fn a_missing_model_directory_is_not_installed() {
    let dir = std::env::temp_dir().join("nemo-detect-ner-no-such-model");
    let mut detector = Detector::new().unwrap();
    let error = detector.load_ner_model(&dir).unwrap_err();
    // The detector keeps working with the rules only.
    assert!(detector.ner_model_version().is_none());
    assert!(!detect(&detector, "Sr. Joan Puig").is_empty());
    if nemo_core::detect::ner::available() {
        assert!(matches!(error, DetectError::NerModelNotInstalled));
    } else {
        assert!(matches!(
            error,
            DetectError::NerModel(NerError::UnavailablePlatform)
        ));
    }
}

#[cfg(feature = "ner")]
#[test]
fn a_damaged_model_is_a_model_error() {
    let dir = sandbox();
    fs::write(dir.join("manifest.json"), "not json").unwrap();
    let mut detector = Detector::new().unwrap();
    let error = detector.load_ner_model(&dir).unwrap_err();
    // The detector keeps working with the rules only.
    assert!(detector.ner_model_version().is_none());
    assert!(!detect(&detector, "Sr. Joan Puig").is_empty());
    if nemo_core::detect::ner::available() {
        assert!(matches!(
            error,
            DetectError::NerModel(NerError::ManifestSyntax(_))
        ));
        assert_eq!(
            error.to_string(),
            "the NER model is damaged or incompatible"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}
