//! Updating the GUI from inside itself on macOS (SPEC «Actualizar desde la
//! interfaz»): the check at startup, «Check now», the download and install
//! with progress, and the restart. The network, the signature check and the
//! swap of the app live in `nemo_host::app_update`; this module is the
//! wiring, in the way `models` wires the model installs.
//!
//! Without the `updater` feature, or outside an installed `Nemo.app`, the
//! GUI never looks for updates and `AppState.update-supported` is false.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use nemo_host::app_update::{
    AvailableUpdate, UpdateErrorKind, clean_stale_staging, running_bundle, should_check,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::controller::guarded_with;
use crate::prefs;
use crate::{AppState, AppWindow};

/// Values of `AppState.update-state`.
mod state {
    pub const AVAILABLE: i32 = 1;
    pub const DOWNLOADING: i32 = 2;
    pub const READY: i32 = 3;
    pub const ERROR: i32 = 4;
}

/// Codes worded by `AppState.update-error-text`.
mod problem {
    pub const DOWNLOAD: i32 = 1;
    pub const DAMAGED: i32 = 2;
    pub const NOT_WRITABLE: i32 = 3;
    pub const NO_SPACE: i32 = 4;
    pub const FAILED: i32 = 5;
    pub const APP_MOVED: i32 = 6;
}

const MB: u64 = 1024 * 1024;

/// The version this executable was built as.
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What the callbacks share.
struct Context {
    /// The newer release found, while there is one.
    update: Mutex<Option<AvailableUpdate>>,
    /// The `Nemo.app` to replace; `None` when updating is not supported.
    bundle: Option<PathBuf>,
    /// Stops the download in progress.
    cancel: AtomicBool,
    prefs_path: Option<PathBuf>,
}

impl Context {
    fn update(&self) -> MutexGuard<'_, Option<AvailableUpdate>> {
        self.update
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Stores a preference; a file that cannot be written only costs the
    /// choice, never the session.
    fn save(&self, what: &str, save: impl FnOnce(&std::path::Path) -> std::io::Result<()>) {
        if let Some(path) = &self.prefs_path
            && let Err(err) = save(path)
        {
            eprintln!("nemo-gui: cannot save {what}: {err}");
        }
    }
}

pub fn install(window: &AppWindow) {
    let state = window.global::<AppState>();
    let bundle = running_bundle();
    let supported = is_supported(cfg!(feature = "updater"), bundle.is_some());
    if let Some(bundle) = bundle.clone() {
        // Folders left by an update interrupted in an earlier session.
        std::thread::spawn(move || clean_stale_staging(&bundle));
    }
    let prefs_path = prefs::preferences_path();
    let saved = prefs_path.as_deref().map(prefs::load).unwrap_or_default();
    state.set_current_version(CURRENT_VERSION.into());
    state.set_update_supported(supported);
    state.set_update_check_enabled(saved.check_updates);
    state.set_update_last_checked(format_last_checked(saved.last_update_check).into());

    let ctx = Arc::new(Context {
        update: Mutex::new(None),
        bundle,
        cancel: AtomicBool::new(false),
        prefs_path,
    });

    let (weak, shared) = (window.as_weak(), ctx.clone());
    state.on_update_check_now(move || {
        if let Some(ui) = weak.upgrade() {
            start_check(&ui, &shared, true);
        }
    });
    let (weak, shared) = (window.as_weak(), ctx.clone());
    state.on_update_download(move || {
        if let Some(ui) = weak.upgrade() {
            start_install(&ui, &shared);
        }
    });
    let shared = ctx.clone();
    state.on_update_cancel(move || shared.cancel.store(true, Ordering::SeqCst));
    let (weak, shared) = (window.as_weak(), ctx.clone());
    state.on_update_restart(move || {
        if let Some(ui) = weak.upgrade() {
            restart(&ui, &shared);
        }
    });
    let shared = ctx.clone();
    state.on_update_open_page(move || {
        let page = shared.update().as_ref().map(|u| u.page_url.clone());
        if let Some(page) = page
            && let Err(err) = crate::platform::open_url(&page)
        {
            eprintln!("nemo-gui: cannot open the release page: {err}");
        }
    });
    let (weak, shared) = (window.as_weak(), ctx.clone());
    state.on_update_set_check_enabled(move |enabled| {
        if let Some(ui) = weak.upgrade() {
            ui.global::<AppState>().set_update_check_enabled(enabled);
        }
        shared.save("the update preference", |path| {
            prefs::save_check_updates(path, enabled)
        });
    });

    if startup_check_due(supported, saved, unix_now()) {
        start_check(window, &ctx, false);
    }
}

/// Whether this copy of the GUI can update itself: the build has the
/// network code and runs from an installed `Nemo.app`.
fn is_supported(updater_built: bool, inside_bundle: bool) -> bool {
    updater_built && inside_bundle
}

/// Whether the check at startup runs: updating is supported and the saved
/// preferences ask for one now.
fn startup_check_due(supported: bool, saved: prefs::Preferences, now: u64) -> bool {
    supported && should_check(saved.check_updates, saved.last_update_check, now)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
}

