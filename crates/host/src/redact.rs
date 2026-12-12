//! PDF redaction in an isolated child process, for outputs that keep the
//! original format (`SPEC.md` › «Decisiones de la CLI»).
//!
//! The PDF library works on the whole file and inflates streams without a
//! size limit, so redacting a PDF can exhaust memory just like reading one.
//! Each PDF is therefore redacted by `<current exe> redact-worker <original>
//! <staging>`, under the limits of [`crate::worker`]: if the child crashes,
//! runs out of time or the run is cancelled, only the child dies and the file
//! is reported as failed. The child discards its stderr and silences its
//! panics, so no document content reaches the terminal.
//!
//! The parent sends the analyzed text and the values to black out on the
//! child's stdin:
//!
//! ```text
//! <count>\n
//! <start> <end>\n      (one line per value: byte range of the text)
//! <text>               (the rest of the input)
//! ```
//!
//! The child writes the redacted PDF to the `staging` path, a free path next
//! to the final output chosen by the core, and answers on stdout with a single
//! line: `pdf [<kind>:<count> …]` (what was removed), `markdown <reason>` or
//! `error <code>`. The core renames the staged file into place, so a reader
//! never sees a half-written output.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::ops::Range;
use std::path::Path;
use std::process::{Command, ExitCode};

use nemo_core::{
    CancellationToken, ExtractError, MarkdownReason, PdfJob, PdfOutcome, PdfRedactError,
    RedactError, Removed, redact_pdf,
};

use crate::worker::{CANNOT_START, LIMITS, TIMED_OUT, supervise_with_input};

const WRITER_CRASHED: &str =
    "the PDF writer crashed; the file may be malformed or built to exhaust memory";
const WRITER_TIMED_OUT: &str = "the PDF writer ran out of time";
const WRITER_CANNOT_START: &str = "cannot start the PDF writer";
const CANNOT_READ: &str = "cannot read the original again";
const CANNOT_WRITE: &str = "cannot write the redacted PDF";

/// Redacts `job` in a child process. The default [`nemo_core::PdfRedactor`]
/// of the interfaces.
pub fn redact(job: &PdfJob<'_>, cancel: &CancellationToken) -> Result<PdfOutcome, PdfRedactError> {
    let exe = std::env::current_exe().map_err(|_| PdfRedactError::Aborted {
        reason: WRITER_CANNOT_START,
    })?;
    let mut command = Command::new(exe);
    command
        .arg("redact-worker")
        .arg(job.original)
        .arg(job.staging);
    let result = supervise_with_input(command, LIMITS, cancel, Some(encode_input(job)))
        .map_err(|err| match err {
            ExtractError::Cancelled => PdfRedactError::Cancelled,
            ExtractError::Aborted { reason } if reason == TIMED_OUT => PdfRedactError::Aborted {
                reason: WRITER_TIMED_OUT,
            },
            ExtractError::Aborted { reason } if reason == CANNOT_START => PdfRedactError::Aborted {
                reason: WRITER_CANNOT_START,
            },
            _ => PdfRedactError::Aborted {
                reason: WRITER_CRASHED,
            },
        })
        .and_then(|output| parse(&output));
    match &result {
        // The staged file is the output: the core renames it.
        Ok(PdfOutcome::Staged { .. }) if job.staging.is_file() => {}
        Ok(PdfOutcome::Staged { .. }) => {
            return Err(PdfRedactError::Aborted {
                reason: WRITER_CRASHED,
            });
        }
        // Whatever the child left behind is not an output.
        _ => {
            let _ = std::fs::remove_file(job.staging);
        }
    }
    result
}

/// What the child reads: the values and the text.
fn encode_input(job: &PdfJob<'_>) -> Vec<u8> {
    let mut out = format!("{}\n", job.values.len()).into_bytes();
    for range in job.values {
        out.extend_from_slice(format!("{} {}\n", range.start, range.end).as_bytes());
    }
    out.extend_from_slice(job.text.as_bytes());
    out
}

/// Parses what the child reads. `None` for anything that does not follow the
/// format.
fn decode_input(input: &[u8]) -> Option<(String, Vec<Range<usize>>)> {
    let mut rest = input;
    let mut next_line = || -> Option<&str> {
        let end = rest.iter().position(|&b| b == b'\n')?;
        let line = std::str::from_utf8(&rest[..end]).ok()?;
        rest = &rest[end + 1..];
        Some(line)
    };
    let count: usize = next_line()?.parse().ok()?;
    let mut values = Vec::new();
    for _ in 0..count {
        let line = next_line()?;
        let (start, end) = line.split_once(' ')?;
        values.push(start.parse().ok()?..end.parse().ok()?);
    }
    let text = String::from_utf8(rest.to_vec()).ok()?;
    // What the redactor relies on: sorted, not overlapping, on characters.
    let mut end_of_previous = 0;
    for range in &values {
        let valid = range.start >= end_of_previous
            && range.start < range.end
            && text.is_char_boundary(range.start)
            && text.is_char_boundary(range.end)
            && range.end <= text.len();
        if !valid {
            return None;
        }
        end_of_previous = range.end;
    }
    Some((text, values))
}

