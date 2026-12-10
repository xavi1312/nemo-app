//! The `revert` command: puts the original values back into text that uses
//! the tokens of a pseudonymize map (typically an LLM answer).
//!
//! Without `--output`, each file is written next to its original as
//! `<name>.reverted.md`, and an existing file is never overwritten. The
//! terminal shows paths, counts and unknown tokens, never values.

use std::process::ExitCode;

use anyhow::{Context, anyhow};
use nemo_core::{load_map, relative_to};
use nemo_host::revert::{RevertJob, plan_jobs, revert_file};

use crate::password::{self, Purpose};
use crate::{EXIT_PROBLEMS, RevertArgs};

pub fn run(args: &RevertArgs) -> ExitCode {
    match execute(args) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("nemo: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn execute(args: &RevertArgs) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the working directory")?;
    let jobs: Vec<RevertJob> =
        plan_jobs(&args.inputs, args.output.as_deref(), &cwd).map_err(|err| anyhow!("{err}"))?;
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
