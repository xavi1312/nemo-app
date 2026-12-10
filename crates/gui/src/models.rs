//! Installing the local models (NER and OCR) from the Prepare screen: by
//! downloading the newest package (only with the `updater` feature, through
//! `nemo_host::net`) or from a package file chosen by the user. The package
//! checks, unpacking and locking are those of `nemo model install`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use nemo_host::models::{Kind, ModelError, install_from_file};
use slint::{ComponentHandle, SharedString};

use crate::controller::guarded_with;
use crate::platform;
use crate::{AppState, AppWindow};

/// Outcomes shown under a model; keep in step with `AppState.model-done`.
mod done {
    pub const INSTALLED: i32 = 1;
    pub const ALREADY_NEWEST: i32 = 2;
    pub const CANCELLED: i32 = 3;
    pub const FAILED: i32 = 4;
}

/// Error codes worded by `AppState.model-problem-text`.
mod problem {
    pub const OTHER: i32 = 0;
    #[cfg(feature = "updater")]
    pub const NETWORK: i32 = 1;
    pub const SIGNATURE: i32 = 2;
    pub const PACKAGE_NAME: i32 = 3;
    pub const WRONG_KIND: i32 = 4;
    pub const NO_SIGNATURE: i32 = 5;
    pub const BUSY: i32 = 6;
    pub const NEWER_NEMO: i32 = 7;
    pub const NOT_PUBLISHED: i32 = 8;
}

#[cfg(feature = "updater")]
const MB: u64 = 1024 * 1024;

/// What an install ended in.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Installed(String),
    #[cfg_attr(not(feature = "updater"), allow(dead_code))]
    AlreadyNewest(String),
}

pub fn install(window: &AppWindow) {
    let state = window.global::<AppState>();
    state.set_can_download(cfg!(feature = "updater"));
    let cancel = Arc::new(AtomicBool::new(false));

    let weak = window.as_weak();
    let flag = cancel.clone();
    state.on_model_install(move |kind| {
        if let (Some(ui), Some(kind)) = (weak.upgrade(), kind_of(kind)) {
            start(&ui, kind, None, &flag);
        }
    });
    let weak = window.as_weak();
    let flag = cancel.clone();
    state.on_model_install_file(move |kind| {
        let Some(kind) = kind_of(kind) else {
            return;
        };
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if let Some(file) = rfd::FileDialog::new()
            .add_filter("Nemo model", &["xz"])
            .pick_file()
        {
            start(&ui, kind, Some(file), &flag);
        }
    });
    state.on_model_cancel(move || cancel.store(true, Ordering::SeqCst));
}

fn kind_of(index: i32) -> Option<Kind> {
    match index {
        0 => Some(Kind::Ner),
        1 => Some(Kind::Ocr),
        _ => None,
    }
}

fn index_of(kind: Kind) -> i32 {
    match kind {
        Kind::Ner => 0,
        Kind::Ocr => 1,
    }
}

fn start(ui: &AppWindow, kind: Kind, file: Option<PathBuf>, cancel: &Arc<AtomicBool>) {
    let state = ui.global::<AppState>();
    if state.get_model_busy() >= 0 || state.get_busy() {
        return;
    }
    cancel.store(false, Ordering::SeqCst);
    state.set_model_busy(index_of(kind));
    state.set_model_downloaded_mb(0);
    state.set_model_total_mb(0);
    state.set_model_done(0);
    state.set_model_done_kind(index_of(kind));

    let weak = ui.as_weak();
    let cancel = cancel.clone();
    std::thread::spawn(move || {
        let progress = weak.clone();
        let result = guarded_with(
            || ModelError::Refused("internal error: the install stopped unexpectedly".to_owned()),
            || match file {
                Some(file) => install_file(kind, &file),
                None => download(kind, &progress, &cancel),
            },
        );
        let _ = weak.upgrade_in_event_loop(move |ui| finish(&ui, kind, result));
    });
}

fn install_file(kind: Kind, file: &std::path::Path) -> Result<Outcome, ModelError> {
    install_from_file(Some(kind), file).map(|installed| Outcome::Installed(installed.version))
}

#[cfg(feature = "updater")]
fn download(
    kind: Kind,
    ui: &slint::Weak<AppWindow>,
    cancel: &AtomicBool,
) -> Result<Outcome, ModelError> {
    use nemo_host::models::{DownloadProgress, LatestOutcome, install_latest};

    // The window is told only when the whole megabytes change.
    let mut shown = (u64::MAX, None);
    let mut on_progress = |progress: DownloadProgress| {
        let DownloadProgress::Bytes { downloaded, total } = progress else {
            return;
        };
        let now = (downloaded / MB, total.map(|t| t / MB));
        if now == shown {
            return;
        }
        shown = now;
        let _ = ui.upgrade_in_event_loop(move |ui| {
            let state = ui.global::<AppState>();
            state.set_model_downloaded_mb(megabytes(now.0));
            state.set_model_total_mb(now.1.map_or(0, megabytes));
        });
    };
    match install_latest(kind, &mut on_progress, cancel)? {
        LatestOutcome::AlreadyInstalled(version) => Ok(Outcome::AlreadyNewest(version)),
        LatestOutcome::Installed(installed) => Ok(Outcome::Installed(installed.version)),
    }
}

