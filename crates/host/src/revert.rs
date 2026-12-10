//! Reverting: puts the original values back into text that uses the tokens
//! of a pseudonymize map (typically an LLM answer). Shared by `nemo revert`
//! and the GUI, so both follow the same rules.
//!
//! Without an output, each file is written next to its original as
//! `<name>.reverted.md`, and an existing file is never overwritten. Only
//! paths, counts and unknown tokens are reported, never values.

use std::path::{Path, PathBuf};

use nemo_core::{PlanError, TokenMap, collect_files, decode_text, plan, revert, write_atomically};

/// Extensions accepted as text to revert.
pub const TEXT_EXTENSIONS: &[&str] = &["md", "markdown", "txt"];
/// Suffix of the files written next to their originals.
pub const REVERTED_SUFFIX: &str = ".reverted.md";

/// One file to revert and where its result goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevertJob {
    pub input: PathBuf,
    pub output: PathBuf,
}

/// Why one file was not reverted. The messages never quote its content.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RevertFileError {
    #[error("not a text file (.md, .markdown or .txt); skipped")]
    NotText,
    #[error("{0} already exists; it is never overwritten")]
    OutputExists(String),
    #[error("cannot read it ({0})")]
    Read(std::io::ErrorKind),
    #[error("{0}")]
    Write(String),
}

/// The files to revert. With `output`, the same layout as `process`;
/// without it, every file goes next to its original, skipping files that
/// are already the result of a revert.
pub fn plan_jobs(
    inputs: &[PathBuf],
    output: Option<&Path>,
    cwd: &Path,
) -> Result<Vec<RevertJob>, PlanError> {
    if let Some(output) = output {
        let plan = plan(inputs, output, cwd, false)?;
        return Ok(plan
            .files
            .into_iter()
            .map(|f| RevertJob {
                input: f.input,
                output: f.output,
            })
            .collect());
    }
    let inputs: Vec<PathBuf> = inputs
        .iter()
        .map(|i| {
            if i.is_absolute() {
                i.clone()
            } else {
                cwd.join(i)
            }
        })
        .collect();
    let files = collect_files(&inputs)?;
    Ok(files
        .into_iter()
        .filter(|f| !f.to_string_lossy().ends_with(REVERTED_SUFFIX))
        .map(|input| {
            let stem = input
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let output = input.with_file_name(format!("{stem}{REVERTED_SUFFIX}"));
            RevertJob { input, output }
        })
        .collect())
}

/// Whether `path` has one of the [`TEXT_EXTENSIONS`].
pub fn is_text(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| TEXT_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Reverts one file and writes its result atomically. Returns the tokens
/// that are not in the map, which stay as they are.
pub fn revert_file(job: &RevertJob, map: &TokenMap) -> Result<Vec<String>, RevertFileError> {
    if !is_text(&job.input) {
        return Err(RevertFileError::NotText);
    }
    if job.output.exists() {
        return Err(RevertFileError::OutputExists(
            job.output
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        ));
    }
    let bytes = std::fs::read(&job.input).map_err(|e| RevertFileError::Read(e.kind()))?;
    let result = revert(&decode_text(&bytes), map);
    write_atomically(&job.output, &result.text)
        .map_err(|e| RevertFileError::Write(e.to_string()))?;
    Ok(result.unknown_tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nemo-host-revert-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn without_output_each_file_goes_next_to_its_original() {
        let dir = scratch("next-to");
        std::fs::write(dir.join("answer.md"), "x").expect("write");
        std::fs::write(dir.join("answer.reverted.md"), "x").expect("write");
        let jobs = plan_jobs(std::slice::from_ref(&dir), None, &dir).expect("plan");
        std::fs::remove_dir_all(&dir).expect("cleanup");
        assert_eq!(
            jobs,
            vec![RevertJob {
                input: dir.join("answer.md"),
                output: dir.join("answer.reverted.md"),
            }]
        );
    }

    #[test]
    fn a_file_is_reverted_and_never_overwritten() {
        let dir = scratch("revert");
        let mut map = TokenMap::new();
        let token = map.token_for("PERSON", nemo_core::Category::Person, "Ana Invented");
        std::fs::write(
            dir.join("answer.md"),
            format!("Hello {token} and [PERSON_99]"),
        )
        .expect("write");
        let job = RevertJob {
            input: dir.join("answer.md"),
            output: dir.join("answer.reverted.md"),
        };
        let unknown = revert_file(&job, &map).expect("revert");
        let text = std::fs::read_to_string(&job.output).expect("read");
        let again = revert_file(&job, &map);
        std::fs::remove_dir_all(&dir).expect("cleanup");
        assert_eq!(text, "Hello Ana Invented and [PERSON_99]");
        assert_eq!(unknown, vec!["[PERSON_99]".to_owned()]);
        assert_eq!(
            again,
            Err(RevertFileError::OutputExists(
                "answer.reverted.md".to_owned()
            ))
        );
    }

    #[test]
    fn only_text_files_are_reverted() {
        let job = RevertJob {
            input: PathBuf::from("report.pdf"),
            output: PathBuf::from("report.reverted.md"),
        };
        assert_eq!(
            revert_file(&job, &TokenMap::new()),
            Err(RevertFileError::NotText)
        );
    }
}
