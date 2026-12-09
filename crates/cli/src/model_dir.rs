//! Where the NER model is installed: `<user data dir>/nemo/models/ner`.
//!
//! The user data directory is `$XDG_DATA_HOME` or `~/.local/share` on Linux,
//! `~/Library/Application Support` on macOS and `%LOCALAPPDATA%` on Windows.
//! Relative values are ignored, as the XDG specification asks.

use std::env;
use std::path::PathBuf;

/// Directory of the installed NER model, or `None` when the user data
/// directory cannot be found (then no model can be installed either).
pub fn ner_model_dir() -> Option<PathBuf> {
    Some(data_dir()?.join("nemo").join("models").join("ner"))
}

#[cfg(target_os = "macos")]
fn data_dir() -> Option<PathBuf> {
    Some(
        absolute_var("HOME")?
            .join("Library")
            .join("Application Support"),
    )
}

#[cfg(windows)]
fn data_dir() -> Option<PathBuf> {
    absolute_var("LOCALAPPDATA")
}

#[cfg(not(any(target_os = "macos", windows)))]
fn data_dir() -> Option<PathBuf> {
    absolute_var("XDG_DATA_HOME")
        .or_else(|| Some(absolute_var("HOME")?.join(".local").join("share")))
}

fn absolute_var(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}
