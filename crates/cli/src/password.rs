//! The map password: read from `NEMO_PASSWORD`, or asked on the terminal
//! without echo. Never taken from a command-line argument, which other users
//! could see in the process list or the shell history.

use anyhow::{Context, bail};
use nemo_core::SecretString;

/// Environment variable that holds the map password for unattended runs.
pub const PASSWORD_VAR: &str = "NEMO_PASSWORD";

/// Whether the map already exists (ask once) or is being created (confirm).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Existing,
    New,
}

pub fn obtain(purpose: Purpose) -> anyhow::Result<SecretString> {
    if let Ok(value) = std::env::var(PASSWORD_VAR) {
        if value.is_empty() {
            bail!("{PASSWORD_VAR} is set but empty");
        }
        return Ok(SecretString::from(value));
    }
    let first = ask("Map password: ")?;
    if first.is_empty() {
        bail!("the map password cannot be empty");
    }
    if purpose == Purpose::New && ask("Repeat the map password: ")? != first {
        bail!("the passwords do not match");
    }
    Ok(SecretString::from(first))
}

fn ask(prompt: &str) -> anyhow::Result<String> {
    rpassword::prompt_password(prompt)
        .with_context(|| format!("cannot ask for the map password; set {PASSWORD_VAR} instead"))
}