/// Child side: redacts `original`, writes the PDF to `staging` and prints the
/// outcome in the protocol.
pub fn redact_worker_main(original: &Path, staging: &Path) -> ExitCode {
    // Panics may quote document content; nothing is printed, and the exit
    // status tells the parent the child failed.
    std::panic::set_hook(Box::new(|_| {}));
    let response = redact_in_child(original, staging);
    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(response.as_bytes())
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn redact_in_child(original: &Path, staging: &Path) -> String {
    let mut input = Vec::new();
    if std::io::stdin().lock().read_to_end(&mut input).is_err() {
        return error_line("input");
    }
    let Some((text, values)) = decode_input(&input) else {
        return error_line("input");
    };
    let Ok(bytes) = std::fs::read(original) else {
        return error_line("read");
    };
    match redact_pdf(&bytes, &text, &values) {
        Ok(nemo_core::Redaction::Pdf(pdf)) => {
            let written = std::fs::File::create(staging).and_then(|mut file| {
                file.write_all(&pdf.bytes)?;
                file.sync_all()
            });
            if written.is_err() {
                let _ = std::fs::remove_file(staging);
                return error_line("write");
            }
            let mut line = String::from("pdf");
            for (kind, count) in &pdf.removed {
                line.push_str(&format!(" {}:{count}", removed_code(*kind)));
            }
            line.push('\n');
            line
        }
        Ok(nemo_core::Redaction::Markdown(reason)) => {
            format!("markdown {}\n", reason_code(reason))
        }
        Err(RedactError::Corrupt) => error_line("corrupt"),
        Err(RedactError::Encrypted) => error_line("encrypted"),
        Err(RedactError::Build) => error_line("build"),
    }
}

fn error_line(code: &str) -> String {
    format!("error {code}\n")
}

/// Parses the child's stdout. Anything that does not follow the protocol
/// means the child failed.
fn parse(output: &[u8]) -> Result<PdfOutcome, PdfRedactError> {
    let crashed = || PdfRedactError::Aborted {
        reason: WRITER_CRASHED,
    };
    let line = std::str::from_utf8(output)
        .ok()
        .and_then(|text| text.strip_suffix('\n'))
        .ok_or_else(crashed)?;
    let fields: Vec<&str> = line.split(' ').collect();
    match fields.as_slice() {
        ["pdf", items @ ..] => {
            let mut removed = BTreeMap::new();
            for item in items {
                let (code, count) = item.split_once(':').ok_or_else(crashed)?;
                let kind = REMOVED
                    .iter()
                    .copied()
                    .find(|kind| removed_code(*kind) == code)
                    .ok_or_else(crashed)?;
                removed.insert(kind, count.parse().map_err(|_| crashed())?);
            }
            Ok(PdfOutcome::Staged { removed })
        }
        ["markdown", code] => REASONS
            .iter()
            .copied()
            .find(|reason| reason_code(*reason) == *code)
            .map(PdfOutcome::Markdown)
            .ok_or_else(crashed),
        ["error", "corrupt"] => Err(RedactError::Corrupt.into()),
        ["error", "encrypted"] => Err(RedactError::Encrypted.into()),
        ["error", "build"] => Err(RedactError::Build.into()),
        ["error", "read"] => Err(PdfRedactError::Aborted {
            reason: CANNOT_READ,
        }),
        ["error", "write"] => Err(PdfRedactError::Aborted {
            reason: CANNOT_WRITE,
        }),
        _ => Err(crashed()),
    }
}

/// Every kind of removal the protocol can carry. [`removed_code`] is
/// exhaustive, so a new kind fails to compile there; add it here too (a test
/// checks that each listed kind round-trips).
const REMOVED: [Removed; 11] = [
    Removed::Metadata,
    Removed::Comments,
    Removed::TrackedDeletions,
    Removed::Images,
    Removed::OtherParts,
    Removed::Annotations,
    Removed::FormFields,
    Removed::Bookmarks,
    Removed::Attachments,
    Removed::Scripts,
    Removed::Encryption,
];

fn removed_code(kind: Removed) -> &'static str {
    match kind {
        Removed::Metadata => "metadata",
        Removed::Comments => "comments",
        Removed::TrackedDeletions => "tracked_deletions",
        Removed::Images => "images",
        Removed::OtherParts => "other_parts",
        Removed::Annotations => "annotations",
        Removed::FormFields => "form_fields",
        Removed::Bookmarks => "bookmarks",
        Removed::Attachments => "attachments",
        Removed::Scripts => "scripts",
        Removed::Encryption => "encryption",
    }
}

/// Every reason a PDF can come out as Markdown, as for [`REMOVED`].
const REASONS: [MarkdownReason; 8] = [
    MarkdownReason::ScannedPages,
    MarkdownReason::TextlessPages,
    MarkdownReason::Font,
    MarkdownReason::TextOperator,
    MarkdownReason::FormXObject,
    MarkdownReason::Compression,
    MarkdownReason::Mismatch,
    MarkdownReason::UnreadableText,
];