/// Builds without the `updater` feature have no download button.
#[cfg(not(feature = "updater"))]
fn download(
    _kind: Kind,
    _ui: &slint::Weak<AppWindow>,
    _cancel: &AtomicBool,
) -> Result<Outcome, ModelError> {
    Err(ModelError::Refused(
        "this build cannot download models".to_owned(),
    ))
}

#[cfg(feature = "updater")]
fn megabytes(value: u64) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

fn finish(ui: &AppWindow, kind: Kind, result: Result<Outcome, ModelError>) {
    let state = ui.global::<AppState>();
    state.set_model_busy(-1);
    state.set_model_done_kind(index_of(kind));
    match result {
        Ok(Outcome::Installed(version)) => {
            state.set_model_done(done::INSTALLED);
            state.set_model_done_version(version.into());
        }
        Ok(Outcome::AlreadyNewest(version)) => {
            state.set_model_done(done::ALREADY_NEWEST);
            state.set_model_done_version(version.into());
        }
        Err(ModelError::Cancelled) => state.set_model_done(done::CANCELLED),
        Err(error) => {
            state.set_model_done(done::FAILED);
            state.set_model_error_code(problem_code(&error));
            state.set_model_error(SharedString::from(error.to_string()));
        }
    }
    refresh_status(&state);
}

/// Reads the models again. A model that cannot be used is never ticked, and
/// one that just became usable is ticked; otherwise the user's choice stays.
pub fn refresh_status(state: &AppState<'_>) {
    let (ner, ner_version) = platform::ner_status();
    state.set_use_ner(ticked(ner, state.get_ner_state(), state.get_use_ner()));
    state.set_ner_state(ner);
    state.set_ner_version(ner_version.into());
    let (ocr, ocr_version) = platform::ocr_status();
    state.set_use_ocr(ticked(ocr, state.get_ocr_state(), state.get_use_ocr()));
    state.set_ocr_state(ocr);
    state.set_ocr_version(ocr_version.into());
}

/// Whether a model's box is ticked once its state goes from `old` to `new`
/// (0 is installed).
fn ticked(new: i32, old: i32, current: bool) -> bool {
    if new != 0 || old != 0 {
        new == 0
    } else {
        current
    }
}

fn problem_code(error: &ModelError) -> i32 {
    match error {
        #[cfg(feature = "updater")]
        ModelError::Network(_) => problem::NETWORK,
        ModelError::Signature(_) => problem::SIGNATURE,
        ModelError::InvalidPackageName => problem::PACKAGE_NAME,
        ModelError::WrongKind { .. } => problem::WRONG_KIND,
        ModelError::SignatureNotFound { .. } => problem::NO_SIGNATURE,
        ModelError::Busy => problem::BUSY,
        ModelError::NeedsNewerVersion(_) => problem::NEWER_NEMO,
        ModelError::NoPackagePublished(_) => problem::NOT_PUBLISHED,
        _ => problem::OTHER,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_renamed_package_is_refused_with_its_own_message() {
        let dir = std::env::temp_dir().join(format!("nemo-gui-models-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("model.tar.xz");
        std::fs::write(&file, b"not a package").unwrap();
        let result = install_file(Kind::Ocr, &file);
        std::fs::remove_dir_all(&dir).unwrap();
        let error = result.unwrap_err();
        assert_eq!(problem_code(&error), problem::PACKAGE_NAME);
    }

    #[test]
    fn a_package_without_its_signature_is_refused() {
        let dir = std::env::temp_dir().join(format!("nemo-gui-models-sig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("nemo-ocr-1.tar.xz");
        std::fs::write(&file, b"not a package").unwrap();
        let result = install_file(Kind::Ocr, &file);
        std::fs::remove_dir_all(&dir).unwrap();
        let error = result.unwrap_err();
        assert_eq!(problem_code(&error), problem::NO_SIGNATURE, "{error}");
    }

    #[test]
    fn a_package_of_the_other_model_is_refused() {
        let error = install_file(Kind::Ner, std::path::Path::new("nemo-ocr-1.tar.xz")).unwrap_err();
        assert_eq!(problem_code(&error), problem::WRONG_KIND);
    }

    #[test]
    fn only_a_usable_model_is_ticked_and_the_choice_is_kept() {
        assert!(!ticked(1, 0, true), "not installed is never ticked");
        assert!(!ticked(3, 0, true), "damaged is never ticked");
        assert!(ticked(0, 1, false), "just installed gets ticked");
        assert!(
            !ticked(0, 0, false),
            "an unticked installed model stays unticked"
        );
        assert!(ticked(0, 0, true));
    }

    #[test]
    fn model_rows_map_to_kinds() {
        assert_eq!(kind_of(0), Some(Kind::Ner));
        assert_eq!(kind_of(1), Some(Kind::Ocr));
        assert_eq!(kind_of(2), None);
        assert_eq!(index_of(Kind::Ocr), 1);
    }
}
