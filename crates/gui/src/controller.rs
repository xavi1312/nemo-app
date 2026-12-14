//! Connects the Slint UI (`AppState`) with `nemo-core` and `nemo-host`.
//!
//! Analyzing and applying run on a worker thread; their results come back to
//! the UI thread with `upgrade_in_event_loop`. Detected values only live in
//! the [`ReviewState`] of the session, in memory, and are dropped when the
//! run is applied, the user goes back, or the window closes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use nemo_core::{
    CancellationToken, Detector, FileAnalysis, FileStatus, Format, ManualHitError, Occurrences,
    OutputMode, Plan, PlanError, ProgressEvent, ProgressSink, Report, RunError, SecretString,
    TermEntry, TermList, TokenMap, analyze_plan, apply_plan_with, collect_files, output_extension,
    plan, plan_with_mode, ready_analyses, resolve_path, save_map, set_ready_analyses,
    write_atomically,
};
use nemo_host::{
    Header, MapTarget, NerState, OcrAttachError, OcrState, TermsError, check_terms_location,
    exclude_from_plan, load_terms, save_entries,
};
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, SharedString, VecModel, Weak};

use crate::platform;
use crate::problem::{Problem, code};
use crate::review::{
    Action, CATEGORIES, CATEGORY_INFO, DoubtState, ReviewState, Word, is_suggested,
    search_categories,
};
use crate::{
    AppState, AppWindow, Datum, DocParagraph, DocWord, DoubtRow, FileRow, InputRow, Notice,
    ReviewFile,
};

/// An analyzed run, waiting for review and apply.
struct Analyzed {
    inputs: Vec<PathBuf>,
    plan: Plan,
    base: PathBuf,
    files: Vec<FileAnalysis>,
    map: TokenMap,
    map_target: Option<MapTarget>,
    ner: NerState,
    ocr: OcrState,
    terms: Option<TermsRun>,
}

/// The terms list of a run: where it is and what it says. The values stay in
/// memory with the rest of the analysis.
struct TermsRun {
    path: PathBuf,
    list: TermList,
}

/// Where the last run wrote its outputs.
struct Written {
    report: PathBuf,
    output: PathBuf,
}

#[derive(Default)]
struct Session {
    inputs: Vec<PathBuf>,
    /// The supported files of each input, counted once in the background.
    listings: HashMap<PathBuf, Vec<PathBuf>>,
    /// Folders being counted right now.
    counting: HashSet<PathBuf>,
    cancel: Option<CancellationToken>,
    analyzed: Option<Analyzed>,
    review: Option<ReviewState>,
    selection: Option<String>,
    found: Option<(String, usize, Occurrences)>,
    /// Terms the user asked to add to the list, written only when saving
    /// (SPEC «Revisión»). They live in memory, nowhere else.
    additions: Vec<TermEntry>,
    written: Option<Written>,
    /// The last value added by hand, for the toast and its «Undo».
    toast: Option<Toast>,
    /// The save worker is running: the window cannot be closed meanwhile.
    saving: bool,
}

/// What the toast tells about the last value added by hand, and what undoing
/// it takes back.
struct Toast {
    value: String,
    places: usize,
    files: usize,
    code: String,
    /// The value was also added to the terms list.
    terms: bool,
    /// Index of the value in the review.
    index: usize,
    /// The terms to add before this one, to restore them on undo.
    additions: Vec<TermEntry>,
}

type Shared = Arc<Mutex<Session>>;

fn lock(session: &Shared) -> MutexGuard<'_, Session> {
    session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn install(window: &AppWindow) {
    install_with(window, Arc::default());
}

/// Wires every callback; returns the Recover data session (for tests).
fn install_with(window: &AppWindow, session: Shared) -> crate::revert::SharedRevert {
    let state = window.global::<AppState>();
    crate::models::refresh_status(&state);
    crate::models::install(window);
    crate::update::install(window);

    let weak = window.as_weak();
    let revert = crate::revert::SharedRevert::default();
    crate::revert::install(window, revert.clone());
    install_drop(window, &session, &revert);
    let closing = session.clone();
    window
        .window()
        .on_close_requested(move || close_response(lock(&closing).saving));
    let revert_session = revert.clone();

    macro_rules! on {
        ($setter:ident, |$ui:ident, $s:ident $(, $arg:ident)*| $body:block) => {{
            let weak = weak.clone();
            let session = session.clone();
            state.$setter(move |$($arg),*| {
                if let Some($ui) = weak.upgrade() {
                    let $s = &session;
                    $body
                }
            });
        }};
    }

    // Prepare.
    on!(on_add_files, |ui, s| {
        if let Some(paths) = rfd::FileDialog::new().pick_files() {
            add_inputs(&ui, s, paths);
        }
    });
    on!(on_add_folder, |ui, s| {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            add_inputs(&ui, s, vec![path]);
        }
    });
    on!(on_remove_input, |ui, s, index| {
        let mut session = lock(s);
        if let Ok(index) = usize::try_from(index)
            && index < session.inputs.len()
        {
            let path = session.inputs.remove(index);
            // Counted again if added again: the folder may have changed.
            session.listings.remove(&path);
        }
        drop(session);
        refresh_inputs(&ui, s);
    });
    on!(on_choose_output, |ui, s| {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            let state = ui.global::<AppState>();
            state.set_output_path(display(&path).into());
            output_changed(&state, &lock(s).inputs);
        }
    });
    // A single document can also be saved as a file, with the extension of
    // the chosen output format.
    on!(on_choose_output_file, |ui, s| {
        let state = ui.global::<AppState>();
        let inputs = lock(s).inputs.clone();
        let mode = output_mode(state.get_keep_format());
        let (Some(input), Some(extension)) = (inputs.first(), file_extension(&inputs, mode)) else {
            return;
        };
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(extension, &[extension])
            .set_file_name(suggested_file_name(input, mode))
            .save_file()
        {
            state.set_output_path(display(&path).into());
            output_changed(&state, &inputs);
        }
    });
    // Typed, or the output format changed: the hint follows both.
    on!(on_output_changed, |ui, s| {
        output_changed(&ui.global::<AppState>(), &lock(s).inputs);
        // The notices depend on the output format.
        refresh_save(&ui, s);
    });
    on!(on_goto_step, |ui, s, step| {
        let state = ui.global::<AppState>();
        clear_problem(&state);
        state.set_step(step);
        if step == 3 {
            refresh_save(&ui, s);
        }
    });
    on!(on_choose_map, |ui, s| {
        if let Some(path) = rfd::FileDialog::new().save_file() {
            ui.global::<AppState>().set_map_path(display(&path).into());
            refresh_options(&ui, s);
        }
    });
    on!(on_choose_terms, |ui, s| {
        if let Some(path) = rfd::FileDialog::new().save_file() {
            ui.global::<AppState>()
                .set_terms_path(display(&path).into());
            refresh_options(&ui, s);
        }
    });
    on!(on_options_changed, |ui, s| {
        refresh_options(&ui, s);
    });
    on!(on_analyze, |ui, s| {
        start_analysis(&ui, s);
    });
    on!(on_cancel, |_ui, s| {
        if let Some(cancel) = &lock(s).cancel {
            cancel.cancel();
        }
    });

    // Review.
    on!(on_decide, |ui, s, id, action| {
        // The popover that follows is on «What the AI will see».
        ui.global::<AppState>().set_datum_pane(1);
        if let Some(action) = Action::from_index(index(action)) {
            decide_value(s, index(id), action);
        }
        lock(s).toast = None;
        refresh_review(&ui, s);
    });
    on!(on_skip, |ui, s| {
        // The popover that follows is on «What the AI will see».
        ui.global::<AppState>().set_datum_pane(1);
        with_review(s, ReviewState::skip);
        lock(s).toast = None;
        refresh_review(&ui, s);
    });
    on!(on_open_file, |ui, s, file| {
        // The popover that follows is on «What the AI will see».
        ui.global::<AppState>().set_datum_pane(1);
        with_review(s, |review| review.open_file(index(file)));
        lock(s).toast = None;
        reset_manual(&ui, s);
        refresh_review(&ui, s);
    });
    on!(on_next_file_clicked, |ui, s| {
        // The popover that follows is on «What the AI will see».
        ui.global::<AppState>().set_datum_pane(1);
        with_review(s, ReviewState::next_file);
        lock(s).toast = None;
        reset_manual(&ui, s);
        refresh_review(&ui, s);
    });
    on!(on_focus_doubt, |ui, s, id| {
        // The popover that follows is on «What the AI will see».
        ui.global::<AppState>().set_datum_pane(1);
        with_review(s, |review| review.open_datum(index(id), 0));
        reset_manual(&ui, s);
        refresh_review(&ui, s);
    });
    on!(on_open_datum, |ui, s, id, start| {
        with_review(s, |review| review.open_datum(index(id), index(start)));
        reset_manual(&ui, s);
        refresh_review(&ui, s);
    });
    on!(on_close_popover, |ui, s| {
        with_review(s, ReviewState::close_popover);
        reset_manual(&ui, s);
        refresh_review(&ui, s);
    });
    on!(on_selection_changed, |ui, s, from, to| {
        let mut session = lock(s);
        let selection = session.review.as_mut().and_then(|review| {
            let document = review.document()?;
            let selected = review.selection(&document, index(from), index(to))?;
            // A selection replaces the popover of a value.
            review.close_popover();
            Some(selected)
        });
        let state = ui.global::<AppState>();
        state.set_add_selection(selection.clone().unwrap_or_default().into());
        state.set_add_occurrences(-1);
        session.selection = selection.clone();
        session.found = None;
        drop(session);
        // The scope is shown right away, for the category chosen.
        if selection.is_some() {
            find_manual(&ui, s, index(state.get_add_category()));
        }
        refresh_review(&ui, s);
    });
    on!(on_prepare_add, |ui, s, category| {
        ui.global::<AppState>().set_add_category(category);
        find_manual(&ui, s, index(category));
    });
    on!(on_add_query_changed, |ui, _s| {
        refresh_matches(&ui.global::<AppState>());
    });
    on!(on_confirm_add, |ui, s| {
        confirm_manual(&ui, s);
    });
    on!(on_keep_always, |ui, s, id| {
        keep_always(&ui, s, index(id));
    });
    on!(on_cancel_add, |ui, s| {
        reset_manual(&ui, s);
        refresh_review(&ui, s);
    });
    on!(on_undo_add, |ui, s| {
        undo_manual(s);
        refresh_review(&ui, s);
    });
    // Back from the review to «How to protect»: the analysis is dropped.
    on!(on_back, |ui, s| {
        let mut session = lock(s);
        session.review = None;
        session.analyzed = None;
        session.additions.clear();
        session.toast = None;
        drop(session);
        reset_manual(&ui, s);
        let state = ui.global::<AppState>();
        clear_problem(&state);
        state.set_step(1);
    });
    on!(on_apply, |ui, s| {
        start_apply(&ui, s);
    });

    // Result.
    on!(on_open_report, |ui, s| {
        let path = lock(s).written.as_ref().map(|w| w.report.clone());
        if let Some(path) = path {
            open_path(&ui, &path);
        }
    });
    on!(on_open_output, |ui, s| {
        let path = lock(s).written.as_ref().map(|w| w.output.clone());
        if let Some(path) = path {
            open_path(&ui, &path);
        }
    });
    on!(on_new_run, |ui, s| {
        *lock(s) = Session::default();
        let state = ui.global::<AppState>();
        // The recovery file path stays, so the same codes are kept, and so
        // does the terms list (never saved in the preferences); the output
        // belongs to one run.
        state.set_map_password(SharedString::new());
        state.set_map_password_repeat(SharedString::new());
        state.set_output_path(SharedString::new());
        // The output format belongs to one run too.
        state.set_keep_format(false);
        output_changed(&state, &[]);
        clear_problem(&state);
        state.set_step(0);
        refresh_inputs(&ui, s);
    });

    if let Some(ui) = weak.upgrade() {
        refresh_inputs(&ui, &session);
    }
    revert_session
}

