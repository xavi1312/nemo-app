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
    Plan, PlanError, ProgressEvent, ProgressSink, Report, RunError, SecretString, TokenMap,
    analyze_plan, apply_plan, collect_files, plan, ready_analyses, save_map, set_ready_analyses,
    write_atomically,
};
use nemo_host::{Header, MapTarget, NerState, OcrAttachError, OcrState};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};

use crate::platform;
use crate::problem::{Problem, code};
use crate::review::{CATEGORIES, ReviewState};
use crate::{AppState, AppWindow, CategoryChip, FileRow, InputRow, Notice, ValueGroup, ValueRow};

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
    written: Option<Written>,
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

fn install_with(window: &AppWindow, session: Shared) {
    let state = window.global::<AppState>();
    let (ner_state, ner_version) = platform::ner_status();
    state.set_ner_state(ner_state);
    state.set_ner_version(ner_version.into());
    state.set_use_ner(ner_state == 0);
    let (ocr_state, ocr_version) = platform::ocr_status();
    state.set_ocr_state(ocr_state);
    state.set_ocr_version(ocr_version.into());
    state.set_use_ocr(ocr_state == 0);

    let weak = window.as_weak();
    let revert = crate::revert::SharedRevert::default();
    crate::revert::install(window, revert.clone());
    install_drop(window, &session, &revert);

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
            ui.global::<AppState>()
                .set_output_path(display(&path).into());
            refresh_options(&ui, s);
        }
    });
    on!(on_choose_map, |ui, s| {
        if let Some(path) = rfd::FileDialog::new().save_file() {
            ui.global::<AppState>().set_map_path(display(&path).into());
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
    on!(on_filter_changed, |ui, s| {
        refresh_review(&ui, s);
    });
    on!(on_toggle_value, |ui, s, id| {
        with_review(s, |review| review.toggle(index(id)));
        refresh_review(&ui, s);
    });
    on!(on_select_value, |ui, s, id| {
        with_review(s, |review| review.select(index(id)));
        refresh_review(&ui, s);
    });
    on!(on_bulk, |ui, s, group| {
        let state = ui.global::<AppState>();
        let category = state
            .get_groups()
            .row_data(index(group))
            .map(|g| g.bulk_category);
        if let Some(category) = category.and_then(|c| usize::try_from(c).ok()) {
            let search = state.get_search();
            with_review(s, |review| review.accept_all(category, &search));
        }
        refresh_review(&ui, s);
    });
    on!(on_toggle_group, |ui, s, group| {
        let level = ui
            .global::<AppState>()
            .get_groups()
            .row_data(index(group))
            .map(|g| index(g.level));
        if let Some(level) = level {
            with_review(s, |review| review.toggle_group(level));
        }
        refresh_review(&ui, s);
    });
    on!(on_previous_occurrence, |ui, s| {
        with_review(s, |review| review.step_occurrence(-1));
        refresh_review(&ui, s);
    });
    on!(on_next_occurrence, |ui, s| {
        with_review(s, |review| review.step_occurrence(1));
        refresh_review(&ui, s);
    });
    on!(on_selection_changed, |ui, s, anchor, cursor| {
        let mut session = lock(s);
        let selection = session.review.as_ref().and_then(|review| {
            let preview = review.preview()?;
            review.selection(&preview, index(anchor), index(cursor))
        });
        let state = ui.global::<AppState>();
        state.set_add_selection(selection.clone().unwrap_or_default().into());
        state.set_add_occurrences(-1);
        session.selection = selection;
        session.found = None;
    });
    on!(on_prepare_add, |ui, s, category| {
        find_manual(&ui, s, index(category));
    });
    on!(on_confirm_add, |ui, s| {
        confirm_manual(&ui, s);
    });
    on!(on_cancel_add, |ui, s| {
        reset_manual(&ui, s);
        refresh_review(&ui, s);
    });
    on!(on_back, |ui, s| {
        let mut session = lock(s);
        session.review = None;
        session.analyzed = None;
        drop(session);
        reset_manual(&ui, s);
        let state = ui.global::<AppState>();
        clear_problem(&state);
        state.set_step(0);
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
        state.set_map_password(SharedString::new());
        clear_problem(&state);
        state.set_step(0);
        refresh_inputs(&ui, s);
    });

    if let Some(ui) = weak.upgrade() {
        refresh_inputs(&ui, &session);
    }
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
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| {
        Err(Problem::from(
            "internal error: the operation stopped unexpectedly",
        ))
    })
}

fn with_review(session: &Shared, f: impl FnOnce(&mut ReviewState)) {
    if let Some(review) = lock(session).review.as_mut() {
        f(review);
    }
}

/// Files and folders dropped on the window are added as inputs of the tab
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
            if state.get_tab() == 1 {
                if !state.get_revert_busy() {
                    crate::revert::add_inputs(&ui, &revert, vec![path.clone()]);
                }
            } else if state.get_step() == 0 && !state.get_busy() {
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
    state.set_map_exists(!map.is_empty() && Path::new(map.as_str()).exists());
    let ready = !lock(session).inputs.is_empty()
        && !state.get_output_path().trim().is_empty()
        && (!state.get_pseudonymize()
            || (!map.trim().is_empty() && !state.get_map_password().is_empty()));
    state.set_can_analyze(ready);
    clear_problem(&state);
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
    output: PathBuf,
    map: Option<(PathBuf, SecretString)>,
    use_ner: bool,
    use_ocr: bool,
}

fn start_analysis(ui: &AppWindow, session: &Shared) {
    let state = ui.global::<AppState>();
    let cancel = CancellationToken::new();
    let mut guard = lock(session);
    let request = AnalyzeRequest {
        inputs: guard.inputs.clone(),
        output: PathBuf::from(state.get_output_path().trim()),
        map: state.get_pseudonymize().then(|| {
            (
                PathBuf::from(state.get_map_path().trim()),
                SecretString::from(state.get_map_password().to_string()),
            )
        }),
        use_ner: state.get_use_ner() && state.get_ner_state() == 0,
        use_ocr: state.get_use_ocr() && state.get_ocr_state() == 0,
    };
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
            let review = ReviewState::new(ready_analyses(&analyzed.files), analyzed.map.clone());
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
                    drop(guard);
                    state.set_category_filter(-1);
                    state.set_search(SharedString::new());
                    reset_manual(&ui, &session);
                    refresh_review(&ui, &session);
                    state.set_step(1);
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
    let plan = plan(&request.inputs, &request.output, &base, false).map_err(plan_message)?;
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
    })
}

