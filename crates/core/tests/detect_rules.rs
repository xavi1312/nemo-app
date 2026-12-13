//! Per-rule detection tests. Every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use nemo_core::{Category, Confidence, Hit, RuleSet};

fn detect(text: &str) -> Vec<Hit> {
    RuleSet::new().expect("built-in rules compile").detect(text)
}

#[track_caller]
fn assert_detects(text: &str, rule_id: &str, value: &str) {
    let hits = detect(text);
    let found = hits
        .iter()
        .any(|h| h.rule_id == rule_id && h.value == value && h.confidence > Confidence::Low);
    assert!(
        found,
        "expected rule `{rule_id}` to detect {value:?} in {text:?}, got {:?}",
        hits.iter()
            .map(|h| (h.rule_id, &h.value))
            .collect::<Vec<_>>()
    );
}

#[track_caller]
fn assert_uncertain(text: &str, rule_id: &str, value: &str) {
    let hits = detect(text);
    let found = hits
        .iter()
        .any(|h| h.rule_id == rule_id && h.value == value && h.confidence == Confidence::Low);
    assert!(
        found,
        "expected rule `{rule_id}` to flag {value:?} as uncertain in {text:?}, got {:?}",
        hits.iter()
            .map(|h| (h.rule_id, &h.value, h.confidence))
            .collect::<Vec<_>>()
    );
}

#[track_caller]
fn assert_not_detected(text: &str, rule_id: &str) {
    let hits = detect(text);
    let found: Vec<_> = hits.iter().filter(|h| h.rule_id == rule_id).collect();
    assert!(
        found.is_empty(),
        "expected rule `{rule_id}` not to fire in {text:?}, got {found:?}"
    );
}

#[test]
fn every_rule_compiles() {
    let rules = RuleSet::new().expect("built-in rules compile");
    assert!(rules.rule_ids().count() >= 25);
}

#[test]
fn hit_offsets_point_to_the_value() {
    let text = "DNI del titular: 12345678Z.";
    let hit = detect(text)
        .into_iter()
        .find(|h| h.rule_id == "dni")
        .expect("dni hit");
    assert_eq!(&text[hit.start..hit.end], "12345678Z");
    assert_eq!(hit.category, Category::Identity);
    assert_eq!(hit.confidence, Confidence::High);
}

#[test]
fn hits_are_sorted_by_position() {
    let hits = detect("Email ana@example.com, DNI 12345678Z, tel. 612 345 678");
    let starts: Vec<_> = hits.iter().map(|h| h.start).collect();
    let mut sorted = starts.clone();
    sorted.sort_unstable();
    assert_eq!(starts, sorted);
}

// --- identity ----------------------------------------------------------

#[test]
fn dni() {
    assert_detects("con DNI 12345678Z y domicilio", "dni", "12345678Z");
    assert_detects("DNI: 87654321-X", "dni", "87654321-X");
    // Thousands dots are a common way to write it.
    assert_detects("con D.N.I. n.º 12.345.678-Z y", "dni", "12.345.678-Z");
    assert_detects("DNI 12.345.678Z", "dni", "12.345.678Z");
    assert_uncertain("DNI 12.345.678-A", "dni", "12.345.678-A");
    // Wrong control letter with an unmistakable shape: uncertain, not dropped.
    assert_uncertain("con DNI 12345678A", "dni", "12345678A");
    // A lowercase letter after a space is too ambiguous to flag.
    assert_not_detected("pagó 12345678 a Juan", "dni");
    assert_not_detected("referencia 123456789Z", "dni");
}

#[test]
fn nie() {
    assert_detects("NIE X1234567L", "nie", "X1234567L");
    assert_detects("NIE Y-0000000-Z", "nie", "Y-0000000-Z");
    assert_uncertain("NIE X1234567A", "nie", "X1234567A");
    assert_not_detected("código x1234567 b", "nie");
}

#[test]
fn cif() {
    assert_detects("CIF B12345674", "cif", "B12345674");
    assert_detects("NIF Q1234567D", "cif", "Q1234567D");
    // Thousands dots, with or without the hyphen after the letter.
    assert_detects("CIF B-12.345.674 de", "cif", "B-12.345.674");
    assert_detects("CIF B12.345.674", "cif", "B12.345.674");
    // A letter control is the unmistakable part of a CIF: B never uses one.
    assert_uncertain("CIF B1234567D", "cif", "B1234567D");
    // Letter plus 8 digits is also the shape of invoices and references.
    assert_not_detected("CIF B12345675", "cif");
    assert_not_detected("factura B12345678", "cif");
    assert_not_detected("ref b12345675", "cif");
}

