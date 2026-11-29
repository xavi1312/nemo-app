//! PDF extraction in an isolated child process.
//!
//! The PDF library inflates streams without a size limit, so a hostile PDF can
//! exhaust memory and abort the process, which no in-process guard can catch.
//! Each PDF is therefore extracted by `nemo extract-worker <path>`: if it
//! crashes or runs out of time, only the child dies and the file is reported
//! as failed. The child prints nothing on stderr (it is discarded) and its
//! panic messages are silenced, so no document content reaches the terminal.
//!
//! Protocol on the child's stdout: a header line `ok <needs_ocr 0|1>
//! <skipped_parts>` followed by the text, or a single line `error <code>`.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use nemo_core::{
    CancellationToken, ExtractError, Extracted, Format, NoProgress, ProgressSink, extract_file,
};

/// Longest time a PDF may take before its reader is stopped.
const TIMEOUT: Duration = Duration::from_secs(300);
const POLL: Duration = Duration::from_millis(50);
const CRASHED: &str =
    "the PDF reader crashed; the file may be malformed or built to exhaust memory";

/// Extracts `path`, sending PDFs to an isolated child process.
pub fn extract(
    path: &Path,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Extracted, ExtractError> {
    if Format::from_path(path) != Some(Format::Pdf) {
        return extract_file(path, cancel, progress);
    }
    let exe = std::env::current_exe().map_err(|_| ExtractError::Aborted {
        reason: "cannot start the PDF reader",
    })?;
    let mut child = Command::new(exe)
        .arg("extract-worker")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ExtractError::Aborted {
            reason: "cannot start the PDF reader",
        })?;

    // Read stdout on a thread so a large output never blocks the child.
    let mut stdout = child.stdout.take();
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(out) = stdout.as_mut() {
            let _ = out.read_to_end(&mut bytes);
        }
        bytes
    });

    let deadline = Instant::now() + TIMEOUT;
    let exited_ok = loop {
        if cancel.is_cancelled() {
            stop(&mut child);
            return Err(ExtractError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() >= deadline => {
                stop(&mut child);
                return Err(ExtractError::Aborted {
                    reason: "the PDF reader ran out of time",
                });
            }
            Ok(None) => thread::sleep(POLL),
            Err(_) => {
                stop(&mut child);
                return Err(ExtractError::Aborted { reason: CRASHED });
            }
        }
    };
    let output = reader.join().unwrap_or_default();
    if cancel.is_cancelled() {
        return Err(ExtractError::Cancelled);
    }
    if !exited_ok {
        return Err(ExtractError::Aborted { reason: CRASHED });
    }
    parse(&output)
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Child side: extracts one file and prints the result in the protocol.
pub fn serve(path: &Path) -> ExitCode {
    // Panics are caught by the PDF extractor; their messages may quote
    // document content, so nothing is printed.
    std::panic::set_hook(Box::new(|_| {}));
    let response = match extract_file(path, &CancellationToken::new(), &NoProgress) {
        Ok(extracted) => {
            let mut bytes = format!(
                "ok {} {}\n",
                u8::from(extracted.needs_ocr),
                extracted.skipped_parts
            )
            .into_bytes();
            bytes.extend_from_slice(extracted.text.as_bytes());
            bytes
        }
        Err(err) => format!("error {}\n", error_code(&err)).into_bytes(),
    };
    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(&response)
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn error_code(err: &ExtractError) -> &'static str {
    match err {
        ExtractError::Unsupported { .. } => "unsupported",
        ExtractError::Corrupt { .. } => "corrupt",
        ExtractError::TooLarge { .. } => "too_large",
        ExtractError::Encrypted => "encrypted",
        ExtractError::NotFound => "not_found",
        ExtractError::PermissionDenied => "permission_denied",
        ExtractError::Locked => "locked",
        ExtractError::Io { .. } => "io",
        ExtractError::Aborted { .. } => "aborted",
        ExtractError::Cancelled => "cancelled",
    }
}

/// Parses the child's stdout back into a result.
fn parse(output: &[u8]) -> Result<Extracted, ExtractError> {
    let crashed = ExtractError::Aborted { reason: CRASHED };
    let newline = output.iter().position(|&b| b == b'\n').ok_or(crashed)?;
    let header = std::str::from_utf8(&output[..newline])
        .map_err(|_| ExtractError::Aborted { reason: CRASHED })?;
    let mut fields = header.split(' ');
    match (fields.next(), fields.next(), fields.next()) {
        (Some("ok"), Some(needs_ocr), Some(skipped)) => {
            let text = String::from_utf8_lossy(&output[newline + 1..]).into_owned();
            Ok(Extracted {
                text,
                needs_ocr: needs_ocr == "1",
                skipped_parts: skipped.parse().unwrap_or(0),
            })
        }
        (Some("error"), Some(code), None) => Err(match code {
            "corrupt" => ExtractError::Corrupt { format: "pdf" },
            "too_large" => ExtractError::TooLarge {
                limit: "size limit",
            },
            "encrypted" => ExtractError::Encrypted,
            "not_found" => ExtractError::NotFound,
            "permission_denied" => ExtractError::PermissionDenied,
            "locked" => ExtractError::Locked,
            "cancelled" => ExtractError::Cancelled,
            _ => ExtractError::Io {
                kind: std::io::ErrorKind::Other,
            },
        }),
        _ => Err(ExtractError::Aborted { reason: CRASHED }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_successful_extraction() {
        let out = parse(b"ok 0 2\nline one\nline two\n").expect("ok");
        assert_eq!(out.text, "line one\nline two\n");
        assert!(!out.needs_ocr);
        assert_eq!(out.skipped_parts, 2);
    }

    #[test]
    fn parses_needs_ocr() {
        let out = parse(b"ok 1 0\n").expect("ok");
        assert!(out.needs_ocr);
        assert_eq!(out.text, "");
    }

    #[test]
    fn parses_errors() {
        assert!(matches!(
            parse(b"error encrypted\n"),
            Err(ExtractError::Encrypted)
        ));
        assert!(matches!(
            parse(b"error corrupt\n"),
            Err(ExtractError::Corrupt { format: "pdf" })
        ));
    }

    #[test]
    fn garbage_or_empty_output_means_the_reader_crashed() {
        assert!(matches!(parse(b""), Err(ExtractError::Aborted { .. })));
        assert!(matches!(
            parse(b"whatever"),
            Err(ExtractError::Aborted { .. })
        ));
        assert!(matches!(parse(b"ok\n"), Err(ExtractError::Aborted { .. })));
    }
}
