//! `nemo-gui`: the graphical interface of Nemo (SPEC «Interfaz gráfica»).
//!
//! A three-step wizard on top of the same `nemo-core` API as the CLI:
//! prepare, review the detections, and apply; and a tab that puts the
//! original data back into texts with codes (`revert`). Documents are
//! processed locally and never sent anywhere.

// No console window on Windows.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod controller;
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

fn main() -> ExitCode {
    // PDFs are extracted by this same executable in a child process.
    let args: Vec<_> = std::env::args_os().collect();
    if let [_, command, path] = args.as_slice()
        && command == "extract-worker"
    {
        return nemo_host::worker_main(Path::new(path), None);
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
    controller::install(&window);
    match window.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("nemo-gui: {err}");
            ExitCode::FAILURE
        }
    }
}
