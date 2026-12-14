//! Person name detection and full detector tests. Every name is invented or
//! a very common first name or surname.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use nemo_core::{CancellationToken, Category, Confidence, Detector, Hit, NoProgress};

fn detect(text: &str) -> Vec<Hit> {
    Detector::new()
        .expect("detector builds")
        .detect(text, &CancellationToken::new(), &NoProgress)
        .expect("detects")
}

fn people(text: &str) -> Vec<(String, Confidence)> {
    detect(text)
        .into_iter()
        .filter(|h| h.category == Category::Person)
        .map(|h| (h.value, h.confidence))
        .collect()
}

#[track_caller]
fn assert_person(text: &str, value: &str, confidence: Confidence) {
    let found = people(text);
    assert!(
        found.iter().any(|(v, c)| v == value && *c == confidence),
        "expected person {value:?} with {confidence:?} in {text:?}, got {found:?}"
    );
}

#[track_caller]
fn assert_no_person(text: &str) {
    let found = people(text);
    assert!(
        found.is_empty(),
        "expected no person in {text:?}, got {found:?}"
    );
}

// --- scoring -------------------------------------------------------------

#[test]
fn given_name_and_surname_reach_the_threshold() {
    // 2 + 2 = 4.
    assert_person(
        "Lo firmó Juan Pérez ayer.",
        "Juan Pérez",
        Confidence::Medium,
    );
}

#[test]
fn given_name_alone_is_uncertain() {
    // 2 < 4.
    assert_person("ayer vino Juan a la oficina", "Juan", Confidence::Low);
}

#[test]
fn title_plus_surname_reaches_the_threshold() {
    // 3 + 2 = 5.
    assert_person("el Sr. Pérez llegó tarde", "Pérez", Confidence::Medium);
    assert_person(
        "atendida por la Dra. Martínez",
        "Martínez",
        Confidence::Medium,
    );
}

#[test]
fn title_with_unknown_name_is_uncertain() {
    // 3 < 4.
    assert_person("el Sr. Zorbaldo llegó", "Zorbaldo", Confidence::Low);
}

#[test]
fn label_plus_given_name_reaches_the_threshold() {
    // 3 + 2 = 5.
    assert_person(
        "Paciente: Laura Zorbaldo",
        "Laura Zorbaldo",
        Confidence::Medium,
    );
}

#[test]
fn label_with_unknown_name_is_uncertain() {
    // 3 < 4.
    assert_person(
        "Titular: Zorbaldo Quirtelo",
        "Zorbaldo Quirtelo",
        Confidence::Low,
    );
}

#[test]
fn one_word_never_counts_as_given_name_and_surname() {
    // "Martín" is in both lists, but a single word scores 2, not 4.
    assert_person("habló con Martín sobre el tema", "Martín", Confidence::Low);
}

#[test]
fn particles_join_compound_names() {
    // 3 (title) + 2 + 2 = 7.
    assert_person(
        "Dña. María de la Cruz Martínez compareció",
        "María de la Cruz Martínez",
        Confidence::Medium,
    );
}

#[test]
fn catalan_label_and_particle() {
    assert_person(
        "Signat per Jordi Puig i Ferrer",
        "Jordi Puig i Ferrer",
        Confidence::Medium,
    );
}

#[test]
fn uppercase_names_are_detected() {
    assert_person("PACIENTE: LAURA GARCÍA", "LAURA GARCÍA", Confidence::Medium);
}

// --- what is not a name -----------------------------------------------------

#[test]
fn common_capitalized_words_are_not_names() {
    assert_no_person("Contrato de arrendamiento. Ayer el Juzgado lo firmó en Madrid.");
    assert_no_person("Lunes, 3 de mayo");
}

#[test]
fn capitalized_words_without_any_signal_are_ignored() {
    assert_no_person("Quirtelo Zorbaldo Ferzogui");
}

#[test]
fn punctuation_and_line_breaks_split_names() {
    let found = people("Juan.\nPérez");
    assert!(
        found
            .iter()
            .all(|(v, _)| v != "Juan.\nPérez" && !v.contains('\n')),
        "names must not span punctuation or lines: {found:?}"
    );
}

#[test]
fn more_than_five_name_words_is_uncertain_not_dropped() {
    assert_person(
        "Juan Pedro Pablo Luis Carlos Martínez",
        "Juan Pedro Pablo Luis Carlos Martínez",
        Confidence::Low,
    );
}

#[test]
fn conjunction_splits_names_that_exceed_the_limit() {
    let text = "Paciente: Juan Pérez García y Ana López Ruiz";
    assert_person(text, "Juan Pérez García", Confidence::Medium);
    assert_person(text, "Ana López Ruiz", Confidence::Medium);
}

#[test]
fn uppercase_particles_join_names() {
    assert_person(
        "PACIENTE: MARÍA DE LA CRUZ MARTÍNEZ",
        "MARÍA DE LA CRUZ MARTÍNEZ",
        Confidence::Medium,
    );
}

#[test]
fn sentence_initial_unknown_word_before_a_given_name_is_trimmed_but_kept_for_review() {
    assert_person("Llamó Juan Pérez ayer", "Juan Pérez", Confidence::Medium);
    // The trimmed word is not replaced, but it is never silently dropped.
    assert_person("Llamó Juan Pérez ayer", "Llamó", Confidence::Low);
    assert_person(
        "Hecho. Nayzorith María López firmó",
        "María López",
        Confidence::Medium,
    );
    assert_person(
        "Hecho. Nayzorith María López firmó",
        "Nayzorith",
        Confidence::Low,
    );
    assert_person(
        "Comparecen Laura García y otros",
        "Laura García",
        Confidence::Medium,
    );
}

