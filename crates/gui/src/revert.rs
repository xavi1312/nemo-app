//! The «Recover data» screen: puts the original values back into
//! texts that use the codes of a recovery file, with the same rules as
//! `nemo revert` (see `nemo_host::revert`). Only paths, counts and codes are
//! shown, never the values written into the copies.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use nemo_core::{SecretString, load_map, relative_to};
use nemo_host::revert::{RevertFileError, RevertJob, is_text, plan_jobs, revert_file};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::controller::guarded;
use crate::platform;
use crate::problem::{Problem, code};
use crate::{AppState, AppWindow, RevertInput, RevertRow};

/// How many unknown codes a row names.
const UNKNOWN_SHOWN: usize = 3;

/// The step of the guided column that holds the recovery file and password.
const STEP_RECOVERY_FILE: i32 = 1;

/// How many text names the summary of step 1 shows.
const NAMES_SHOWN: usize = 3;

/// The step to reopen after a run fails with `problem`: the recovery file
/// step when the recovery file is the cause.
fn step_after_problem(problem: i32) -> Option<i32> {
    matches!(
        problem,
        code::RECOVERY_IN_USE
            | code::RECOVERY_WRONG_PASSWORD
            | code::RECOVERY_NOT_FOUND
            | code::RECOVERY_DAMAGED
            | code::RECOVERY_NEWER
            | code::RECOVERY_ACCESS
    )
    .then_some(STEP_RECOVERY_FILE)
}

/// The last part of a path, or the path itself when it has none.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The names of the inputs that can be recovered, for the summary of step 1:
/// the first ones, then "…" when there are more. Paths only, never values.
fn names_summary(inputs: &[PathBuf]) -> String {
    let texts: Vec<&PathBuf> = inputs
        .iter()
        .filter(|path| path.is_dir() || is_text(path))
        .collect();
    let mut shown = texts
        .iter()
        .take(NAMES_SHOWN)
        .map(|path| file_name(path))
        .collect::<Vec<_>>()
        .join(", ");
    if texts.len() > NAMES_SHOWN {
        shown.push_str(", …");
    }
    shown
}

#[derive(Default)]
pub struct RevertSession {
    inputs: Vec<PathBuf>,
    /// Outputs of the last run, by row, for «Open».
    outputs: Vec<Option<PathBuf>>,
}

pub type SharedRevert = Arc<Mutex<RevertSession>>;

fn lock(session: &SharedRevert) -> MutexGuard<'_, RevertSession> {
    session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn install(window: &AppWindow, session: SharedRevert) {
    let state = window.global::<AppState>();
    let weak = window.as_weak();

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

    on!(on_revert_add_files, |ui, s| {
        if let Some(paths) = rfd::FileDialog::new()
            .add_filter("Text", &["md", "markdown", "txt"])
            .pick_files()
        {
            add_inputs(&ui, s, paths);
        }
    });
    on!(on_revert_add_folder, |ui, s| {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            add_inputs(&ui, s, vec![path]);
        }
    });
    on!(on_revert_remove, |ui, s, index| {
        let mut session = lock(s);
        if let Ok(index) = usize::try_from(index)
            && index < session.inputs.len()
        {
            session.inputs.remove(index);
        }
        drop(session);
        refresh(&ui, s);
    });
    on!(on_revert_choose_map, |ui, s| {
        if let Some(path) = rfd::FileDialog::new().pick_file() {
            let state = ui.global::<AppState>();
            state.set_revert_map_path(path.to_string_lossy().into_owned().into());
            state.set_revert_map_name(file_name(&path).into());
            refresh(&ui, s);
        }
    });
    on!(on_revert_choose_output, |ui, s| {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            ui.global::<AppState>()
                .set_revert_output(path.to_string_lossy().into_owned().into());
            refresh(&ui, s);
        }
    });
    on!(on_revert_changed, |ui, _s| {
        let state = ui.global::<AppState>();
        let map = state.get_revert_map_path();
        state.set_revert_map_name(file_name(Path::new(map.trim())).into());
        clear_problem(&state);
    });
    on!(on_revert_run, |ui, s| {
        start(&ui, s);
    });
    // «Recover more texts»: new texts, the same recovery file.
    on!(on_revert_more, |ui, s| {
        {
            let mut session = lock(s);
            session.inputs.clear();
            session.outputs.clear();
        }
        let state = ui.global::<AppState>();
        state.set_revert_results(ModelRc::new(VecModel::from(Vec::<RevertRow>::new())));
        state.set_revert_restored(0);
        state.set_revert_done(false);
        state.set_revert_step(0);
        refresh(&ui, s);
    });
    on!(on_revert_open, |ui, s, row| {
        let path = usize::try_from(row)
            .ok()
            .and_then(|row| lock(s).outputs.get(row).cloned().flatten());
        if let Some(path) = path {
            let state = ui.global::<AppState>();
            match platform::open(&path) {
                Ok(()) => clear_problem(&state),
                Err(err) => show_problem(
                    &state,
                    &format!("cannot open {}: {err}", path.display()).into(),
                ),
            }
        }
    });
}

