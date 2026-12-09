//! Substitution and revert tests. Every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use nemo_core::{
    Analysis, CancellationToken, Category, Confidence, Detector, Hit, MapEntry, NoProgress,
    SubstituteError, TokenMap, analyze_text, apply, revert, text::fold,
};

fn analyze(text: &str) -> Analysis {
    let detector = Detector::new().expect("detector builds");
    analyze_text(&detector, text, &CancellationToken::new(), &NoProgress).expect("analyzes")
}

fn anonymize(text: &str, map: &mut TokenMap) -> String {
    let analysis = analyze(text);
    apply(&analysis, map).expect("valid analysis").text
}

// --- tokens ----------------------------------------------------------------

#[test]
fn tokens_are_numbered_per_kind_in_order_of_appearance() {
    let mut map = TokenMap::new();
    let out = anonymize(
        "Firmado por Juan Pérez (juan@example.com) y por Laura García.",
        &mut map,
    );
    assert_eq!(
        out,
        "Firmado por [PERSON_01] ([EMAIL_01]) y por [PERSON_02]."
    );
}

#[test]
fn spanish_identifiers_keep_their_acronym() {
    let mut map = TokenMap::new();
    let out = anonymize(
        "DNI 12345678Z, NIE X1234567L, IBAN ES82 0000 0000 0000 0000 0000",
        &mut map,
    );
    assert_eq!(out, "DNI [DNI_01], NIE [NIE_01], IBAN [IBAN_01]");
}

#[test]
fn only_the_value_of_a_credential_or_user_path_is_replaced() {
    let mut map = TokenMap::new();
    let out = anonymize(r"password=hunter2 en C:\Users\jdoe\notas.txt", &mut map);
    assert_eq!(
        out,
        r"password=[SECRET_01] en C:\Users\[USERNAME_01]\notas.txt"
    );
}

#[test]
fn uncertain_hits_are_not_replaced() {
    let mut map = TokenMap::new();
    let out = anonymize("ayer vino Juan con el DNI 12345678A", &mut map);
    assert_eq!(out, "ayer vino Juan con el DNI 12345678A");
    assert!(map.is_empty());
}

#[test]
fn numbering_grows_past_two_digits() {
    let mut map = TokenMap::new();
    let mut last = String::new();
    for i in 0..100 {
        last = map.token_for("PERSON", Category::Person, &format!("Persona {i}"));
    }
    assert_eq!(last, "[PERSON_100]");
    assert_eq!(
        map.token_for("PERSON", Category::Person, "Persona 0"),
        "[PERSON_01]"
    );
}

// --- coherence ---------------------------------------------------------------

#[test]
fn same_normalized_value_gets_the_same_token() {
    let mut map = TokenMap::new();
    let out = anonymize(
        "Firmado por Juan Pérez. Recibido por JUAN PEREZ. IBAN ES82 0000 0000 0000 0000 0000 \
         o ES8200000000000000000000.",
        &mut map,
    );
    assert_eq!(
        out,
        "Firmado por [PERSON_01]. Recibido por [PERSON_01]. IBAN [IBAN_01] o [IBAN_01]."
    );
    // The map keeps the first form seen.
    assert_eq!(
        map.get("[PERSON_01]").map(|e| e.value.as_str()),
        Some("Juan Pérez")
    );
}

#[test]
fn tokens_are_shared_across_files_of_one_run() {
    let mut map = TokenMap::new();
    let first = anonymize("Firmado por Laura García.", &mut map);
    let second = anonymize("Pagado por Juan Pérez a Laura García.", &mut map);
    assert_eq!(first, "Firmado por [PERSON_01].");
    assert_eq!(second, "Pagado por [PERSON_02] a [PERSON_01].");
}

#[test]
fn output_is_deterministic() {
    let text = "Firmado por Juan Pérez, DNI 12345678Z, tel. 612 345 678.";
    let a = anonymize(text, &mut TokenMap::new());
    let b = anonymize(text, &mut TokenMap::new());
    assert_eq!(a, b);
}

#[test]
fn a_loaded_map_continues_its_numbering() {
    let map = TokenMap::from_entries([
        (
            "[PERSON_07]".to_owned(),
            MapEntry {
                value: "Laura García".to_owned(),
                kind: "PERSON".to_owned(),
                category: Category::Person,
            },
        ),
        (
            "[EMAIL_02]".to_owned(),
            MapEntry {
                value: "a@example.com".to_owned(),
                kind: "EMAIL".to_owned(),
                category: Category::Contact,
            },
        ),
    ]);
    let mut map = map;
    let out = anonymize("Firmado por Laura García y Juan Pérez.", &mut map);
    assert_eq!(out, "Firmado por [PERSON_07] y [PERSON_08].");
}

// --- analysis editing -----------------------------------------------------------