fn reason_code(reason: MarkdownReason) -> &'static str {
    match reason {
        MarkdownReason::ScannedPages => "scanned_pages",
        MarkdownReason::TextlessPages => "textless_pages",
        MarkdownReason::Font => "font",
        MarkdownReason::TextOperator => "text_operator",
        MarkdownReason::FormXObject => "form_xobject",
        MarkdownReason::Compression => "compression",
        MarkdownReason::Mismatch => "mismatch",
        MarkdownReason::UnreadableText => "unreadable_text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aborted(result: Result<PdfOutcome, PdfRedactError>) -> bool {
        matches!(result, Err(PdfRedactError::Aborted { .. }))
    }

    #[test]
    fn the_input_round_trips_with_any_text() {
        let text = "línea uno\n12 34\nfin";
        let values = [3..9, 10..14];
        let job = PdfJob {
            original: Path::new("a.pdf"),
            text,
            values: &values,
            staging: Path::new(".tmp"),
        };
        let (back_text, back_values) = decode_input(&encode_input(&job)).expect("decodes");
        assert_eq!(back_text, text);
        assert_eq!(back_values, values);
        // No values, no text.
        let none = PdfJob {
            values: &[],
            text: "",
            ..job
        };
        assert_eq!(
            decode_input(&encode_input(&none)),
            Some((String::new(), Vec::new()))
        );
    }

    #[test]
    fn malformed_input_is_refused() {
        for input in [
            &b""[..],
            b"x\n",
            b"1\n",
            b"1\n3\ntext",
            b"1\na b\ntext",
            b"0\n\xff",
            // Out of the text, empty, reversed, overlapping, unsorted or
            // inside a character.
            b"1\n0 9\nshort",
            b"1\n2 2\nshort",
            b"1\n3 2\nshort",
            b"2\n0 3\n2 4\nshort",
            b"2\n3 4\n0 2\nshort",
            "1\n1 2\nñ".as_bytes(),
        ] {
            assert_eq!(decode_input(input), None, "{input:?}");
        }
    }

    #[test]
    fn what_was_removed_round_trips() {
        let mut line = String::from("pdf");
        for (i, kind) in REMOVED.iter().enumerate() {
            line.push_str(&format!(" {}:{}", removed_code(*kind), i + 1));
        }
        line.push('\n');
        let Ok(PdfOutcome::Staged { removed }) = parse(line.as_bytes()) else {
            panic!("expected a staged pdf");
        };
        let expected: BTreeMap<Removed, usize> = REMOVED
            .iter()
            .enumerate()
            .map(|(i, kind)| (*kind, i + 1))
            .collect();
        assert_eq!(removed, expected);
        assert_eq!(
            parse(b"pdf\n").expect("ok"),
            PdfOutcome::Staged {
                removed: BTreeMap::new()
            }
        );
    }

    #[test]
    fn every_markdown_reason_round_trips() {
        for reason in REASONS {
            let line = format!("markdown {}\n", reason_code(reason));
            assert_eq!(
                parse(line.as_bytes()).expect("ok"),
                PdfOutcome::Markdown(reason)
            );
        }
    }

    #[test]
    fn text_nemo_cannot_read_has_its_own_code_in_the_protocol() {
        assert_eq!(
            parse(b"markdown unreadable_text\n").expect("ok"),
            PdfOutcome::Markdown(MarkdownReason::UnreadableText)
        );
        assert_eq!(
            reason_code(MarkdownReason::UnreadableText),
            "unreadable_text"
        );
        // Every code is distinct, or two reasons would collapse into one.
        let mut codes: Vec<&str> = REASONS.iter().map(|r| reason_code(*r)).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), REASONS.len());
    }

    #[test]
    fn every_error_code_maps_back() {
        assert_eq!(
            parse(b"error corrupt\n").expect_err("error"),
            PdfRedactError::Redact(RedactError::Corrupt)
        );
        assert_eq!(
            parse(b"error encrypted\n").expect_err("error"),
            PdfRedactError::Redact(RedactError::Encrypted)
        );
        assert_eq!(
            parse(b"error build\n").expect_err("error"),
            PdfRedactError::Redact(RedactError::Build)
        );
        assert!(aborted(parse(b"error read\n")));
        assert!(aborted(parse(b"error write\n")));
    }

    #[test]
    fn malformed_output_means_the_writer_crashed() {
        for output in [
            &b""[..],
            b"whatever\n",
            b"pdf",
            b"pdf annotations\n",
            b"pdf annotations:lots\n",
            b"pdf nonsense:1\n",
            b"markdown\n",
            b"markdown nonsense\n",
            b"error\n",
            b"error nonsense\n",
            b"\xff\n",
        ] {
            assert!(
                aborted(parse(output)),
                "{:?}",
                String::from_utf8_lossy(output)
            );
        }
    }
}
