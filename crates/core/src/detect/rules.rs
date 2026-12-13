//! Built-in detection rules.
//!
//! Patterns look for Spanish and Catalan terms inside documents. All of them use
//! the `regex` crate, which guarantees linear-time matching.

use super::{Category, Confidence, RuleSpec};
use crate::validate;

use Category::*;
use Confidence::*;

pub(super) static SPECS: &[RuleSpec] = &[
    // --- identity -------------------------------------------------------
    RuleSpec {
        id: "dni",
        category: Identity,
        confidence: High,
        // Plain or with thousands dots: 12345678Z, 12.345.678-Z.
        pattern: r"\b(?:\d{8}|\d{2}\.\d{3}\.\d{3})[ -]?[A-Za-z]\b",
        validate: Some(validate::is_valid_dni),
        trim_on_failure: false,
        uncertain_shape: Some(has_uppercase_control_letter),
    },
    RuleSpec {
        id: "nie",
        category: Identity,
        confidence: High,
        pattern: r"\b[XYZxyz][ -]?\d{7}[ -]?[A-Za-z]\b",
        validate: Some(validate::is_valid_nie),
        trim_on_failure: false,
        uncertain_shape: Some(has_uppercase_prefix_and_letter),
    },
    RuleSpec {
        id: "cif",
        category: Identity,
        confidence: High,
        // Digits plain or with thousands dots: B12345674, B-12.345.674.
        pattern: r"\b[ABCDEFGHJNPQRSUVWabcdefghjnpqrsuvw]-?(?:\d{7}-?|\d{2}\.\d{3}\.\d{2})[0-9A-Ja-j]\b",
        validate: Some(validate::is_valid_cif),
        trim_on_failure: false,
        uncertain_shape: Some(has_cif_letter_control),
    },
    RuleSpec {
        id: "nss",
        category: Identity,
        confidence: High,
        pattern: r"\b\d{2}[ /-]?\d{8}[ /-]?\d{2}\b",
        validate: Some(validate::is_valid_nss),
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        // Without a label, passport numbers are indistinguishable from other codes.
        id: "passport",
        category: Identity,
        confidence: Medium,
        pattern: r"(?i:\b(?:pasaporte|passaport)\s*(?:n\.?º|núm\.?|número|no\.?)?\s*[:.]?\s*)(?P<v>[A-Z]{2,3}\d{6})\b",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        // Current Spanish format: 4 digits and 3 consonants (no vowels, Ñ or Q).
        id: "plate",
        category: Identity,
        confidence: Medium,
        pattern: r"\b\d{4}[ -]?[BCDFGHJKLMNPRSTVWXYZ]{3}\b",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    // --- contact --------------------------------------------------------
    RuleSpec {
        id: "email",
        category: Contact,
        confidence: High,
        pattern: r"(?i)\b[a-z0-9._%+-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}\b",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        // Spanish numbers: 9 digits starting with 6, 7, 8 or 9, optional +34 / 0034.
        id: "phone_es",
        category: Contact,
        confidence: Medium,
        pattern: r"(?:(?:\+|\b00)34[ .-]?|\b)[6789](?:[ .-]?\d){8}\b",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        id: "phone_intl",
        category: Contact,
        confidence: Medium,
        pattern: r"\+[1-9]\d{0,2}[ .-]?\d(?:[ .-]?\d){6,13}\b",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        id: "address",
        category: Contact,
        confidence: Medium,
        pattern: r"(?i)(?:\b(?:calle|avenida|avda\.|av\.|plaza|pza\.|paseo|ronda|camino|travesía|carretera|ctra\.|carrer|avinguda|plaça|passeig|camí|travessera)|\bc/|\bpl\.|\bpº)\s*\p{L}[^\n,;]{1,60}?,?\s*(?:n\.?º|núm\.?|número)?\s*\d{1,4}\b",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        // Decimal latitude, longitude pair.
        id: "gps",
        category: Contact,
        confidence: Medium,
        pattern: r"-?\b\d{1,2}\.\d{4,}\s*,\s*-?\d{1,3}\.\d{4,}\b",
        validate: Some(is_valid_coordinate_pair),
        trim_on_failure: false,
        uncertain_shape: None,
    },
    // --- financial ------------------------------------------------------
    RuleSpec {
        id: "iban",
        category: Financial,
        confidence: High,
        // Groups of four, or the Spanish account layout (4-4-2-10), with
        // spaces or dashes. The account layout goes first: the regex takes
        // the first alternative that matches, and groups of four would stop
        // at its 2-digit group.
        pattern: r"\b[A-Za-z]{2}\d{2}(?:[ -]?\d{4}[ -]?\d{4}[ -]?\d{2}[ -]?\d{10}|(?:[ -]?[A-Za-z0-9]{4}){2,7}(?:[ -]?[A-Za-z0-9]{1,4})?)\b",
        validate: Some(validate::is_valid_iban),
        trim_on_failure: true,
        uncertain_shape: Some(has_iban_shape),
    },
    RuleSpec {
        id: "card",
        category: Financial,
        confidence: High,
        pattern: r"\b\d(?:[ -]?\d){12,18}\b",
        validate: Some(validate::is_valid_luhn),
        trim_on_failure: true,
        uncertain_shape: None,
    },
    RuleSpec {
        // Without a label, a BIC is indistinguishable from an uppercase word.
        id: "bic",
        category: Financial,
        confidence: Medium,
        pattern: r"(?i:\b(?:bic|swift)(?:\s*/\s*(?:bic|swift))?\s*[:.]?\s*)(?P<v>[A-Z]{6}[A-Z0-9]{2}(?:[A-Z0-9]{3})?)\b",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    // --- organization ---------------------------------------------------
    RuleSpec {
        id: "company",
        category: Organization,
        confidence: Medium,
        pattern: r"\b(?:\p{Lu}[\p{L}\p{N}&'-]*(?:\s+(?:de|del|la|las|los|y|i|&))?,?\s+){1,6}(?:S\.?\s?L\.?\s?L\b\.?(?:P\b\.?)?|S\.?\s?L\b\.?(?:U\b\.?)?|S\.?\s?A\b\.?(?:U\b\.?)?|S\.?\s?C\.?\s?P\b\.?|S\.?\s?Coop\b\.?|S\.?\s?C\b\.?)",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    // --- health ---------------------------------------------------------
    RuleSpec {
        id: "nhc",
        category: Health,
        confidence: Medium,
        pattern: r"(?i:\b(?:NHC|historia\s+cl[ií]nica|hist[oò]ria\s+cl[ií]nica)\s*(?:n\.?º|núm\.?|número)?\s*[:.]?\s*)(?P<v>[A-Z0-9-]*\d[A-Z0-9-]*)\b",
        validate: Some(has_min_len_4),
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        // CatSalut CIP: 4 letters and 10 digits, with or without a label.
        id: "cip",
        category: Health,
        confidence: Medium,
        pattern: r"(?:(?i:\b(?:CIP|tarjeta\s+sanitaria|targeta\s+sanit[aà]ria|TSI)\s*[:.]?\s*)(?P<v>[A-Z0-9]*\d[A-Z0-9]*)|\b[A-Z]{4}\d{10})\b",
        validate: Some(has_min_len_8),
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        // ICD-10 codes: with a decimal part anywhere, or bare after a label.
        id: "icd10",
        category: Health,
        confidence: Medium,
        pattern: r"(?:(?i:\b(?:CIE|ICD)(?:[ -]?10)?\s*[:.]?\s*)(?P<v>[A-TV-Z]\d{2}(?:\.[0-9A-Z]{1,4})?)|\b[A-TV-Z]\d{2}\.[0-9A-Z]{1,4})\b",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        // Free text after a clinical label, up to the end of the line.
        id: "health_label",
        category: Health,
        confidence: Medium,
        pattern: r"(?im)\b(?:diagn[oóò]stic[oa]?|tratamiento|tractament|antecedentes|antecedents|anamnesis|anamnesi|alergias?|al·lèrgi(?:a|es)|medicaci[oó]n?|juicio\s+cl[ií]nico|judici\s+cl[ií]nic)\s*:[ \t]*(?P<v>[^\s].*)$",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    // --- legal ----------------------------------------------------------
    RuleSpec {
        id: "case_number",
        category: Legal,
        confidence: Medium,
        pattern: r"(?i:\b(?:expediente|expedient|exp\.|autos|procedimiento|procediment|recurso|recurs|rollo)\s*(?:n\.?º|núm\.?|número)?\s*[:.]?\s*)(?P<v>(?:[A-Z]{1,4}\s?)?\d{1,6}\s?/\s?\d{2,4}(?:-[A-Z0-9]+)?)\b",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        // NIG: 19 digits (5 + 2 + 1 + 4 + 7).
        id: "nig",
        category: Legal,
        confidence: Medium,
        pattern: r"(?i:\bNIG\s*[:.]?\s*)(?P<v>\d{5}\s?\d{2}\s?\d\s?\d{4}\s?\d{7})\b",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        id: "birth_date",
        category: Legal,
        confidence: Medium,
        pattern: r"(?i:\b(?:fecha\s+de\s+nacimiento|f\.\s?nac\.|nacid[oa]\s+el|data\s+de\s+naixement|nascut\s+el|nascuda\s+el)\s*[:.]?\s*)(?P<v>\d{1,2}[/.-]\d{1,2}[/.-]\d{2,4}|\d{1,2}\s+(?i:de|d')\s*\p{L}+\s+(?i:de|del)\s+\d{4})\b",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    // --- secret ---------------------------------------------------------
    RuleSpec {
        id: "api_key",
        category: Secret,
        confidence: High,
        pattern: r"\b(?:AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{22,}|xox[abprs]-[A-Za-z0-9-]{10,}|[rs]k_(?:live|test)_[A-Za-z0-9]{16,}|AIza[0-9A-Za-z_-]{35}|sk-[A-Za-z0-9_-]{20,})",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        id: "jwt",
        category: Secret,
        confidence: High,
        pattern: r"\beyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        id: "private_key",
        category: Secret,
        confidence: High,
        pattern: r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        id: "connection_string",
        category: Secret,
        confidence: High,
        pattern: r"\b(?:postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|redis|rediss|amqps?|mssql|sqlserver)://[^\s'\x22<>]+",
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        // Only the value is replaced; the key stays readable.
        id: "credential_assignment",
        category: Secret,
        confidence: Medium,
        // The key may be quoted, as in JSON: "password": "value", and may
        // have a prefix or suffix: DB_PASSWORD, client_secret, SECRET_KEY.
        // After an auth scheme (`Bearer abc`), the value is what follows it.
        pattern: r#"(?i:\b(?:[a-z0-9]+[_-])*(?:password|passwd|pwd|contraseña|contrasenya|token|secret|api[_-]?key|access[_-]?key)(?:[_-][a-z0-9]+)*["']?\s*[=:]\s*)["']?(?i:(?:bearer|basic)[ \t]+)?(?P<v>[^\s;,&"']+)"#,
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
    // --- technical ------------------------------------------------------
    RuleSpec {
        id: "ipv4",
        category: Technical,
        confidence: Medium,
        pattern: r"\b(?:\d{1,3}\.){3}\d{1,3}\b",
        validate: Some(is_valid_ipv4),
        trim_on_failure: false,
        uncertain_shape: None,
    },
    RuleSpec {
        // Only the user name segment is replaced.
        id: "user_path",
        category: Technical,
        confidence: Medium,
        pattern: r#"(?m)(?:(?i:\b[A-Z]:\\(?:Users|Documents and Settings)\\)|(?:^|[\s"'(=])(?:/home/|/Users/))(?P<v>[^\\/\s:*?"<>|]+)"#,
        validate: None,
        trim_on_failure: false,
        uncertain_shape: None,
    },
];

/// DNI with an uppercase control letter: `12345678A`, never `12345678 a`.
fn has_uppercase_control_letter(value: &str) -> bool {
    value.chars().last().is_some_and(|c| c.is_ascii_uppercase())
}

/// NIE with an uppercase X/Y/Z prefix and control letter.
fn has_uppercase_prefix_and_letter(value: &str) -> bool {
    value.starts_with(['X', 'Y', 'Z']) && has_uppercase_control_letter(value)
}

/// CIF with an uppercase organization letter and an uppercase control letter
/// (A to J). A digit control is not enough: one letter plus eight digits is
/// also the shape of invoice and reference numbers.
fn has_cif_letter_control(value: &str) -> bool {
    value.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && value.chars().last().is_some_and(|c| matches!(c, 'A'..='J'))
}

/// IBAN shape: uppercase country code, two check digits, uppercase
/// alphanumeric body and a plausible length: the registry length for known
/// countries, 15 to 34 characters otherwise.
fn has_iban_shape(value: &str) -> bool {
    let compact: String = value.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
    let bytes = compact.as_bytes();
    let length_ok = match compact.get(..2).and_then(validate::iban_length) {
        Some(len) => compact.len() == len,
        None => (15..=34).contains(&compact.len()),
    };
    length_ok
        && bytes[..2].iter().all(u8::is_ascii_uppercase)
        && bytes[2..4].iter().all(u8::is_ascii_digit)
        && bytes[4..]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn has_min_len_4(value: &str) -> bool {
    value.len() >= 4
}

fn has_min_len_8(value: &str) -> bool {
    value.len() >= 8
}

fn is_valid_ipv4(value: &str) -> bool {
    value.split('.').all(|octet| octet.parse::<u8>().is_ok())
}

fn is_valid_coordinate_pair(value: &str) -> bool {
    let mut parts = value.split(',').map(|p| p.trim().parse::<f64>());
    match (parts.next(), parts.next(), parts.next()) {
        (Some(Ok(lat)), Some(Ok(lon)), None) => lat.abs() <= 90.0 && lon.abs() <= 180.0,
        _ => false,
    }
}
