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
//! Protocol on the child's stdout: a header line `ok <needs_ocr 0|1>
//! <skipped_parts>` followed by the text, or a single line `error <code>`.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use nemo_core::{
    CancellationToken, ExtractError, Extracted, Format, NoProgress, ProgressSink, extract_file,
};

/// Limits applied to a worker process.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Longest time the child may run before it is stopped.
    pub timeout: Duration,
    /// Largest output accepted from the child, in bytes.
    pub max_output: usize,
}

/// Production limits: 5 minutes and 64 MiB of extracted text.
pub const LIMITS: Limits = Limits {
    timeout: Duration::from_secs(300),
    max_output: 64 * 1024 * 1024,
};

const POLL: Duration = Duration::from_millis(20);
const CRASHED: &str =
    "the PDF reader crashed; the file may be malformed or built to exhaust memory";
const TIMED_OUT: &str = "the PDF reader ran out of time";
const CANNOT_START: &str = "cannot start the PDF reader";
const TOO_MUCH_TEXT: &str = "maximum extracted text size";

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
        reason: CANNOT_START,
    })?;
    let mut command = Command::new(exe);
    command.arg("extract-worker").arg(path);
    let output = supervise(command, LIMITS, cancel)?;
    parse(&output)
}

/// Runs `command`, collecting its stdout within `limits`. The child is killed
/// when it runs out of time, writes too much, or `cancel` is set.
pub fn supervise(
    mut command: Command,
    limits: Limits,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, ExtractError> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ExtractError::Aborted {
            reason: CANNOT_START,
        })?;

    // Read on a thread so a large output never blocks the child; stop one
    // byte past the cap to know it was exceeded.
    let mut stdout = child.stdout.take();
    let (sender, receiver) = mpsc::channel();
    let cap = limits.max_output as u64 + 1;
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(out) = stdout.as_mut() {
            let _ = out.take(cap).read_to_end(&mut bytes);
        }
        let _ = sender.send(bytes);
    });

    let deadline = Instant::now() + limits.timeout;
    let mut output: Option<Vec<u8>> = None;
    loop {
        if cancel.is_cancelled() {
            stop(&mut child);
            return Err(ExtractError::Cancelled);
        }
        if output.is_none()
            && let Ok(bytes) = receiver.try_recv()
        {
            if bytes.len() > limits.max_output {
                stop(&mut child);
                return Err(ExtractError::TooLarge {
                    limit: TOO_MUCH_TEXT,
                });
            }
            output = Some(bytes);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = match output {
                    Some(bytes) => bytes,
                    None => receiver.recv().unwrap_or_default(),
                };
                if bytes.len() > limits.max_output {
                    return Err(ExtractError::TooLarge {
                        limit: TOO_MUCH_TEXT,
                    });
                }
                if !status.success() {
                    return Err(ExtractError::Aborted { reason: CRASHED });
                }
                return Ok(bytes);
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

/// Child side: extracts one file and prints the result in the protocol.
pub fn worker_main(path: &Path) -> ExitCode {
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
        _ => return None,
    })
}

/// Parses the child's stdout back into a result. Anything that does not
/// follow the protocol means the child failed.
fn parse(output: &[u8]) -> Result<Extracted, ExtractError> {
    let crashed = || ExtractError::Aborted { reason: CRASHED };
    let newline = output
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(crashed)?;
    let header = std::str::from_utf8(&output[..newline]).map_err(|_| crashed())?;
    let fields: Vec<&str> = header.split(' ').collect();
    match fields.as_slice() {
        ["ok", needs_ocr @ ("0" | "1"), skipped] => {
            let skipped_parts = skipped.parse().map_err(|_| crashed())?;
            Ok(Extracted {
                text: String::from_utf8_lossy(&output[newline + 1..]).into_owned(),
                needs_ocr: *needs_ocr == "1",
                skipped_parts,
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
            b"ok 0 lots\n",
            b"ok 2 0\n",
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
                sh("printf 'ok 0 0\\nhola'"),
                FAST,
                &CancellationToken::new(),
            );
            assert_eq!(out.expect("ok"), b"ok 0 0\nhola");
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