/// Asks GitHub for the newest release on a worker thread. `manual` is
/// «Check now»: it also runs when the automatic check is off, and a failure
/// is shown instead of ignored.
fn start_check(ui: &AppWindow, ctx: &Arc<Context>, manual: bool) {
    let state = ui.global::<AppState>();
    let in_progress = state.get_update_state() == state::DOWNLOADING;
    if !state.get_update_supported() || state.get_update_checking() || in_progress {
        return;
    }
    if manual {
        state.set_update_checking(true);
        state.set_update_check_error(false);
    }
    let (weak, ctx) = (ui.as_weak(), ctx.clone());
    std::thread::spawn(move || {
        let result = guarded_with(|| UpdateErrorKind::Other, || fetch_latest(CURRENT_VERSION));
        let _ = weak.upgrade_in_event_loop(move |ui| finish_check(&ui, &ctx, manual, result));
    });
}

fn finish_check(
    ui: &AppWindow,
    ctx: &Context,
    manual: bool,
    result: Result<Option<AvailableUpdate>, UpdateErrorKind>,
) {
    let state = ui.global::<AppState>();
    state.set_update_checking(false);
    match result {
        Ok(found) => {
            let now = unix_now();
            ctx.save("the date of the last check", |path| {
                prefs::save_last_update_check(path, now)
            });
            state.set_update_last_checked(format_last_checked(Some(now)).into());
            if let Some(found) = found
                && state.get_update_state() != state::DOWNLOADING
                && state.get_update_state() != state::READY
            {
                show_available(&state, &found);
                *ctx.update() = Some(found);
            }
        }
        // At startup a failure stays silent and the date is not stored, so
        // the next start tries again.
        Err(_) if manual => state.set_update_check_error(true),
        Err(_) => {}
    }
}

fn show_available(state: &AppState<'_>, found: &AvailableUpdate) {
    state.set_update_version(found.version.clone().into());
    let notes: Vec<SharedString> = found.notes.iter().map(SharedString::from).collect();
    state.set_update_notes(ModelRc::new(VecModel::from(notes)));
    state.set_update_size_mb(size_mb(found.size_bytes));
    state.set_update_state(state::AVAILABLE);
}

#[cfg(feature = "updater")]
fn fetch_latest(current: &str) -> Result<Option<AvailableUpdate>, UpdateErrorKind> {
    nemo_host::app_update::check(current).map_err(|error| error.kind())
}

/// Builds without the `updater` feature never look for updates.
#[cfg(not(feature = "updater"))]
fn fetch_latest(_current: &str) -> Result<Option<AvailableUpdate>, UpdateErrorKind> {
    Err(UpdateErrorKind::Other)
}

/// Downloads and installs the update found, with progress and cancellation.
/// Also what «Try again» runs.
fn start_install(ui: &AppWindow, ctx: &Arc<Context>) {
    let state = ui.global::<AppState>();
    let current = state.get_update_state();
    if current != state::AVAILABLE && current != state::ERROR {
        return;
    }
    let (Some(update), Some(bundle)) = (ctx.update().clone(), ctx.bundle.clone()) else {
        return;
    };
    ctx.cancel.store(false, Ordering::SeqCst);
    state.set_update_downloaded_mb(0);
    state.set_update_total_mb(0);
    state.set_update_restart_failed(false);
    state.set_update_state(state::DOWNLOADING);

    let (weak, ctx) = (ui.as_weak(), ctx.clone());
    std::thread::spawn(move || {
        let progress = weak.clone();
        let result = guarded_with(
            || UpdateErrorKind::Other,
            || download_and_install(&update, &bundle, &progress, &ctx.cancel),
        );
        let _ = weak.upgrade_in_event_loop(move |ui| finish_install(&ui, result));
    });
}

#[cfg(feature = "updater")]
fn download_and_install(
    update: &AvailableUpdate,
    bundle: &std::path::Path,
    ui: &slint::Weak<AppWindow>,
    cancel: &AtomicBool,
) -> Result<(), UpdateErrorKind> {
    // The window is told only when the whole megabytes change.
    let mut shown = (u64::MAX, None);
    let mut on_progress = |downloaded: u64, total: Option<u64>| {
        let now = (downloaded / MB, total.map(|t| t / MB));
        if now == shown {
            return;
        }
        shown = now;
        let _ = ui.upgrade_in_event_loop(move |ui| {
            let state = ui.global::<AppState>();
            state.set_update_downloaded_mb(clamp_mb(now.0));
            state.set_update_total_mb(now.1.map_or(0, clamp_mb));
        });
    };
    nemo_host::app_update::install(update, bundle, &mut on_progress, cancel)
        .map_err(|error| error.kind())
}

#[cfg(not(feature = "updater"))]
fn download_and_install(
    _update: &AvailableUpdate,
    _bundle: &std::path::Path,
    _ui: &slint::Weak<AppWindow>,
    _cancel: &AtomicBool,
) -> Result<(), UpdateErrorKind> {
    Err(UpdateErrorKind::Other)
}

