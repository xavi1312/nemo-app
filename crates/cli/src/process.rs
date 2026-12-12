//! The `process` command.

use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, anyhow};
use indicatif::{ProgressBar, ProgressStyle};
use nemo_core::{
    CancellationToken, Detector, OutputMode, PlanError, ProgressEvent, ProgressSink, RunError,
    TokenMap, plan_with_mode, relative_to, run_with, save_map, write_atomically,
};

use crate::password::{self, Purpose};
use crate::report;
use crate::{EXIT_CANCELLED, EXIT_PROBLEMS, ProcessArgs, ner, ocr};
use nemo_host::{Header, MapTarget, display_input, prepare_map, prepare_terms, worker};

pub fn run(args: &ProcessArgs) -> ExitCode {
    match execute(args) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("nemo: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn execute(args: &ProcessArgs) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the working directory")?;
    let mode = if args.keep_format {
        OutputMode::KeepFormat
    } else {
        OutputMode::Markdown
    };
    let mut plan = plan_with_mode(&args.inputs, &args.output, &cwd, args.force, mode)
        .map_err(|err| anyhow!(plan_message(err, mode)))?;
    // Before anything else: a bad terms list must stop the run at once.
    let terms = args
        .terms
        .as_deref()
        .map(|path| prepare_terms(path, &cwd, &args.inputs, args.map.as_deref(), &mut plan))
        .transpose()?;
    let mut detector = Detector::new()?;
    // Before the map: a damaged model must stop the run before any prompt.
    // OCR first: the NER model is needed for images only if OCR reads them.
    let (ocr_state, ocr_runtime) = ocr::attach(args.no_ocr, &plan)?;
    let ner_state = ner::attach(&mut detector, args.no_ner, &plan, ocr_state.is_on())?;

    // Pseudonymize: load the map (or start a new one) before doing any work,
    // so a wrong password fails fast.
    let (target, mut map) = match (&args.map, args.pseudonymize) {
        (Some(map_path), true) => {
            let (target, map) = open_map(map_path, &cwd, &plan)?;
            (Some(target), map)
        }
        _ => (None, TokenMap::new()),
    };

    let cancel = CancellationToken::new();
    {
        let cancel = cancel.clone();
        let presses = AtomicUsize::new(0);
        let map_pending = target.is_some();
        ctrlc::set_handler(move || {
            match on_interrupt(presses.fetch_add(1, Ordering::SeqCst), map_pending) {
                Interrupt::Cancel => {
                    cancel.cancel();
                    eprintln!("nemo: stopping after the current file (Ctrl+C again to stop now)");
                }
                Interrupt::Wait => eprintln!(
                    "nemo: finishing the current file to save the map; \
                     the outputs need it to be reverted"
                ),
                Interrupt::Exit => std::process::exit(i32::from(EXIT_CANCELLED)),
            }
        })
        .context("cannot install the Ctrl+C handler")?;
    }

    let progress = TerminalProgress::new(args.verbose);
    let extractor = |path: &Path, cancel: &CancellationToken, progress: &dyn ProgressSink| {
        worker::extract(path, cancel, progress, ocr_runtime.as_ref())
    };
    // PDFs that keep their format are redacted in a child process too.
    let result = run_with(
        &plan,
        &detector,
        terms.as_ref(),
        &mut map,
        &extractor,
        &nemo_host::redact,
        &cancel,
        &progress,
    );
    progress.finish();
    // Saved even when cancelled: the outputs already written use its tokens.
    if let Some(target) = &target {
        save_map(
            &target.path,
            &map,
            &target.password,
            &target.created,
            &nemo_host::utc_now(),
        )
        .context("the outputs were written but the map could not be saved")?;
    }
    let report = match result {
        Ok(report) => report,
        Err(RunError::Cancelled) => {
            eprintln!("nemo: cancelled");
            return Ok(ExitCode::from(EXIT_CANCELLED));
        }
        Err(err) => return Err(err.into()),
    };

    let mut options = Vec::new();
    if args.force {
        options.push("--force");
    }
    if args.keep_format {
        options.push("--keep-format");
    }
    if args.verbose {
        options.push("--verbose");
    }
    if args.no_ner {
        options.push("--no-ner");
    }
    if args.no_ocr {
        options.push("--no-ocr");
    }
    let header = Header {
        date: nemo_host::utc_now(),
        mode: if target.is_some() {
            "pseudonymize (map used)"
        } else {
            "anonymize"
        },
        pseudonymized: target.is_some(),
        options,
        ner: ner_state.header(),
        ocr: ocr_state.header(),
        ocr_on: ocr_state.is_on(),
        inputs: args.inputs.iter().map(|i| display_input(i, &cwd)).collect(),
    };
    write_atomically(&plan.report_path, nemo_host::render(&report, &header))?;

    if let Some(hint) = ocr::install_hint(&ocr_state, &report) {
        eprintln!("{hint}");
    }
    let report_path = relative_to(&plan.report_path, &cwd);
    print!(
        "{}",
        report::terminal_summary(&report, &slashed(&report_path))
    );
    Ok(if report.has_problems() {
        ExitCode::from(EXIT_PROBLEMS)
    } else {
        ExitCode::SUCCESS
    })
}

