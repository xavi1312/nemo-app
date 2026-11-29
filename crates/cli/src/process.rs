//! The `process` command.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, anyhow};
use indicatif::{ProgressBar, ProgressStyle};
use nemo_core::{
    CancellationToken, Detector, PlanError, ProgressEvent, ProgressSink, RunError, TokenMap, plan,
    relative_to, run as run_plan, write_atomically,
};

use crate::report::{self, Header};
use crate::{EXIT_CANCELLED, EXIT_PROBLEMS, ProcessArgs, clock, worker};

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
    let plan = plan(&args.inputs, &args.output, &cwd, args.force)
        .map_err(|err| anyhow!(plan_message(err)))?;
    let detector = Detector::new()?;

    let cancel = CancellationToken::new();
    {
        let cancel = cancel.clone();
        let presses = AtomicUsize::new(0);
        // The first Ctrl+C asks the run to stop between files: the output in
        // progress is finished and the rest are not touched. A second one
        // exits at once; outputs are written atomically, so none is left
        // half-written (at most a hidden temporary file).
        ctrlc::set_handler(move || {
            if presses.fetch_add(1, Ordering::SeqCst) == 0 {
                cancel.cancel();
                eprintln!("nemo: stopping after the current file (Ctrl+C again to stop now)");
            } else {
                std::process::exit(i32::from(EXIT_CANCELLED));
            }
        })
        .context("cannot install the Ctrl+C handler")?;
    }

    let progress = TerminalProgress::new(args.verbose);
    let mut map = TokenMap::new();
    let result = run_plan(
        &plan,
        &detector,
        &mut map,
        &worker::extract,
        &cancel,
        &progress,
    );
    progress.finish();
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
    if args.verbose {
        options.push("--verbose");
    }
    let header = Header {
        date: clock::utc_now(),
        mode: "anonymize",
        options,
        inputs: args.inputs.iter().map(|i| display_input(i, &cwd)).collect(),
    };
    write_atomically(&plan.report_path, &report::render(&report, &header))?;

    let report_path = relative_to(&plan.report_path, &cwd);
    print!(
        "{}",
        report::terminal_summary(&report, &report_path.to_string_lossy())
    );
    Ok(if report.has_problems() {
        ExitCode::from(EXIT_PROBLEMS)
    } else {
        ExitCode::SUCCESS
    })
}

fn plan_message(err: PlanError) -> String {
    match err {
        PlanError::OutputNotEmpty { .. } => format!("{err} (use --force to overwrite)"),
        PlanError::MarkdownOutputNeedsOneFile => {
            format!("{err}; use a directory as --output for several inputs")
        }
        other => other.to_string(),
    }
}

/// An input as the report header shows it: relative, never absolute (which
/// would include the user name), with a trailing `/` for directories.
fn display_input(input: &Path, cwd: &Path) -> String {
    let absolute: PathBuf = if input.is_absolute() {
        input.to_path_buf()
    } else {
        cwd.join(input)
    };
    let absolute = absolute.canonicalize().unwrap_or(absolute);
    let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    let mut shown = relative_to(&absolute, &cwd)
        .to_string_lossy()
        .replace('\\', "/");
    if absolute.is_dir() && !shown.ends_with('/') {
        shown.push('/');
    }
    shown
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
                    bar.set_message(path.to_string_lossy().into_owned());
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
                        path.display()
                    );
                }
                if let Some(bar) = &self.bar {
                    bar.inc(1);
                }
            }
            ProgressEvent::FileFailed { path, error } => {
                if self.verbose {
                    eprintln!("{} {}: {error}", self.prefix(), path.display());
                }
                if let Some(bar) = &self.bar {
                    bar.inc(1);
                }
            }
            _ => {}
        }
    }
}