fn plan_message(err: PlanError) -> String {
    match err {
        PlanError::OutputNotEmpty { .. } => format!("{err}: choose an empty or new folder"),
        PlanError::MarkdownOutputNeedsOneFile => {
            format!("{err}; choose a folder for several inputs")
        }
        other => other.to_string(),
    }
}

fn refresh_review(ui: &AppWindow, session: &Shared) {
    let state = ui.global::<AppState>();
    let guard = lock(session);
    let Some(review) = guard.review.as_ref() else {
        return;
    };
    let filter = usize::try_from(state.get_category_filter()).ok();
    let groups: Vec<ValueGroup> = review
        .groups(filter, state.get_search().as_str())
        .into_iter()
        .map(|group| ValueGroup {
            level: count(group.level),
            count: count(group.count),
            collapsed: group.collapsed,
            bulk_category: group.bulk.map_or(-1, |(c, _)| count(c)),
            bulk_count: group.bulk.map_or(0, |(_, n)| count(n)),
            values: model(
                group
                    .rows
                    .into_iter()
                    .map(|row| ValueRow {
                        id: count(row.id),
                        value: row.value.into(),
                        category: count(row.category),
                        token: row.token.into(),
                        occurrences: count(row.occurrences),
                        files: count(row.files),
                        reason: row.reason.into(),
                        level: count(row.level),
                        replaced: row.replaced,
                        selected: row.selected,
                    })
                    .collect(),
            ),
        })
        .collect();
    let mut chips = vec![CategoryChip {
        id: -1,
        count: count(review.values().len()),
    }];
    chips.extend(
        review
            .category_counts()
            .into_iter()
            .map(|(id, n)| CategoryChip {
                id: count(id),
                count: count(n),
            }),
    );
    state.set_groups(model(groups));
    state.set_categories(model(chips));
    state.set_analyzed_files(count(review.file_count()));
    state.set_distinct_values(count(review.values().len()));
    state.set_pending(count(review.pending()));
    state.set_discarded(count(review.discarded()));

    let preview = review.preview();
    let file = preview.as_ref().and_then(|p| {
        let analyzed = guard.analyzed.as_ref()?;
        let index = nemo_core::ready_indices(&analyzed.files)
            .get(p.analysis)
            .copied()?;
        analyzed.files.get(index).map(|f| slashed(&f.input))
    });
    state.set_has_preview(preview.is_some());
    state.set_preview_file(file.unwrap_or_default().into());
    match preview {
        Some(p) => {
            // A markdown error message could quote the text: never shown.
            let styled = slint::StyledText::from_markdown(&p.markdown)
                .unwrap_or_else(|_| slint::StyledText::from_plain_text(&p.plain));
            state.set_preview_text(styled);
            let result = slint::StyledText::from_markdown(&p.result)
                .unwrap_or_else(|_| slint::StyledText::from_plain_text(&p.plain));
            state.set_preview_result(result);
            state.set_preview_plain(p.plain.into());
            state.set_preview_value(p.value.into());
            state.set_preview_index(count(p.index));
            state.set_preview_total(count(p.total));
        }
        None => {
            state.set_preview_text(slint::StyledText::from_plain_text(""));
            state.set_preview_result(slint::StyledText::from_plain_text(""));
            state.set_preview_plain(SharedString::new());
            state.set_preview_value(SharedString::new());
        }
    }
}

