//! Plain-text formats: txt, md, csv, tsv and json.

use encoding_rs::{Encoding, WINDOWS_1252};

use super::{ExtractError, Format, table};
use crate::rewrite::source::{Mapped, Sink, Src, push_char};

/// Characters that are invisible but can split words and hide values:
/// zero-width characters and the soft hyphen.
pub(crate) const INVISIBLE_CHARS: &[char] = &[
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

/// [`normalize`] keeping the source map: every character that stays keeps
/// its origin; the line breaks it writes have none.
pub(crate) fn normalize_mapped(text: &Mapped) -> Mapped {
    let raw = text.text();
    let mut chars: Vec<(char, Option<Src>)> = Vec::with_capacity(raw.len());
    let mut iter = raw.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        let src = text.src_at(i);
        if c == '\r' {
            if iter.peek().is_some_and(|(_, next)| *next == '\n') {
                iter.next();
            }
            chars.push(('\n', src));
        } else {
            chars.push((c, src));
        }
    }
    let mut out = Mapped::default();
    let mut blank_run = 0;
    for line in chars.split(|(c, _)| *c == '\n') {
        let line: Vec<&(char, Option<Src>)> = line
            .iter()
            .filter(|(c, _)| !INVISIBLE_CHARS.contains(c))
            .collect();
        if line.iter().all(|(c, _)| c.is_whitespace()) {
            blank_run += 1;
            if blank_run == 1 && !out.is_empty() {
                out.push_plain("\n");
            }
            continue;
        }
        blank_run = 0;
        for (c, src) in line {
            push_char(&mut out, *c, *src);
        }
        out.push_plain("\n");
    }
    while out.text().ends_with("\n\n") {
        out.truncate(out.text().len() - 1);
    }
    out
}

/// CSV or TSV as a Markdown table. The separator (`,`, `;` or tab) is detected.
pub(super) fn delimited(bytes: &[u8], format: Format) -> Result<String, ExtractError> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_mapped_matches_normalize() {
        let cases = [
            "",
            "\n",
            "a",
            "a\r\nb\rc\n",
            "  \n\n\t\nx\n\n\n\ny  \n \u{200B}\n",
            "Ana\u{AD}Ruiz\u{200B} \r\n\r\n\r\nfin\n\n",
            "\u{FEFF}\u{2060}\n\nz",
            "\r\r\n\n",
        ];
        for case in cases {
            let mut mapped = Mapped::default();
            mapped.push_src(
                case,
                Some(Src {
                    part: 0,
                    node: 0,
                    offset: 0,
                }),
            );
            let out = normalize_mapped(&mapped);
            assert_eq!(out.text(), normalize(case), "{case:?}");
            // Every kept character still points at itself in the input.
            for (range, src) in out.origins() {
                assert_eq!(
                    &out.text()[range.clone()],
                    &case[src.offset..src.offset + range.len()].replace('\r', "\n")
                );
            }
        }
    }
}