fn index(value: i32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn count(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn open_path(ui: &AppWindow, path: &Path) {
    let state = ui.global::<AppState>();
    match platform::open(path) {
        Ok(()) => clear_problem(&state),
        Err(err) => show_problem(
            &state,
            &format!("cannot open {}: {err}", display(path)).into(),
        ),
    }
}

/// Shows `problem` wherever the current screen shows errors.
pub(crate) fn show_problem(state: &AppState<'_>, problem: &Problem) {
    state.set_error_code(problem.code);
    state.set_error(problem.detail.clone().into());
}

pub(crate) fn clear_problem(state: &AppState<'_>) {
    state.set_error_code(code::OTHER);
    state.set_error(SharedString::new());
}

/// Runs `work` on a worker thread's behalf, turning a panic into an error
/// message so the window never stays busy. The panic payload is not shown:
/// it could quote the text being processed.
pub(crate) fn guarded<T>(work: impl FnOnce() -> Result<T, Problem>) -> Result<T, Problem> {
    guarded_with(
        || Problem::from("internal error: the operation stopped unexpectedly"),
        work,
    )
}

/// [`guarded`] for any error type: a panic becomes `panicked()`.
pub(crate) fn guarded_with<T, E>(
    panicked: impl FnOnce() -> E,
    work: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| Err(panicked()))
}

fn with_review(session: &Shared, f: impl FnOnce(&mut ReviewState)) {
    if let Some(review) = lock(session).review.as_mut() {
        f(review);
    }
}

/// Files and folders dropped on the window are added as inputs of the screen
/// shown: the wizard's first step, or the texts to restore.
fn install_drop(window: &AppWindow, session: &Shared, revert: &crate::revert::SharedRevert) {
    use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
    let weak = window.as_weak();
    let session = session.clone();
    let revert = revert.clone();
    window.window().on_winit_window_event(move |_, event| {
        if let WindowEvent::DroppedFile(path) = event
            && let Some(ui) = weak.upgrade()
        {
            let state = ui.global::<AppState>();
            if state.get_screen() == 1 {
                if !state.get_revert_busy() && !state.get_revert_done() {
                    crate::revert::add_inputs(&ui, &revert, vec![path.clone()]);
                }
            } else if state.get_screen() == 0 && state.get_step() == 0 && !state.get_busy() {
                add_inputs(&ui, &session, vec![path.clone()]);
            }
        }
        EventResult::Propagate
    });
}

fn add_inputs(ui: &AppWindow, session: &Shared, paths: Vec<PathBuf>) {
    let mut guard = lock(session);
    for path in paths {
        // Adding an input again counts its files again.
        guard.listings.remove(&path);
        if !guard.inputs.contains(&path) {
            guard.inputs.push(path);
        }
    }
    drop(guard);
    refresh_inputs(ui, session);
}

/// Shows the inputs with the counts known so far, and counts new folders
/// on a worker thread: walking a large folder must not freeze the window.
fn refresh_inputs(ui: &AppWindow, session: &Shared) {
    let mut guard = lock(session);
    let inputs = guard.inputs.clone();
    let mut pending = Vec::new();
    for path in &inputs {
        if guard.listings.contains_key(path) || guard.counting.contains(path) {
            continue;
        }
        if path.is_dir() {
            guard.counting.insert(path.clone());
            pending.push(path.clone());
        } else {
            let listing = supported(std::slice::from_ref(path));
            guard.listings.insert(path.clone(), listing);
        }
    }
    let rows = inputs
        .iter()
        .map(|path| InputRow {
            path: display(path).into(),
            is_dir: path.is_dir(),
            // -1 while the folder is being counted.
            files: guard
                .listings
                .get(path)
                .map_or(-1, |files| count(files.len())),
            format: Format::from_path(path)
                .map(|f| f.name().to_uppercase())
                .unwrap_or_default()
                .into(),
        })
        .collect();
    let total = total_files(&inputs, &guard.listings);
    drop(guard);
    let state = ui.global::<AppState>();
    state.set_inputs(model(rows));
    state.set_file_count(total);
    refresh_options(ui, session);

    for path in pending {
        let weak = ui.as_weak();
        let session = session.clone();
        std::thread::spawn(move || {
            // A folder that cannot be read, or a panic while walking it,
            // counts as empty instead of staying "counting" forever.
            let listing = std::panic::catch_unwind(|| {
                collect_files(std::slice::from_ref(&path)).map(|files| supported(&files))
            })
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let mut guard = lock(&session);
                guard.counting.remove(&path);
                guard.listings.insert(path, listing);
                drop(guard);
                refresh_inputs(&ui, &session);
            });
        });
    }
}

/// The supported files of all `inputs`, each counted once even when inputs
/// overlap; -1 while a folder is still being counted.
fn total_files(inputs: &[PathBuf], listings: &HashMap<PathBuf, Vec<PathBuf>>) -> i32 {
    inputs
        .iter()
        .map(|path| listings.get(path))
        .collect::<Option<Vec<_>>>()
        .map_or(-1, |listings| {
            count(
                listings
                    .into_iter()
                    .flatten()
                    .collect::<BTreeSet<_>>()
                    .len(),
            )
        })
}

fn supported(files: &[PathBuf]) -> Vec<PathBuf> {
    files
        .iter()
        .filter(|f| Format::from_path(f).is_some())
        .cloned()
        .collect()
}

fn refresh_options(ui: &AppWindow, session: &Shared) {
    let state = ui.global::<AppState>();
    let map = state.get_map_path();
    let exists = !map.is_empty() && Path::new(map.as_str()).exists();
    state.set_map_exists(exists);
    let (terms_exists, terms_problem) = check_terms_file(state.get_terms_path().as_str());
    state.set_terms_exists(terms_exists);
    state.set_terms_error_code(terms_problem.as_ref().map_or(0, |p| p.code));
    state.set_terms_error(
        terms_problem
            .as_ref()
            .map_or_else(SharedString::new, |p| p.detail.clone().into()),
    );
    let ready = !lock(session).inputs.is_empty()
        && terms_problem.is_none()
        && (!state.get_pseudonymize()
            || recovery_ready(
                map.as_str(),
                exists,
                state.get_map_password().as_str(),
                state.get_map_password_repeat().as_str(),
            ));
    state.set_can_analyze(ready);
    clear_problem(&state);
}

/// What the «Your terms list» row shows for the typed path: whether the file
/// exists (a missing one is a new list, created only if terms are added) and
/// the problem of a file that cannot be used, with its line but never a value.
fn check_terms_file(path: &str) -> (bool, Option<Problem>) {
    let path = path.trim();
    if path.is_empty() || !Path::new(path).exists() {
        return (false, None);
    }
    (
        true,
        load_terms(Path::new(path)).err().map(|e| Problem::from(&e)),
    )
}

/// Whether the recovery file settings allow analysing: a path and a password,
/// typed twice when the file does not exist yet. The output is not needed
/// until the copies are saved.
fn recovery_ready(map: &str, exists: bool, password: &str, repeat: &str) -> bool {
    !map.trim().is_empty() && !password.is_empty() && (exists || password == repeat)
}

/// Extensions that make the output a single file, as `nemo_core::plan`
/// decides it.
const FILE_OUTPUTS: [&str; 4] = ["md", "docx", "odt", "pdf"];

/// The output format chosen on the Save screen (`AppState.keep-format`).
fn output_mode(keep_format: bool) -> OutputMode {
    if keep_format {
        OutputMode::KeepFormat
    } else {
        OutputMode::Markdown
    }
}

/// The extension an output file must have, without the dot, when the run is
/// a single document; `None` when only a folder can be chosen.
fn file_extension(inputs: &[PathBuf], mode: OutputMode) -> Option<&'static str> {
    match inputs {
        [input] if !input.is_dir() => Some(output_extension(input, mode)),
        _ => None,
    }
}

/// The name offered when saving a single document as a file.
fn suggested_file_name(input: &Path, mode: OutputMode) -> String {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    format!("{stem}.anon.{}", output_extension(input, mode))
}

/// What the Save screen says about the typed output; see `AppState.output-hint`.
/// `file` is the extension a single output file must have, from
/// [`file_extension`].
fn output_hint(output: &str, file: Option<&str>) -> i32 {
    let output = output.trim();
    if output.is_empty() {
        return 0;
    }
    let path = Path::new(output);
    let ends_in = |extension: &str| {
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(extension))
            && !path.is_dir()
    };
    if ends_in(file.unwrap_or("md")) {
        return if path.exists() { 4 } else { 3 };
    }
    // Another output format's file: saving would refuse it.
    if file.is_some() && FILE_OUTPUTS.iter().any(|e| ends_in(e)) {
        return 5;
    }
    if path.is_dir() {
        let empty = std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none());
        return if empty { 2 } else { 4 };
    }
    if path.exists() { 4 } else { 1 }
}

/// The output or its format changed: word the hint for the documents of the
/// run and drop the old problem.
fn output_changed(state: &AppState<'_>, inputs: &[PathBuf]) {
    output_hint_refresh(state, inputs);
    clear_problem(state);
}

/// Forwards progress to the UI: relative paths and counts only.
struct UiProgress(Weak<AppWindow>);

impl ProgressSink for UiProgress {
    fn event(&self, event: ProgressEvent) {
        if let ProgressEvent::FileStarted { index, total, path } = event {
            let path = slashed(&path);
            let _ = self.0.upgrade_in_event_loop(move |ui| {
                let state = ui.global::<AppState>();
                state.set_progress_index(count(index));
                state.set_progress_total(count(total));
                state.set_progress_path(path.into());
            });
        }
    }
}

struct AnalyzeRequest {
    inputs: Vec<PathBuf>,
    map: Option<(PathBuf, SecretString)>,
    /// The terms list chosen, if any; it may not exist yet.
    terms: Option<PathBuf>,
    use_ner: bool,
    use_ocr: bool,
}

fn start_analysis(ui: &AppWindow, session: &Shared) {
    let state = ui.global::<AppState>();
    let cancel = CancellationToken::new();
    let mut guard = lock(session);
    let request = AnalyzeRequest {
        inputs: guard.inputs.clone(),
        map: state.get_pseudonymize().then(|| {
            (
                PathBuf::from(state.get_map_path().trim()),
                SecretString::from(state.get_map_password().to_string()),
            )
        }),
        terms: Some(state.get_terms_path().trim())
            .filter(|path| !path.is_empty())
            .map(PathBuf::from),
        use_ner: state.get_use_ner() && state.get_ner_state() == 0,
        use_ocr: state.get_use_ocr() && state.get_ocr_state() == 0,
    };
    guard.additions.clear();
    guard.cancel = Some(cancel.clone());
    drop(guard);
    clear_problem(&state);
    state.set_progress_index(0);
    state.set_progress_total(0);
    state.set_progress_path(SharedString::new());
    state.set_busy(true);

    let weak = ui.as_weak();
    let session = session.clone();
    std::thread::spawn(move || {
        let result = guarded(|| {
            let analyzed = analyze(request, &cancel, &UiProgress(weak.clone()))?;
            let review = review_of(&analyzed);
            Ok((analyzed, review))
        });
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let state = ui.global::<AppState>();
            state.set_busy(false);
            let mut guard = lock(&session);
            guard.cancel = None;
            match result {
                Ok((analyzed, review)) => {
                    guard.analyzed = Some(analyzed);
                    guard.review = Some(review);
                    guard.toast = None;
                    drop(guard);
                    reset_manual(&ui, &session);
                    refresh_review(&ui, &session);
                    state.set_step(2);
                }
                Err(problem) => show_problem(&state, &problem),
            }
        });
    });
}