#[test]
fn nss() {
    assert_detects("NSS 28/12345678/40", "nss", "28/12345678/40");
    assert_detects("afiliación 281234567840.", "nss", "281234567840");
    assert_not_detected("NSS 28/12345678/41", "nss");
}

#[test]
fn passport() {
    assert_detects("Pasaporte n.º: AAA123456", "passport", "AAA123456");
    assert_detects("passaport XY654321", "passport", "XY654321");
    // No label: not a passport.
    assert_not_detected("código AAA123456", "passport");
}

#[test]
fn plate() {
    assert_detects("vehículo matrícula 1234 BCD", "plate", "1234 BCD");
    assert_detects("matrícula 0000-XYZ.", "plate", "0000-XYZ");
    // Vowels are not used on current plates.
    assert_not_detected("año 2024 AEI", "plate");
}

// --- contact -----------------------------------------------------------

#[test]
fn email() {
    assert_detects(
        "escribir a ana.garcia@example.com.",
        "email",
        "ana.garcia@example.com",
    );
    assert_detects(
        "<info+test@mail.example.org>",
        "email",
        "info+test@mail.example.org",
    );
    assert_not_detected("usuario@localhost", "email");
}

#[test]
fn phone_es() {
    assert_detects("tel. 612 345 678", "phone_es", "612 345 678");
    assert_detects("tel. 93 123 45 67", "phone_es", "93 123 45 67");
    assert_detects("+34 612345678", "phone_es", "+34 612345678");
    assert_detects("0034612345678", "phone_es", "0034612345678");
    assert_not_detected("importe 512345678", "phone_es");
    assert_not_detected("ref 61234567", "phone_es");
}

#[test]
fn phone_intl() {
    assert_detects("call +44 20 7946 0000", "phone_intl", "+44 20 7946 0000");
    assert_detects("tel +33 1 23 45 67 89", "phone_intl", "+33 1 23 45 67 89");
    assert_not_detected("+12", "phone_intl");
}

#[test]
fn address() {
    assert_detects(
        "vive en Calle Mayor, 12, 2º 1ª",
        "address",
        "Calle Mayor, 12",
    );
    assert_detects("domicilio en C/ Inventada 45", "address", "C/ Inventada 45");
    assert_detects(
        "Carrer de la Pau, núm. 7",
        "address",
        "Carrer de la Pau, núm. 7",
    );
    assert_detects(
        "Avda. de la Ficción 300",
        "address",
        "Avda. de la Ficción 300",
    );
    assert_not_detected("la calle estaba vacía", "address");
}

#[test]
fn gps() {
    assert_detects("ubicación: 41.3874, 2.1686", "gps", "41.3874, 2.1686");
    assert_detects("(40.4168,-3.7038)", "gps", "40.4168,-3.7038");
    assert_not_detected("valores 95.1234, 2.1234", "gps");
}

// --- financial ---------------------------------------------------------

#[test]
fn iban() {
    assert_detects(
        "IBAN ES82 0000 0000 0000 0000 0000 a nombre de",
        "iban",
        "ES82 0000 0000 0000 0000 0000",
    );
    assert_detects(
        "cuenta ES8200000000000000000000.",
        "iban",
        "ES8200000000000000000000",
    );
    assert_detects("GB82WEST12345698765432", "iban", "GB82WEST12345698765432");
    // Grouped like the old account number (4-4-2-10).
    assert_detects(
        "IBAN ES82 0000 0000 00 0000000000 a nombre de",
        "iban",
        "ES82 0000 0000 00 0000000000",
    );
    // Dashes instead of spaces.
    assert_detects(
        "IBAN ES82-0000-0000-0000-0000-0000.",
        "iban",
        "ES82-0000-0000-0000-0000-0000",
    );
    assert_uncertain(
        "IBAN ES83-0000-0000-0000-0000-0000",
        "iban",
        "ES83-0000-0000-0000-0000-0000",
    );
    // A trailing word swallowed by the pattern does not hide a valid IBAN.
    assert_detects(
        "ES82 0000 0000 0000 0000 0000 BANK",
        "iban",
        "ES82 0000 0000 0000 0000 0000",
    );
    assert_uncertain(
        "IBAN ES83 0000 0000 0000 0000 0000",
        "iban",
        "ES83 0000 0000 0000 0000 0000",
    );
    // The uncertain span does not swallow a trailing word either.
    assert_uncertain(
        "IBAN ES83 0000 0000 0000 0000 0000 BANK",
        "iban",
        "ES83 0000 0000 0000 0000 0000",
    );
    // Lowercase country codes are not unmistakable.
    assert_not_detected("es83 0000 0000 0000 0000 0000", "iban");
    // Non-Spanish IBANs use their country length too, so the trailing word is dropped.
    assert_uncertain(
        "IBAN AT12 3456 7890 1234 5678 BANK",
        "iban",
        "AT12 3456 7890 1234 5678",
    );
    // Wrong lengths are not IBAN-shaped: too short, or a Spanish code that is not 24 long.
    assert_not_detected("ref AB12 CDEF GHIJ", "iban");
    assert_not_detected("pedido ES12 3456 7890 1234", "iban");
    // Uppercase prose after a country-code-like word is not an IBAN.
    assert_not_detected("XX12 CALLE MAYOR 12 BARCELONA", "iban");
}

