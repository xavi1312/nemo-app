//! `nemo model`: install, check and remove the local NER model.
//!
//! The model is published as a GitHub release of its own, tagged
//! `model-ner-v<N>`, with `nemo-ner-<N>.tar.xz` and its minisign signature.
//! A package is installed only after its signature (with the trusted comment
//! `nemo-ner-model <tag> <file>`) and the SHA-256 of every file listed in its
//! manifest check out. It is unpacked into a temporary directory next to the
//! model directory and renamed into place, so a failed install leaves the
//! previous model untouched.
//!
//! Only `install` without `--from` and `status --check` use the network, and
//! they do it through `crate::update`, behind the `updater` feature.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, anyhow, bail};
use nemo_core::detect::ner::{MANIFEST_FILE, Manifest, NerError};
use sha2::{Digest, Sha256};

use crate::package::{LimitedWriter, MAX_SIGNATURE_BYTES, SignatureError, verify_signature_reader};

/// Prefix of the release tags of model packages: `model-ner-v<N>`.
const TAG_PREFIX: &str = "model-ner-v";
/// Prefix and suffix of the package file: `nemo-ner-<N>.tar.xz`.
const ARCHIVE_PREFIX: &str = "nemo-ner-";
const ARCHIVE_SUFFIX: &str = ".tar.xz";
/// First word of the trusted comment of a package signature.
const SIGNATURE_PREFIX: &str = "nemo-ner-model";
/// Largest package accepted (the INT8 model is ~280 MB before compression).
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
/// Largest unpacked package accepted.
const MAX_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;
/// Most files a package may contain.
const MAX_FILES: usize = 32;
/// Where to download packages by hand.
const RELEASES_URL: &str = "https://github.com/xavi1312/nemo-app/releases";
/// Temporary entries made next to the model directory, named
/// `.<dir>-<purpose>-<pid>`. Those left by an interrupted run are removed.
const TEMPORARY_PURPOSES: &[&str] = &["download", "install", "package.tar", "previous", "remove"];

pub fn install(from: Option<&Path>) -> ExitCode {
    report(match from {
        Some(file) => install_from_file(file),
        None => install_latest(),
    })
}

pub fn status(check: bool) -> ExitCode {
    report(show_status(check))
}

