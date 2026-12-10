//! `nemo model`: install, check and remove the local models, `ner` and `ocr`.
//!
//! The work (packages, signatures, unpacking, locking) lives in
//! `nemo_host::models`, shared with the GUI; this module only prints what it
//! reports and words the errors for the command line.
//!
//! Only `install` without `--from` and `status --check` use the network, and
//! they do it through `nemo_host::net`, behind the `updater` feature.

use std::path::Path;
use std::process::ExitCode;

use anyhow::anyhow;
use nemo_host::models::{self, Installed, ModelError, RemoveOutcome};

use crate::ModelKind;

type Kind = models::Kind;

impl From<ModelKind> for Kind {
    fn from(kind: ModelKind) -> Self {
        match kind {
            ModelKind::Ner => Kind::Ner,
            ModelKind::Ocr => Kind::Ocr,
        }
    }
}

/// The models this build can manage, in the order they are listed.
fn available_models() -> Vec<Kind> {
    Kind::ALL
        .into_iter()
        .filter(|kind| kind.is_available())
        .collect()
}

/// The models a command acts on: the one asked for, or every available one.
fn selected(kind: Option<Kind>) -> anyhow::Result<Vec<Kind>> {
    match kind {
        Some(kind) => {
            kind.require_available().map_err(cli_error)?;
            Ok(vec![kind])
        }
        None => Ok(available_models()),
    }
}

/// Words a library error for the command line, where it can name commands.
fn cli_error(error: ModelError) -> anyhow::Error {
    match error {
        ModelError::Busy => anyhow!(
            "another `nemo model` command is changing the model; try again when it finishes"
        ),
        ModelError::NeedsNewerVersion(reason) => {
            anyhow!("this model package needs a newer nemo ({reason}); run `nemo update` first")
        }
        ModelError::Damaged { kind, reason } => anyhow!(
            "the {} model is damaged or incompatible ({reason}); \
             reinstall it with `nemo model install {}`",
            kind.label(),
            kind.slug()
        ),
        error => anyhow::Error::new(error),
    }
}