#[test]
fn card() {
    assert_detects("tarjeta 4111 1111 1111 1111", "card", "4111 1111 1111 1111");
    assert_detects(
        "tarjeta 5555-5555-5555-4444.",
        "card",
        "5555-5555-5555-4444",
    );
    assert_not_detected("tarjeta 4111 1111 1111 1112", "card");
    // All zeros pass Luhn but are never a card number.
    assert_not_detected("referencia 0000 0000 0000 0000", "card");
}

#[test]
fn bic() {
    assert_detects("BIC: ABCDESMMXXX", "bic", "ABCDESMMXXX");
    assert_detects("SWIFT/BIC ABCDESMM", "bic", "ABCDESMM");
    assert_not_detected("DOCUMENT", "bic");
}

// --- organization ------------------------------------------------------

#[test]
fn company() {
    assert_detects(
        "contrato con Construcciones Inventadas S.L. para",
        "company",
        "Construcciones Inventadas S.L.",
    );
    assert_detects("Acme Ficticia, S.A.U.", "company", "Acme Ficticia, S.A.U.");
    assert_detects(
        "Gestoria Exemple i Associats SCP",
        "company",
        "Gestoria Exemple i Associats SCP",
    );
    assert_not_detected("un SLOGAN nuevo", "company");
    assert_not_detected("Acme SLOGAN", "company");
}

// --- health ------------------------------------------------------------

#[test]
fn nhc() {
    assert_detects("NHC: 00123456", "nhc", "00123456");
    assert_detects("Historia clínica n.º HC-998877", "nhc", "HC-998877");
    assert_not_detected("NHC: pendiente", "nhc");
}

#[test]
fn cip() {
    assert_detects("CIP: ABCD0123456789", "cip", "ABCD0123456789");
    assert_detects("paciente ABCD0123456789.", "cip", "ABCD0123456789");
    assert_not_detected("CIP: 123", "cip");
}

#[test]
fn icd10() {
    assert_detects("código E11.9 en el informe", "icd10", "E11.9");
    assert_detects("CIE-10: J45", "icd10", "J45");
    // Bare codes without a label are too ambiguous (road names, models...).
    assert_not_detected("autovía M30 cortada", "icd10");
}

#[test]
fn health_label() {
    assert_detects(
        "Diagnóstico: diabetes tipo 2 controlada\nSiguiente línea",
        "health_label",
        "diabetes tipo 2 controlada",
    );
    assert_detects("Tractament: repòs absolut", "health_label", "repòs absolut");
    assert_not_detected("Diagnóstico:\n", "health_label");
}

#[test]
fn health_label_catalan_forms() {
    assert_detects("Diagnòstic: asma", "health_label", "asma");
    assert_detects("Al·lèrgia: penicil·lina", "health_label", "penicil·lina");
    assert_detects("Anamnesi: tos seca", "health_label", "tos seca");
}

// --- legal -------------------------------------------------------------

#[test]
fn case_number() {
    assert_detects("Autos n.º 123/2024 del juzgado", "case_number", "123/2024");
    assert_detects("Expediente: PO 45/23-B", "case_number", "PO 45/23-B");
    assert_not_detected("expediente pendiente", "case_number");
}

#[test]
fn nig() {
    assert_detects(
        "NIG: 08019 42 1 2024 0001234",
        "nig",
        "08019 42 1 2024 0001234",
    );
    assert_detects("NIG 0801942120240001234", "nig", "0801942120240001234");
    assert_not_detected("NIG: 12345", "nig");
}

#[test]
fn birth_date() {
    assert_detects(
        "Fecha de nacimiento: 01/02/1980",
        "birth_date",
        "01/02/1980",
    );
    assert_detects(
        "nacido el 3 de marzo de 1975",
        "birth_date",
        "3 de marzo de 1975",
    );
    assert_detects("Data de naixement: 15-06-1990", "birth_date", "15-06-1990");
    assert_not_detected("Fecha de firma: 01/02/2024", "birth_date");
}