pub fn remove() -> ExitCode {
    report(remove_installed())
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

fn model_dir() -> anyhow::Result<PathBuf> {
    crate::model_dir::ner_model_dir()
        .ok_or_else(|| anyhow!("cannot find the user data directory to keep the model in"))
}

/// Installs a package downloaded by hand, without the network.
fn install_from_file(file: &Path) -> anyhow::Result<()> {
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let version = archive_version(name).ok_or_else(|| {
        anyhow!("the package file must keep its published name, nemo-ner-<N>.tar.xz")
    })?;
    check_size(file, MAX_ARCHIVE_BYTES)?;
    let mut signature_path = file.as_os_str().to_owned();
    signature_path.push(".minisig");
    let signature_path = PathBuf::from(signature_path);
    let signature =
        read_limited(&signature_path, MAX_SIGNATURE_BYTES, "signature").with_context(|| {
            format!(
                "the signature {} must be next to the package",
                signature_path.display()
            )
        })?;
    let key = public_key()?;
    let target = model_dir()?;
    let _lock = lock_and_prepare(&target)?;
    // The package is copied first, so the bytes verified are the bytes
    // unpacked even if the original changes meanwhile.
    let copy = sibling(&target, "download")?;
    let result = copy_limited(file, &copy, MAX_ARCHIVE_BYTES)
        .and_then(|()| install_package(&copy, &signature, version, &target, &key));
    let _ = std::fs::remove_file(&copy);
    result?;
    println!(
        "Installed NER model {} in {}.",
        installed_version(&target),
        target.display()
    );
    Ok(())
}

/// Downloads and installs the newest model package.
#[cfg(feature = "updater")]
fn install_latest() -> anyhow::Result<()> {
    use crate::update::{
        asset_url, download, download_to_file, large_download_agent, list_releases,
    };

    let agent = large_download_agent();
    let releases = list_releases(&agent, |releases| latest_package(releases).is_some())?;
    let (version, release) =
        latest_package(&releases).ok_or_else(|| anyhow!("no model package is published yet"))?;
    let target = model_dir()?;
    if Manifest::read(&target).is_ok_and(|manifest| manifest.version() == version.to_string()) {
        println!("NER model {version} is already installed.");
        return Ok(());
    }
    let name = archive_name(version);
    let archive_url = asset_url(release, &name)?;
    let signature_url = asset_url(release, &format!("{name}.minisig"))?;
    let key = public_key()?;
    let _lock = lock_and_prepare(&target)?;
    let signature = download(&agent, signature_url, MAX_SIGNATURE_BYTES)?;
    println!("Downloading NER model {version}; this can take a few minutes.");
    let archive = sibling(&target, "download")?;
    let result = download_to_file(&agent, archive_url, MAX_ARCHIVE_BYTES, &archive)
        .and_then(|()| install_package(&archive, &signature, version, &target, &key));
    let _ = std::fs::remove_file(&archive);
    result?;
    println!(
        "Installed NER model {} in {}.",
        installed_version(&target),
        target.display()
    );
    Ok(())
}

/// Builds without the `updater` feature contain no network code at all.
#[cfg(not(feature = "updater"))]
fn install_latest() -> anyhow::Result<()> {
    bail!(
        "this build cannot download models; download nemo-ner-<N>.tar.xz and its .minisig \
         from {RELEASES_URL} and run `nemo model install --from <FILE>`"
    )
}

fn show_status(check: bool) -> anyhow::Result<()> {
    let dir = model_dir()?;
    let installed = match Manifest::read(&dir) {
        Ok(manifest) => {
            println!("NER model: {}", manifest.version());
            Some(manifest.version().to_owned())
        }
        Err(NerError::NotInstalled) => {
            println!("NER model: not installed");
            None
        }
        Err(error) => bail!(
            "the NER model is damaged or incompatible ({error}); \
             reinstall it with `nemo model install`"
        ),
    };
    if check {
        check_for_newer(installed.as_deref())?;
    } else if installed.is_none() {
        println!("Install it with `nemo model install`.");
    }
    Ok(())
}

/// Asks GitHub for the newest model package, without downloading it.
#[cfg(feature = "updater")]
fn check_for_newer(installed: Option<&str>) -> anyhow::Result<()> {
    use crate::update::{agent, list_releases};

    let releases = list_releases(&agent(), |releases| latest_package(releases).is_some())?;
    let latest = latest_package(&releases).map(|(version, _)| version);
    println!("{}", availability(installed, latest));
    Ok(())
}

#[cfg(not(feature = "updater"))]
fn check_for_newer(_installed: Option<&str>) -> anyhow::Result<()> {
    bail!("this build cannot check for new models; see {RELEASES_URL}")
}

/// What `status --check` says, given the installed version and the newest
/// published package.
#[cfg_attr(not(feature = "updater"), allow(dead_code))]
fn availability(installed: Option<&str>, latest: Option<u64>) -> String {
    match (installed, latest) {
        (_, None) => "No model package is published yet.".to_owned(),
        (None, Some(latest)) => {
            format!("NER model {latest} is available; install it with `nemo model install`.")
        }
        (Some(current), Some(latest)) if is_older(current, latest) => format!(
            "A newer NER model is available: {current} → {latest}. \
             Run `nemo model install` to install it."
        ),
        (Some(_), Some(_)) => "The NER model is up to date.".to_owned(),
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

fn remove_installed() -> anyhow::Result<()> {
    let dir = model_dir()?;
    let _lock = match dir.parent() {
        Some(parent) if parent.exists() => Some(lock_and_prepare(&dir)?),
        _ => None,
    };
    match std::fs::symlink_metadata(&dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            println!("No NER model is installed.");
            return Ok(());
        }
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", dir.display()));
        }
        Ok(_) => {}
    }
    // Moved aside first, so an interrupted removal never leaves half a model
    // where `process` looks for one.
    let doomed = sibling(&dir, "remove")?;
    std::fs::rename(&dir, &doomed)
        .with_context(|| format!("cannot remove {} (do you have permission?)", dir.display()))?;
    std::fs::remove_dir_all(&doomed)
        .with_context(|| format!("cannot finish removing {}", doomed.display()))?;
    println!("Removed the NER model.");
    Ok(())
}

/// Package version `N` of a file named `nemo-ner-<N>.tar.xz`.
fn archive_version(name: &str) -> Option<u64> {
    parse_version(
        name.strip_prefix(ARCHIVE_PREFIX)?
            .strip_suffix(ARCHIVE_SUFFIX)?,
    )
}

/// Package version `N` of a release tagged `model-ner-v<N>`.
#[cfg_attr(not(feature = "updater"), allow(dead_code))]
fn tag_version(tag: &str) -> Option<u64> {
    parse_version(tag.strip_prefix(TAG_PREFIX)?)
}

/// A positive decimal number without signs or leading zeros.
fn parse_version(text: &str) -> Option<u64> {
    if text.is_empty() || text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn archive_name(version: u64) -> String {
    format!("{ARCHIVE_PREFIX}{version}{ARCHIVE_SUFFIX}")
}

/// Trusted comment the signature of package `version` must carry.
fn signed_comment(version: u64) -> String {
    format!(
        "{SIGNATURE_PREFIX} {TAG_PREFIX}{version} {}",
        archive_name(version)
    )
}

/// The newest published model package: a release (not a draft or a
/// pre-release) tagged `model-ner-v<N>` that has the package and its
/// signature. Whether this nemo supports its manifest format is checked
/// once the package is verified, before anything is installed.
#[cfg(feature = "updater")]
fn latest_package(releases: &[crate::update::Release]) -> Option<(u64, &crate::update::Release)> {
    releases
        .iter()
        .filter(|release| !release.draft && !release.prerelease)
        .filter_map(|release| Some((tag_version(&release.tag_name)?, release)))
        .filter(|(version, release)| {
            let name = archive_name(*version);
            let signature = format!("{name}.minisig");
            [name, signature]
                .iter()
                .all(|wanted| release.assets.iter().any(|asset| &asset.name == wanted))
        })
        .max_by_key(|(version, _)| *version)
}

/// Public key that signs model packages: the release key built into nemo.
///
/// Debug builds (the test suite) accept another key from
/// `NEMO_TEST_RELEASE_PUBLIC_KEY`, so the tests can sign fake packages.
/// Release builds compile this out and always use the built-in key.
fn public_key() -> anyhow::Result<String> {
    #[cfg(debug_assertions)]
    if let Some(key) = std::env::var_os("NEMO_TEST_RELEASE_PUBLIC_KEY") {
        return Ok(key.to_string_lossy().into_owned());
    }
    let key = env!("NEMO_RELEASE_PUBLIC_KEY");
    if key.is_empty() {
        return Err(no_key());
    }
    Ok(key.to_owned())
}

fn no_key() -> anyhow::Error {
    anyhow!(
        "this build has no release signing key, so it cannot verify model packages; \
         use an official build from {RELEASES_URL}"
    )
}

/// Held while a `nemo model` command changes the model directory, so two of
/// them never run at once. The operating system releases the lock when the
/// file is closed, also when nemo is killed.
struct ModelLock(#[allow(dead_code)] File);

/// Creates the directory that holds the model directory, takes the model
/// lock and clears what interrupted runs left behind. Fails at once if
/// another `nemo model` command holds the lock.
fn lock_and_prepare(target: &Path) -> anyhow::Result<ModelLock> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("invalid model directory {}", target.display()))?;
    std::fs::create_dir_all(parent).with_context(|| {
        format!(
            "cannot create {} (do you have permission?)",
            parent.display()
        )
    })?;
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let path = parent.join(format!(".{name}.lock"));
    // The lock file is never deleted: removing it while another process
    // waits to open it would let two processes lock different files.
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            bail!("another `nemo model` command is changing the model; try again when it finishes")
        }
        Err(std::fs::TryLockError::Error(error)) => {
            return Err(error).with_context(|| format!("cannot lock {}", path.display()));
        }
    }
    sweep_temporaries(target);
    Ok(ModelLock(file))
}

