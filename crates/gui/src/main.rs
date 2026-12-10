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
mod models;
mod platform;
mod problem;
mod revert;
mod review;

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
    AppState, AppWindow, CategoryChip, FileRow, InputRow, Notice, RevertInput, RevertRow,
    ValueGroup, ValueRow,
};

/// Runs the hidden `extract-worker <path> [--ocr-model <dir>]` command the
/// PDF extractor starts this executable with, if that is what was asked.
fn worker(args: &[std::ffi::OsString]) -> Option<ExitCode> {
    match args {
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
    // PDFs are extracted by this same executable in a child process.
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
    // The interface is shown in Spanish (SPEC «Idioma de la interfaz»). It
    // needs a component to exist first; if it fails, the texts stay in
    // English.
    if let Err(err) = slint::select_bundled_translation("es") {
        eprintln!("nemo-gui: cannot select the Spanish texts: {err}");
    }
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
    fn only_the_extract_worker_command_runs_the_worker() {
        let args = |list: &[&str]| -> Vec<std::ffi::OsString> {
            list.iter().map(std::ffi::OsString::from).collect()
        };
        assert!(worker(&args(&["nemo-gui"])).is_none());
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