/// Adds texts dropped on the window while this tab is shown.
pub fn add_inputs(ui: &AppWindow, session: &SharedRevert, paths: Vec<PathBuf>) {
    let mut guard = lock(session);
    for path in paths {
        if !guard.inputs.contains(&path) {
            guard.inputs.push(path);
        }
    }
    drop(guard);
    refresh(ui, session);
}

fn refresh(ui: &AppWindow, session: &SharedRevert) {
    let rows: Vec<RevertInput> = lock(session)
        .inputs
        .iter()
        .map(|path| {
            let is_dir = path.is_dir();
            RevertInput {
                path: path.to_string_lossy().into_owned().into(),
                is_dir,
                text: is_dir || is_text(path),
            }
        })
        .collect();
    let ready = rows.iter().filter(|row| row.text).count();
    let names = names_summary(&lock(session).inputs);
    let state = ui.global::<AppState>();
    state.set_revert_names(names.into());
    state.set_revert_inputs(ModelRc::new(VecModel::from(rows)));
    state.set_revert_ready(i32::try_from(ready).unwrap_or(i32::MAX));
    clear_problem(&state);
}

fn show_problem(state: &AppState<'_>, problem: &Problem) {
    state.set_revert_error_code(problem.code);
    state.set_revert_error(problem.detail.clone().into());
}

fn clear_problem(state: &AppState<'_>) {
    state.set_revert_error_code(code::OTHER);
    state.set_revert_error(SharedString::new());
}

/// What one run asks for.
struct Request {
    inputs: Vec<PathBuf>,
    map: PathBuf,
    password: SecretString,
    output: Option<PathBuf>,
}

/// One reverted file, as shown.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    input: String,
    output: String,
    status: i32,
    unknown: Vec<String>,
    written: Option<PathBuf>,
}

fn start(ui: &AppWindow, session: &SharedRevert) {
    let state = ui.global::<AppState>();
    let output = state.get_revert_output().trim().to_owned();
    let request = Request {
        inputs: lock(session).inputs.clone(),
        map: PathBuf::from(state.get_revert_map_path().trim()),
        password: SecretString::from(state.get_revert_password().to_string()),
        output: (!output.is_empty()).then(|| PathBuf::from(output)),
    };
    clear_problem(&state);
    state.set_revert_busy(true);
    let weak = ui.as_weak();
    let session = session.clone();
    std::thread::spawn(move || {
        let result = guarded(|| run(request));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let state = ui.global::<AppState>();
            state.set_revert_busy(false);
            match result {
                Ok(outcomes) => {
                    // The password is not kept once it was used.
                    state.set_revert_password(SharedString::new());
                    show_outcomes(&state, &session, outcomes);
                }
                Err(problem) => {
                    if let Some(step) = step_after_problem(problem.code) {
                        state.set_revert_step(step);
                    }
                    show_problem(&state, &problem);
                }
            }
        });
    });
}

/// Opens the recovery file and reverts every text. A file that fails does
/// not stop the others.
fn run(request: Request) -> Result<Vec<Outcome>, Problem> {
    let base = platform::common_base(&request.inputs)
        .ok_or_else(|| Problem::from("the inputs have no common folder"))?;
    let jobs = plan_jobs(&request.inputs, request.output.as_deref(), &base)
        .map_err(|err| Problem::from(err.to_string()))?;
    let map = load_map(&request.map, &request.password)
        .map_err(|err| Problem::from(&err))?
        .map;
    Ok(jobs
        .iter()
        .map(|job| outcome(job, revert_file(job, &map), &base))
        .collect())
}

fn outcome(job: &RevertJob, result: Result<Vec<String>, RevertFileError>, base: &Path) -> Outcome {
    let shown = |path: &Path| relative_to(path, base).to_string_lossy().replace('\\', "/");
    let (status, unknown, written) = match result {
        Ok(unknown) if unknown.is_empty() => (0, unknown, Some(job.output.clone())),
        Ok(unknown) => (1, unknown, Some(job.output.clone())),
        Err(RevertFileError::NotText) => (2, Vec::new(), None),
        Err(RevertFileError::OutputExists(_)) => (3, Vec::new(), None),
        Err(RevertFileError::Read(_)) => (4, Vec::new(), None),
        Err(RevertFileError::Write(_)) => (5, Vec::new(), None),
    };
    Outcome {
        input: shown(&job.input),
        output: shown(&job.output),
        status,
        unknown,
        written,
    }
}

fn show_outcomes(state: &AppState<'_>, session: &SharedRevert, outcomes: Vec<Outcome>) {
    let restored = outcomes.iter().filter(|o| o.status <= 1).count();
    let rows: Vec<RevertRow> = outcomes
        .iter()
        .map(|o| RevertRow {
            input: o.input.clone().into(),
            output: o.output.clone().into(),
            status: o.status,
            unknown: i32::try_from(o.unknown.len()).unwrap_or(i32::MAX),
            unknown_shown: shown_codes(&o.unknown).into(),
        })
        .collect();
    lock(session).outputs = outcomes.into_iter().map(|o| o.written).collect();
    state.set_revert_restored(i32::try_from(restored).unwrap_or(i32::MAX));
    state.set_revert_results(ModelRc::new(VecModel::from(rows)));
    state.set_revert_done(true);
}