#[test]
fn an_accepted_uncertain_hit_is_replaced() {
    let mut analysis = analyze("ayer vino Juan a la oficina");
    for hit in &mut analysis.hits {
        if hit.confidence == Confidence::Low {
            hit.confidence = Confidence::Medium;
        }
    }
    let out = apply(&analysis, &mut TokenMap::new()).expect("valid analysis");
    assert_eq!(out.text, "ayer vino [PERSON_01] a la oficina");
}

#[test]
fn a_manual_hit_overlapping_others_is_resolved() {
    let text = "llamar al 612 345 678 hoy";
    let mut analysis = analyze(text);
    analysis.hits.push(Hit {
        start: 10,
        end: 25,
        value: text[10..25].to_owned(),
        rule_id: "phone_es",
        category: Category::Contact,
        confidence: Confidence::High,
        reason: None,
    });
    let out = apply(&analysis, &mut TokenMap::new()).expect("valid analysis");
    assert_eq!(out.text, "llamar al [PHONE_01]");
}

#[test]
fn an_invalid_span_is_an_error() {
    let analysis = Analysis {
        text: "año".to_owned(),
        hits: vec![Hit {
            start: 2,
            end: 3,
            value: String::new(),
            rule_id: "person_name",
            category: Category::Person,
            confidence: Confidence::High,
            reason: None,
        }],
    };
    let err = apply(&analysis, &mut TokenMap::new()).expect_err("span splits a character");
    assert!(matches!(
        err,
        SubstituteError::InvalidSpan { start: 2, end: 3 }
    ));
}

#[test]
fn output_counts_replacements_per_category() {
    let analysis = analyze("Firmado por Juan Pérez y Laura García, DNI 12345678Z.");
    let out = apply(&analysis, &mut TokenMap::new()).expect("valid analysis");
    assert_eq!(out.counts.get(&Category::Person), Some(&2));
    assert_eq!(out.counts.get(&Category::Identity), Some(&1));
}

// --- revert -------------------------------------------------------------------

#[test]
fn revert_restores_values_and_reports_unknown_tokens() {
    let mut map = TokenMap::new();
    let anonymized = anonymize("Firmado por Juan Pérez, DNI 12345678Z.", &mut map);
    let llm_answer = format!("{anonymized} Ver también [PERSON_09].");
    let reverted = revert(&llm_answer, &map);
    assert_eq!(
        reverted.text,
        "Firmado por Juan Pérez, DNI 12345678Z. Ver también [PERSON_09]."
    );
    assert_eq!(reverted.unknown_tokens, ["[PERSON_09]"]);
}

#[test]
fn round_trip_returns_the_original_text_once_normalized() {
    let original = "INFORME\nPaciente: Laura Ferzogui Nadal, DNI 12345678Z.\n\
                    Atendida por el Dr. Moreno. Recibido por LAURA FERZOGUI NADAL.\n\
                    Contacto: laura@example.com, tel. 612 345 678.\n\
                    IBAN ES82 0000 0000 0000 0000 0000. Diagnóstico: angina estable";
    let mut map = TokenMap::new();
    let anonymized = anonymize(original, &mut map);
    assert!(!anonymized.contains("12345678Z"));
    assert!(!anonymized.contains("Ferzogui"));
    let reverted = revert(&anonymized, &map);
    assert!(reverted.unknown_tokens.is_empty());
    assert_eq!(fold(&reverted.text), fold(original));
}

#[test]
fn secrets_that_differ_only_in_case_get_different_tokens() {
    let mut map = TokenMap::new();
    let out = anonymize("password=Hunter2 y password=hunter2", &mut map);
    assert_eq!(out, "password=[SECRET_01] y password=[SECRET_02]");
}

#[test]
fn emails_ignore_case_but_not_hyphens() {
    let mut map = TokenMap::new();
    let out = anonymize(
        "Ana@Example.com, ana@example.com, juan-perez@example.com y juanperez@example.com",
        &mut map,
    );
    assert_eq!(out, "[EMAIL_01], [EMAIL_01], [EMAIL_02] y [EMAIL_03]");
}

#[test]
fn user_names_that_differ_only_in_case_get_different_tokens() {
    let mut map = TokenMap::new();
    let out = anonymize(r"C:\Users\JDoe\a.txt y C:\Users\jdoe\b.txt", &mut map);
    assert_eq!(
        out,
        r"C:\Users\[USERNAME_01]\a.txt y C:\Users\[USERNAME_02]\b.txt"
    );
}

#[test]
fn a_loaded_map_keeps_exact_secrets_apart() {
    let mut map = TokenMap::from_entries([(
        "[SECRET_01]".to_owned(),
        MapEntry {
            value: "Hunter2".to_owned(),
            kind: "SECRET".to_owned(),
            category: Category::Secret,
        },
    )]);
    let out = anonymize("password=Hunter2 y password=hunter2", &mut map);
    assert_eq!(out, "password=[SECRET_01] y password=[SECRET_02]");
}