/// What a Ctrl+C does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Interrupt {
    /// Stop between files: the output in progress is finished.
    Cancel,
    /// Keep going until the map is saved.
    Wait,
    /// Exit at once. Outputs are written atomically, so none is left
    /// half-written (at most a hidden temporary file).
    Exit,
}

/// The first Ctrl+C cancels between files; a later one exits at once, except
/// in pseudonymize mode: exiting would skip saving the map, leaving outputs
/// whose tokens the map on disk does not know (or, with an existing map,
/// numbers a later run would reuse for other values, so `revert` would put
/// back the wrong originals).
fn on_interrupt(previous_presses: usize, map_pending: bool) -> Interrupt {
    match (previous_presses, map_pending) {
        (0, _) => Interrupt::Cancel,
        (_, true) => Interrupt::Wait,
        (_, false) => Interrupt::Exit,
    }
}

/// Loads the map at `map_path`, or prepares a new one if it does not exist,
/// asking for its password on the terminal.
fn open_map(
    map_path: &Path,
    cwd: &Path,
    plan: &nemo_core::Plan,
) -> anyhow::Result<(MapTarget, TokenMap)> {
    let pending = prepare_map(map_path, cwd, plan)?;
    let purpose = if pending.exists() {
        Purpose::Existing
    } else {
        Purpose::New
    };
    let password = password::obtain(purpose)?;
    Ok(pending.open(password)?)
}

fn plan_message(err: PlanError, mode: OutputMode) -> String {
    match err {
        PlanError::OutputNotEmpty { .. } | PlanError::MarkdownNameTaken { .. } => {
            format!("{err} (use --force to overwrite)")
        }
        PlanError::FileOutputNeedsOneFile => {
            format!("{err}; use a directory as --output for several inputs")
        }
        PlanError::OutputExtension { expected: "md" } if mode == OutputMode::Markdown => {
            format!("{err} (use --keep-format to keep the original format)")
        }
        PlanError::OutputExtension { expected: "md" } => {
            format!("{err} (this input cannot keep its format and is written as Markdown)")
        }
        other => other.to_string(),
    }
}

/// A path with `/` separators on every system, as in the report.
fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Progress on stderr: a bar on a terminal, or one line per file with
/// `--verbose`. Shows paths and counts, never detected values.
struct TerminalProgress {
    bar: Option<ProgressBar>,
    verbose: bool,
    index: AtomicUsize,
    total: AtomicUsize,
}

impl TerminalProgress {
    fn new(verbose: bool) -> Self {
        let bar = (!verbose && std::io::stderr().is_terminal()).then(|| {
            let bar = ProgressBar::new(0);
            if let Ok(style) = ProgressStyle::with_template("{bar:30} {pos}/{len} {msg}") {
                bar.set_style(style);
            }
            bar
        });
        Self {
            bar,
            verbose,
            index: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
        }
    }

    fn finish(&self) {
        if let Some(bar) = &self.bar {
            bar.finish_and_clear();
        }
    }

    fn prefix(&self) -> String {
        format!(
            "[{}/{}]",
            self.index.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed)
        )
    }
}

impl ProgressSink for TerminalProgress {
    fn event(&self, event: ProgressEvent) {
        match event {
            ProgressEvent::FileStarted { index, total, path } => {
                self.index.store(index, Ordering::Relaxed);
                self.total.store(total, Ordering::Relaxed);
                if let Some(bar) = &self.bar {
                    bar.set_length(total as u64);
                    bar.set_position(index as u64 - 1);
                    bar.set_message(slashed(&path));
                }
            }
            ProgressEvent::FileFinished {
                path,
                replaced,
                uncertain,
            } => {
                if self.verbose {
                    eprintln!(
                        "{} {}: {replaced} replaced, {uncertain} uncertain",
                        self.prefix(),
                        slashed(&path)
                    );
                }
                if let Some(bar) = &self.bar {
                    bar.inc(1);
                }
            }
            ProgressEvent::FileFailed { path, error } => {
                if self.verbose {
                    eprintln!("{} {}: {error}", self.prefix(), slashed(&path));
                }
                if let Some(bar) = &self.bar {
                    bar.inc(1);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Interrupt, on_interrupt};

    #[test]
    fn the_first_ctrl_c_cancels_between_files() {
        assert_eq!(on_interrupt(0, false), Interrupt::Cancel);
        assert_eq!(on_interrupt(0, true), Interrupt::Cancel);
    }

    #[test]
    fn a_second_ctrl_c_exits_unless_the_map_must_be_saved() {
        assert_eq!(on_interrupt(1, false), Interrupt::Exit);
        assert_eq!(on_interrupt(1, true), Interrupt::Wait);
        assert_eq!(on_interrupt(5, true), Interrupt::Wait);
    }
}