fn finish_install(ui: &AppWindow, result: Result<(), UpdateErrorKind>) {
    let state = ui.global::<AppState>();
    match result {
        Ok(()) => state.set_update_state(state::READY),
        Err(UpdateErrorKind::Cancelled) => state.set_update_state(state::AVAILABLE),
        Err(kind) => {
            state.set_update_error_kind(problem_code(kind));
            state.set_update_state(state::ERROR);
        }
    }
}

/// Opens the new copy and quits this one. Refused while a task runs.
fn restart(ui: &AppWindow, ctx: &Context) {
    let state = ui.global::<AppState>();
    if state.get_update_state() != state::READY || state.get_locked() {
        return;
    }
    let Some(bundle) = &ctx.bundle else {
        return;
    };
    match nemo_host::app_update::restart(bundle) {
        Ok(()) => {
            let _ = slint::quit_event_loop();
        }
        Err(err) => {
            eprintln!("nemo-gui: cannot restart: {err}");
            state.set_update_restart_failed(true);
        }
    }
}

/// The code of the message shown for a failed install. A cancellation is
/// never shown; it is listed so the match stays complete.
fn problem_code(kind: UpdateErrorKind) -> i32 {
    match kind {
        UpdateErrorKind::Download => problem::DOWNLOAD,
        UpdateErrorKind::NotWritable => problem::NOT_WRITABLE,
        UpdateErrorKind::NoSpace => problem::NO_SPACE,
        UpdateErrorKind::RollbackFailed => problem::APP_MOVED,
        UpdateErrorKind::Damaged => problem::DAMAGED,
        UpdateErrorKind::Other | UpdateErrorKind::Cancelled => problem::FAILED,
    }
}

/// The package size in whole megabytes, rounded up and at least 1.
fn size_mb(bytes: u64) -> i32 {
    clamp_mb(bytes.div_ceil(MB).max(1))
}

fn clamp_mb(value: u64) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// «2026-12-12 14:03 UTC» for Unix seconds, or an empty string for
/// «Never checked». The GUI has no time-zone code, so the time is UTC.
fn format_last_checked(seconds: Option<u64>) -> String {
    let Some(seconds) = seconds else {
        return String::new();
    };
    let (year, month, day) = civil_from_days(seconds / 86_400);
    let minutes = seconds % 86_400 / 60;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        minutes / 60,
        minutes % 60
    )
}

/// Year, month and day of a day count since 1970-01-01 (proleptic
/// Gregorian calendar; H. Hinnant's `civil_from_days`).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use nemo_host::app_update::CHECK_INTERVAL_SECS;

    use super::*;
    use crate::prefs::Preferences;

    #[test]
    fn each_failure_kind_has_its_message_code() {
        assert_eq!(problem_code(UpdateErrorKind::Download), problem::DOWNLOAD);
        assert_eq!(
            problem_code(UpdateErrorKind::NotWritable),
            problem::NOT_WRITABLE
        );
        assert_eq!(problem_code(UpdateErrorKind::Damaged), problem::DAMAGED);
        assert_eq!(problem_code(UpdateErrorKind::NoSpace), problem::NO_SPACE);
        assert_eq!(
            problem_code(UpdateErrorKind::RollbackFailed),
            problem::APP_MOVED
        );
        assert_eq!(problem_code(UpdateErrorKind::Other), problem::FAILED);
    }

    #[test]
    fn the_startup_check_needs_support_the_preference_and_an_old_enough_date() {
        let now = 1_800_000_000;
        let prefs = |check_updates, last_update_check| Preferences {
            language: None,
            check_updates,
            last_update_check,
        };
        assert!(startup_check_due(true, prefs(true, None), now));
        assert!(startup_check_due(
            true,
            prefs(true, Some(now - CHECK_INTERVAL_SECS)),
            now
        ));
        assert!(!startup_check_due(
            true,
            prefs(true, Some(now - CHECK_INTERVAL_SECS + 1)),
            now
        ));
        assert!(!startup_check_due(true, prefs(false, None), now));
        assert!(!startup_check_due(false, prefs(true, None), now));
    }

    #[test]
    fn only_a_build_with_the_network_code_inside_an_app_can_update() {
        assert!(is_supported(true, true));
        assert!(!is_supported(true, false));
        assert!(!is_supported(false, true));
    }

    #[test]
    fn the_last_check_is_shown_as_a_utc_date_and_time() {
        assert_eq!(format_last_checked(None), "");
        assert_eq!(format_last_checked(Some(0)), "1970-01-01 00:00 UTC");
        assert_eq!(
            format_last_checked(Some(1_709_164_800 + 13 * 3_600 + 7 * 60 + 59)),
            "2024-02-29 13:07 UTC"
        );
        assert_eq!(
            format_last_checked(Some(1_798_761_540)),
            "2026-12-31 23:59 UTC"
        );
    }

    #[test]
    fn sizes_round_up_to_whole_megabytes_and_never_overflow() {
        assert_eq!(clamp_mb(u64::MAX), i32::MAX);
        assert_eq!(size_mb(0), 1);
        assert_eq!(size_mb(MB), 1);
        assert_eq!(size_mb(MB + 1), 2);
        assert_eq!(size_mb(u64::MAX), i32::MAX);
    }
}
