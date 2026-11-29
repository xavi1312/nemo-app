//! Plain-text formats: txt, md, csv, tsv and json.

use encoding_rs::{Encoding, WINDOWS_1252};

use super::{ExtractError, Format, table};

/// Characters that are invisible but can split words and hide values:
/// zero-width characters and the soft hyphen.
const INVISIBLE_CHARS: &[char] = &[
    '\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}', '\u{FEFF}', '\u{AD}',
];
/// Records sampled to choose the CSV separator.
const SEPARATOR_SAMPLE: usize = 50;

/// Decodes text: UTF-8 (with or without BOM), UTF-16 with BOM, or else
/// Windows-1252, the usual encoding of files saved by older Spanish software.
pub(super) fn decode(bytes: &[u8]) -> String {
    if let Some((encoding, bom_len)) = Encoding::for_bom(bytes) {
        let (text, _) = encoding.decode_without_bom_handling(&bytes[bom_len..]);
        return text.into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => WINDOWS_1252
            .decode_without_bom_handling(bytes)
            .0
            .into_owned(),
    }
}

/// LF line endings, no zero-width characters, whitespace-only lines emptied
/// and runs of blank lines reduced to one. Non-empty text ends with `\n`.
pub(crate) fn normalize(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0;
    for line in text.split('\n') {
        let line: String = line
            .chars()
            .filter(|c| !INVISIBLE_CHARS.contains(c))
            .collect();
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run == 1 && !out.is_empty() {
                out.push('\n');
            }
            continue;
        }
        blank_run = 0;
        out.push_str(&line);
        out.push('\n');
    }
    // A trailing blank line (from the run handling) is not kept.
    while out.ends_with("\n\n") {
        out.pop();
    }
    out
}

/// CSV or TSV as a Markdown table. The separator (`,`, `;` or tab) is detected.
pub(super) fn delimited(bytes: &[u8], format: Format) -> String {
    let text = decode(bytes);
    let preferred = if format == Format::Tsv { b'\t' } else { b',' };
    let separator = detect_separator(&text, preferred);
    let rows: Vec<Vec<String>> = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(separator)
        .from_reader(text.as_bytes())
        .records()
        .filter_map(Result::ok)
        .map(|record| record.iter().map(str::to_owned).collect())
        .collect();
    table::render(&rows)
}

/// The separator whose sample has the most rows sharing one column count
/// above 1; ties go to `preferred`, then to the order `,` `;` tab.
fn detect_separator(text: &str, preferred: u8) -> u8 {
    let mut candidates = vec![preferred];
    candidates.extend(b",;\t".iter().copied().filter(|c| *c != preferred));
    let mut best = (preferred, 0usize, 0usize);
    for separator in candidates {
        let counts: Vec<usize> = csv::ReaderBuilder::new()
            .has_headers(false)
            .flexible(true)
            .delimiter(separator)
            .from_reader(text.as_bytes())
            .records()
            .take(SEPARATOR_SAMPLE)
            .filter_map(Result::ok)
            .map(|r| r.len())
            .collect();
        let Some(&columns) = counts.first() else {
            continue;
        };
        if columns < 2 {
            continue;
        }
        let consistent = counts.iter().filter(|&&n| n == columns).count();
        if (consistent, columns) > (best.1, best.2) {
            best = (separator, consistent, columns);
        }
    }
    best.0
}

/// JSON is validated and kept as written, inside a fenced code block.
pub(super) fn json(bytes: &[u8]) -> Result<String, ExtractError> {
    let text = decode(bytes);
    serde_json::from_str::<serde::de::IgnoredAny>(&text)
        .map_err(|_| ExtractError::Corrupt { format: "json" })?;
    Ok(format!("```json\n{}\n```\n", text.trim()))
}