/// Plans, loads the model and the map, and analyzes every file. Errors are
/// messages for the user, never with detected values.
fn analyze(
    request: AnalyzeRequest,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Analyzed, Problem> {
    let base = platform::common_base(&request.inputs)
        .ok_or_else(|| Problem::from("the inputs have no common folder"))?;
    let mut plan = provisional_plan(&request.inputs, &base)?;
    // Loaded before anything is analyzed: an error stops the run here. A list
    // kept inside an input folder is not one more document.
    let terms = match &request.terms {
        Some(path) => Some(prepare_terms(
            path,
            &base,
            &request.inputs,
            request.map.as_ref().map(|(map, _)| map.as_path()),
            &mut plan,
        )?),
        None => None,
    };
    let mut detector = Detector::new().map_err(|e| e.to_string())?;
    // A damaged OCR model stops here, never falling back in silence.
    let (ocr, ocr_runtime) = nemo_host::attach_ocr(!request.use_ocr, &plan).map_err(
        |OcrAttachError::Damaged(cause)| {
            Problem::new(
                code::OCR_DAMAGED,
                format!("the OCR model is damaged or incompatible ({cause})"),
            )
        },
    )?;
    let ner =
        nemo_host::attach(&mut detector, !request.use_ner, &plan, ocr.is_on()).map_err(|err| {
            match err {
                nemo_host::NerError::Damaged(_) => Problem::new(code::NER_DAMAGED, err.to_string()),
                other => other.to_string().into(),
            }
        })?;
    let (map_target, map) = match request.map {
        Some((path, password)) => {
            let pending =
                nemo_host::prepare_map(&path, &base, &plan).map_err(|e| Problem::from(&e))?;
            let (target, map) = pending.open(password).map_err(|e| Problem::from(&e))?;
            (Some(target), map)
        }
        None => (None, TokenMap::new()),
    };
    let files = match analyze_plan(
        &plan,
        &detector,
        &|path, cancel, progress| nemo_host::extract(path, cancel, progress, ocr_runtime.as_ref()),
        cancel,
        progress,
    ) {
        Ok(files) => files,
        Err(RunError::Cancelled) => return Err("cancelled".into()),
        Err(err) => return Err(err.to_string().into()),
    };
    Ok(Analyzed {
        inputs: request.inputs,
        plan,
        base,
        files,
        map,
        map_target,
        ner,
        ocr,
        terms,
    })
}

/// Checks where the terms list is, loads it (a list that does not exist yet
/// is empty) and takes it out of `plan`. Errors never contain a value.
fn prepare_terms(
    path: &Path,
    base: &Path,
    inputs: &[PathBuf],
    map: Option<&Path>,
    plan: &mut Plan,
) -> Result<TermsRun, Problem> {
    // Resolved like the plan paths, so the location checks compare like with like.
    let path = resolve_path(base, path);
    let inputs: Vec<PathBuf> = inputs.iter().map(|i| resolve_path(base, i)).collect();
    let map = map.map(|m| resolve_path(base, m));
    check_terms_location(&path, plan, &inputs, map.as_deref()).map_err(|e| Problem::from(&e))?;
    let list = if path.exists() {
        load_terms(&path).map_err(|e| Problem::from(&e))?
    } else {
        TermList::default()
    };
    exclude_from_plan(plan, &path);
    Ok(TermsRun { path, list })
}

/// The review of an analyzed run, with the terms list applied: its terms are
/// added and what it keeps is marked, for this run only.
fn review_of(analyzed: &Analyzed) -> ReviewState {
    let mut analyses = ready_analyses(&analyzed.files);
    if let Some(terms) = &analyzed.terms {
        terms.list.apply_to(&mut analyses);
    }
    ReviewState::new(analyses, analyzed.map.clone())
}

/// Remembers a term to add to the list when saving. A value is there once
/// (same words, whatever the case or spaces): the last choice wins, as when
/// the list is written.
fn remember(additions: &mut Vec<TermEntry>, entry: TermEntry) {
    let wanted = term_key(&entry.value);
    additions.retain(|e| term_key(&e.value) != wanted);
    additions.push(entry);
}

/// Same words, whatever the case or spaces.
fn term_key(value: &str) -> String {
    value
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// What closing the window does: nothing while saving, so the outputs, the
/// recovery file and the report are all written before the process can end.
fn close_response(saving: bool) -> CloseRequestResponse {
    if saving {
        CloseRequestResponse::KeepWindowShown
    } else {
        CloseRequestResponse::HideWindow
    }
}

/// Counter that keeps provisional output names unique within the process.
static PROVISIONAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Plans the run with a provisional output: the user chooses the real one
/// when saving. The path does not exist and nothing is ever written there; it
/// only has to be outside every input, so it lives in the temporary folder or,
/// when an input contains that, next to the common base.
fn provisional_plan(inputs: &[PathBuf], base: &Path) -> Result<Plan, Problem> {
    let name = format!(
        "nemo-provisional-{}-{}",
        std::process::id(),
        PROVISIONAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let mut places = vec![std::env::temp_dir()];
    places.extend(base.parent().map(Path::to_path_buf));
    let mut nested = None;
    for place in places {
        match plan(inputs, &place.join(&name), base, false) {
            Ok(plan) => return Ok(plan),
            Err(err @ PlanError::Nested { .. }) => nested = Some(err),
            Err(other) => return Err(plan_problem(other)),
        }
    }
    Err(nested.map_or_else(
        || Problem::from("the documents cannot be analyzed from here"),
        plan_problem,
    ))
}

/// Plans the run again with the output and the output format chosen at Save
/// and checks it still fits what was analyzed: the same files in the same
/// order (the analyses are matched to them), and a recovery file outside the
/// output. Nothing is taken out of the session here, so a refusal leaves the
/// review as it was.
fn save_plan(analyzed: &Analyzed, output: &Path, mode: OutputMode) -> Result<Plan, Problem> {
    if output.as_os_str().is_empty() {
        return Err(Problem::new(
            code::OUTPUT_REQUIRED,
            "choose where to save the copies",
        ));
    }
    let mut chosen = plan_with_mode(&analyzed.inputs, output, &analyzed.base, false, mode)
        .map_err(plan_problem)?;
    if let Some(terms) = &analyzed.terms {
        let inputs: Vec<PathBuf> = analyzed
            .inputs
            .iter()
            .map(|i| resolve_path(&analyzed.base, i))
            .collect();
        let map = analyzed.map_target.as_ref().map(|t| t.path.as_path());
        check_terms_location(&terms.path, &chosen, &inputs, map).map_err(|e| Problem::from(&e))?;
        exclude_from_plan(&mut chosen, &terms.path);
    }
    let same = chosen.files.len() == analyzed.plan.files.len()
        && chosen
            .files
            .iter()
            .zip(&analyzed.plan.files)
            .all(|(a, b)| a.input == b.input && a.relative_input == b.relative_input);
    if !same {
        return Err(Problem::new(
            code::INPUTS_CHANGED,
            "the documents changed since they were analyzed: analyze again",
        ));
    }
    if let Some(target) = &analyzed.map_target {
        nemo_host::check_map_location(&target.path, &chosen).map_err(|e| Problem::from(&e))?;
    }
    Ok(chosen)
}

/// A plan refusal, with its own code when the UI words it.
fn plan_problem(err: PlanError) -> Problem {
    let code = match &err {
        PlanError::OutputExtension { .. } => code::OUTPUT_EXTENSION,
        PlanError::FileOutputNeedsOneFile => code::FILE_OUTPUT_NEEDS_ONE_FILE,
        PlanError::OutputIsInput { .. } => code::OUTPUT_IS_INPUT,
        _ => code::OTHER,
    };
    Problem::new(code, plan_message(err))
}

fn plan_message(err: PlanError) -> String {
    match err {
        PlanError::OutputNotEmpty { .. } => format!("{err}: choose an empty or new folder"),
        PlanError::MarkdownNameTaken { .. } => format!("{err}: choose another file name"),
        PlanError::FileOutputNeedsOneFile => {
            format!("{err}; choose a folder for several inputs")
        }
        other => other.to_string(),
    }
}

/// A word of a pane for the interface.
fn doc_word(word: Word) -> DocWord {
    DocWord {
        text: word.text.into(),
        kind: count(word.kind.index()),
        category: count(word.category),
        value: word.value.map_or(-1, count),
        start: count(word.start),
        end: count(word.end),
        span_start: count(word.span_start),
        index: count(word.index),
        space: word.space,
        current: word.current,
        anchor: word.anchor,
        code: word.code,
    }
}

fn doc_paragraphs(paragraphs: Vec<Vec<Word>>) -> ModelRc<DocParagraph> {
    model(
        paragraphs
            .into_iter()
            .map(|words| DocParagraph {
                words: model(words.into_iter().map(doc_word).collect()),
            })
            .collect(),
    )
}

/// Fills the review screen from the state of the review: the files with
/// their doubts, the guide, the two texts, the popover and the toast.
fn refresh_review(ui: &AppWindow, session: &Shared) {
    let state = ui.global::<AppState>();
    let guard = lock(session);
    let (Some(review), Some(analyzed)) = (guard.review.as_ref(), guard.analyzed.as_ref()) else {
        return;
    };
    let ready = nemo_core::ready_indices(&analyzed.files);
    let files: Vec<ReviewFile> = review
        .files()
        .into_iter()
        .map(|file| ReviewFile {
            analysis: count(file.analysis),
            name: ready
                .get(file.analysis)
                .and_then(|&i| analyzed.files.get(i))
                .map(|f| slashed(&f.input))
                .unwrap_or_default()
                .into(),
            pending: count(file.pending),
            total: count(file.total),
            active: file.active,
            rows: model(
                file.rows
                    .into_iter()
                    .map(|row| DoubtRow {
                        value: count(row.value),
                        text: row.text.into(),
                        category: count(row.category),
                        state: count(row.state.index()),
                        current: row.current,
                        manual: row.manual,
                    })
                    .collect(),
            ),
        })
        .collect();
    state.set_review_files(model(files));
    let (decided, uncertain) = review.decided();
    state.set_uncertain_decided(count(decided));
    state.set_uncertain_total(count(uncertain));
    state.set_discarded(count(review.discarded()));
    state.set_hidden_automatically(count(review.hidden_automatically()));

    let guide = review.guide();
    state.set_guide_position(count(guide.position));
    state.set_guide_total(count(guide.total));
    state.set_guide_value(guide.value.into());
    state.set_guide_segments(model(
        guide
            .segments
            .iter()
            .map(|segment| match (segment.current, segment.state) {
                (true, _) => 2,
                (false, DoubtState::Pending) => 0,
                (false, _) => 1,
            })
            .collect(),
    ));
    state.set_guide_more(count(guide.more));
    state.set_guide_more_files(count(guide.more_files));
    state.set_current_value(review.current().map_or(-1, count));
    match guide.next {
        Some(next) => {
            let name = ready
                .get(next.analysis)
                .and_then(|&i| analyzed.files.get(i))
                .map(|f| slashed(&f.input))
                .unwrap_or_default();
            state.set_next_file(name.into());
            state.set_next_file_doubts(count(next.pending));
        }
        None => {
            state.set_next_file(SharedString::new());
            state.set_next_file_doubts(0);
        }
    }

    match review.document() {
        Some(document) => {
            let format = ready
                .get(document.analysis)
                .and_then(|&i| analyzed.files.get(i))
                .and_then(|f| f.format);
            state.set_doc_extracted(!shows_as_is(format));
            state.set_doc_left(doc_paragraphs(document.left));
            state.set_doc_ai(doc_paragraphs(document.ai));
            state.set_has_doc(true);
        }
        None => {
            state.set_has_doc(false);
            state.set_doc_left(model(Vec::new()));
            state.set_doc_ai(model(Vec::new()));
        }
    }
    state.set_doc_serial(i32::try_from(review.serial()).unwrap_or(i32::MAX));
    match review.datum() {
        Some(datum) => {
            state.set_datum(Datum {
                value: count(datum.value),
                text: datum.text.into(),
                category: count(datum.category),
                state: count(datum.state),
                token: datum.token.into(),
                reason: datum.reason.into(),
                occurrences: count(datum.occurrences),
                files: count(datum.files),
                origin: count(datum.origin.index()),
            });
            state.set_datum_open(true);
        }
        None => state.set_datum_open(false),
    }
    match &guard.toast {
        Some(toast) => {
            state.set_toast_value(toast.value.clone().into());
            state.set_toast_places(count(toast.places));
            state.set_toast_files(count(toast.files));
            state.set_toast_code(toast.code.clone().into());
            state.set_toast_terms(toast.terms);
        }
        None => state.set_toast_value(SharedString::new()),
    }
    drop(guard);
    refresh_matches(&state);
}

/// Formats whose files are text: their words are what is on disk.
fn shows_as_is(format: Option<Format>) -> bool {
    matches!(
        format,
        Some(Format::Txt | Format::Markdown | Format::Csv | Format::Tsv | Format::Json)
    )
}

/// The category selector of the manual add: the categories the query finds,
/// suggested first, each with the code it would give.
fn refresh_matches(state: &AppState<'_>) {
    let found = search_categories(state.get_add_query().as_str());
    let codes: Vec<SharedString> = found.iter().map(|&c| prefix_code(c).into()).collect();
    let suggested: Vec<bool> = found.iter().map(|&c| is_suggested(c)).collect();
    state.set_add_matches(model(found.into_iter().map(count).collect()));
    state.set_add_codes(model(codes));
    state.set_add_suggested(model(suggested));
}

/// The code of a category without a number, such as `[PERSON_…]`.
fn prefix_code(category: usize) -> String {
    format!("[{}_…]", CATEGORY_INFO.get(category).map_or("", |c| c.code))
}

fn reset_manual(ui: &AppWindow, session: &Shared) {
    let mut guard = lock(session);
    guard.selection = None;
    guard.found = None;
    let state = ui.global::<AppState>();
    state.set_selection_from(-1);
    state.set_selection_to(-1);
    state.set_add_selection(SharedString::new());
    state.set_add_occurrences(-1);
    state.set_add_file_count(0);
    state.set_add_code(SharedString::new());
    state.set_add_query(SharedString::new());
    state.set_add_to_terms(false);
    refresh_matches(&state);
}

/// Step 1 of adding by hand: find every occurrence, to confirm the scope.
fn find_manual(ui: &AppWindow, session: &Shared, category: usize) {
    let mut guard = lock(session);
    let state = ui.global::<AppState>();
    let (Some(value), Some(kind)) = (guard.selection.clone(), CATEGORIES.get(category).copied())
    else {
        return;
    };
    let found = guard.review.as_ref().map(|r| r.find(&value, kind));
    match found {
        Some(Ok(occurrences)) => {
            state.set_add_occurrences(count(occurrences.occurrences()));
            state.set_add_file_count(count(occurrences.files()));
            // The code the output will have, or only its prefix when it
            // cannot be known.
            let code = guard
                .review
                .as_ref()
                .and_then(|r| r.manual_code(&value, category))
                .unwrap_or_else(|| prefix_code(category));
            state.set_add_code(code.into());
            guard.found = Some((value, category, occurrences));
        }
        Some(Err(ManualHitError::EmptyValue)) | Some(Err(ManualHitError::StaleOccurrences)) => {
            guard.selection = None;
            guard.found = None;
            state.set_add_selection(SharedString::new());
            state.set_add_occurrences(-1);
        }
        None => {}
    }
}

/// What confirming a manual add came to.
#[derive(Debug, PartialEq, Eq)]
enum Added {
    /// Added; the toast tells about it.
    Done,
    /// The analyses changed since the search: ask again for this value,
    /// in this category.
    Stale(String, usize),
    /// Nothing to add.
    Nothing,
}

/// Step 2: add the occurrences found. `to_list` is «Always hide it (add to
/// my terms list)»: the term is written when saving, with the others, and
/// only if there is a list. Leaves what the toast and its undo need.
fn add_manual(session: &Shared, to_list: bool) -> Added {
    let mut guard = lock(session);
    let Some((value, category, occurrences)) = guard.found.take() else {
        return Added::Nothing;
    };
    let places = occurrences.occurrences();
    let files = occurrences.files();
    let before = guard.additions.clone();
    let code = guard
        .review
        .as_ref()
        .and_then(|r| r.manual_code(&value, category))
        .unwrap_or_else(|| prefix_code(category));
    let Some(added) = guard.review.as_mut().map(|r| r.add(occurrences)) else {
        return Added::Nothing;
    };
    let index = match added {
        Ok(index) => index,
        Err(ManualHitError::StaleOccurrences) => return Added::Stale(value, category),
        Err(_) => return Added::Nothing,
    };
    let to_list = to_list && guard.analyzed.as_ref().is_some_and(|a| a.terms.is_some());
    if to_list && let Some(&kind) = CATEGORIES.get(category) {
        remember(
            &mut guard.additions,
            TermEntry {
                category: Some(kind),
                value: value.clone(),
            },
        );
    }
    guard.toast = index.map(|index| Toast {
        value,
        places,
        files,
        code,
        terms: to_list,
        index,
        additions: before,
    });
    Added::Done
}

fn confirm_manual(ui: &AppWindow, session: &Shared) {
    let to_list = ui.global::<AppState>().get_add_to_terms();
    match add_manual(session, to_list) {
        Added::Stale(value, category) => {
            lock(session).selection = Some(value);
            find_manual(ui, session, category);
        }
        _ => {
            reset_manual(ui, session);
            refresh_review(ui, session);
        }
    }
}

/// «Undo» of the toast: the value added by hand is taken back, and so is
/// its addition to the terms list, if it had one.
fn undo_manual(session: &Shared) {
    let mut guard = lock(session);
    let Some(toast) = guard.toast.take() else {
        return;
    };
    if let Some(review) = guard.review.as_mut() {
        review.undo_manual(toast.index);
    }
    guard.additions = toast.additions;
}

/// Hides, leaves or undoes the value at `id`.
/// Hiding or undoing a value takes back its pending «Always leave as is»
/// entry, so saving does not write what the user no longer wants.
fn decide_value(session: &Shared, id: usize, action: Action) {
    let mut guard = lock(session);
    let Some(review) = guard.review.as_mut() else {
        return;
    };
    let Some(value) = review.values().get(id).map(|v| v.value.clone()) else {
        return;
    };
    review.decide(id, action);
    if action != Action::Leave {
        let wanted = term_key(&value);
        guard
            .additions
            .retain(|e| e.category.is_some() || term_key(&e.value) != wanted);
    }
}

/// «Always leave as is»: the value is left as it is, in this run and in the
/// terms list, where it is written when saving.
fn keep_always(ui: &AppWindow, session: &Shared, id: usize) {
    keep_value(session, id);
    refresh_review(ui, session);
}

fn keep_value(session: &Shared, id: usize) {
    {
        let mut guard = lock(session);
        if guard.analyzed.as_ref().is_none_or(|a| a.terms.is_none()) {
            return;
        }
        let Some(value) = guard
            .review
            .as_ref()
            .and_then(|r| r.values().get(id))
            .map(|v| v.value.clone())
        else {
            return;
        };
        if let Some(review) = guard.review.as_mut() {
            review.decide(id, Action::Leave);
        }
        guard.toast = None;
        remember(
            &mut guard.additions,
            TermEntry {
                category: None,
                value,
            },
        );
    }
}

/// Fills the Save screen from the review: how many copies and values, and
/// what is worth a look. Only counts, never values.
fn refresh_save(ui: &AppWindow, session: &Shared) {
    let state = ui.global::<AppState>();
    let guard = lock(session);
    output_hint_refresh(&state, &guard.inputs);
    let (Some(review), Some(analyzed)) = (guard.review.as_ref(), guard.analyzed.as_ref()) else {
        return;
    };
    let summary = save_summary(review, analyzed, &guard.additions, state.get_keep_format());
    drop(guard);
    state.set_save_copies(count(summary.copies));
    state.set_save_values(count(summary.values));
    state.set_save_terms_added(count(summary.terms_added));
    state.set_save_notices(model(
        summary
            .notices
            .into_iter()
            .map(|(kind, n)| Notice {
                kind,
                count: count(n),
            })
            .collect(),
    ));
}

fn output_hint_refresh(state: &AppState<'_>, inputs: &[PathBuf]) {
    let file = file_extension(inputs, output_mode(state.get_keep_format()));
    state.set_output_extension(file.unwrap_or("md").into());
    state.set_output_hint(output_hint(state.get_output_path().as_str(), file));
}

/// What saving will do, from the decisions taken in the review.
#[derive(Debug, PartialEq, Eq)]
struct SaveSummary {
    /// Documents that will be written.
    copies: usize,
    /// Distinct values that will be replaced.
    values: usize,
    /// `(kind, count)` as `AppState.save-notices`: 0 uncertain values left,
    /// 1 files with health data, 2 scanned PDFs not written, 3 files
    /// skipped or failed, 4 PDFs that cannot be undone.
    notices: Vec<(i32, usize)>,
    /// Terms that will be added to the terms list.
    terms_added: usize,
}

fn save_summary(
    review: &ReviewState,
    analyzed: &Analyzed,
    additions: &[TermEntry],
    keep_format: bool,
) -> SaveSummary {
    let replaced: Vec<usize> = (0..review.values().len())
        .filter(|&i| review.is_replaced(i))
        .collect();
    let health_files: BTreeSet<usize> = replaced
        .iter()
        .filter_map(|&i| review.values().get(i))
        .filter(|value| value.category == nemo_core::Category::Health)
        .flat_map(|value| value.occurrences.iter().map(|o| o.analysis))
        .collect();
    let (mut needs_ocr, mut not_written) = (0, 0);
    for file in &analyzed.files {
        match file.outcome {
            nemo_core::Analyzed::NeedsOcr { .. } => needs_ocr += 1,
            nemo_core::Analyzed::Skipped { .. } | nemo_core::Analyzed::Failed { .. } => {
                not_written += 1;
            }
            nemo_core::Analyzed::Ready { .. } => {}
        }
    }
    let notices = [
        (0, review.pending()),
        (1, health_files.len()),
        (2, needs_ocr),
        (3, not_written),
        (
            4,
            irreversible_pdfs(&analyzed.files, keep_format, analyzed.map_target.is_some()),
        ),
    ]
    .into_iter()
    .filter(|(_, n)| *n > 0)
    .collect();
    SaveSummary {
        copies: review.file_count(),
        values: replaced.len(),
        notices,
        terms_added: if analyzed.terms.is_some() {
            additions.len()
        } else {
            0
        },
    }
}

/// PDFs that will be saved with black bars while a recovery file is kept: no
/// token is written for them, so their values are not in the recovery file
/// and they cannot be put back. Zero unless the output keeps the format and
/// the run is pseudonymizing.
///
/// A PDF with scanned pages or pages that were not read is saved as Markdown
/// (with tokens, so it can be undone) and is not counted. Others may still
/// end up as Markdown when saving, if one of their pages cannot be redacted
/// safely; the report says which.
fn irreversible_pdfs(files: &[FileAnalysis], keep_format: bool, pseudonymizing: bool) -> usize {
    if !(keep_format && pseudonymizing) {
        return 0;
    }
    files
        .iter()
        .filter(|file| file.format == Some(Format::Pdf))
        .filter(|file| {
            matches!(
                file.outcome,
                nemo_core::Analyzed::Ready {
                    skipped_parts: 0,
                    ocr_pages: 0,
                    textless_pages: 0,
                    ..
                }
            )
        })
        .count()
}

/// Saves the copies in the output chosen on the Save screen. The choice is
/// validated first, with the review untouched: a refusal is shown on the
/// Save screen and the user can go back or choose another output.
fn start_apply(ui: &AppWindow, session: &Shared) {
    let state = ui.global::<AppState>();
    let output = PathBuf::from(state.get_output_path().trim());
    let mode = output_mode(state.get_keep_format());
    let mut guard = lock(session);
    let Some(chosen) = guard.analyzed.as_ref().map(|a| save_plan(a, &output, mode)) else {
        return;
    };
    let chosen = match chosen {
        Ok(chosen) => chosen,
        Err(problem) => {
            drop(guard);
            show_problem(&state, &problem);
            return;
        }
    };
    let (Some(review), Some(mut analyzed)) = (guard.review.take(), guard.analyzed.take()) else {
        return;
    };
    drop(guard);
    analyzed.plan = chosen;
    reset_manual(ui, session);
    clear_problem(&state);
    state.set_busy(true);
    // The review leaves memory here: only the analyses with the decisions
    // applied go on, and they are dropped once written.
    let analyses = review.commit();
    let additions = {
        let mut guard = lock(session);
        guard.saving = true;
        std::mem::take(&mut guard.additions)
    };
    let weak = ui.as_weak();
    let session = session.clone();
    std::thread::spawn(move || {
        let result = guarded(|| write(analyzed, analyses, &additions, &UiProgress(weak.clone())));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let state = ui.global::<AppState>();
            state.set_busy(false);
            lock(&session).saving = false;
            match result {
                Ok((report, written)) => {
                    show_result(&ui, &report, &written);
                    lock(&session).written = Some(written);
                    state.set_map_password(SharedString::new());
                    state.set_map_password_repeat(SharedString::new());
                    state.set_step(4);
                }
                Err(problem) => {
                    show_problem(&state, &problem);
                    state.set_step(0);
                }
            }
        });
    });
}

/// Applies the reviewed analyses, saves the map, writes the report and, when
/// the user asked for it, adds `additions` to the terms list. The list is the
/// last thing written, after the outputs.
fn write(
    analyzed: Analyzed,
    analyses: Vec<nemo_core::Analysis>,
    additions: &[TermEntry],
    progress: &dyn ProgressSink,
) -> Result<(Report, Written), Problem> {
    let Analyzed {
        inputs,
        plan,
        base,
        mut files,
        mut map,
        map_target,
        ner,
        ocr,
        terms,
    } = analyzed;
    // What the list did, counted on the decisions taken in the review.
    let term_stats = terms.as_ref().map(|t| t.list.stats(&analyses));
    set_ready_analyses(&mut files, analyses).map_err(|e| e.to_string())?;
    // Writing offers no cancel: the review screen has no cancel control.
    // PDFs that keep their format are redacted in a child process.
    let result = apply_plan_with(
        &plan,
        files,
        &mut map,
        &nemo_host::redact,
        &CancellationToken::new(),
        progress,
    )
    .map_err(|err| {
            if output_may_be_dirty(&plan) {
                format!(
                    "{err}; some files may already be in the output folder: empty it or choose another one"
                )
            } else {
                err.to_string()
            }
        });
    // Saved whatever happened: outputs already written use its tokens.
    let saved = map_target.as_ref().map_or(Ok(()), |target| {
        save_map(
            &target.path,
            &map,
            &target.password,
            &target.created,
            &nemo_host::utc_now(),
        )
    });
    let mut report = written_or_error(result, saved)?;
    report.terms = term_stats;
    let header = Header {
        date: nemo_host::utc_now(),
        mode: if map_target.is_some() {
            "pseudonymize (map used)"
        } else {
            "anonymize"
        },
        pseudonymized: map_target.is_some(),
        options: Vec::new(),
        ner: ner.header(),
        ocr: ocr.header(),
        ocr_on: ocr.is_on(),
        inputs: inputs
            .iter()
            .map(|input| nemo_host::display_input(input, &base))
            .collect(),
    };
    write_atomically(&plan.report_path, nemo_host::render(&report, &header))
        .map_err(|e| e.to_string())?;
    if let Some(terms) = &terms {
        save_entries(&terms.path, additions).map_err(|err: TermsError| {
            Problem::new(
                code::TERMS_NOT_SAVED,
                format!(
                    "the documents were written, but the terms list could not be updated: {err}"
                ),
            )
        })?;
    }
    let output = plan.output_dir.clone().unwrap_or_else(|| {
        plan.report_path
            .parent()
            .map_or_else(|| base.clone(), Path::to_path_buf)
    });
    Ok((
        report,
        Written {
            report: plan.report_path.clone(),
            output,
        },
    ))
}

/// Whether a failed write may have left something behind: any output, or an
/// output folder that is not empty or cannot be read.
fn output_may_be_dirty(plan: &Plan) -> bool {
    let dir_dirty = plan.output_dir.as_deref().is_some_and(|dir| {
        std::fs::read_dir(dir).map_or(dir.exists(), |mut entries| entries.next().is_some())
    });
    dir_dirty || plan.files.iter().any(|f| f.output.exists())
}

/// The outcome of writing: the apply error comes first, and a map that could
/// not be saved is always reported, with its cause.
fn written_or_error<T>(
    applied: Result<T, String>,
    saved: Result<(), impl std::fmt::Display>,
) -> Result<T, Problem> {
    match (applied, saved) {
        (Ok(report), Ok(())) => Ok(report),
        (Ok(_), Err(err)) => Err(Problem::new(
            code::RECOVERY_NOT_SAVED,
            format!("the outputs were written but the map could not be saved: {err}"),
        )),
        (Err(message), Ok(())) => Err(message.into()),
        (Err(message), Err(err)) => Err(Problem::new(
            code::RECOVERY_NOT_SAVED,
            format!("{message}; the map could not be saved either: {err}"),
        )),
    }
}

/// The rows of the files table on Done.
fn file_rows(report: &Report) -> Vec<FileRow> {
    report
        .files
        .iter()
        .map(|f| FileRow {
            input: slashed(&f.input).into(),
            output: f.output.as_deref().map(slashed).unwrap_or_default().into(),
            status: match f.status {
                // A file read with OCR was written like any other.
                FileStatus::Ok | FileStatus::Ocr => 0,
                FileStatus::Renamed => 1,
                FileStatus::NeedsOcr => 2,
                FileStatus::Skipped { .. } => 3,
                FileStatus::Failed { .. } => 4,
            },
            replaced: count(f.counts.values().sum()),
            markdown: f.markdown_reason.map_or(0, markdown_code),
        })
        .collect()
}

/// The code of a reason a PDF was saved as Markdown, as `FileRow.markdown`
/// and `AppState.markdown-reason` word it.
fn markdown_code(reason: nemo_core::MarkdownReason) -> i32 {
    use nemo_core::MarkdownReason as R;
    match reason {
        R::ScannedPages => 1,
        R::TextlessPages => 2,
        R::Font => 3,
        R::TextOperator => 4,
        R::FormXObject => 5,
        R::Compression => 6,
        R::Mismatch => 7,
        R::UnreadableText => 8,
    }
}

fn show_result(ui: &AppWindow, report: &Report, written: &Written) {
    let state = ui.global::<AppState>();
    let counts = report.status_counts();
    let uncertain: usize = report.files.iter().map(|f| f.uncertain.len()).sum();
    let health = report
        .files
        .iter()
        .filter(|f| f.counts.contains_key(&nemo_core::Category::Health))
        .count();
    let empty = report
        .files
        .iter()
        .filter(|f| f.status.is_processed() && f.counts.is_empty() && f.uncertain.is_empty())
        .count();
    let notices: Vec<Notice> = [
        (0, uncertain),
        (1, health),
        (2, counts.needs_ocr),
        (3, counts.failed + counts.skipped),
        (4, empty),
    ]
    .into_iter()
    .filter(|(_, n)| *n > 0)
    .map(|(kind, n)| Notice {
        kind,
        count: count(n),
    })
    .collect();
    let files = file_rows(report);
    state.set_processed(count(counts.processed));
    state.set_needs_ocr(count(counts.needs_ocr));
    state.set_replaced(count(report.detections().values().sum()));
    state.set_distinct_replaced(count(report.distinct.values().sum()));
    state.set_output_shown(display(&written.output).into());
    state.set_cancelled(false);
    state.set_notices(model(notices));
    state.set_files(model(files));
}

#[cfg(test)]
mod tests {
    use super::*;
    use nemo_core::{NoProgress, rewritable};

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/input")
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nemo-gui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn request() -> AnalyzeRequest {
        AnalyzeRequest {
            inputs: vec![fixtures()],
            map: None,
            terms: None,
            use_ner: false,
            use_ocr: false,
        }
    }

    /// Analyzes and chooses `output` as the Save screen does.
    fn analyzed_for(request: AnalyzeRequest, output: &Path) -> Analyzed {
        let mut analyzed = analyze(request, &CancellationToken::new(), &NoProgress).unwrap();
        analyzed.plan = save_plan(&analyzed, output, OutputMode::Markdown).unwrap();
        analyzed
    }

    #[test]
    fn with_ocr_unticked_images_are_skipped_and_the_report_says_so() {
        let output = scratch("ocr-off");
        let image =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/tests/fixtures/ocr/report.jpg");
        let mut request = request();
        request.inputs = vec![image];
        let analyzed = analyzed_for(request, &output);
        assert_eq!(analyzed.ocr, OcrState::Disabled);
        let analyses =
            ReviewState::new(ready_analyses(&analyzed.files), analyzed.map.clone()).commit();
        let (report, written) = write(analyzed, analyses, &[], &NoProgress).unwrap();
        let text = std::fs::read_to_string(&written.report).unwrap();
        std::fs::remove_dir_all(&output).unwrap();
        assert!(matches!(
            &report.files[0].status,
            FileStatus::Skipped { reason } if reason == nemo_core::IMAGE_WITHOUT_OCR
        ));
        assert!(text.contains("off (--no-ocr)"), "{text}");
    }

    #[test]
    fn analyzing_needs_no_output_and_writes_nothing_and_saving_writes_outputs_and_report() {
        let output = scratch("flow");
        let analyzed = analyze(request(), &CancellationToken::new(), &NoProgress).unwrap();
        // The provisional output is only a name: nothing exists there.
        let provisional = analyzed.plan.output_dir.clone().unwrap();
        assert!(!provisional.exists(), "analyzing must not write");
        assert!(!analyzed.plan.report_path.exists());
        assert!(!output.exists());
        let mut analyzed = analyzed;
        analyzed.plan = save_plan(&analyzed, &output, OutputMode::Markdown).unwrap();
        assert!(!output.exists(), "choosing the output must not write");
        let review = ReviewState::new(ready_analyses(&analyzed.files), analyzed.map.clone());
        assert!(!review.values().is_empty());
        let analyses = review.commit();
        let (report, written) = write(analyzed, analyses, &[], &NoProgress).unwrap();
        let text = std::fs::read_to_string(&written.report).unwrap();
        std::fs::remove_dir_all(&output).unwrap();
        assert!(report.status_counts().processed > 0);
        assert!(text.starts_with("# Nemo report"));
        // The header shows inputs relative to their common folder, never
        // the absolute path with the user's home directory.
        assert!(!text.contains(&*fixtures().to_string_lossy()));
    }

    #[test]
    fn the_same_output_as_the_cli_without_review() {
        let output = scratch("same");
        let reference = scratch("same-ref");
        let analyzed = analyzed_for(request(), &output);
        let analyses = ReviewState::new(ready_analyses(&analyzed.files), TokenMap::new()).commit();
        write(analyzed, analyses, &[], &NoProgress).unwrap();

        let base = fixtures();
        let plan = plan(std::slice::from_ref(&base), &reference, &base, false).unwrap();
        let detector = Detector::new().unwrap();
        nemo_core::run(
            &plan,
            &detector,
            None,
            &mut TokenMap::new(),
            &nemo_core::extract_file,
            &CancellationToken::new(),
            &NoProgress,
        )
        .unwrap();
        let mut compared = 0;
        for file in &plan.files {
            let relative = &file.relative_output;
            // Files neither side writes (skipped, needs OCR) must be missing
            // on both; every written output must match byte for byte.
            let ours = std::fs::read(output.join(relative)).ok();
            let theirs = std::fs::read(reference.join(relative)).ok();
            assert_eq!(ours, theirs, "{}", relative.display());
            compared += usize::from(theirs.is_some());
        }
        assert!(compared > 0, "no output was compared");
        std::fs::remove_dir_all(&output).unwrap();
        std::fs::remove_dir_all(&reference).unwrap();
    }

    #[test]
    fn pseudonymizing_saves_the_map_and_says_so_in_the_report() {
        let dir = scratch("pseudo");
        let output = dir.join("out");
        let map = dir.join("names.nemomap");
        std::fs::create_dir_all(&dir).unwrap();
        let mut request = request();
        request.map = Some((map.clone(), SecretString::from("invented-pass".to_owned())));
        let analyzed = analyzed_for(request, &output);
        assert!(!map.exists(), "analyzing must not save the map");
        let analyses =
            ReviewState::new(ready_analyses(&analyzed.files), analyzed.map.clone()).commit();
        let (_, written) = write(analyzed, analyses, &[], &NoProgress).unwrap();
        let text = std::fs::read_to_string(&written.report).unwrap();
        let saved = map.exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(saved, "the map must be saved");
        assert!(text.contains("pseudonymize (map used)"), "{text}");
    }

    #[test]
    fn the_apply_error_comes_first_and_a_map_failure_is_never_hidden() {
        let ok: Result<(), &str> = Ok(());
        assert_eq!(written_or_error(Ok(1), ok), Ok(1));
        assert_eq!(
            written_or_error(Ok(1), Err("disk full")),
            Err(Problem::new(
                code::RECOVERY_NOT_SAVED,
                "the outputs were written but the map could not be saved: disk full"
            ))
        );
        assert_eq!(
            written_or_error::<i32>(Err("write failed".to_owned()), ok),
            Err(Problem::from("write failed"))
        );
        assert_eq!(
            written_or_error::<i32>(Err("write failed".to_owned()), Err("disk full")),
            Err(Problem::new(
                code::RECOVERY_NOT_SAVED,
                "write failed; the map could not be saved either: disk full"
            ))
        );
    }

    #[test]
    fn overlapping_inputs_count_a_file_once_and_unknown_folders_are_pending() {
        let (folder, file) = (PathBuf::from("docs"), PathBuf::from("docs/a.txt"));
        let mut listings = HashMap::new();
        listings.insert(file.clone(), vec![file.clone()]);
        let inputs = [folder.clone(), file.clone()];
        assert_eq!(total_files(&inputs, &listings), -1);
        listings.insert(folder, vec![file, PathBuf::from("docs/b.txt")]);
        assert_eq!(total_files(&inputs, &listings), 2);
    }

    #[test]
    fn leftovers_in_the_output_folder_are_detected() {
        let output = scratch("dirty");
        let base = fixtures();
        let plan = plan(std::slice::from_ref(&base), &output, &base, false).unwrap();
        assert!(!output_may_be_dirty(&plan), "nothing written yet");
        std::fs::create_dir_all(&output).unwrap();
        assert!(!output_may_be_dirty(&plan), "an empty folder is clean");
        std::fs::write(output.join("partial.tmp"), "x").unwrap();
        let dirty = output_may_be_dirty(&plan);
        std::fs::remove_dir_all(&output).unwrap();
        assert!(dirty, "a leftover file must be reported");
    }

    #[test]
    fn a_non_empty_output_is_refused_at_save_and_the_analysis_stays_usable() {
        let output = scratch("busy");
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(output.join("other.txt"), "x").unwrap();
        let analyzed = analyze(request(), &CancellationToken::new(), &NoProgress).unwrap();
        let err = save_plan(&analyzed, &output, OutputMode::Markdown)
            .err()
            .unwrap();
        assert!(err.detail.contains("empty or new folder"), "{err:?}");
        assert_eq!(output_hint(&display(&output), None), 4);
        // The same analysis saves into a new folder afterwards.
        let fresh = output.join("copies");
        assert_eq!(output_hint(&display(&fresh), None), 1);
        let chosen = save_plan(&analyzed, &fresh, OutputMode::Markdown).unwrap();
        std::fs::remove_dir_all(&output).unwrap();
        assert!(chosen.output_dir.is_some_and(|dir| dir.ends_with("copies")));
    }

    #[test]
    fn markdown_is_the_default_output_format() {
        assert_eq!(output_mode(false), OutputMode::Markdown);
        assert_eq!(OutputMode::default(), output_mode(false));
        assert_eq!(output_mode(true), OutputMode::KeepFormat);
    }

    #[test]
    fn a_single_file_output_takes_the_extension_of_the_chosen_format() {
        let input = PathBuf::from("/invented/letter.docx");
        let inputs = vec![input.clone()];
        for mode in [OutputMode::Markdown, OutputMode::KeepFormat] {
            let expected = output_extension(&input, mode);
            assert_eq!(file_extension(&inputs, mode), Some(expected));
            assert_eq!(
                suggested_file_name(&input, mode),
                format!("letter.anon.{expected}")
            );
        }
        assert_eq!(file_extension(&inputs, OutputMode::Markdown), Some("md"));
        // Several documents, or a folder, are saved in a folder.
        let two = [input.clone(), PathBuf::from("/invented/notes.txt")];
        assert_eq!(file_extension(&two, OutputMode::KeepFormat), None);
        assert_eq!(file_extension(&[fixtures()], OutputMode::KeepFormat), None);
        // The hint: a new file with the extension of the format, a file of
        // another format, or a new folder.
        let place = scratch("hint");
        let named = |name: &str| display(&place.join(name));
        assert_eq!(output_hint(&named("letter.anon.docx"), Some("docx")), 3);
        assert_eq!(output_hint(&named("letter.anon.md"), Some("docx")), 5);
        assert_eq!(output_hint(&named("letter.anon.docx"), Some("md")), 5);
        assert_eq!(output_hint(&named("letter.anon.md"), Some("md")), 3);
        assert_eq!(output_hint(&named("copies"), Some("md")), 1);
        // With several documents, as before.
        assert_eq!(output_hint(&named("letter.anon.md"), None), 3);
        assert_eq!(output_hint(&named("copies"), None), 1);
    }

    /// One invented document, alone in a scratch folder.
    fn single_input(dir: &str, name: &str, contents: &str) -> (PathBuf, AnalyzeRequest) {
        let dir = scratch(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join(name);
        std::fs::write(&input, contents).unwrap();
        let request = AnalyzeRequest {
            inputs: vec![input],
            ..request()
        };
        (dir, request)
    }

    #[test]
    fn an_odt_keeps_its_format_when_asked() {
        let (dir, request) = single_input("odt", "letter.odt", "not a document");
        let input = request.inputs[0].clone();
        let analyzed = analyze(request, &CancellationToken::new(), &NoProgress).unwrap();
        assert_eq!(
            suggested_file_name(&input, OutputMode::KeepFormat),
            "letter.anon.odt"
        );
        assert_eq!(
            suggested_file_name(&input, OutputMode::Markdown),
            "letter.anon.md"
        );
        let file = dir.join("out").join("letter.anon.odt");
        let kept = save_plan(&analyzed, &file, OutputMode::KeepFormat).unwrap();
        assert!(kept.files[0].keep_format);
        assert!(kept.files[0].output.ends_with("letter.anon.odt"));
    }

    #[test]
    fn saving_plans_with_the_chosen_output_format() {
        // Planning reads only the name: the contents need not be a document.
        let (dir, request) = single_input("format", "letter.docx", "not a document");
        let input = request.inputs[0].clone();
        let analyzed = analyze(request, &CancellationToken::new(), &NoProgress).unwrap();
        let out = dir.join("out");
        let keep = output_extension(&input, OutputMode::KeepFormat);

        let file = out.join(format!("letter.anon.{keep}"));
        let kept = save_plan(&analyzed, &file, OutputMode::KeepFormat).unwrap();
        assert_eq!(kept.files[0].keep_format, rewritable(Format::Docx));
        let folder = save_plan(&analyzed, &out, OutputMode::KeepFormat).unwrap();
        assert_eq!(folder.files[0].keep_format, rewritable(Format::Docx));
        assert!(folder.files[0].output.ends_with(format!("letter.{keep}")));

        let markdown = save_plan(&analyzed, &out, OutputMode::Markdown).unwrap();
        assert!(!markdown.files[0].keep_format);
        assert!(markdown.files[0].output.ends_with("letter.md"));
        // A file of the other format is refused with its own code.
        let err = save_plan(
            &analyzed,
            &out.join("letter.anon.docx"),
            OutputMode::Markdown,
        )
        .err()
        .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(err.code, code::OUTPUT_EXTENSION);
    }

    #[test]
    fn plan_refusals_get_their_own_codes() {
        let extension = PlanError::OutputExtension { expected: "docx" };
        assert_eq!(plan_problem(extension).code, code::OUTPUT_EXTENSION);
        assert_eq!(
            plan_problem(PlanError::FileOutputNeedsOneFile).code,
            code::FILE_OUTPUT_NEEDS_ONE_FILE
        );
        let itself = PlanError::OutputIsInput {
            path: PathBuf::from("/invented/letter.md"),
        };
        assert_eq!(plan_problem(itself).code, code::OUTPUT_IS_INPUT);
        assert_eq!(plan_problem(PlanError::NoInputs).code, code::OTHER);

        // As saving finds them: a file for a folder of documents…
        let analyzed = analyze(request(), &CancellationToken::new(), &NoProgress).unwrap();
        let all = scratch("one-file").join("all.md");
        let err = save_plan(&analyzed, &all, OutputMode::Markdown)
            .err()
            .unwrap();
        assert_eq!(err.code, code::FILE_OUTPUT_NEEDS_ONE_FILE);
        // …and a copy over the document itself.
        let (dir, request) = single_input("itself", "note.md", "Invented text.\n");
        let input = request.inputs[0].clone();
        let analyzed = analyze(request, &CancellationToken::new(), &NoProgress).unwrap();
        let err = save_plan(&analyzed, &input, OutputMode::Markdown)
            .err()
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(err.code, code::OUTPUT_IS_INPUT);
    }

    #[test]
    fn saving_without_an_output_is_refused_with_its_own_code() {
        let analyzed = analyze(request(), &CancellationToken::new(), &NoProgress).unwrap();
        let err = save_plan(&analyzed, Path::new(""), OutputMode::Markdown)
            .err()
            .unwrap();
        assert_eq!(err.code, code::OUTPUT_REQUIRED);
    }

    #[test]
    fn an_output_that_changes_the_files_is_refused() {
        let output = scratch("changed");
        let mut analyzed = analyze(request(), &CancellationToken::new(), &NoProgress).unwrap();
        // A document that was not there when analyzing.
        analyzed.plan.files.pop();
        let err = save_plan(&analyzed, &output, OutputMode::Markdown)
            .err()
            .unwrap();
        assert_eq!(err.code, code::INPUTS_CHANGED);
    }

    #[test]
    fn a_document_added_to_an_input_folder_after_analyzing_is_refused_at_save() {
        let input = scratch("grown-input");
        std::fs::create_dir_all(&input).unwrap();
        std::fs::write(input.join("a.txt"), "Contact: ana@example.com\n").unwrap();
        let request = AnalyzeRequest {
            inputs: vec![input.clone()],
            ..request()
        };
        let analyzed = analyze(request, &CancellationToken::new(), &NoProgress).unwrap();
        std::fs::write(input.join("b.txt"), "Contact: joan@example.com\n").unwrap();
        let output = scratch("grown-output");
        let err = save_plan(&analyzed, &output, OutputMode::Markdown)
            .err()
            .unwrap();
        assert_eq!(err.code, code::INPUTS_CHANGED);
        assert!(!output.exists(), "nothing is written when refused");
        std::fs::remove_dir_all(&input).unwrap();
    }

    #[test]
    fn the_recovery_file_cannot_be_inside_the_chosen_output() {
        let dir = scratch("map-inside");
        std::fs::create_dir_all(&dir).unwrap();
        // Plans resolve symbolic links (macOS temp folders have one).
        let dir = dir.canonicalize().unwrap();
        let mut request = request();
        request.map = Some((
            dir.join("names.nemomap"),
            SecretString::from("invented-pass".to_owned()),
        ));
        let mut analyzed = analyze(request, &CancellationToken::new(), &NoProgress).unwrap();
        // A recovery file kept in a new folder that the output would contain.
        let output = dir.join("out");
        if let Some(target) = analyzed.map_target.as_mut() {
            target.path = output.join("names.nemomap");
        }
        let inside = save_plan(&analyzed, &output, OutputMode::Markdown)
            .err()
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(inside.code, code::RECOVERY_INSIDE_OUTPUT);
    }

    #[test]
    fn the_recovery_file_needs_the_password_twice_only_when_it_is_new() {
        assert!(recovery_ready(
            "keys.nemomap",
            false,
            "invented",
            "invented"
        ));
        assert!(!recovery_ready("keys.nemomap", false, "invented", ""));
        assert!(!recovery_ready("keys.nemomap", false, "invented", "other"));
        assert!(recovery_ready("keys.nemomap", true, "invented", ""));
        assert!(!recovery_ready("", true, "invented", ""));
        assert!(!recovery_ready("keys.nemomap", true, "", ""));
    }

    const LIST_TEXT: &str = "# invented\norganization: Proyecto Zafiro\nkeep: Camino Real\n";

    /// A folder with one document and, inside it, a terms list.
    fn terms_input(name: &str, list: &str) -> (PathBuf, PathBuf) {
        let dir = scratch(name);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::fs::write(
            dir.join("a.txt"),
            "Ana Zorbaldo works at Proyecto Zafiro, Camino Real 5.\n",
        )
        .unwrap();
        let terms = dir.join("terms.txt");
        std::fs::write(&terms, list).unwrap();
        (dir, terms)
    }

    fn terms_request(dir: &Path, terms: &Path) -> AnalyzeRequest {
        AnalyzeRequest {
            inputs: vec![dir.to_path_buf()],
            terms: Some(terms.to_path_buf()),
            ..request()
        }
    }

    #[test]
    fn a_terms_list_is_applied_to_the_analyses_and_is_not_processed_as_a_document() {
        let (dir, terms) = terms_input("terms-run", LIST_TEXT);
        let analyzed = analyze(
            terms_request(&dir, &terms),
            &CancellationToken::new(),
            &NoProgress,
        )
        .unwrap();
        assert!(analyzed.plan.files.iter().all(|f| f.input != terms));
        let review = review_of(&analyzed);
        let rows: Vec<usize> = (0..review.values().len())
            .filter(|&i| review.values()[i].value.contains("Zafiro"))
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(review.origin(rows[0]), crate::review::Origin::Terms);
    }

    #[test]
    fn a_terms_list_with_an_error_stops_the_analysis_naming_the_line_and_never_the_value() {
        let (dir, terms) = terms_input(
            "terms-bad",
            "organization: Proyecto Zafiro\nProyecto Zafiro\n",
        );
        let err = analyze(
            terms_request(&dir, &terms),
            &CancellationToken::new(),
            &NoProgress,
        )
        .err()
        .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.detail.contains("line 2"), "{err:?}");
        assert!(!err.detail.contains("Zafiro"), "{err:?}");
    }

    #[test]
    fn the_terms_list_cannot_be_one_of_the_documents() {
        let (dir, terms) = terms_input("terms-input", LIST_TEXT);
        let mut request = terms_request(&dir, &terms);
        request.inputs = vec![dir.join("a.txt"), terms.clone()];
        let err = analyze(request, &CancellationToken::new(), &NoProgress)
            .err()
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(err.code, code::TERMS_CLASHES);
    }

    #[test]
    fn a_list_that_does_not_exist_yet_is_empty_and_analyzing_does_not_create_it() {
        let (dir, _) = terms_input("terms-new", LIST_TEXT);
        let new = dir.join("new-terms.txt");
        let analyzed = analyze(
            terms_request(&dir, &new),
            &CancellationToken::new(),
            &NoProgress,
        )
        .unwrap();
        let created = new.exists();
        let values = review_of(&analyzed).values().len();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!created);
        assert!(values > 0);
    }

    #[test]
    fn the_terms_list_cannot_be_inside_the_chosen_output() {
        let (dir, _) = terms_input("terms-inside", LIST_TEXT);
        // A list in a new folder that the output would contain.
        let output = scratch("terms-inside-out");
        let analyzed = analyze(
            terms_request(&dir, &output.join("terms.txt")),
            &CancellationToken::new(),
            &NoProgress,
        )
        .unwrap();
        let err = save_plan(&analyzed, &output, OutputMode::Markdown)
            .err()
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(err.code, code::TERMS_INSIDE_OUTPUT);
    }

    #[test]
    fn the_list_in_the_input_folder_is_left_out_of_the_final_plan_too() {
        let (dir, terms) = terms_input("terms-final", LIST_TEXT);
        let output = scratch("terms-final-out");
        let analyzed = analyze(
            terms_request(&dir, &terms),
            &CancellationToken::new(),
            &NoProgress,
        )
        .unwrap();
        let chosen = save_plan(&analyzed, &output, OutputMode::Markdown).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(chosen.files.iter().all(|f| f.input != terms));
    }

    #[test]
    fn additions_are_written_when_saving_after_the_outputs_and_the_report_counts_the_list() {
        let (dir, terms) = terms_input("terms-save", LIST_TEXT);
        let output = scratch("terms-save-out");
        let analyzed = analyzed_for(terms_request(&dir, &terms), &output);
        let analyses = review_of(&analyzed).commit();
        let additions = [
            TermEntry {
                category: Some(nemo_core::Category::Person),
                value: "Ana Zorbaldo".to_owned(),
            },
            TermEntry {
                category: None,
                value: "Other Place".to_owned(),
            },
        ];
        let (report, written) = write(analyzed, analyses, &additions, &NoProgress).unwrap();
        let saved = std::fs::read_to_string(&terms).unwrap();
        let text = std::fs::read_to_string(&written.report).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&output).unwrap();
        assert_eq!(
            saved,
            format!("{LIST_TEXT}person: Ana Zorbaldo\nkeep: Other Place\n")
        );
        assert_eq!(report.terms.map(|t| t.replaced), Some(1));
        assert!(text.contains("Terms list: used"), "{text}");
        assert!(
            !text.contains("Zafiro") && !text.contains("Zorbaldo"),
            "{text}"
        );
    }

    #[test]
    fn a_new_list_is_created_only_when_saving_with_additions() {
        let (dir, _) = terms_input("terms-create", LIST_TEXT);
        let list = dir.join("mine.txt");
        let output = scratch("terms-create-out");
        let analyzed = analyzed_for(terms_request(&dir, &list), &output);
        assert!(!list.exists(), "choosing a list must not create it");
        let analyses = review_of(&analyzed).commit();
        let additions = [TermEntry {
            category: None,
            value: "Camino Real".to_owned(),
        }];
        write(analyzed, analyses, &additions, &NoProgress).unwrap();
        let saved = std::fs::read_to_string(&list).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&output).unwrap();
        assert_eq!(saved, "keep: Camino Real\n");
    }

    #[test]
    fn without_additions_the_list_is_not_touched() {
        let (dir, terms) = terms_input("terms-untouched", LIST_TEXT);
        let output = scratch("terms-untouched-out");
        let analyzed = analyzed_for(terms_request(&dir, &terms), &output);
        let analyses = review_of(&analyzed).commit();
        write(analyzed, analyses, &[], &NoProgress).unwrap();
        let after = std::fs::read_to_string(&terms).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&output).unwrap();
        assert_eq!(after, LIST_TEXT);
    }

    #[test]
    fn a_value_is_remembered_once_and_the_last_choice_wins() {
        let mut additions = Vec::new();
        let entry = |category, value: &str| TermEntry {
            category,
            value: value.to_owned(),
        };
        remember(&mut additions, entry(None, "Camino Real"));
        remember(&mut additions, entry(None, "  camino   real "));
        assert_eq!(additions.len(), 1);
        remember(
            &mut additions,
            entry(Some(nemo_core::Category::Location), "Camino Real"),
        );
        assert_eq!(additions.len(), 1);
        assert_eq!(additions[0].category, Some(nemo_core::Category::Location));
        remember(&mut additions, entry(None, "Other"));
        assert_eq!(additions.len(), 2);
    }

    /// A session with the analysis of the terms fixture and its review.
    fn terms_session(name: &str) -> Shared {
        let (dir, terms) = terms_input(name, LIST_TEXT);
        let analyzed = analyze(
            terms_request(&dir, &terms),
            &CancellationToken::new(),
            &NoProgress,
        )
        .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let session = Shared::default();
        {
            let mut guard = lock(&session);
            guard.review = Some(review_of(&analyzed));
            guard.analyzed = Some(analyzed);
        }
        session
    }

    /// Searches `value` as a person, as the add popover does.
    fn found(session: &Shared, value: &str) {
        let mut guard = lock(session);
        let category = crate::review::category_index(nemo_core::Category::Person);
        let occurrences = guard
            .review
            .as_ref()
            .unwrap()
            .find(value, nemo_core::Category::Person)
            .unwrap();
        guard.found = Some((value.to_owned(), category, occurrences));
    }

    #[test]
    fn a_value_added_by_hand_with_the_terms_tick_is_undone_with_its_term() {
        let session = terms_session("manual-undo");
        found(&session, "works");
        assert_eq!(add_manual(&session, true), Added::Done);
        {
            let guard = lock(&session);
            let toast = guard.toast.as_ref().unwrap();
            assert_eq!(
                (toast.value.as_str(), toast.places, toast.files, toast.terms),
                ("works", 1, 1, true)
            );
            assert!(toast.code.starts_with("[PERSON_"), "{}", toast.code);
            assert_eq!(guard.additions.len(), 1);
            assert!(guard.review.as_ref().unwrap().is_replaced(toast.index));
        }
        undo_manual(&session);
        let guard = lock(&session);
        assert!(guard.toast.is_none());
        assert!(guard.additions.is_empty(), "the term is not written");
        let review = guard.review.as_ref().unwrap();
        let index = review.values().iter().position(|v| v.value == "works");
        assert!(!index.is_some_and(|i| review.is_replaced(i)));
    }

    #[test]
    fn a_value_added_by_hand_without_the_tick_adds_no_term_and_undo_keeps_the_others() {
        let session = terms_session("manual-undo-plain");
        lock(&session).additions.push(TermEntry {
            category: None,
            value: "Earlier".to_owned(),
        });
        found(&session, "works");
        assert_eq!(add_manual(&session, false), Added::Done);
        assert_eq!(lock(&session).additions.len(), 1);
        undo_manual(&session);
        let guard = lock(&session);
        assert_eq!(guard.additions.len(), 1);
        assert_eq!(guard.additions[0].value, "Earlier");
    }

    #[test]
    fn hiding_a_value_takes_back_its_pending_keep_entry() {
        let session = terms_session("keep-then-hide");
        let keep = |value: &str| TermEntry {
            category: None,
            value: value.to_owned(),
        };
        lock(&session).additions.push(keep("Other"));
        let at = |session: &Shared, value: &str| {
            let guard = lock(session);
            let review = guard.review.as_ref().unwrap();
            review
                .values()
                .iter()
                .position(|v| v.value == value)
                .unwrap()
        };
        keep_value(&session, at(&session, "Proyecto Zafiro"));
        assert_eq!(lock(&session).additions.len(), 2);
        // Leaving it again keeps the entry.
        decide_value(&session, at(&session, "Proyecto Zafiro"), Action::Leave);
        assert_eq!(lock(&session).additions.len(), 2);
        decide_value(&session, at(&session, "Proyecto Zafiro"), Action::Replace);
        let guard = lock(&session);
        assert_eq!(guard.additions.len(), 1, "only the other entry is left");
        assert_eq!(guard.additions[0].value, "Other");
    }

    #[test]
    fn deciding_another_value_keeps_a_pending_keep_entry() {
        let session = terms_session("keep-other");
        let at = |session: &Shared, value: &str| {
            let guard = lock(session);
            let review = guard.review.as_ref().unwrap();
            review
                .values()
                .iter()
                .position(|v| v.value == value)
                .unwrap()
        };
        keep_value(&session, at(&session, "Proyecto Zafiro"));
        decide_value(&session, at(&session, "Ana Zorbaldo"), Action::Replace);
        assert_eq!(lock(&session).additions.len(), 1);
    }

    #[test]
    fn a_value_added_by_hand_after_leaving_it_is_hidden_and_the_toast_is_true() {
        let session = terms_session("manual-after-leave");
        let index = {
            let guard = lock(&session);
            let review = guard.review.as_ref().unwrap();
            review
                .values()
                .iter()
                .position(|v| v.value == "Ana Zorbaldo")
                .unwrap()
        };
        decide_value(&session, index, Action::Leave);
        assert!(!lock(&session).review.as_ref().unwrap().is_replaced(index));
        found(&session, "Ana Zorbaldo");
        assert_eq!(add_manual(&session, false), Added::Done);
        let guard = lock(&session);
        let toast = guard.toast.as_ref().unwrap();
        assert!(guard.review.as_ref().unwrap().is_replaced(toast.index));
        assert!(
            toast.code.chars().any(|c| c.is_ascii_digit()),
            "a real code, not a prefix: {}",
            toast.code
        );
    }

    #[test]
    fn the_window_cannot_be_closed_while_saving() {
        assert_eq!(close_response(true), CloseRequestResponse::KeepWindowShown);
        assert_eq!(close_response(false), CloseRequestResponse::HideWindow);
    }

    #[test]
    fn confirming_with_nothing_found_adds_nothing() {
        let session = terms_session("manual-nothing");
        assert_eq!(add_manual(&session, true), Added::Nothing);
        assert!(lock(&session).toast.is_none());
    }

    #[test]
    fn the_save_summary_counts_the_terms_that_will_be_added() {
        let (dir, terms) = terms_input("terms-summary", LIST_TEXT);
        let analyzed = analyze(
            terms_request(&dir, &terms),
            &CancellationToken::new(),
            &NoProgress,
        )
        .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let review = review_of(&analyzed);
        let entry = TermEntry {
            category: None,
            value: "Camino Real".to_owned(),
        };
        assert_eq!(save_summary(&review, &analyzed, &[], false).terms_added, 0);
        assert_eq!(
            save_summary(&review, &analyzed, std::slice::from_ref(&entry), false).terms_added,
            1
        );
    }

    #[test]
    fn the_terms_row_reports_a_missing_file_as_new_and_a_bad_one_with_its_line() {
        let (dir, terms) = terms_input("terms-row", LIST_TEXT);
        assert_eq!(
            check_terms_file(&display(&dir.join("none.txt"))),
            (false, None)
        );
        assert_eq!(check_terms_file(&display(&terms)), (true, None));
        assert_eq!(check_terms_file(""), (false, None));
        std::fs::write(&terms, "keep Camino Real\n").unwrap();
        let (exists, problem) = check_terms_file(&display(&terms));
        std::fs::remove_dir_all(&dir).unwrap();
        let detail = problem.unwrap().detail;
        assert!(exists);
        assert!(detail.contains("line 1"), "{detail}");
        assert!(!detail.contains("Camino"), "{detail}");
    }

    /// A PDF that was read as it is: text on every page, no OCR.
    fn pdf_analysis(index: usize, name: &str, ocr: usize, textless: usize) -> FileAnalysis {
        let detector = Detector::new().unwrap();
        let analysis = nemo_core::analyze_text(
            &detector,
            "Titular: DNI 12345678Z\n",
            &CancellationToken::new(),
            &NoProgress,
        )
        .unwrap();
        FileAnalysis {
            index,
            input: PathBuf::from(name),
            format: Some(Format::Pdf),
            outcome: nemo_core::Analyzed::Ready {
                analysis,
                skipped_parts: 0,
                ocr_pages: ocr,
                textless_pages: textless,
            },
        }
    }

    #[test]
    fn pdfs_with_black_bars_are_counted_only_when_keeping_the_format_and_pseudonymizing() {
        let mut text = pdf_analysis(2, "c.txt", 0, 0);
        text.format = Some(Format::Txt);
        let files = [
            pdf_analysis(0, "a.pdf", 0, 0),
            pdf_analysis(1, "b.pdf", 0, 0),
            text,
            // Saved as Markdown, with tokens: it can be undone.
            pdf_analysis(3, "scan.pdf", 2, 0),
            pdf_analysis(4, "mixed.pdf", 0, 1),
        ];
        assert_eq!(irreversible_pdfs(&files, true, true), 2);
        assert_eq!(irreversible_pdfs(&files, false, true), 0);
        assert_eq!(irreversible_pdfs(&files, true, false), 0);
        assert_eq!(irreversible_pdfs(&files[2..], true, true), 0);
        assert_eq!(irreversible_pdfs(&[], true, true), 0);
    }

    #[test]
    fn the_save_notice_for_pdfs_that_cannot_be_undone_is_kind_4() {
        let mut analyzed = analyze(request(), &CancellationToken::new(), &NoProgress).unwrap();
        let review = ReviewState::new(ready_analyses(&analyzed.files), analyzed.map.clone());
        let kind = |summary: &SaveSummary| summary.notices.iter().find(|(k, _)| *k == 4).copied();
        analyzed.files = vec![
            pdf_analysis(0, "a.pdf", 0, 0),
            pdf_analysis(1, "b.pdf", 0, 0),
        ];
        // Without a recovery file there is nothing to undo.
        assert_eq!(kind(&save_summary(&review, &analyzed, &[], true)), None);
        let dir = scratch("pdf-notice");
        std::fs::create_dir_all(&dir).unwrap();
        let with_map = AnalyzeRequest {
            map: Some((
                dir.join("names.nemomap"),
                SecretString::from("invented-pass".to_owned()),
            )),
            ..request()
        };
        let mut pseudonymizing = analyze(with_map, &CancellationToken::new(), &NoProgress).unwrap();
        pseudonymizing.files = analyzed.files;
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            kind(&save_summary(&review, &pseudonymizing, &[], true)),
            Some((4, 2))
        );
        assert_eq!(
            kind(&save_summary(&review, &pseudonymizing, &[], false)),
            None
        );
    }

    fn report_file(
        input: &str,
        output: &str,
        status: FileStatus,
        reason: Option<nemo_core::MarkdownReason>,
    ) -> nemo_core::FileReport {
        nemo_core::FileReport {
            input: PathBuf::from(input),
            output: Some(PathBuf::from(output)),
            status,
            counts: Default::default(),
            uncertain: Vec::new(),
            renamed_from: None,
            skipped_parts: 0,
            ocr_pages: 0,
            format: Some(Format::Pdf),
            removed: Default::default(),
            markdown_reason: reason,
            blacked_out: false,
        }
    }

    #[test]
    fn a_pdf_saved_as_markdown_shows_its_actual_name_and_why() {
        use nemo_core::MarkdownReason as R;
        let reasons = [
            R::ScannedPages,
            R::TextlessPages,
            R::Font,
            R::TextOperator,
            R::FormXObject,
            R::Compression,
            R::Mismatch,
            R::UnreadableText,
        ];
        let mut files = vec![
            report_file("a.pdf", "a.pdf", FileStatus::Ok, None),
            report_file("b.pdf", "b-2.md", FileStatus::Renamed, Some(R::Font)),
        ];
        files.extend(
            reasons
                .iter()
                .map(|r| report_file("c.pdf", "c.md", FileStatus::Ocr, Some(*r))),
        );
        let report = Report {
            version: "0",
            files,
            distinct: Default::default(),
            terms: None,
        };
        let rows = file_rows(&report);
        // A PDF that kept its format has no reason; the others say theirs,
        // with the name they were actually saved under.
        assert_eq!((rows[0].markdown, rows[0].output.as_str()), (0, "a.pdf"));
        assert_eq!((rows[1].markdown, rows[1].output.as_str()), (3, "b-2.md"));
        assert_eq!(rows[1].status, 1);
        let codes: Vec<i32> = rows[2..].iter().map(|r| r.markdown).collect();
        assert_eq!(
            codes,
            [1, 2, 3, 4, 5, 6, 7, 8],
            "one distinct code per reason"
        );
        assert!(
            rows[2..]
                .iter()
                .all(|r| r.output == "c.md" && r.status == 0)
        );
    }

    #[test]
    fn the_markdown_reasons_and_the_row_status_are_worded_in_every_language() {
        let slint = include_str!("../ui/state.slint");
        let done = include_str!("../ui/done.slint");
        assert!(done.contains("@tr(\"Saved as Markdown\")"));
        assert!(done.contains("@tr(\"Saved as Markdown because {}\""));
        let texts = [
            "Saved as Markdown",
            "Saved as Markdown because {}",
            "it has scanned pages",
            "it has pages without text",
            "it uses a font Nemo cannot redact",
            "it draws text in a way Nemo does not read",
            "it has text inside a reusable drawing",
            "it uses a compression Nemo cannot read",
            "its text could not be matched for redaction",
            "it has text Nemo cannot read",
        ];
        for text in &texts[2..] {
            assert!(slint.contains(&format!("@tr(\"{text}\")")), "{text}");
        }
        for (language, po) in [
            ("es", include_str!("../lang/es/LC_MESSAGES/nemo-gui.po")),
            ("ca", include_str!("../lang/ca/LC_MESSAGES/nemo-gui.po")),
        ] {
            for text in texts {
                let entry = format!("msgid \"{text}\"\nmsgstr \"");
                let at = po
                    .find(&entry)
                    .unwrap_or_else(|| panic!("{language}: {text}"));
                let line = po[at + entry.len()..].lines().next().unwrap();
                assert!(line.len() > 1, "{language}: {text} is not translated");
                assert_eq!(
                    text.contains("{}"),
                    line.contains("{}"),
                    "{language}: {text}"
                );
            }
        }
    }

    #[test]
    fn the_pdf_notice_is_worded_and_translated_as_the_spec_says() {
        let slint = include_str!("../ui/save.slint");
        let one = "{n} PDF file can't be undone: values are blacked out.";
        let many = "{n} PDF files can't be undone: values are blacked out.";
        assert!(slint.contains(&format!("@tr(\"{one}\" | \"{many}\" % notice.count)")));
        for (language, po) in [
            ("es", include_str!("../lang/es/LC_MESSAGES/nemo-gui.po")),
            ("ca", include_str!("../lang/ca/LC_MESSAGES/nemo-gui.po")),
        ] {
            let entry = format!("msgid \"{one}\"\nmsgid_plural \"{many}\"\nmsgstr[0] \"");
            let at = po
                .find(&entry)
                .unwrap_or_else(|| panic!("{language}: no entry"));
            let translated = &po[at + entry.len()..];
            let singular = translated.lines().next().unwrap();
            let plural = translated.lines().nth(1).unwrap();
            assert!(singular.len() > 2 && singular.contains("{n}"), "{language}");
            assert!(
                plural.starts_with("msgstr[1] \"") && plural.contains("{n}"),
                "{language}"
            );
        }
    }

    #[test]
    fn the_save_summary_counts_copies_values_and_what_is_left_out() {
        let analyzed = analyze(request(), &CancellationToken::new(), &NoProgress).unwrap();
        let review = ReviewState::new(ready_analyses(&analyzed.files), analyzed.map.clone());
        let summary = save_summary(&review, &analyzed, &[], false);
        assert_eq!(summary.copies, review.file_count());
        assert!(summary.values > 0);
        assert_eq!(
            summary.notices.iter().find(|(k, _)| *k == 0).map(|n| n.1),
            Some(review.pending()).filter(|n| *n > 0)
        );
    }
}

