//! Extraction tests for plain-text formats. Every value is invented.

// Test helpers may panic: a failed expectation is a failed test.
#![allow(clippy::expect_used)]

use std::path::PathBuf;

use nemo_core::{CancellationToken, ExtractError, Format, NoProgress, extract_bytes, extract_file};

fn extract(format: Format, bytes: &[u8]) -> String {
    extract_bytes(format, bytes, &CancellationToken::new(), &NoProgress)
        .expect("extracts")
        .text
}

/// A fresh directory under the system temp dir, removed by the caller.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nemo-extract-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

// --- normalization -----------------------------------------------------------

#[test]
fn line_endings_become_lf() {
    assert_eq!(
        extract(Format::Txt, b"uno\r\ndos\rtres"),
        "uno\ndos\ntres\n"
    );
}

#[test]
fn zero_width_characters_are_removed() {
    let text = "Ju\u{200B}an P\u{200D}érez\u{FEFF}\u{2060}";
    assert_eq!(extract(Format::Txt, text.as_bytes()), "Juan Pérez\n");
}

#[test]
fn consecutive_blank_lines_collapse_to_one() {
    assert_eq!(
        extract(Format::Txt, b"uno\n\n\n   \n\ndos\n\n\n"),
        "uno\n\ndos\n"
    );
}

// --- encodings -----------------------------------------------------------------

#[test]
fn utf8_bom_is_stripped() {
    assert_eq!(extract(Format::Txt, b"\xEF\xBB\xBFhola"), "hola\n");
}

#[test]
fn windows_1252_is_decoded() {
    assert_eq!(
        extract(Format::Txt, b"Jos\xE9 P\xE9rez, a\xF1o"),
        "José Pérez, año\n"
    );
}

#[test]
fn markdown_is_kept_as_is() {
    let md = "# Title\n\n- item **bold**\n";
    assert_eq!(extract(Format::Markdown, md.as_bytes()), md);
}

// --- csv / tsv ---------------------------------------------------------------------

#[test]
fn comma_csv_becomes_a_markdown_table() {
    let csv = b"name,email\nAna Zorbaldo,ana@example.com\nJuan Quirtelo,juan@example.com\n";
    assert_eq!(
        extract(Format::Csv, csv),
        "| name | email |\n|---|---|\n| Ana Zorbaldo | ana@example.com |\n\
         | Juan Quirtelo | juan@example.com |\n"
    );
}

#[test]
fn semicolon_csv_in_windows_1252_is_detected() {
    // What Excel in Spanish exports by default.
    let csv = b"nombre;poblaci\xF3n\nAna;Le\xF3n\nJos\xE9;C\xE1diz\n";
    assert_eq!(
        extract(Format::Csv, csv),
        "| nombre | población |\n|---|---|\n| Ana | León |\n| José | Cádiz |\n"
    );
}

#[test]
fn tab_separated_values_are_detected() {
    let tsv = b"a\tb\n1\t2\n";
    assert_eq!(
        extract(Format::Tsv, tsv),
        "| a | b |\n|---|---|\n| 1 | 2 |\n"
    );
}

#[test]
fn quoted_cells_keep_separators_and_escape_pipes_and_newlines() {
    let csv = b"note,amount\n\"one, two | three\",\"10\nEUR\"\n";
    assert_eq!(
        extract(Format::Csv, csv),
        "| note | amount |\n|---|---|\n| one, two \\| three | 10 EUR |\n"
    );
}

#[test]
fn ragged_rows_are_padded() {
    let csv = b"a,b,c\n1\n2,3\n";
    assert_eq!(
        extract(Format::Csv, csv),
        "| a | b | c |\n|---|---|---|\n| 1 |  |  |\n| 2 | 3 |  |\n"
    );
}

// --- json -------------------------------------------------------------------------

#[test]
fn json_is_wrapped_in_a_code_block() {
    let json = br#"{"name": "Ana Zorbaldo", "dni": "12345678Z"}"#;
    assert_eq!(
        extract(Format::Json, json),
        "```json\n{\"name\": \"Ana Zorbaldo\", \"dni\": \"12345678Z\"}\n```\n"
    );
}

#[test]
fn invalid_json_is_corrupt() {
    let err = extract_bytes(
        Format::Json,
        b"{\"a\": ",
        &CancellationToken::new(),
        &NoProgress,
    )
    .expect_err("invalid json");
    assert!(matches!(err, ExtractError::Corrupt { format: "json" }));
}

// --- files ----------------------------------------------------------------------------

#[test]
fn format_comes_from_the_extension_ignoring_case() {
    assert_eq!(Format::from_path("a/NOTES.TXT".as_ref()), Some(Format::Txt));
    assert_eq!(Format::from_path("data.Csv".as_ref()), Some(Format::Csv));
    assert_eq!(
        Format::from_path("readme.markdown".as_ref()),
        Some(Format::Markdown)
    );
    assert_eq!(Format::from_path("old.doc".as_ref()), None);
    assert_eq!(Format::from_path("no_extension".as_ref()), None);
}

#[test]
fn extract_file_reads_and_extracts() {
    let dir = temp_dir("read");
    let path = dir.join("nota.txt");
    std::fs::write(&path, b"hola\r\n").expect("write");
    let out = extract_file(&path, &CancellationToken::new(), &NoProgress);
    std::fs::remove_dir_all(&dir).expect("cleanup");
    assert_eq!(out.expect("extracts").text, "hola\n");
}

#[test]
fn unsupported_extension_is_reported() {
    let err = extract_file(
        "informe.doc".as_ref(),
        &CancellationToken::new(),
        &NoProgress,
    )
    .expect_err("unsupported");
    assert!(matches!(err, ExtractError::Unsupported { ref extension } if extension == "doc"));
}

#[test]
fn missing_file_is_reported() {
    let err = extract_file(
        "/definitely/not/here.txt".as_ref(),
        &CancellationToken::new(),
        &NoProgress,
    )
    .expect_err("missing");
    assert!(matches!(err, ExtractError::NotFound));
}

#[test]
fn cancelled_token_stops_extraction() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let err = extract_bytes(Format::Txt, b"hola", &cancel, &NoProgress).expect_err("cancelled");
    assert!(matches!(err, ExtractError::Cancelled));
}

#[test]
fn soft_hyphens_are_removed() {
    // An invisible soft hyphen can split a name or an identifier.
    let text = "P\u{AD}érez 1234\u{AD}5678Z";
    assert_eq!(extract(Format::Txt, text.as_bytes()), "Pérez 12345678Z\n");
}

#[test]
fn a_ragged_table_is_padded_to_its_widest_row() {
    assert_eq!(
        extract(Format::Csv, b"a,b,c\nd\ne,f\n"),
        "| a | b | c |\n|---|---|---|\n| d |  |  |\n| e | f |  |\n"
    );
}

#[test]
fn a_csv_that_would_render_too_many_cells_is_rejected() {
    // 1000 rows padded to the 50,001 fields of the first one: just over 50
    // million cells, from a ~50 KB file.
    let mut csv = ",".repeat(50_000);
    csv.push('\n');
    csv.push_str(&"x\n".repeat(999));
    let err = extract_bytes(
        Format::Csv,
        csv.as_bytes(),
        &CancellationToken::new(),
        &NoProgress,
    )
    .expect_err("too large");
    assert!(matches!(err, ExtractError::TooLarge { .. }));
}