/// Removes the temporary entries next to `target` that other (interrupted)
/// runs left behind; this run's own entries are kept. Only call it with the
/// model lock held: every run that makes such entries holds it, so entries
/// of another process are never in use. If an install was cut
/// between its two renames, so `target` is missing and the previous model is
/// still aside, that model is put back first. Best effort: errors are ignored.
fn sweep_temporaries(target: &Path) {
    let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
        return;
    };
    let prefix = format!(".{}-", name.to_string_lossy());
    let own = std::process::id().to_string();
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let mut previous = Vec::new();
    let mut stale = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = file_name.strip_prefix(&prefix) else {
            continue;
        };
        for purpose in TEMPORARY_PURPOSES {
            let Some(pid) = rest
                .strip_prefix(purpose)
                .and_then(|rest| rest.strip_prefix('-'))
            else {
                continue;
            };
            if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) || pid == own {
                continue;
            }
            if *purpose == "previous" {
                previous.push(entry.path());
            } else {
                stale.push(entry.path());
            }
        }
    }
    let target_missing = std::fs::symlink_metadata(target)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    if target_missing {
        let newest = previous
            .iter()
            .enumerate()
            .filter_map(|(index, path)| {
                Some((index, std::fs::metadata(path).ok()?.modified().ok()?))
            })
            .max_by_key(|(_, modified)| *modified)
            .map(|(index, _)| index);
        if let Some(index) = newest
            && std::fs::rename(&previous[index], target).is_ok()
        {
            previous.remove(index);
        }
    }
    for path in stale.into_iter().chain(previous) {
        let is_dir = std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_dir());
        let _ = if is_dir {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
    }
}