/// End-to-end tests of the real window and controller on an offscreen
/// software renderer, driven with pointer events like a user.
#[cfg(test)]
mod ui_tests {
    use super::*;
    use slint::Model;
    use slint::platform::software_renderer::{
        MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType, TargetPixel,
    };
    use slint::platform::{EventLoopProxy, Platform, WindowAdapter, WindowEvent};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    type Task = Box<dyn FnOnce() + Send>;
    type Queue = Arc<Mutex<Vec<Task>>>;

    struct TestPlatform {
        window: Rc<MinimalSoftwareWindow>,
        queue: Queue,
    }

    struct Proxy(Queue);

    impl EventLoopProxy for Proxy {
        fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
            Ok(())
        }
        fn invoke_from_event_loop(&self, task: Task) -> Result<(), slint::EventLoopError> {
            self.0.lock().unwrap().push(task);
            Ok(())
        }
    }

    impl Platform for TestPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.window.clone())
        }
        fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
            Some(Box::new(Proxy(self.queue.clone())))
        }
    }

    #[derive(Clone, Copy, Default)]
    struct Pixel;

    impl TargetPixel for Pixel {
        fn blend(&mut self, _: PremultipliedRgbaColor) {}
        fn from_rgb(_: u8, _: u8, _: u8) -> Self {
            Pixel
        }
    }

    struct Ui {
        window: Rc<MinimalSoftwareWindow>,
        queue: Queue,
        app: AppWindow,
        revert: crate::revert::SharedRevert,
    }

    impl Ui {
        fn new(session: &Shared) -> Self {
            let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            let queue = Queue::default();
            slint::platform::set_platform(Box::new(TestPlatform {
                window: window.clone(),
                queue: queue.clone(),
            }))
            .unwrap();
            let app = AppWindow::new().unwrap();
            window.set_size(slint::PhysicalSize::new(1280, 800));
            app.show().unwrap();
            let revert = install_with(&app, session.clone());
            Self {
                window,
                queue,
                app,
                revert,
            }
        }

        fn state(&self) -> AppState<'_> {
            self.app.global::<AppState>()
        }

        /// Runs what the worker threads sent to the UI thread and lays the
        /// window out, until `done` or a timeout.
        fn pump(&self, what: &str, done: impl Fn(&Self) -> bool) {
            let start = Instant::now();
            loop {
                let tasks: Vec<Task> = std::mem::take(&mut *self.queue.lock().unwrap());
                for task in tasks {
                    task();
                }
                slint::platform::update_timers_and_animations();
                self.window.request_redraw();
                self.window.draw_if_needed(|renderer| {
                    let mut buffer = vec![Pixel; 1280 * 800];
                    renderer.render(&mut buffer, 1280);
                });
                if done(self) {
                    return;
                }
                let error = self.state().get_error();
                assert!(error.is_empty(), "{what}: {error}");
                assert!(
                    start.elapsed() < Duration::from_secs(60),
                    "timed out: {what}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn event(&self, event: WindowEvent) {
            self.window.window().dispatch_event(event);
            self.pump("event", |_| true);
        }

        /// Presses and releases a key; `text` is a character or a `Key`.
        fn key(&self, text: impl Into<SharedString>) {
            let text = text.into();
            self.event(WindowEvent::KeyPressed { text: text.clone() });
            self.event(WindowEvent::KeyReleased { text });
        }
    }

    #[test]
    fn the_wizard_adds_a_value_by_hand_and_saves_to_the_output_chosen_at_the_end() {
        // One test: the window can only be created once per process.
        let session = Shared::default();
        let ui = Ui::new(&session);
        let output = std::env::temp_dir().join(format!("nemo-gui-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&output);
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/input/contrato.md");
        add_inputs(&ui.app, &session, vec![fixtures]);
        ui.state().set_use_ner(false);
        ui.pump("counting", |ui| ui.state().get_file_count() >= 0);
        ui.state().invoke_options_changed();
        // No output is needed to analyze.
        assert!(ui.state().get_output_path().is_empty());
        assert!(ui.state().get_can_analyze());

        ui.state().invoke_goto_step(1);
        assert_eq!(ui.state().get_step(), 1);
        // Models and Recover leave the wizard where it was.
        ui.state().set_screen(2);
        ui.pump("models", |_| true);
        ui.state().set_screen(0);
        assert_eq!(ui.state().get_step(), 1);

        ui.state().invoke_analyze();
        ui.pump("analyzing", |ui| ui.state().get_step() == 2);
        assert!(ui.state().get_has_doc(), "a document is on screen");
        assert!(ui.state().get_doc_left().row_count() > 0);

        // The keys: O hides and D leaves the doubt on screen, if there is
        // one, and Escape closes the popover of a value.
        if ui.state().get_guide_position() > 0 {
            let decided = ui.state().get_uncertain_decided();
            ui.key("o");
            assert_eq!(ui.state().get_uncertain_decided(), decided + 1);
            if ui.state().get_guide_position() > 0 {
                ui.key("d");
                assert_eq!(ui.state().get_uncertain_decided(), decided + 2);
            }
        }
        let value = ui.state().get_current_value();
        if value >= 0 {
            ui.state().invoke_focus_doubt(value);
            assert!(ui.state().get_datum_open());
            ui.key(slint::platform::Key::Escape);
            assert!(!ui.state().get_datum_open());
        }

        // Selecting a word of «Your document» opens the add popover, which
        // finds the value everywhere. The word is one that nothing hides.
        let word = (0..ui.state().get_doc_left().row_count())
            .filter_map(|p| ui.state().get_doc_left().row_data(p))
            .flat_map(|paragraph| paragraph.words.iter().collect::<Vec<_>>())
            .find(|w| w.kind == 0 && w.text.chars().filter(|c| c.is_alphabetic()).count() >= 5)
            .expect("the fixture has plain words");
        ui.state().invoke_selection_changed(word.start, word.end);
        let selected = ui.state().get_add_selection().to_string();
        assert!(!selected.is_empty(), "the word is selected");
        assert!(selected.chars().all(char::is_alphanumeric), "{selected:?}");
        assert!(ui.state().get_add_occurrences() > 0, "no occurrences found");
        // «Add as …»: the toast tells about it, and the sidebar lists it.
        ui.state().invoke_confirm_add();
        ui.pump("adding", |ui| ui.state().get_add_selection().is_empty());
        assert_eq!(ui.state().get_toast_value().as_str(), selected);
        assert!(ui.state().get_toast_places() >= 1);
        assert!(!ui.state().get_toast_code().is_empty());
        let listed = |ui: &Ui| {
            ui.state()
                .get_review_files()
                .iter()
                .flat_map(|f| f.rows.iter().collect::<Vec<_>>())
                .any(|r| r.manual && r.text.as_str() == selected)
        };
        assert!(listed(&ui), "listed as added by you");
        // Undo takes it back.
        ui.state().invoke_undo_add();
        assert!(ui.state().get_toast_value().is_empty());
        assert!(!listed(&ui));
        let _ = std::fs::remove_dir_all(&output);

        // Save: the first output is not empty, so it is refused on this
        // screen and the review is still there.
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(output.join("other.txt"), "x").unwrap();
        ui.state().invoke_goto_step(3);
        assert_eq!(ui.state().get_step(), 3);
        assert!(ui.state().get_save_copies() > 0);
        ui.state().set_output_path(display(&output).into());
        ui.state().invoke_output_changed();
        assert_eq!(ui.state().get_output_hint(), 4);
        ui.state().invoke_apply();
        ui.pump("refusal", |_| true);
        assert!(!ui.state().get_error().is_empty(), "no refusal shown");
        assert_eq!(ui.state().get_step(), 3, "stays on the Save screen");
        assert!(!ui.state().get_busy());
        {
            let guard = lock(&session);
            assert!(guard.review.is_some() && guard.analyzed.is_some());
        }
        // Back to the review keeps the decisions; saving there works.
        ui.state().invoke_goto_step(2);
        assert!(ui.state().get_error().is_empty());
        ui.state().invoke_goto_step(3);
        // «For an AI» is chosen to begin with; a single document can be
        // saved as a file with the extension of the chosen format.
        assert!(!ui.state().get_keep_format());
        assert_eq!(ui.state().get_output_extension().as_str(), "md");
        ui.state().set_keep_format(true);
        ui.state().invoke_output_changed();
        assert_eq!(
            ui.state().get_output_extension().as_str(),
            output_extension(Path::new("contrato.md"), OutputMode::KeepFormat)
        );
        // The refusals of a plan are worded on screen.
        ui.state().set_output_extension("docx".into());
        let worded = ui
            .state()
            .invoke_problem_text(code::OUTPUT_EXTENSION, "detail".into());
        assert!(worded.contains(".docx"), "{worded}");
        for problem in [code::FILE_OUTPUT_NEEDS_ONE_FILE, code::OUTPUT_IS_INPUT] {
            let worded = ui.state().invoke_problem_text(problem, "detail".into());
            assert_ne!(worded.as_str(), "detail");
        }
        let fresh = output.join("copies");
        ui.state().set_output_path(display(&fresh).into());
        ui.state().invoke_output_changed();
        assert_eq!(ui.state().get_output_hint(), 1);
        ui.state().invoke_apply();
        ui.pump("saving", |ui| ui.state().get_step() == 4);
        let report = fresh.join("report.md").is_file();
        let copy = fresh.join("contrato.md").is_file();
        let _ = std::fs::remove_dir_all(&output);
        assert!(report && copy, "the copies and the report are written");
        assert!(lock(&session).review.is_none(), "values leave memory");

        // «Protect more documents» starts over with Markdown.
        ui.state().invoke_new_run();
        assert!(!ui.state().get_keep_format());
        assert_eq!(ui.state().get_output_extension().as_str(), "md");

        // Recover data: a recovery file that fails reopens its step, and
        // «Recover more texts» goes back to the first one.
        let texts = std::env::temp_dir().join(format!("nemo-gui-ui-revert-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&texts);
        std::fs::create_dir_all(&texts).unwrap();
        std::fs::write(texts.join("answer.md"), "Hello [PERSON_01].").unwrap();
        ui.state().set_screen(1);
        crate::revert::add_inputs(&ui.app, &ui.revert, vec![texts.join("answer.md")]);
        ui.state()
            .set_revert_map_path(display(&texts.join("missing.nemomap")).into());
        ui.state().set_revert_password("invented-pass".into());
        ui.state().set_revert_step(2);
        ui.state().invoke_revert_run();
        ui.pump("recovering", |ui| !ui.state().get_revert_busy());
        let _ = std::fs::remove_dir_all(&texts);
        assert_eq!(ui.state().get_revert_error_code(), code::RECOVERY_NOT_FOUND);
        assert_eq!(
            ui.state().get_revert_step(),
            1,
            "the recovery file step reopens"
        );
        ui.state().invoke_revert_more();
        assert_eq!(ui.state().get_revert_step(), 0);
    }
}