// --- secret ------------------------------------------------------------

#[test]
fn api_key() {
    // Built at runtime so the fake keys do not trip secret scanners.
    let aws = format!("AKIA{}", "A".repeat(16));
    let github = format!("ghp_{}", "a1".repeat(18));
    let generic = format!("sk-{}", "x".repeat(24));
    assert_detects(&format!("key={aws}"), "api_key", &aws);
    assert_detects(&format!("token {github} end"), "api_key", &github);
    assert_detects(&generic, "api_key", &generic);
    assert_not_detected("AKIA123", "api_key");
}

#[test]
fn jwt() {
    let token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJmYWtlIn0.c2lnbmF0dXJl";
    assert_detects(&format!("Bearer {token}"), "jwt", token);
    assert_not_detected("eyJ sin puntos", "jwt");
}

#[test]
fn private_key() {
    let pem = "-----BEGIN RSA PRIVATE KEY-----\nZmFrZQ==\n-----END RSA PRIVATE KEY-----";
    assert_detects(&format!("clave:\n{pem}\nfin"), "private_key", pem);
    assert_not_detected("-----BEGIN PUBLIC KEY-----", "private_key");
}

#[test]
fn connection_string() {
    let url = "postgres://user:fakepass@db.example.com:5432/app";
    assert_detects(&format!("DATABASE_URL={url} "), "connection_string", url);
    assert_not_detected("https://example.com", "connection_string");
}

#[test]
fn credential_assignment() {
    assert_detects("password=hunter2;", "credential_assignment", "hunter2");
    assert_detects(
        "Contraseña: Inventada123",
        "credential_assignment",
        "Inventada123",
    );
    assert_detects("token: \"abc123\"", "credential_assignment", "abc123");
    assert_not_detected("the password policy", "credential_assignment");
}

#[test]
fn credential_keys_with_a_prefix_or_suffix_are_detected() {
    assert_detects("DB_PASSWORD=s3cr3t", "credential_assignment", "s3cr3t");
    assert_detects(
        "AWS_SECRET_ACCESS_KEY=abc123def",
        "credential_assignment",
        "abc123def",
    );
    assert_detects(
        r#"{"client_secret": "Inventada123"}"#,
        "credential_assignment",
        "Inventada123",
    );
    assert_detects("access_token=abc123", "credential_assignment", "abc123");
    assert_detects(
        "SECRET_KEY = abc123def",
        "credential_assignment",
        "abc123def",
    );
    assert_not_detected("the db_password policy", "credential_assignment");
}

#[test]
fn credential_values_after_an_auth_scheme_are_the_secret() {
    assert_detects("token: Bearer abc123", "credential_assignment", "abc123");
    assert_detects(
        "api_key: Basic dXNlcjpwYXNz",
        "credential_assignment",
        "dXNlcjpwYXNz",
    );
    // A lone scheme word is still taken, so nothing after it leaks.
    assert_detects("token: Bearer\nnext", "credential_assignment", "Bearer");
}

// --- technical ---------------------------------------------------------

#[test]
fn ipv4() {
    assert_detects("servidor 192.168.1.10 caído", "ipv4", "192.168.1.10");
    assert_not_detected("versión 999.1.1.1", "ipv4");
}

#[test]
fn user_path() {
    assert_detects(r"C:\Users\jdoe\Documents\file.txt", "user_path", "jdoe");
    assert_detects("ruta /home/jdoe/notes.md", "user_path", "jdoe");
    assert_detects("/Users/jdoe/Desktop", "user_path", "jdoe");
    assert_not_detected("/usr/local/bin", "user_path");
}

#[test]
fn uncertain_identifiers_explain_the_failed_checksum() {
    let hit = detect("con DNI 12345678A")
        .into_iter()
        .find(|h| h.rule_id == "dni")
        .expect("dni hit");
    assert_eq!(hit.reason.as_deref(), Some("checksum failed: dni"));
    let valid = detect("con DNI 12345678Z")
        .into_iter()
        .find(|h| h.rule_id == "dni")
        .expect("dni hit");
    assert_eq!(valid.reason, None);
}

#[test]
fn credential_values_in_json_and_yaml_are_detected() {
    assert_detects(
        r#"{"password": "Inventada123"}"#,
        "credential_assignment",
        "Inventada123",
    );
    assert_detects(
        r#"{'api_key': 'abc123def'}"#,
        "credential_assignment",
        "abc123def",
    );
    assert_detects("token: abc123def", "credential_assignment", "abc123def");
}