/// Refuses a package file larger than `limit` bytes, before reading it.
fn check_size(path: &Path, limit: u64) -> anyhow::Result<()> {
    let length = std::fs::metadata(path)
        .with_context(|| format!("cannot open {}", path.display()))?
        .len();
    if length > limit {
        bail!("the package is larger than expected ({length} bytes, at most {limit})");
    }
    Ok(())
}

/// Copies `from` to `to`, refusing files larger than `limit` bytes.
fn copy_limited(from: &Path, to: &Path, limit: u64) -> anyhow::Result<()> {
    check_size(from, limit)?;
    let file = File::open(from).with_context(|| format!("cannot open {}", from.display()))?;
    let mut output = File::create(to).with_context(|| format!("cannot create {}", to.display()))?;
    let copied = std::io::copy(&mut file.take(limit + 1), &mut output)
        .with_context(|| format!("cannot copy {}", from.display()))?;
    if copied > limit {
        bail!("the package is larger than expected");
    }
    Ok(())
}

fn read_limited(path: &Path, limit: u64, what: &str) -> anyhow::Result<Vec<u8>> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let length = file
        .metadata()
        .with_context(|| format!("cannot read {}", path.display()))?
        .len();
    if length > limit {
        bail!("the {what} is larger than expected ({length} bytes, at most {limit})");
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("cannot read {}", path.display()))?;
    if bytes.len() as u64 > limit {
        bail!("the {what} is larger than expected");
    }
    Ok(bytes)
}

/// The version of the model now installed in `dir`, for messages.
fn installed_version(dir: &Path) -> String {
    Manifest::read(dir)
        .map(|manifest| manifest.version().to_owned())
        .unwrap_or_default()
}

/// Verifies package `version` and installs it into `target`, replacing the
/// model there only once every check has passed.
fn install_package(
    archive: &Path,
    signature: &[u8],
    version: u64,
    target: &Path,
    public_key: &str,
) -> anyhow::Result<()> {
    if public_key.is_empty() {
        return Err(no_key());
    }
    let signature =
        std::str::from_utf8(signature).map_err(|_| anyhow!("the signature file is not text"))?;
    let reader = BufReader::new(
        File::open(archive).with_context(|| format!("cannot read {}", archive.display()))?,
    );
    verify_signature_reader(reader, signature, public_key, &signed_comment(version)).map_err(
        |error| {
            anyhow!(match error {
                SignatureError::InvalidKey => "the embedded release key is invalid",
                SignatureError::Malformed => "the model signature is malformed",
                SignatureError::Mismatch =>
                    "the model signature does not match; nothing was installed",
                SignatureError::OtherRelease =>
                    "the signature belongs to another model package; nothing was installed",
                SignatureError::Unreadable => "cannot read the package",
            })
        },
    )?;

    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("invalid model directory {}", target.display()))?;
    std::fs::create_dir_all(parent).with_context(|| {
        format!(
            "cannot create {} (do you have permission?)",
            parent.display()
        )
    })?;
    let staging = sibling(target, "install")?;
    let unpacked = sibling(target, "package.tar")?;
    let _ = std::fs::remove_dir_all(&staging);
    let result = (|| -> anyhow::Result<()> {
        std::fs::create_dir(&staging)
            .with_context(|| format!("cannot create {}", staging.display()))?;
        unpack(archive, &unpacked, &staging, MAX_UNPACKED_BYTES)?;
        check_package(&staging)?;
        replace_dir(&staging, target)
    })();
    let _ = std::fs::remove_file(&unpacked);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

/// A hidden path next to `dir` (in the same directory, so renames between
/// them are atomic), unique to this process.
fn sibling(dir: &Path, purpose: &str) -> anyhow::Result<PathBuf> {
    let parent = dir
        .parent()
        .ok_or_else(|| anyhow!("invalid model directory {}", dir.display()))?;
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(parent.join(format!(".{name}-{purpose}-{}", std::process::id())))
}