/// The first unknown codes, then "…" when there are more. Codes are never
/// values: they are what the text already shows.
fn shown_codes(unknown: &[String]) -> String {
    let mut shown = unknown
        .iter()
        .take(UNKNOWN_SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if unknown.len() > UNKNOWN_SHOWN {
        shown.push_str(", …");
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use nemo_core::{Category, TokenMap, save_map};

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nemo-gui-revert-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn saved_map(dir: &Path) -> (PathBuf, String) {
        let mut map = TokenMap::new();
        let token = map.token_for("PERSON", Category::Person, "Ana Invented");
        let path = dir.join("recovery.nemomap");
        let password = SecretString::from("invented-pass".to_owned());
        save_map(
            &path,
            &map,
            &password,
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:00:00Z",
        )
        .unwrap();
        (path, token)
    }

    #[test]
    fn texts_are_restored_next_to_them_and_other_files_are_skipped() {
        let dir = scratch("run");
        let (map, token) = saved_map(&dir);
        let texts = dir.join("texts");
        std::fs::create_dir_all(&texts).unwrap();
        std::fs::write(
            texts.join("answer.md"),
            format!("Dear {token}, see [PERSON_99]"),
        )
        .unwrap();
        std::fs::write(texts.join("plain.txt"), &token).unwrap();
        let outcomes = run(Request {
            inputs: vec![texts.clone()],
            map,
            password: SecretString::from("invented-pass".to_owned()),
            output: None,
        })
        .unwrap();
        let restored = std::fs::read_to_string(texts.join("answer.reverted.md")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(restored, "Dear Ana Invented, see [PERSON_99]");
        let answer = outcomes.iter().find(|o| o.input == "answer.md").unwrap();
        assert_eq!(answer.status, 1);
        assert_eq!(answer.unknown, vec!["[PERSON_99]".to_owned()]);
        assert_eq!(answer.output, "answer.reverted.md");
        let plain = outcomes.iter().find(|o| o.input == "plain.txt").unwrap();
        assert_eq!(plain.status, 0);
    }

    #[test]
    fn a_wrong_password_is_a_recovery_file_problem() {
        let dir = scratch("password");
        let (map, _) = saved_map(&dir);
        std::fs::write(dir.join("answer.md"), "text").unwrap();
        let result = run(Request {
            inputs: vec![dir.join("answer.md")],
            map,
            password: SecretString::from("not-the-password".to_owned()),
            output: None,
        });
        let written = dir.join("answer.reverted.md").exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            result.map_err(|p| p.code),
            Err(code::RECOVERY_WRONG_PASSWORD)
        );
        assert!(!written);
    }

    #[test]
    fn an_existing_result_is_never_overwritten() {
        let dir = scratch("exists");
        let (map, token) = saved_map(&dir);
        std::fs::write(dir.join("answer.md"), token).unwrap();
        std::fs::write(dir.join("answer.reverted.md"), "kept").unwrap();
        let outcomes = run(Request {
            inputs: vec![dir.join("answer.md")],
            map,
            password: SecretString::from("invented-pass".to_owned()),
            output: None,
        })
        .unwrap();
        let kept = std::fs::read_to_string(dir.join("answer.reverted.md")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(kept, "kept");
        assert_eq!(outcomes[0].status, 3);
        assert_eq!(outcomes[0].written, None);
    }

    #[test]
    fn a_recovery_file_problem_reopens_its_step_and_others_do_not() {
        for problem in [
            code::RECOVERY_IN_USE,
            code::RECOVERY_WRONG_PASSWORD,
            code::RECOVERY_NOT_FOUND,
            code::RECOVERY_DAMAGED,
            code::RECOVERY_NEWER,
            code::RECOVERY_ACCESS,
        ] {
            assert_eq!(step_after_problem(problem), Some(STEP_RECOVERY_FILE));
        }
        for problem in [code::OTHER, code::INPUTS_CHANGED] {
            assert_eq!(step_after_problem(problem), None);
        }
    }

    #[test]
    fn the_summary_names_the_first_texts_and_leaves_out_other_files() {
        let names =
            |list: &[&str]| names_summary(&list.iter().map(PathBuf::from).collect::<Vec<_>>());
        assert_eq!(
            names(&["/a/answer.md", "/a/photo.png", "/b/notes.txt"]),
            "answer.md, notes.txt"
        );
        assert_eq!(
            names(&["1.md", "2.md", "3.md", "4.md"]),
            "1.md, 2.md, 3.md, …"
        );
        assert_eq!(names(&[]), "");
    }

    #[test]
    fn only_the_first_unknown_codes_are_named() {
        let codes: Vec<String> = (1..=5).map(|n| format!("[PERSON_{n:02}]")).collect();
        assert_eq!(shown_codes(&codes[..2]), "[PERSON_01], [PERSON_02]");
        assert_eq!(
            shown_codes(&codes),
            "[PERSON_01], [PERSON_02], [PERSON_03], …"
        );
    }
}
