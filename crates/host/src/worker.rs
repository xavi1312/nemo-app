//! PDF extraction in an isolated child process.
//!
//! The PDF library inflates streams without a size limit, so a hostile PDF can
//! exhaust memory and abort the process, which no in-process guard can catch.
//! Each PDF is therefore extracted by `<current exe> extract-worker <path>`: if it
//! crashes or runs out of time, only the child dies and the file is reported
//! as failed. The child's output is capped, so a PDF that inflates to a huge
//! text layer cannot exhaust the parent either. No hard memory limit is set
//! on the child (it is not portable across systems). The child discards its
//! stderr and silences its panics, so no document content reaches the
//! terminal.
//!
//! With OCR on, the child also reads the pages of the PDF that have no text:
//! it gets the OCR model directory (`--ocr-model <dir>`), loads the model on
//! the first such page, draws and reads each one, and prints a progress line
//! after each. The parent's time limit counts from the last progress line, so
//! a long scan is not stopped while it keeps making progress. Images are read
//! in the parent process.
//!
//! Protocol on the child's stdout: zero or more progress lines `progress
//! <page> <total>`, then a header line `ok <needs_ocr 0|1> <skipped_parts>
//! <ocr_pages> <textless_pages>` followed by the text, or a single line
//! `error <code>`.
//!
//! Redacting a PDF for an output that keeps its format runs in a child too
//! (see [`crate::redact`]), under the same limits.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use nemo_core::{CancellationToken, ExtractError, Extracted, Format, ProgressSink, extract_file};

use crate::ocr::OcrRuntime;

/// Limits applied to a worker process.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Longest time the child may go without finishing or printing a
    /// progress line before it is stopped.
    pub timeout: Duration,
    /// Largest output accepted from the child, in bytes.
    pub max_output: usize,
}

/// Production limits: 5 minutes without progress and 64 MiB of extracted text.
pub const LIMITS: Limits = Limits {
    timeout: Duration::from_secs(300),
    max_output: 64 * 1024 * 1024,
};

const POLL: Duration = Duration::from_millis(20);
pub(crate) const CRASHED: &str =
    "the PDF reader crashed; the file may be malformed or built to exhaust memory";
pub(crate) const TIMED_OUT: &str = "the PDF reader ran out of time";
pub(crate) const CANNOT_START: &str = "cannot start the PDF reader";
const TOO_MUCH_TEXT: &str = "maximum extracted text size";

/// Extracts `path`, sending PDFs to an isolated child process. With an OCR
/// model, images are read here and PDFs read their pages without text in the
/// child.
pub fn extract(
    path: &Path,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    ocr: Option<&OcrRuntime>,
) -> Result<Extracted, ExtractError> {
    match (Format::from_path(path), ocr) {
        (Some(Format::Pdf), _) => {}
        #[cfg(feature = "ocr")]
        (Some(Format::Image), Some(ocr)) => {
            return ocr.with_model(|model: &mut nemo_core::ocr::Ocr| {
                nemo_core::extract_file_ocr(path, Some(model), cancel, progress)
            });
        }
        _ => return extract_file(path, cancel, progress),
    }
    let exe = std::env::current_exe().map_err(|_| ExtractError::Aborted {
        reason: CANNOT_START,
    })?;
    let mut command = Command::new(exe);
    command.arg("extract-worker").arg(path);
    #[cfg(feature = "ocr")]
    if let Some(ocr) = ocr {
        command.arg("--ocr-model").arg(ocr.dir());
    }
    #[cfg(not(feature = "ocr"))]
    let _ = ocr;
    let output = supervise(command, LIMITS, cancel)?;
    parse(&output)
}

/// Marks a progress line of the child: `progress <page> <total>`.
const PROGRESS: &[u8] = b"progress ";

/// How many complete progress lines `output` starts with.
fn progress_lines(output: &[u8]) -> usize {
    let mut count = 0;
    let mut rest = output;
    while rest.starts_with(PROGRESS) {
        let Some(end) = rest.iter().position(|&b| b == b'\n') else {
            break;
        };
        count += 1;
        rest = &rest[end + 1..];
    }
    count
}