fn reset_manual(ui: &AppWindow, session: &Shared) {
    let mut guard = lock(session);
    guard.selection = None;
    guard.found = None;
    let state = ui.global::<AppState>();
    state.set_select_mode(false);
    state.set_add_selection(SharedString::new());
    state.set_add_occurrences(-1);
    state.set_add_file_count(0);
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

/// Step 2: add the occurrences. If the analyses changed since the search,
/// search again and ask again (SPEC «Añadir a mano»).
fn confirm_manual(ui: &AppWindow, session: &Shared) {
    let mut guard = lock(session);
    let Some((value, category, occurrences)) = guard.found.take() else {
        return;
    };
    let added = guard.review.as_mut().map(|r| r.add(occurrences));
    drop(guard);
    match added {
        Some(Err(ManualHitError::StaleOccurrences)) => {
            lock(session).selection = Some(value);
            find_manual(ui, session, category);
        }
        _ => {
            reset_manual(ui, session);
            refresh_review(ui, session);
        }
    }
}

fn start_apply(ui: &AppWindow, session: &Shared) {
    let mut guard = lock(session);
    let (Some(review), Some(analyzed)) = (guard.review.take(), guard.analyzed.take()) else {
        return;
    };
    drop(guard);
    reset_manual(ui, session);
    let state = ui.global::<AppState>();
    clear_problem(&state);
    state.set_busy(true);
    // The review leaves memory here: only the analyses with the decisions
    // applied go on, and they are dropped once written.
    let analyses = review.commit();
    let weak = ui.as_weak();
    let session = session.clone();
    std::thread::spawn(move || {
        let result = guarded(|| write(analyzed, analyses, &UiProgress(weak.clone())));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let state = ui.global::<AppState>();
            state.set_busy(false);
            match result {
                Ok((report, written)) => {
                    show_result(&ui, &report, &written);
                    lock(&session).written = Some(written);
                    state.set_map_password(SharedString::new());
                    state.set_step(2);
                }
                Err(problem) => {
                    show_problem(&state, &problem);
                    state.set_step(0);
                }
            }
        });
    });
}

