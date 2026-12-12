//! `nemo-gui`: the graphical interface of Nemo (SPEC «Interfaz gráfica»).
//!
//! A wizard on top of the same `nemo-core` API as the CLI (documents, how to
//! protect, review the detections, save, done), a screen that puts the
//! original data back into texts with codes (`revert`) and one that manages
//! the local models. Documents are processed locally and never sent anywhere.

// No console window on Windows.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod controller;
mod icon;
mod language;
mod models;
mod platform;
mod prefs;
mod problem;
mod revert;
mod review;
mod update;

use std::path::Path;
use std::process::ExitCode;

use slint::ComponentHandle;

// The code Slint generates from ui/*.slint unwraps internally; the project's
// no-unwrap rule applies to the code written here.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod ui {
    slint::include_modules!();
}
use ui::{
    AppState, AppWindow, Datum, DocParagraph, DocWord, DoubtRow, FileRow, InputRow, Notice,
    RevertInput, RevertRow, ReviewFile,
};

/// Runs the hidden `extract-worker <path> [--ocr-model <dir>]` or
/// `redact-worker <original> <staging>` command the PDF extractor and the PDF
/// redactor start this executable with, if that is what was asked.
fn worker(args: &[std::ffi::OsString]) -> Option<ExitCode> {
    match args {
        [_, command, original, staging] if command == "redact-worker" => Some(
            nemo_host::redact_worker_main(Path::new(original), Path::new(staging)),
        ),
        [_, command, path] if command == "extract-worker" => {
            Some(nemo_host::worker_main(Path::new(path), None))
        }
        [_, command, path, flag, dir] if command == "extract-worker" && flag == "--ocr-model" => {
            Some(nemo_host::worker_main(
                Path::new(path),
                Some(Path::new(dir)),
            ))
        }
        _ => None,
    }
}

fn main() -> ExitCode {
    // PDFs are extracted and redacted by this same executable in a child process.
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(code) = worker(&args) {
        return code;
    }

    let window = match AppWindow::new() {
        Ok(window) => window,
        Err(err) => {
            eprintln!("nemo-gui: cannot open the window: {err}");
            return ExitCode::FAILURE;
        }
    };
    // The saved interface language, or the system one the first time.
    language::install(&window);
    icon::show_in_dock();
    controller::install(&window);
    match window.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("nemo-gui: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_worker_commands_run_a_worker() {
        let args = |list: &[&str]| -> Vec<std::ffi::OsString> {
            list.iter().map(std::ffi::OsString::from).collect()
        };
        assert!(worker(&args(&["nemo-gui"])).is_none());
        assert!(worker(&args(&["nemo-gui", "redact-worker", "a.pdf"])).is_none());
        assert!(
            worker(&args(&[
                "nemo-gui",
                "redact-worker",
                "a.pdf",
                "b.tmp",
                "extra"
            ]))
            .is_none()
        );
        assert!(worker(&args(&["nemo-gui", "other", "a.pdf"])).is_none());
        assert!(
            worker(&args(&[
                "nemo-gui",
                "extract-worker",
                "a.pdf",
                "--other",
                "dir"
            ]))
            .is_none()
        );
    }
}