/// Decompresses the `.tar.xz` into the file `tar_path`, then extracts its
/// plain files into `dir`. Entries may sit at the top of the archive or
/// inside one top-level directory; anything else (links, devices, deeper
/// paths, `..`) is refused. Never writes more than `limit` bytes.
fn unpack(archive: &Path, tar_path: &Path, dir: &Path, limit: u64) -> anyhow::Result<()> {
    let mut archive = BufReader::new(
        File::open(archive).with_context(|| format!("cannot read {}", archive.display()))?,
    );
    let tar_file =
        File::create(tar_path).with_context(|| format!("cannot create {}", tar_path.display()))?;
    let too_large =
        || anyhow!("the package unpacks to more than {limit} bytes; nothing was installed");
    let mut tar_writer = LimitedWriter::new(BufWriter::new(tar_file), limit);
    let decompressed = lzma_rs::xz_decompress(&mut archive, &mut tar_writer);
    if tar_writer.exceeded() {
        return Err(too_large());
    }
    decompressed.map_err(|error| match error {
        lzma_rs::error::Error::IoError(error) => anyhow!(error).context(format!(
            "cannot unpack the package into {}",
            tar_path.display()
        )),
        _ => anyhow!("the package is not a valid .tar.xz"),
    })?;
    tar_writer
        .into_inner()
        .into_inner()
        .map_err(|error| error.into_error())
        .with_context(|| format!("cannot write {}", tar_path.display()))?;

    let tar_file =
        File::open(tar_path).with_context(|| format!("cannot read {}", tar_path.display()))?;
    let mut tar = tar::Archive::new(BufReader::new(tar_file));
    let mut names = std::collections::BTreeSet::new();
    let mut budget = limit;
    for entry in tar.entries().context("cannot read the package")? {
        let mut entry = entry.context("cannot read the package")?;
        let kind = entry.header().entry_type();
        if kind.is_dir() || kind == tar::EntryType::XGlobalHeader {
            continue;
        }
        if !kind.is_file() {
            bail!("the package contains an entry that is not a plain file");
        }
        let path = entry
            .path()
            .context("cannot read the package")?
            .into_owned();
        let name = entry_name(&path).ok_or_else(|| {
            anyhow!("the package contains a file outside its directory; nothing was installed")
        })?;
        if !names.insert(name.clone()) {
            bail!("the package contains {name} twice");
        }
        if names.len() > MAX_FILES {
            bail!("the package contains too many files");
        }
        let output = File::create_new(dir.join(&name))
            .with_context(|| format!("cannot write {name} into {}", dir.display()))?;
        let mut output = LimitedWriter::new(BufWriter::new(output), budget);
        let copied = std::io::copy(&mut entry, &mut output);
        if output.exceeded() {
            return Err(too_large());
        }
        let written = copied.with_context(|| format!("cannot write {name}"))?;
        output
            .into_inner()
            .into_inner()
            .map_err(|error| error.into_error())
            .with_context(|| format!("cannot write {name}"))?;
        budget -= written;
    }
    Ok(())
}

/// The file name of an archive entry at `name` or `<dir>/name`.
fn entry_name(path: &Path) -> Option<String> {
    let parts: Vec<&str> = path
        .components()
        .map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect::<Option<_>>()?;
    match parts.as_slice() {
        [name] | [_, name] if !name.contains('\\') && !name.contains(':') => {
            Some((*name).to_owned())
        }
        _ => None,
    }
}

/// Validates the unpacked manifest and checks that the files are exactly the
/// ones it lists, with their SHA-256.
fn check_package(dir: &Path) -> anyhow::Result<()> {
    let manifest = Manifest::read(dir).map_err(|error| match error {
        NerError::UnsupportedFormat { .. } => {
            anyhow!("this model package needs a newer nemo ({error}); run `nemo update` first")
        }
        NerError::NotInstalled => anyhow!("the package has no {MANIFEST_FILE}"),
        error => anyhow!("the package is not a valid model ({error}); nothing was installed"),
    })?;
    for entry in std::fs::read_dir(dir).context("cannot read the unpacked package")? {
        let name = entry
            .context("cannot read the unpacked package")?
            .file_name()
            .to_string_lossy()
            .into_owned();
        if name != MANIFEST_FILE && !manifest.files().contains_key(&name) {
            bail!("the package contains {name}, which its manifest does not list");
        }
    }
    for (name, file) in manifest.files() {
        let mut reader = File::open(dir.join(name))
            .with_context(|| format!("cannot read {name} from the package"))?;
        let mut hasher = Sha256::new();
        std::io::copy(&mut reader, &mut hasher)
            .with_context(|| format!("cannot read {name} from the package"))?;
        if format!("{:x}", hasher.finalize()) != file.sha256() {
            bail!("model file {name} does not match its SHA-256; nothing was installed");
        }
    }
    Ok(())
}