/// Applies the reviewed analyses, saves the map and writes the report.
fn write(
    analyzed: Analyzed,
    analyses: Vec<nemo_core::Analysis>,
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
    } = analyzed;
    set_ready_analyses(&mut files, analyses).map_err(|e| e.to_string())?;
    // Writing offers no cancel: the review screen has no cancel control.
    let result = apply_plan(&plan, files, &mut map, &CancellationToken::new(), progress)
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
    let report = written_or_error(result, saved)?;
    let header = Header {
        date: nemo_host::utc_now(),
        mode: if map_target.is_some() {
            "pseudonymize (map used)"
        } else {
            "anonymize"
        },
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
    let files: Vec<FileRow> = report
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
        })
        .collect();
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
    use nemo_core::NoProgress;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/input")
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nemo-gui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn request(output: &Path) -> AnalyzeRequest {
        AnalyzeRequest {
            inputs: vec![fixtures()],
            output: output.to_path_buf(),
            map: None,
            use_ner: false,
            use_ocr: false,
        }
    }

    #[test]
    fn with_ocr_unticked_images_are_skipped_and_the_report_says_so() {
        let output = scratch("ocr-off");
        let image =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/tests/fixtures/ocr/report.jpg");
        let mut request = request(&output);
        request.inputs = vec![image];
        let analyzed = analyze(request, &CancellationToken::new(), &NoProgress).unwrap();
        assert_eq!(analyzed.ocr, OcrState::Disabled);
        let analyses =
            ReviewState::new(ready_analyses(&analyzed.files), analyzed.map.clone()).commit();
        let (report, written) = write(analyzed, analyses, &NoProgress).unwrap();
        let text = std::fs::read_to_string(&written.report).unwrap();
        std::fs::remove_dir_all(&output).unwrap();
        assert!(matches!(
            &report.files[0].status,
            FileStatus::Skipped { reason } if reason == nemo_core::IMAGE_WITHOUT_OCR
        ));
        assert!(text.contains("off (--no-ocr)"), "{text}");
    }

    #[test]
    fn analyzing_writes_nothing_and_applying_writes_outputs_and_report() {
        let output = scratch("flow");
        let analyzed = analyze(request(&output), &CancellationToken::new(), &NoProgress).unwrap();
        assert!(!output.exists(), "analyzing must not write");
        let review = ReviewState::new(ready_analyses(&analyzed.files), analyzed.map.clone());
        assert!(!review.values().is_empty());
        let analyses = review.commit();
        let (report, written) = write(analyzed, analyses, &NoProgress).unwrap();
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
        let analyzed = analyze(request(&output), &CancellationToken::new(), &NoProgress).unwrap();
        let analyses = ReviewState::new(ready_analyses(&analyzed.files), TokenMap::new()).commit();
        write(analyzed, analyses, &NoProgress).unwrap();

        let base = fixtures();
        let plan = plan(std::slice::from_ref(&base), &reference, &base, false).unwrap();
        let detector = Detector::new().unwrap();
        nemo_core::run(
            &plan,
            &detector,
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
        let mut request = request(&output);
        request.map = Some((map.clone(), SecretString::from("invented-pass".to_owned())));
        let analyzed = analyze(request, &CancellationToken::new(), &NoProgress).unwrap();
        assert!(!map.exists(), "analyzing must not save the map");
        let analyses =
            ReviewState::new(ready_analyses(&analyzed.files), analyzed.map.clone()).commit();
        let (_, written) = write(analyzed, analyses, &NoProgress).unwrap();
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
    fn a_non_empty_output_is_refused_before_analyzing() {
        let output = scratch("busy");
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(output.join("other.txt"), "x").unwrap();
        let err = analyze(request(&output), &CancellationToken::new(), &NoProgress)
            .err()
            .unwrap();
        std::fs::remove_dir_all(&output).unwrap();
        assert!(err.detail.contains("empty or new folder"), "{err:?}");
    }
}

/// End-to-end tests of the real window and controller on an offscreen
/// software renderer, driven with pointer events like a user.
#[cfg(test)]
mod ui_tests {
    use super::*;
    use slint::LogicalPosition;
    use slint::platform::software_renderer::{
        MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType, TargetPixel,
    };
    use slint::platform::{
        EventLoopProxy, Platform, PointerEventButton, WindowAdapter, WindowEvent,
    };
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
            install_with(&app, session.clone());
            Self { window, queue, app }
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

        fn press(&self, x: f32, y: f32) {
            let position = LogicalPosition::new(x, y);
            self.event(WindowEvent::PointerMoved { position });
            self.event(WindowEvent::PointerPressed {
                position,
                button: PointerEventButton::Left,
            });
        }

        fn release(&self, x: f32, y: f32) {
            self.event(WindowEvent::PointerReleased {
                position: LogicalPosition::new(x, y),
                button: PointerEventButton::Left,
            });
        }

        fn click(&self, x: f32, y: f32) {
            self.press(x, y);
            self.release(x, y);
        }

        fn drag(&self, from: (f32, f32), to: (f32, f32)) {
            self.press(from.0, from.1);
            for step in 1..=8 {
                let t = step as f32 / 8.0;
                let position = LogicalPosition::new(
                    from.0 + (to.0 - from.0) * t,
                    from.1 + (to.1 - from.1) * t,
                );
                self.event(WindowEvent::PointerMoved { position });
            }
            self.release(to.0, to.1);
        }
    }

    #[test]
    fn a_value_selected_in_the_preview_is_added_by_hand() {
        let session = Shared::default();
        let ui = Ui::new(&session);
        let output = std::env::temp_dir().join(format!("nemo-gui-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&output);
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/input/contrato.md");
        add_inputs(&ui.app, &session, vec![fixtures]);
        ui.state().set_output_path(display(&output).into());
        ui.state().set_use_ner(false);
        ui.pump("counting", |ui| ui.state().get_file_count() >= 0);
        ui.state().invoke_options_changed();
        assert!(ui.state().get_can_analyze());

        ui.state().invoke_analyze();
        ui.pump("analyzing", |ui| ui.state().get_step() == 1);
        let before = ui.state().get_distinct_values();

        ui.state().set_select_mode(true);
        ui.pump("select mode", |_| true);
        // A short drag in the middle of the line "Reunidos en Barcelona, de
        // una parte…", which cuts words. Which words it covers depends on the
        // fonts of the system, so the test only checks they are whole.
        ui.drag((770.0, 288.0), (800.0, 288.0));
        let selected = ui.state().get_add_selection().to_string();
        assert!(
            !selected.is_empty(),
            "dragging over the preview selects nothing"
        );
        let plain = ui.state().get_preview_plain().to_string();
        let whole = plain.match_indices(selected.as_str()).any(|(at, _)| {
            let before = plain[..at].chars().next_back();
            let after = plain[at + selected.len()..].chars().next();
            !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
        });
        assert!(whole, "the selection grows to whole words: {selected:?}");

        ui.click(1193.0, 602.0);
        let found = ui.state().get_add_occurrences();
        assert!(found > 0, "no occurrences found for {selected:?}");

        ui.click(1229.0, 652.0);
        ui.pump("adding", |ui| !ui.state().get_select_mode());
        let _ = std::fs::remove_dir_all(&output);
        assert!(
            ui.state().get_distinct_values() >= before,
            "values went down"
        );
        let preview = ui.state().get_preview_value().to_string();
        assert_eq!(
            preview.trim(),
            selected.trim(),
            "the added value is selected"
        );
    }
}
