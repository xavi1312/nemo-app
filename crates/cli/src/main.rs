//! `nemo` command-line interface. Only orchestrates calls into `nemo-core`.

mod clock;
#[cfg(feature = "ner")]
mod model;
#[cfg(feature = "ner")]
mod model_dir;
mod ner;
#[cfg(any(feature = "ner", feature = "updater"))]
mod package;
mod password;
mod process;
mod report;
mod revert;
#[cfg(feature = "updater")]
mod update;
mod worker;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};

/// Exit code for a run that completed with failed files or files needing OCR.
pub const EXIT_PROBLEMS: u8 = 2;
/// Exit code when the user cancels with Ctrl+C.
pub const EXIT_CANCELLED: u8 = 130;

/// Anonymize or pseudonymize documents and convert them to Markdown.
#[derive(Debug, Parser)]
#[command(name = "nemo", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Replace personal data in files or directories and write Markdown.
    Process(ProcessArgs),
    /// Put the original values back into text that uses the tokens of a map.
    Revert(RevertArgs),
    /// Install the latest release, after verifying its signature.
    Update {
        /// Only report whether a newer version exists; download nothing.
        #[arg(long)]
        check: bool,
    },
    /// Install, check or remove the local NER model.
    Model {
        #[command(subcommand)]
        command: ModelCommand,
    },
    /// Extract one PDF in an isolated process (used internally).
    #[command(name = "extract-worker", hide = true)]
    ExtractWorker { path: PathBuf },
}

#[derive(Debug, Subcommand)]
enum ModelCommand {
    /// Download the latest model package, verify its signature and install it.
    Install {
        /// Install a package downloaded by hand (`nemo-ner-<N>.tar.xz`, with
        /// its `.minisig` next to it), without connecting to the network.
        #[arg(long, value_name = "FILE")]
        from: Option<PathBuf>,
    },
    /// Show the installed model version, without connecting to the network.
    Status {
        /// Also ask GitHub whether a newer model package exists; download nothing.
        #[arg(long)]
        check: bool,
    },
    /// Delete the installed model.
    Remove,
}

#[derive(Debug, Args)]
pub struct ProcessArgs {
    /// Files or directories to process. Can be repeated.
    #[arg(long = "input", value_name = "FILE|DIR", required = true, num_args = 1..)]
    pub inputs: Vec<PathBuf>,
    /// Output directory, or a `.md` file when there is a single input file.
    #[arg(long, value_name = "DIR|FILE.md")]
    pub output: PathBuf,
    /// Overwrite existing output.
    #[arg(long)]
    pub force: bool,
    /// Show the progress of each file (never detected values).
    #[arg(long)]
    pub verbose: bool,
    /// Keep an encrypted map of the replacements so they can be reverted.
    #[arg(long, requires = "map")]
    pub pseudonymize: bool,
    /// Encrypted map file; extended if it exists. Never inside --output.
    #[arg(long, value_name = "FILE", requires = "pseudonymize")]
    pub map: Option<PathBuf>,
    /// Do not use the installed NER model: detect with the rules only.
    #[arg(long)]
    pub no_ner: bool,
}

#[derive(Debug, Args)]
pub struct RevertArgs {
    /// Encrypted map written by `process --pseudonymize`.
    #[arg(long, value_name = "FILE")]
    pub map: PathBuf,
    /// Files or directories to revert (.md, .markdown or .txt). Can be repeated.
    #[arg(long = "input", value_name = "FILE|DIR", required = true, num_args = 1..)]
    pub inputs: Vec<PathBuf>,
    /// Output directory or file. Default: `<name>.reverted.md` next to each input.
    #[arg(long, value_name = "DIR|FILE")]
    pub output: Option<PathBuf>,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            // Help and version are not errors; bad arguments exit with 1.
            return if err.use_stderr() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    match cli.command {
        Command::Process(args) => {
            install_panic_hook();
            process::run(&args)
        }
        Command::Revert(args) => {
            install_panic_hook();
            revert::run(&args)
        }
        Command::Update { check } => {
            install_panic_hook();
            run_update(check)
        }
        Command::Model { command } => {
            install_panic_hook();
            run_model(command)
        }
        Command::ExtractWorker { path } => worker::serve(&path),
    }
}

#[cfg(feature = "ner")]
fn run_model(command: ModelCommand) -> ExitCode {
    match command {
        ModelCommand::Install { from } => model::install(from.as_deref()),
        ModelCommand::Status { check } => model::status(check),
        ModelCommand::Remove => model::remove(),
    }
}

/// Builds without the `ner` feature never run a model.
#[cfg(not(feature = "ner"))]
fn run_model(_command: ModelCommand) -> ExitCode {
    eprintln!("nemo: this build has no NER support, so it cannot use a model");
    ExitCode::FAILURE
}

#[cfg(feature = "updater")]
fn run_update(check: bool) -> ExitCode {
    update::run(check)
}

/// Builds without the `updater` feature contain no network code at all.
#[cfg(not(feature = "updater"))]
fn run_update(_check: bool) -> ExitCode {
    eprintln!(
        "nemo: this build has no updater; download new versions from \
         https://github.com/xavi1312/nemo-app/releases"
    );
    ExitCode::FAILURE
}

/// A panic message may quote document content (for example from a parser),
/// so it is never printed: only a generic line.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|_| {
        eprintln!("nemo: internal error (details hidden so no document content is shown)");
    }));
}