/// Renames `staging` to `target`, moving any previous model aside first and
/// putting it back if the rename fails.
fn replace_dir(staging: &Path, target: &Path) -> anyhow::Result<()> {
    let previous = sibling(target, "previous")?;
    let _ = std::fs::remove_dir_all(&previous);
    let had_previous = match std::fs::rename(target, &previous) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "cannot replace {} (do you have permission?)",
                    target.display()
                )
            });
        }
    };
    if let Err(error) = std::fs::rename(staging, target) {
        if had_previous {
            let _ = std::fs::rename(&previous, target);
        }
        return Err(error).with_context(|| format!("cannot install into {}", target.display()));
    }
    if had_previous {
        let _ = std::fs::remove_dir_all(&previous);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "nemo-model-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `bytes` written to a file in a directory of its own.
    fn input_file(bytes: &[u8]) -> (TempDir, PathBuf) {
        let temp = TempDir::new();
        let path = temp.0.join("nemo-ner-1.tar.xz");
        std::fs::write(&path, bytes).expect("input");
        (temp, path)
    }

    fn sha256(data: &[u8]) -> String {
        format!("{:x}", Sha256::digest(data))
    }

    /// A `.tar.xz` holding `entries` as plain files.
    fn tar_xz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        for (name, content) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, name, *content)
                .expect("append");
        }
        xz(&tar.into_inner().expect("tar"))
    }

    fn xz(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        lzma_rs::xz_compress(&mut Cursor::new(data), &mut out).expect("xz");
        out
    }

    /// Files of a valid package with invented content.
    fn package_files(version: &str) -> Vec<(String, Vec<u8>)> {
        let model = b"invented onnx bytes".to_vec();
        let tokenizer = b"{\"invented\": true}".to_vec();
        let license = b"Invented license text".to_vec();
        let mut files = serde_json::Map::new();
        for (name, content) in [
            ("model.onnx", &model),
            ("tokenizer.json", &tokenizer),
            ("LICENSE.txt", &license),
        ] {
            files.insert(
                name.to_owned(),
                serde_json::json!({ "sha256": sha256(content), "size": content.len() }),
            );
        }
        let manifest = serde_json::json!({
            "format": 1,
            "version": version,
            "labels": ["O", "B-PER", "I-PER"],
            "special_tokens": { "bos": 0, "eos": 2, "pad": 1 },
            "source": "Invented test model",
            "license": "Invented-1.0",
            "files": files,
        });
        vec![
            (
                "manifest.json".to_owned(),
                manifest.to_string().into_bytes(),
            ),
            ("model.onnx".to_owned(), model),
            ("tokenizer.json".to_owned(), tokenizer),
            ("LICENSE.txt".to_owned(), license),
        ]
    }

    fn package(files: &[(String, Vec<u8>)], prefix: &str) -> Vec<u8> {
        let names: Vec<String> = files
            .iter()
            .map(|(name, _)| format!("{prefix}{name}"))
            .collect();
        let entries: Vec<(&str, &[u8])> = names
            .iter()
            .zip(files)
            .map(|(name, (_, content))| (name.as_str(), content.as_slice()))
            .collect();
        tar_xz(&entries)
    }

    fn sign(keys: &minisign::KeyPair, data: &[u8], comment: &str) -> Vec<u8> {
        minisign::sign(
            Some(&keys.pk),
            &keys.sk,
            Cursor::new(data),
            Some(comment),
            None,
        )
        .expect("signs")
        .into_string()
        .into_bytes()
    }

    #[test]
    fn names_tags_and_comments_follow_the_spec() {
        assert_eq!(archive_name(3), "nemo-ner-3.tar.xz");
        assert_eq!(
            signed_comment(3),
            "nemo-ner-model model-ner-v3 nemo-ner-3.tar.xz"
        );
        assert_eq!(archive_version("nemo-ner-12.tar.xz"), Some(12));
        assert_eq!(tag_version("model-ner-v4"), Some(4));
        for bad in [
            "nemo-ner-.tar.xz",
            "nemo-ner-01.tar.xz",
            "nemo-ner-1.zip",
            "x.tar.xz",
        ] {
            assert_eq!(archive_version(bad), None, "{bad}");
        }
        for bad in [
            "v4",
            "model-ner-v",
            "model-ner-v+4",
            "model-ner-v0",
            "model-ner-v4.1",
        ] {
            assert_eq!(tag_version(bad), None, "{bad}");
        }
    }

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
            availability(None, None),
            "No model package is published yet."
        );
        assert_eq!(
            availability(Some("1"), None),
            "No model package is published yet."
        );
        assert_eq!(
            availability(None, Some(2)),
            "NER model 2 is available; install it with `nemo model install`."
        );
        assert_eq!(
            availability(Some("1"), Some(2)),
            "A newer NER model is available: 1 → 2. Run `nemo model install` to install it."
        );
        assert_eq!(
            availability(Some("2"), Some(2)),
            "The NER model is up to date."
        );
        assert_eq!(
            availability(Some("3"), Some(2)),
            "The NER model is up to date."
        );
    }

    #[test]
    fn leftovers_of_other_runs_are_swept() {
        let temp = TempDir::new();
        let target = temp.0.join("ner");
        let own = std::process::id();
        let other = own + 1;
        for name in [
            format!(".ner-install-{other}"),
            format!(".ner-remove-{other}"),
            format!(".ner-install-{own}"),
            "unrelated".to_owned(),
        ] {
            std::fs::create_dir(temp.0.join(name)).expect("dir");
        }
        for name in [
            format!(".ner-package.tar-{other}"),
            format!(".ner-download-{other}"),
            ".ner-install-notapid".to_owned(),
        ] {
            std::fs::write(temp.0.join(name), b"x").expect("file");
        }
        // An install cut between its renames: the old model is aside.
        let aside = temp.0.join(format!(".ner-previous-{other}"));
        std::fs::create_dir(&aside).expect("aside");
        std::fs::write(aside.join("manifest.json"), b"{}").expect("manifest");

        sweep_temporaries(&target);

        let mut names: Vec<String> = std::fs::read_dir(&temp.0)
            .expect("dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                format!(".ner-install-{own}"),
                ".ner-install-notapid".to_owned(),
                "ner".to_owned(),
                "unrelated".to_owned(),
            ]
        );
        assert!(target.join("manifest.json").is_file());
    }

    #[test]
    fn copies_are_bounded() {
        let temp = TempDir::new();
        let from = temp.0.join("from");
        std::fs::write(&from, b"0123456789").expect("from");
        assert!(copy_limited(&from, &temp.0.join("ok"), 10).is_ok());
        let err = copy_limited(&from, &temp.0.join("big"), 9).expect_err("refused");
        assert!(err.to_string().contains("larger than expected"), "{err}");
        assert!(!temp.0.join("big").exists());
    }

    #[test]
    fn a_second_model_command_waits_for_the_lock() {
        let temp = TempDir::new();
        let target = temp.0.join("models").join("ner");
        let held = lock_and_prepare(&target).expect("first lock");
        let err = lock_and_prepare(&target)
            .err()
            .expect("second lock refused");
        assert!(
            err.to_string().contains("another `nemo model` command"),
            "{err}"
        );
        drop(held);
        assert!(lock_and_prepare(&target).is_ok());
    }

    #[test]
    fn a_previous_model_aside_is_dropped_when_a_model_is_installed() {
        let temp = TempDir::new();
        let target = temp.0.join("ner");
        std::fs::create_dir(&target).expect("target");
        let aside = temp
            .0
            .join(format!(".ner-previous-{}", std::process::id() + 1));
        std::fs::create_dir(&aside).expect("aside");
        sweep_temporaries(&target);
        assert!(target.is_dir());
        assert!(!aside.exists());
    }

    #[cfg(feature = "updater")]
    #[test]
    fn the_newest_complete_published_package_is_chosen() {
        use crate::update::{Asset, Release};

        fn release(tag: &str, assets: &[&str], draft: bool, prerelease: bool) -> Release {
            Release {
                tag_name: tag.to_owned(),
                draft,
                prerelease,
                assets: assets
                    .iter()
                    .map(|name| Asset {
                        name: (*name).to_owned(),
                        browser_download_url: format!("https://example.com/{name}"),
                    })
                    .collect(),
            }
        }
        let full = |n: u64| [archive_name(n), format!("{}.minisig", archive_name(n))];
        let releases = vec![
            release("v9.0.0", &["nemo-cli-x.tar.xz"], false, false),
            release(
                "model-ner-v5",
                &[full(5)[0].as_str(), full(5)[1].as_str()],
                true,
                false,
            ),
            release(
                "model-ner-v4",
                &[full(4)[0].as_str(), full(4)[1].as_str()],
                false,
                true,
            ),
            release("model-ner-v3", &[full(3)[0].as_str()], false, false),
            release(
                "model-ner-v2",
                &[full(2)[0].as_str(), full(2)[1].as_str()],
                false,
                false,
            ),
            release(
                "model-ner-v1",
                &[full(1)[0].as_str(), full(1)[1].as_str()],
                false,
                false,
            ),
        ];
        let (version, chosen) = latest_package(&releases).expect("a package");
        assert_eq!((version, chosen.tag_name.as_str()), (2, "model-ner-v2"));
        assert!(latest_package(&releases[..1]).is_none());
    }

    #[test]
    fn a_verified_package_is_installed_and_replaces_the_previous_one() {
        let keys = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        let key = keys.pk.to_base64();
        let temp = TempDir::new();
        let target = temp.0.join("models").join("ner");
        for version in [1, 2] {
            let archive = package(&package_files(&version.to_string()), "nemo-ner/");
            let signature = sign(&keys, &archive, &signed_comment(version));
            let (_input, path) = input_file(&archive);
            install_package(&path, &signature, version, &target, &key).expect("installs");
            let manifest = Manifest::read(&target).expect("installed");
            assert_eq!(manifest.version(), version.to_string());
        }
        // Only the model directory is left: no temporary siblings.
        let names: Vec<_> = std::fs::read_dir(temp.0.join("models"))
            .expect("models")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names, ["ner"]);
    }

    #[test]
    fn a_failed_install_keeps_the_previous_model() {
        let keys = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        let key = keys.pk.to_base64();
        let temp = TempDir::new();
        let target = temp.0.join("ner");
        let good = package(&package_files("1"), "");
        install_package(
            &input_file(&good).1,
            &sign(&keys, &good, &signed_comment(1)),
            1,
            &target,
            &key,
        )
        .expect("installs");
        let mut files = package_files("2");
        files[1].1 = b"invented onnx bytez".to_vec(); // same size, other hash
        let bad = package(&files, "");
        let err = install_package(
            &input_file(&bad).1,
            &sign(&keys, &bad, &signed_comment(2)),
            2,
            &target,
            &key,
        )
        .expect_err("rejected");
        assert!(err.to_string().contains("SHA-256"), "{err}");
        assert_eq!(Manifest::read(&target).expect("kept").version(), "1");
        assert_eq!(std::fs::read_dir(&temp.0).expect("dir").count(), 1);
    }

    #[test]
    fn a_build_without_a_key_refuses_to_install() {
        let temp = TempDir::new();
        let err = install_package(Path::new("missing"), b"sig", 1, &temp.0.join("ner"), "")
            .expect_err("refused");
        assert!(err.to_string().contains("no release signing key"), "{err}");
    }

    fn unpack_entries(entries: &[(&str, &[u8])]) -> anyhow::Result<TempDir> {
        let temp = TempDir::new();
        let dir = temp.0.join("out");
        std::fs::create_dir(&dir).expect("out");
        unpack(
            &input_file(&tar_xz(entries)).1,
            &temp.0.join("p.tar"),
            &dir,
            1024 * 1024,
        )?;
        Ok(temp)
    }

    #[test]
    fn entries_outside_the_package_directory_are_refused() {
        assert!(unpack_entries(&[("a.txt", b"x"), ("dir/b.txt", b"y")]).is_ok());
        assert!(unpack_entries(&[("dir/sub/c.txt", b"x")]).is_err());
        assert!(unpack_entries(&[("a.txt", b"x"), ("dir/a.txt", b"y")]).is_err());
    }

    #[test]
    fn links_and_parent_paths_are_refused() {
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        tar.append_link(&mut header, "model.onnx", "/etc/passwd")
            .expect("link");
        let archive = xz(&tar.into_inner().expect("tar"));
        let temp = TempDir::new();
        let err = unpack(
            &input_file(&archive).1,
            &temp.0.join("p.tar"),
            &temp.0,
            1 << 20,
        )
        .expect_err("refused");
        assert!(err.to_string().contains("not a plain file"), "{err}");

        // `tar::Builder` refuses `..`, so the path is written into the header.
        let mut header = tar::Header::new_old();
        header.as_old_mut().name[..10].copy_from_slice(b"../evil.tx");
        header.set_size(1);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        let mut bytes = header.as_bytes().to_vec();
        bytes.extend_from_slice(b"x");
        bytes.resize(4 * 512, 0);
        let temp = TempDir::new();
        let out = temp.0.join("out");
        std::fs::create_dir(&out).expect("out");
        let err = unpack(
            &input_file(&xz(&bytes)).1,
            &temp.0.join("p.tar"),
            &out,
            1 << 20,
        )
        .expect_err("refused");
        assert!(err.to_string().contains("outside"), "{err}");
        assert!(!temp.0.join("evil.tx").exists());
    }

    #[test]
    fn unpacking_is_bounded() {
        let temp = TempDir::new();
        let archive = tar_xz(&[("model.onnx", &[0u8; 4096])]);
        let err = unpack(
            &input_file(&archive).1,
            &temp.0.join("p.tar"),
            &temp.0,
            2048,
        )
        .expect_err("refused");
        assert!(err.to_string().contains("more than 2048 bytes"), "{err}");
    }

    #[test]
    fn unlisted_files_are_refused() {
        let temp = TempDir::new();
        for (name, content) in package_files("1") {
            std::fs::write(temp.0.join(name), content).expect("write");
        }
        assert!(check_package(&temp.0).is_ok());
        std::fs::write(temp.0.join("extra.bin"), b"x").expect("write");
        let err = check_package(&temp.0).expect_err("refused");
        assert!(err.to_string().contains("does not list"), "{err}");
    }
}