pub fn install(kind: Option<ModelKind>, from: Option<&Path>) -> ExitCode {
    let kind = kind.map(Kind::from);
    if let Some(file) = from {
        return report(install_from_file(kind, file));
    }
    let kinds = match selected(kind) {
        Ok(kinds) => kinds,
        Err(error) => return report(Err(error)),
    };
    // Every model is tried, even after a failure.
    let mut failed = false;
    for kind in kinds {
        if report(install_latest(kind)) != ExitCode::SUCCESS {
            failed = true;
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

pub fn status(kind: Option<ModelKind>, check: bool) -> ExitCode {
    let kind = kind.map(Kind::from);
    report(selected(kind).and_then(|kinds| show_status(&kinds, kind.is_some(), check)))
}

pub fn remove(kind: Option<ModelKind>) -> ExitCode {
    let kinds = match selected(kind.map(Kind::from)) {
        Ok(kinds) => kinds,
        Err(error) => return report(Err(error)),
    };
    let mut failed = false;
    for kind in kinds {
        if report(remove_installed(kind)) != ExitCode::SUCCESS {
            failed = true;
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn report(result: anyhow::Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("nemo: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn print_installed(installed: &Installed) {
    println!(
        "Installed {} model {} in {}.",
        installed.kind.label(),
        installed.version,
        installed.dir.display()
    );
}

/// Installs a package downloaded by hand, without the network.
fn install_from_file(requested: Option<Kind>, file: &Path) -> anyhow::Result<()> {
    print_installed(&models::install_from_file(requested, file).map_err(cli_error)?);
    Ok(())
}

/// Downloads and installs the newest package of `kind`.
#[cfg(feature = "updater")]
fn install_latest(kind: Kind) -> anyhow::Result<()> {
    use std::sync::atomic::AtomicBool;

    use nemo_host::models::{DownloadProgress, LatestOutcome};

    let cancel = AtomicBool::new(false);
    let outcome = models::install_latest(
        kind,
        &mut |progress| {
            if let DownloadProgress::Starting { kind, version } = progress {
                println!(
                    "Downloading {} model {version}; this can take a few minutes.",
                    kind.label()
                );
            }
        },
        &cancel,
    )
    .map_err(cli_error)?;
    match outcome {
        LatestOutcome::AlreadyInstalled(version) => {
            println!("{} model {version} is already installed.", kind.label());
        }
        LatestOutcome::Installed(installed) => print_installed(&installed),
    }
    Ok(())
}

/// Builds without the `updater` feature contain no network code at all.
#[cfg(not(feature = "updater"))]
fn install_latest(kind: Kind) -> anyhow::Result<()> {
    kind.require_available().map_err(cli_error)?;
    anyhow::bail!(
        "this build cannot download models; download {}<N>{} and its .minisig \
         from {} and run `nemo model install --from <FILE>`",
        kind.archive_prefix(),
        models::ARCHIVE_SUFFIX,
        models::RELEASES_URL
    )
}

/// The installed version of `kind`, or `None` when it is not installed.
fn read_installed(kind: Kind) -> anyhow::Result<Option<String>> {
    models::installed_version(kind).map_err(cli_error)
}

/// Prints one line per model. Every model is shown even if one is damaged;
/// the first damaged one then fails the command.
fn show_status(kinds: &[Kind], single: bool, check: bool) -> anyhow::Result<()> {
    let mut first_error = None;
    let mut missing = false;
    for &kind in kinds {
        let installed = read_installed(kind);
        match &installed {
            Ok(Some(version)) => println!("{} model: {version}", kind.label()),
            Ok(None) => {
                println!("{} model: not installed", kind.label());
                missing = true;
                // With --check, the availability line already says how.
                if single && !check {
                    println!("Install it with `nemo model install {}`.", kind.slug());
                }
            }
            Err(_) => {}
        }
        let installed = match installed {
            Ok(installed) => installed,
            Err(error) => {
                first_error.get_or_insert(error);
                continue;
            }
        };
        if check && let Err(error) = check_for_newer(kind, installed.as_deref()) {
            first_error.get_or_insert(error);
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    if missing && !single && !check {
        println!("Install the missing models with `nemo model install`.");
    }
    Ok(())
}

/// Asks GitHub for the newest package of `kind`, without downloading it.
#[cfg(feature = "updater")]
fn check_for_newer(kind: Kind, installed: Option<&str>) -> anyhow::Result<()> {
    let latest = models::latest_available(kind).map_err(cli_error)?;
    println!("{}", availability(kind, installed, latest));
    Ok(())
}

#[cfg(not(feature = "updater"))]
fn check_for_newer(_kind: Kind, _installed: Option<&str>) -> anyhow::Result<()> {
    anyhow::bail!(
        "this build cannot check for new models; see {}",
        models::RELEASES_URL
    )
}

/// What `status --check` says, given the installed version and the newest
/// published package of `kind`.
#[cfg_attr(not(feature = "updater"), allow(dead_code))]
fn availability(kind: Kind, installed: Option<&str>, latest: Option<u64>) -> String {
    let label = kind.label();
    match (installed, latest) {
        (_, None) => format!("No {label} model package is published yet."),
        (None, Some(latest)) => format!(
            "{label} model {latest} is available; install it with `nemo model install {}`.",
            kind.slug()
        ),
        (Some(current), Some(latest)) if is_older(current, latest) => format!(
            "A newer {label} model is available: {current} → {latest}. \
             Run `nemo model install {}` to install it.",
            kind.slug()
        ),
        (Some(_), Some(_)) => format!("The {label} model is up to date."),
    }
}

/// Whether the installed `current` version is older than package `latest`.
/// A version that is not a number (never published) counts as older.
#[cfg_attr(not(feature = "updater"), allow(dead_code))]
fn is_older(current: &str, latest: u64) -> bool {
    current
        .parse::<u64>()
        .map_or(true, |current| current < latest)
}

fn remove_installed(kind: Kind) -> anyhow::Result<()> {
    match models::remove(kind).map_err(cli_error)? {
        RemoveOutcome::NotInstalled => println!("No {} model is installed.", kind.label()),
        RemoveOutcome::Removed => println!("Removed the {} model.", kind.label()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_numeric_installed_versions_count_as_older() {
        assert!(is_older("1", 2));
        assert!(!is_older("2", 2));
        assert!(!is_older("3", 2));
        assert!(is_older("beta", 2));
    }

    #[test]
    fn the_check_reports_what_is_available() {
        assert_eq!(
            availability(Kind::Ner, None, None),
            "No NER model package is published yet."
        );
        assert_eq!(
            availability(Kind::Ner, Some("1"), None),
            "No NER model package is published yet."
        );
        assert_eq!(
            availability(Kind::Ner, None, Some(2)),
            "NER model 2 is available; install it with `nemo model install ner`."
        );
        assert_eq!(
            availability(Kind::Ner, Some("1"), Some(2)),
            "A newer NER model is available: 1 → 2. Run `nemo model install ner` to install it."
        );
        assert_eq!(
            availability(Kind::Ner, Some("2"), Some(2)),
            "The NER model is up to date."
        );
        assert_eq!(
            availability(Kind::Ner, Some("3"), Some(2)),
            "The NER model is up to date."
        );
    }

    #[test]
    fn the_command_line_names_its_own_commands() {
        assert_eq!(
            cli_error(ModelError::Busy).to_string(),
            "another `nemo model` command is changing the model; try again when it finishes"
        );
        assert!(
            cli_error(ModelError::NeedsNewerVersion("format 2".to_owned()))
                .to_string()
                .ends_with("; run `nemo update` first")
        );
    }

    #[test]
    fn only_the_available_models_are_selected() {
        let all = selected(None).expect("all");
        assert_eq!(all.contains(&Kind::Ner), cfg!(feature = "ner"));
        assert_eq!(all.contains(&Kind::Ocr), cfg!(feature = "ocr"));
        for kind in [Kind::Ner, Kind::Ocr] {
            assert_eq!(selected(Some(kind)).is_ok(), kind.is_available());
        }
    }
}