#[test]
fn unknown_word_after_a_label_is_never_trimmed() {
    // A rare first name before a common one must not leak.
    assert_person(
        "Paciente: Nayzorith María López",
        "Nayzorith María López",
        Confidence::Medium,
    );
}

#[test]
fn unknown_word_inside_a_sentence_is_never_trimmed() {
    assert_person(
        "ayer vino Nayzorith María López",
        "Nayzorith María López",
        Confidence::Medium,
    );
}

#[test]
fn coordinated_name_inherits_the_label() {
    // Six words split at "y". "Laura Zorbaldo Quirtelo" alone scores 2
    // (Low); with the inherited label it scores 5 (Medium).
    let text = "Paciente: Juan Pérez García y Laura Zorbaldo Quirtelo";
    assert_person(text, "Laura Zorbaldo Quirtelo", Confidence::Medium);
}

#[test]
fn unknown_word_without_a_later_given_name_is_kept() {
    // Zorbaldo may be an unknown given name: keep it rather than leak it.
    assert_person("Zorbaldo García firmó", "Zorbaldo García", Confidence::Low);
}

// --- full detector -----------------------------------------------------------

#[test]
fn company_beats_a_name_inside_it() {
    let hits = detect("contrato con Construcciones García S.L. hoy");
    assert!(hits.iter().any(|h| h.rule_id == "company"));
    assert!(hits.iter().all(|h| h.category != Category::Person));
}

#[test]
fn overlapping_rules_produce_a_single_hit() {
    // phone_es and phone_intl both match this span.
    let hits = detect("llamar al +34 612345678");
    let contact: Vec<_> = hits
        .iter()
        .filter(|h| h.category == Category::Contact)
        .collect();
    assert_eq!(contact.len(), 1, "got {contact:?}");
}

#[test]
fn detector_keeps_uncertain_hits_that_overlap_nothing() {
    let hits = detect("DNI 12345678A y teléfono 612 345 678");
    assert!(
        hits.iter()
            .any(|h| h.rule_id == "dni" && h.confidence == Confidence::Low)
    );
    assert!(hits.iter().any(|h| h.rule_id == "phone_es"));
}

#[test]
fn conjunction_before_a_given_name_separates_two_people() {
    let text = "Firmado por Laura García y Juan Pérez.";
    assert_person(text, "Laura García", Confidence::Medium);
    assert_person(text, "Juan Pérez", Confidence::Medium);
}

#[test]
fn conjunction_before_a_surname_keeps_one_name() {
    // Catalan double surname: "i" joins the two surnames of one person.
    assert_person(
        "Signat per Pere Puig i Ferrer",
        "Pere Puig i Ferrer",
        Confidence::Medium,
    );
}

#[test]
fn second_surname_that_is_also_a_given_name_stays_in_the_name() {
    // "Martí" is both a given name and a surname: with nothing after it, it is
    // the second surname, not a new person.
    assert_person(
        "Lo firmó Pere Puig i Martí ayer",
        "Pere Puig i Martí",
        Confidence::Medium,
    );
}

#[test]
fn geographic_surnames_still_count_as_surnames() {
    // Over-replacing a place name is acceptable; leaking a surname is not.
    assert_person(
        "Lo firmó Juan del Río ayer",
        "Juan del Río",
        Confidence::Medium,
    );
    assert_person("Lo firmó Ana Sierra ayer", "Ana Sierra", Confidence::Medium);
}

fn reason_of(text: &str, value: &str) -> Option<String> {
    detect(text)
        .into_iter()
        .find(|h| h.value == value)
        .and_then(|h| h.reason)
}

#[test]
fn uncertain_names_explain_their_score() {
    assert_eq!(
        reason_of("ayer vino Juan a la oficina", "Juan").as_deref(),
        Some("low score: 2/4, no title or label")
    );
    assert_eq!(
        reason_of("el Sr. Zorbaldo llegó", "Zorbaldo").as_deref(),
        Some("low score: 3/4")
    );
    assert_eq!(
        reason_of("Llamó Juan Pérez ayer", "Llamó").as_deref(),
        Some("left out of the name that follows it")
    );
}

#[test]
fn replaced_names_have_no_reason() {
    assert_eq!(reason_of("Lo firmó Juan Pérez ayer.", "Juan Pérez"), None);
}

// --- hyphens and Unicode spaces ----------------------------------------

#[test]
fn hyphenated_surname_scores_as_a_surname() {
    // Ana (given) + Pérez-Gómez (two surnames) = 4, no title or label.
    assert_person(
        "Firmó Ana Pérez-Gómez",
        "Ana Pérez-Gómez",
        Confidence::Medium,
    );
}

#[test]
fn hyphenated_word_of_unknown_parts_is_not_a_surname() {
    assert_no_person("Firmó Xyzzy-Qwerty");
}

#[test]
fn non_breaking_space_is_a_gap_between_names() {
    assert_person(
        "Lo firmó Juan\u{a0}Pérez ayer.",
        "Juan\u{a0}Pérez",
        Confidence::Medium,
    );
    assert_person(
        "Lo firmó Juan\u{202f}Pérez ayer.",
        "Juan\u{202f}Pérez",
        Confidence::Medium,
    );
}

#[test]
fn non_breaking_space_after_a_title_counts_as_title_gap() {
    // Title 3 + surname 2 = 5.
    assert_person("Sr.\u{a0}Pérez", "Pérez", Confidence::Medium);
    assert_person("Sr. Pérez", "Pérez", Confidence::Medium);
}
