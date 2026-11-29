//! The `revert` command: puts the original values back into text that uses
//! the tokens of a pseudonymize map (typically an LLM answer).
//!
//! Without `--output`, each file is written next to its original as
//! `<name>.reverted.md`, and an existing file is never overwritten. The
//! terminal shows paths, counts and unknown tokens, never values.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, anyhow};
use nemo_core::{
    TokenMap, collect_files, decode_text, load_map, plan, relative_to, revert, write_atomically,
};

use crate::password::{self, Purpose};
use crate::{EXIT_PROBLEMS, RevertArgs};

/// Extensions accepted as text to revert.
const TEXT_EXTENSIONS: &[&str] = &["md", "markdown", "txt"];
/// Suffix of the files written next to their originals.
const REVERTED_SUFFIX: &str = ".reverted.md";

pub fn run(args: &RevertArgs) -> ExitCode {
    match execute(args) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("nemo: {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// One file to revert and where its result goes.
struct Job {
    input: PathBuf,
    output: PathBuf,
}

fn execute(args: &RevertArgs) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the working directory")?;
    let jobs = plan_jobs(args, &cwd)?;
    let password = password::obtain(Purpose::Existing)?;
    let map = load_map(&args.map, &password)?.map;

    let mut problems = 0;
    let mut reverted = 0;
    for job in &jobs {
        let shown = relative_to(&job.input, &cwd)
            .to_string_lossy()
            .replace('\\', "/");
        match revert_file(job, &map) {
            Ok(unknown) => {
                reverted += 1;
                let target = relative_to(&job.output, &cwd)
                    .to_string_lossy()
                    .replace('\\', "/");
                if unknown.is_empty() {
                    println!("{shown} → {target}");
                } else {
                    println!(
                        "{shown} → {target} ({} unknown {}: {})",
                        unknown.len(),
                        if unknown.len() == 1 {
                            "token"
                        } else {
                            "tokens"
                        },
                        unknown.join(", ")
                    );
                }
            }
            Err(reason) => {
                problems += 1;
                eprintln!("nemo: {shown}: {reason}");
            }
        }
    }
    println!("Reverted {reverted} of {} files.", jobs.len());
    Ok(if problems > 0 {
        ExitCode::from(EXIT_PROBLEMS)
    } else {
        ExitCode::SUCCESS
    })
}

fn plan_jobs(args: &RevertArgs, cwd: &Path) -> anyhow::Result<Vec<Job>> {
    if let Some(output) = &args.output {
        let plan = plan(&args.inputs, output, cwd, false).map_err(|err| anyhow!("{err}"))?;
        return Ok(plan
            .files
            .into_iter()
            .map(|f| Job {
                input: f.input,
                output: f.output,
            })
            .collect());
    }
    let inputs: Vec<PathBuf> = args
        .inputs
        .iter()
        .map(|i| {
            if i.is_absolute() {
                i.clone()
            } else {
                cwd.join(i)
            }
        })
        .collect();
    let files = collect_files(&inputs).map_err(|err| anyhow!("{err}"))?;
    Ok(files
        .into_iter()
        // Results of an earlier revert are not reverted again.
        .filter(|f| !f.to_string_lossy().ends_with(REVERTED_SUFFIX))
        .map(|input| {
            let stem = input
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let output = input.with_file_name(format!("{stem}{REVERTED_SUFFIX}"));
            Job { input, output }
        })
        .collect())
}

/// Reverts one file. Returns the unknown tokens, or why it was not reverted.
fn revert_file(job: &Job, map: &TokenMap) -> Result<Vec<String>, String> {
    let is_text = job
        .input
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| TEXT_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()));
    if !is_text {
        return Err("not a text file (.md, .markdown or .txt); skipped".to_owned());
    }
    if job.output.exists() {
        return Err(format!(
            "{} already exists; it is never overwritten",
            job.output.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    let bytes = std::fs::read(&job.input).map_err(|e| format!("cannot read it ({})", e.kind()))?;
    let result = revert(&decode_text(&bytes), map);
    write_atomically(&job.output, &result.text).map_err(|e| e.to_string())?;
    Ok(result.unknown_tokens)
}