/// `output` without its leading progress lines.
fn skip_progress(output: &[u8]) -> &[u8] {
    let mut rest = output;
    while rest.starts_with(PROGRESS) {
        let Some(end) = rest.iter().position(|&b| b == b'\n') else {
            break;
        };
        rest = &rest[end + 1..];
    }
    rest
}

/// Runs `command`, collecting its stdout within `limits`. The child is killed
/// when it goes `limits.timeout` without finishing or printing a progress
/// line, writes too much, or `cancel` is set.
pub fn supervise(
    command: Command,
    limits: Limits,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, ExtractError> {
    supervise_with_input(command, limits, cancel, None)
}

/// [`supervise`], sending `input` to the child's stdin first (and closing it).
/// The input is written on a thread, so a child that never reads it cannot
/// block the limits.
pub fn supervise_with_input(
    mut command: Command,
    limits: Limits,
    cancel: &CancellationToken,
    input: Option<Vec<u8>>,
) -> Result<Vec<u8>, ExtractError> {
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ExtractError::Aborted {
            reason: CANNOT_START,
        })?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        // A child that exits early closes the pipe: the error is the child's
        // to report through its exit status.
        thread::spawn(move || {
            let _ = stdin.write_all(&input).and_then(|()| stdin.flush());
        });
    }

    // Read on a thread so a large output never blocks the child and the
    // progress lines are seen as they come; stop one byte past the cap to
    // know it was exceeded.
    let mut stdout = child.stdout.take();
    let (sender, receiver) = mpsc::channel::<Vec<u8>>();
    let cap = limits.max_output + 1;
    thread::spawn(move || {
        let Some(out) = stdout.as_mut() else { return };
        let mut buffer = vec![0u8; 64 * 1024];
        let mut sent = 0;
        while sent < cap {
            let wanted = buffer.len().min(cap - sent);
            match out.read(&mut buffer[..wanted]) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    sent += n;
                    if sender.send(buffer[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut deadline = Instant::now() + limits.timeout;
    let mut output: Vec<u8> = Vec::new();
    let mut seen_progress = 0;
    loop {
        if cancel.is_cancelled() {
            stop(&mut child);
            return Err(ExtractError::Cancelled);
        }
        while let Ok(chunk) = receiver.try_recv() {
            output.extend_from_slice(&chunk);
        }
        if output.len() > limits.max_output {
            stop(&mut child);
            return Err(ExtractError::TooLarge {
                limit: TOO_MUCH_TEXT,
            });
        }
        let lines = progress_lines(&output);
        if lines > seen_progress {
            seen_progress = lines;
            deadline = Instant::now() + limits.timeout;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // The reader ends when the pipe closes.
                while let Ok(chunk) = receiver.recv() {
                    output.extend_from_slice(&chunk);
                }
                if output.len() > limits.max_output {
                    return Err(ExtractError::TooLarge {
                        limit: TOO_MUCH_TEXT,
                    });
                }
                if !status.success() {
                    return Err(ExtractError::Aborted { reason: CRASHED });
                }
                return Ok(output);
            }
            Ok(None) if Instant::now() >= deadline => {
                stop(&mut child);
                return Err(ExtractError::Aborted { reason: TIMED_OUT });
            }
            Ok(None) => thread::sleep(POLL),
            Err(_) => {
                stop(&mut child);
                return Err(ExtractError::Aborted { reason: CRASHED });
            }
        }
    }
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Child side: extracts one file and prints the result in the protocol. With
/// `ocr_model` (the OCR model directory) the pages without text are read with
/// OCR, loading the model on the first one.
pub fn worker_main(path: &Path, ocr_model: Option<&Path>) -> ExitCode {
    // Panics are caught by the PDF extractor; their messages may quote
    // document content, so nothing is printed.
    std::panic::set_hook(Box::new(|_| {}));
    let response = match extract_in_child(path, ocr_model) {
        Ok(extracted) => {
            let mut bytes = format!(
                "ok {} {} {} {}\n",
                u8::from(extracted.needs_ocr),
                extracted.skipped_parts,
                extracted.ocr_pages,
                extracted.textless_pages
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

#[cfg(feature = "ocr")]
fn extract_in_child(path: &Path, ocr_model: Option<&Path>) -> Result<Extracted, ExtractError> {
    let mut ocr = ocr_model.map(nemo_core::ocr::Ocr::lazy);
    nemo_core::extract_file_ocr(
        path,
        ocr.as_mut(),
        &CancellationToken::new(),
        &ChildProgress,
    )
}

/// Without the `ocr` feature the child never reads pages with OCR.
#[cfg(not(feature = "ocr"))]
fn extract_in_child(path: &Path, _ocr_model: Option<&Path>) -> Result<Extracted, ExtractError> {
    extract_file(path, &CancellationToken::new(), &nemo_core::NoProgress)
}

/// Prints a progress line to stdout after each page read with OCR, so the
/// parent knows the child is alive.
#[cfg(feature = "ocr")]
struct ChildProgress;

#[cfg(feature = "ocr")]
impl ProgressSink for ChildProgress {
    fn event(&self, event: nemo_core::ProgressEvent) {
        if let nemo_core::ProgressEvent::OcrPage { page, total } = event {
            let mut stdout = std::io::stdout().lock();
            // If the parent is gone the write fails and nothing else matters.
            let _ = writeln!(stdout, "progress {page} {total}").and_then(|()| stdout.flush());
        }
    }
}

/// Error codes of the protocol. Each code maps back to the same error by
/// [`error_from_code`], except for the detail that does not fit a code: the
/// I/O error kind and the size limit name. `unsupported` and `aborted` cannot
/// come from a PDF worker but are encoded for completeness.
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
        ExtractError::OcrNotAvailable => "ocr_not_available",
        ExtractError::OcrModel { .. } => "ocr_model",
    }
}

fn error_from_code(code: &str) -> Option<ExtractError> {
    Some(match code {
        "unsupported" => ExtractError::Unsupported {
            extension: "pdf".to_owned(),
        },
        "corrupt" => ExtractError::Corrupt { format: "pdf" },
        "too_large" => ExtractError::TooLarge {
            limit: "size limit",
        },
        "encrypted" => ExtractError::Encrypted,
        "not_found" => ExtractError::NotFound,
        "permission_denied" => ExtractError::PermissionDenied,
        "locked" => ExtractError::Locked,
        "io" => ExtractError::Io {
            kind: std::io::ErrorKind::Other,
        },
        "aborted" => ExtractError::Aborted { reason: CRASHED },
        "cancelled" => ExtractError::Cancelled,
        "ocr_not_available" => ExtractError::OcrNotAvailable,
        "ocr_model" => ExtractError::OcrModel {
            reason: "the installed model could not be loaded".to_owned(),
        },
        _ => return None,
    })
}

/// Parses the child's stdout back into a result. Anything that does not
/// follow the protocol means the child failed.
fn parse(output: &[u8]) -> Result<Extracted, ExtractError> {
    let crashed = || ExtractError::Aborted { reason: CRASHED };
    let output = skip_progress(output);
    let newline = output
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(crashed)?;
    let header = std::str::from_utf8(&output[..newline]).map_err(|_| crashed())?;
    let fields: Vec<&str> = header.split(' ').collect();
    match fields.as_slice() {
        ["ok", needs_ocr @ ("0" | "1"), skipped, ocr_pages, textless] => {
            let skipped_parts = skipped.parse().map_err(|_| crashed())?;
            let ocr_pages = ocr_pages.parse().map_err(|_| crashed())?;
            let textless_pages = textless.parse().map_err(|_| crashed())?;
            Ok(Extracted {
                text: String::from_utf8_lossy(&output[newline + 1..]).into_owned(),
                needs_ocr: *needs_ocr == "1",
                skipped_parts,
                ocr_pages,
                textless_pages,
            })
        }
        ["error", code] => Err(error_from_code(code).ok_or_else(crashed)?),
        _ => Err(crashed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_successful_extraction() {
        let out = parse(b"ok 0 2 0 0\nline one\nline two\n").expect("ok");
        assert_eq!(out.text, "line one\nline two\n");
        assert!(!out.needs_ocr);
        assert_eq!(out.skipped_parts, 2);
        assert_eq!(out.ocr_pages, 0);
        assert_eq!(out.textless_pages, 0);
    }

    #[test]
    fn parses_the_count_of_pages_without_text() {
        let out = parse(b"ok 0 0 0 4\ntext").expect("ok");
        assert_eq!(out.textless_pages, 4);
        assert_eq!(out.text, "text");
    }

    #[test]
    fn parses_the_ocr_page_count() {
        let out = parse(b"ok 0 1 3 0\ntext").expect("ok");
        assert_eq!(out.ocr_pages, 3);
        assert_eq!(out.skipped_parts, 1);
    }

    #[test]
    fn progress_lines_before_the_header_are_skipped() {
        let out = parse(b"progress 1 3\nprogress 3 3\nok 0 0 2 0\nprogress 9 9\n").expect("ok");
        assert_eq!(out.ocr_pages, 2);
        // After the header everything is text, even a line that looks like progress.
        assert_eq!(out.text, "progress 9 9\n");
        assert!(matches!(
            parse(b"progress 1 3\nprogress 2 3\n"),
            Err(ExtractError::Aborted { .. })
        ));
    }

    #[test]
    fn counts_only_complete_progress_lines_at_the_start() {
        assert_eq!(progress_lines(b""), 0);
        assert_eq!(progress_lines(b"progress 1 2\nprogress 2"), 1);
        assert_eq!(progress_lines(b"progress 1 2\nprogress 2 2\n"), 2);
        assert_eq!(progress_lines(b"ok 0 0 0\nprogress 1 2\n"), 0);
    }

    #[test]
    fn parses_needs_ocr() {
        let out = parse(b"ok 1 0 0 0\n").expect("ok");
        assert!(out.needs_ocr);
        assert_eq!(out.text, "");
    }

    #[test]
    fn every_error_code_round_trips() {
        let errors = [
            ExtractError::Unsupported {
                extension: "pdf".to_owned(),
            },
            ExtractError::Corrupt { format: "pdf" },
            ExtractError::TooLarge { limit: "x" },
            ExtractError::Encrypted,
            ExtractError::NotFound,
            ExtractError::PermissionDenied,
            ExtractError::Locked,
            ExtractError::Io {
                kind: std::io::ErrorKind::Other,
            },
            ExtractError::Aborted { reason: CRASHED },
            ExtractError::Cancelled,
            ExtractError::OcrNotAvailable,
            ExtractError::OcrModel {
                reason: "x".to_owned(),
            },
        ];
        for err in errors {
            let code = error_code(&err);
            let back = parse(format!("error {code}\n").as_bytes()).expect_err("an error");
            assert_eq!(error_code(&back), code);
        }
    }

    #[test]
    fn malformed_output_means_the_reader_crashed() {
        for output in [
            &b""[..],
            b"whatever",
            b"ok\n",
            b"ok 0 lots 0 0\n",
            b"ok 0 0 lots 0\n",
            b"ok 0 0 0 lots\n",
            b"ok 2 0 0 0\n",
            b"ok 0 0 0\n",
            b"ok 0 0\n",
            b"error\n",
            b"error nonsense\n",
        ] {
            assert!(
                matches!(parse(output), Err(ExtractError::Aborted { .. })),
                "{:?}",
                String::from_utf8_lossy(output)
            );
        }
    }

    #[cfg(unix)]
    mod processes {
        use super::super::*;

        fn sh(script: &str) -> Command {
            let mut command = Command::new("sh");
            command.arg("-c").arg(script);
            command
        }

        const FAST: Limits = Limits {
            timeout: Duration::from_millis(500),
            max_output: 1024,
        };

        #[test]
        fn collects_the_output_of_a_well_behaved_child() {
            let out = supervise(
                sh("printf 'ok 0 0 0 0\\nhola'"),
                FAST,
                &CancellationToken::new(),
            );
            assert_eq!(out.expect("ok"), b"ok 0 0 0 0\nhola");
        }

        #[test]
        fn the_input_reaches_the_child_and_a_child_that_ignores_it_still_times_out() {
            let echoed = supervise_with_input(
                sh("cat"),
                FAST,
                &CancellationToken::new(),
                Some(b"ok\nhola".to_vec()),
            );
            assert_eq!(echoed.expect("ok"), b"ok\nhola");
            // Far more than a pipe holds, to a child that never reads it.
            let started = Instant::now();
            let err = supervise_with_input(
                sh("sleep 10"),
                FAST,
                &CancellationToken::new(),
                Some(vec![b'x'; 4 * 1024 * 1024]),
            )
            .expect_err("never reads");
            assert!(matches!(err, ExtractError::Aborted { reason } if reason == TIMED_OUT));
            assert!(started.elapsed() < Duration::from_secs(5));
        }

        #[test]
        fn a_child_that_exits_with_an_error_crashed() {
            let err = supervise(sh("exit 3"), FAST, &CancellationToken::new()).expect_err("fails");
            assert!(matches!(err, ExtractError::Aborted { reason } if reason == CRASHED));
        }

        #[test]
        fn a_child_killed_by_a_signal_crashed() {
            let err =
                supervise(sh("kill -9 $$"), FAST, &CancellationToken::new()).expect_err("fails");
            assert!(matches!(err, ExtractError::Aborted { reason } if reason == CRASHED));
        }

        #[test]
        fn a_child_that_hangs_is_stopped_at_the_timeout() {
            let started = Instant::now();
            let err =
                supervise(sh("sleep 10"), FAST, &CancellationToken::new()).expect_err("fails");
            assert!(matches!(err, ExtractError::Aborted { reason } if reason == TIMED_OUT));
            assert!(started.elapsed() < Duration::from_secs(5));
        }

        #[test]
        fn progress_lines_restart_the_time_limit() {
            // 2 s in all against a 1.5 s limit, with a line every 0.5 s: wide
            // enough margins for a busy CI machine.
            let limits = Limits {
                timeout: Duration::from_millis(1500),
                ..FAST
            };
            let started = Instant::now();
            let out = supervise(
                sh(
                    "sleep 0.5; echo 'progress 1 3'; sleep 0.5; echo 'progress 2 3'; \
                    sleep 0.5; echo 'progress 3 3'; sleep 0.5; printf 'ok 0 0 3\\n'",
                ),
                limits,
                &CancellationToken::new(),
            )
            .expect("keeps making progress");
            assert!(started.elapsed() >= Duration::from_millis(2000));
            assert!(out.starts_with(b"progress 1 3\n"));
            assert!(out.ends_with(b"ok 0 0 3\n"));
        }

        #[test]
        fn a_child_that_stops_sending_progress_is_stopped() {
            let started = Instant::now();
            let err = supervise(
                sh("echo 'progress 1 3'; sleep 10"),
                FAST,
                &CancellationToken::new(),
            )
            .expect_err("stalls");
            assert!(matches!(err, ExtractError::Aborted { reason } if reason == TIMED_OUT));
            assert!(started.elapsed() < Duration::from_secs(5));
        }

        #[test]
        fn text_that_looks_like_progress_after_the_header_does_not_restart_the_limit() {
            let err = supervise(
                sh("printf 'ok 0 0 0\\n'; while true; do echo 'progress 1 1'; sleep 0.1; done"),
                FAST,
                &CancellationToken::new(),
            )
            .expect_err("never finishes");
            assert!(matches!(err, ExtractError::Aborted { reason } if reason == TIMED_OUT));
        }

        #[test]
        fn a_child_that_floods_its_output_is_stopped() {
            let started = Instant::now();
            let err = supervise(sh("yes"), FAST, &CancellationToken::new()).expect_err("fails");
            assert!(matches!(err, ExtractError::TooLarge { .. }));
            assert!(started.elapsed() < Duration::from_secs(5));
        }

        #[test]
        fn cancelling_stops_the_child() {
            let cancel = CancellationToken::new();
            let trigger = cancel.clone();
            let canceller = thread::spawn(move || {
                thread::sleep(Duration::from_millis(100));
                trigger.cancel();
            });
            let slow = Limits {
                timeout: Duration::from_secs(10),
                max_output: 1024,
            };
            let started = Instant::now();
            let err = supervise(sh("sleep 10"), slow, &cancel).expect_err("cancelled");
            let _ = canceller.join();
            assert!(matches!(err, ExtractError::Cancelled));
            assert!(started.elapsed() < Duration::from_secs(5));
        }
    }
}
