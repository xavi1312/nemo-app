//! Updating the GUI from inside itself (macOS `Nemo.app`): finding out whether
//! a newer release exists, downloading it, checking its signature and swapping
//! the installed app for the new one (SPEC.md, «Actualizar desde la interfaz»).
//!
//! Everything that touches the network (`check`, `install`) exists only with
//! the `updater` feature and goes through [`crate::net`]. The rest is plain
//! logic that works offline: version comparison, the 24-hour rule, release
//! notes, the safe extraction of the package and the swap by rename. None of it
//! ever handles document data.
//!
//! The install order is fixed: check that the folder next to the app is
//! writable (nothing is downloaded otherwise), download the signature and the
//! package into a hidden folder next to the app, verify the signature, extract
//! with limits, swap by rename. The hidden folder is always removed, and the
//! installed app stays untouched on any error before the swap. A folder left
//! by a Nemo that quit or crashed mid-update is removed later by
//! [`clean_stale_staging`].

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use crate::package::{LimitedWriter, SignatureError, verify_signature_reader};

pub use semver::Version;

/// Release asset that holds the new `Nemo.app`. Its signature is the asset
/// with `.minisig` added.
pub const UPDATE_ASSET: &str = "nemo-gui-aarch64-apple-darwin.app.tar.xz";
/// Seconds between two automatic checks (24 hours).
pub const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;
/// Most release notes shown.
const MAX_NOTES: usize = 3;
/// Name of the app inside the package and next to the user's copy.
const APP_DIR: &str = "Nemo.app";
/// Files the extracted app must have, relative to the package root.
const REQUIRED_FILES: [&str; 2] = [
    "Nemo.app/Contents/MacOS/nemo-gui",
    "Nemo.app/Contents/Info.plist",
];
/// Where the previous app waits inside the staging folder during the swap.
const PREVIOUS_APP: &str = "previous.app";
/// Most bytes the package may unpack to.
const MAX_UNPACKED_BYTES: u64 = 300 * 1024 * 1024;
/// Most entries the package may hold.
const MAX_ENTRIES: usize = 20_000;
/// Largest package download accepted.
#[cfg(feature = "updater")]
const MAX_ARCHIVE_BYTES: u64 = 200 * 1024 * 1024;

/// Which kind of failure an [`UpdateError`] is, so the interface can pick one
/// of its fixed messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateErrorKind {
    /// The release or the package could not be fetched.
    Download,
    /// The package is not valid or is not from Nemo. Nothing was installed.
    Damaged,
    /// The folder that holds `Nemo.app` cannot be written.
    NotWritable,
    /// The user cancelled the download.
    Cancelled,
    /// The disk is full. Nothing was installed.
    NoSpace,
    /// The swap failed and the old app could not be put back: `Nemo.app` is
    /// no longer in its folder (the old copy waits in the hidden update
    /// folder).
    RollbackFailed,
    /// Anything else (other disk errors, a build without the release key).
    /// Nothing was installed.
    Other,
}

/// Why an update failed. Messages carry no document data and no full paths.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[cfg(feature = "updater")]
    #[error(transparent)]
    Net(#[from] crate::net::NetError),
    #[error("the update is not valid: {0}")]
    Damaged(&'static str),
    #[error("the update signature was refused")]
    Signature(SignatureError),
    #[error("this build has no release key")]
    NoKey,
    #[error("cannot write next to the installed app")]
    NotWritable,
    #[error("the update was cancelled")]
    Cancelled,
    #[error("{what}")]
    Io {
        what: &'static str,
        #[source]
        source: std::io::Error,
    },
    /// The swap failed and the old app could not be put back; it waits in the
    /// hidden update folder, which is kept.
    #[error("cannot replace the app, and the previous copy was kept in a hidden update folder")]
    RollbackFailed,
}

impl UpdateError {
    /// The family this error belongs to.
    pub fn kind(&self) -> UpdateErrorKind {
        match self {
            #[cfg(feature = "updater")]
            UpdateError::Net(crate::net::NetError::Cancelled) => UpdateErrorKind::Cancelled,
            #[cfg(feature = "updater")]
            UpdateError::Net(crate::net::NetError::TooLarge { .. }) => UpdateErrorKind::Damaged,
            #[cfg(feature = "updater")]
            UpdateError::Net(crate::net::NetError::Create { source, .. })
            | UpdateError::Net(crate::net::NetError::Write { source, .. }) => {
                io_kind(source.kind())
            }
            #[cfg(feature = "updater")]
            UpdateError::Net(_) => UpdateErrorKind::Download,
            UpdateError::Damaged(_) => UpdateErrorKind::Damaged,
            UpdateError::Signature(SignatureError::InvalidKey | SignatureError::Unreadable) => {
                UpdateErrorKind::Other
            }
            UpdateError::Signature(_) => UpdateErrorKind::Damaged,
            UpdateError::NoKey => UpdateErrorKind::Other,
            UpdateError::RollbackFailed => UpdateErrorKind::RollbackFailed,
            UpdateError::NotWritable => UpdateErrorKind::NotWritable,
            UpdateError::Cancelled => UpdateErrorKind::Cancelled,
            UpdateError::Io { source, .. } => io_kind(source.kind()),
        }
    }
}

fn io_kind(kind: std::io::ErrorKind) -> UpdateErrorKind {
    match kind {
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
            UpdateErrorKind::NotWritable
        }
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            UpdateErrorKind::NoSpace
        }
        _ => UpdateErrorKind::Other,
    }
}

fn io(what: &'static str) -> impl FnOnce(std::io::Error) -> UpdateError {
    move |source| UpdateError::Io { what, source }
}

/// A newer release the GUI can install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    /// The new version, without the leading `v`.
    pub version: String,
    /// The release tag, as signed in the package signature.
    pub tag: String,
    pub archive_url: String,
    pub signature_url: String,
    /// Size of the package, `0` if GitHub did not say.
    pub size_bytes: u64,
    /// Up to three release notes, without Markdown.
    pub notes: Vec<String>,
    /// The release page, for «See what's new» and «Download the .dmg».
    pub page_url: String,
}

// ---------------------------------------------------------------- versions

/// Why two versions could not be compared.
#[derive(Debug, thiserror::Error)]
pub enum VersionError {
    #[error("invalid current version")]
    Current,
    #[error("the latest release tag {0:?} is not a version")]
    Tag(String),
}

/// The version of `tag` (it may start with `v`) if it is newer than
/// `current`; `None` when it is not newer. The comparison `nemo update` uses.
pub fn compare_versions(current: &str, tag: &str) -> Result<Option<Version>, VersionError> {
    let current = Version::parse(current).map_err(|_| VersionError::Current)?;
    let latest = Version::parse(tag.trim_start_matches('v'))
        .map_err(|_| VersionError::Tag(tag.to_owned()))?;
    Ok((latest > current).then_some(latest))
}

/// Like [`compare_versions`], but `None` also when either version is invalid.
pub fn newer_version(current: &str, tag: &str) -> Option<Version> {
    compare_versions(current, tag).ok().flatten()
}

/// Whether an automatic check is due: the preference is on and there was no
/// check yet, or the last one was at least 24 hours ago. A `last_check` in the
/// future (the clock moved back) counts as due.
pub fn should_check(enabled: bool, last_check: Option<u64>, now: u64) -> bool {
    enabled
        && match last_check {
            None => true,
            Some(last) => last > now || now - last >= CHECK_INTERVAL_SECS,
        }
}

// ------------------------------------------------------------ release notes

/// Up to three list items of a release body, as plain text.
///
/// Lines starting with `- ` or `* ` (at any nesting) are the items. Links keep
/// their text, `**`, `__` and backticks go, and trailing commit or pull request
/// references such as `([abc1234](…))` or `(#12)` are dropped. Items left
/// empty are skipped.
pub fn release_notes(body: &str) -> Vec<String> {
    body.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            line.strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .map(clean_note)
        })
        .filter(|note| !note.is_empty())
        .take(MAX_NOTES)
        .collect()
}

fn clean_note(item: &str) -> String {
    let text = strip_links(item)
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let mut text = text.trim();
    while let Some(rest) = strip_trailing_reference(text) {
        text = rest;
    }
    text.to_owned()
}

/// Replaces every `[text](url)` with `text`.
fn strip_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|close| {
            let url = &after[close + 2..];
            url.find(')').map(|end| (&after[..close], &url[end + 1..]))
        });
        match link {
            Some((label, tail)) => {
                out.push_str(label);
                rest = tail;
            }
            None => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `text` without a trailing `(#12)` or `(abc1234)` group, if it has one.
fn strip_trailing_reference(text: &str) -> Option<&str> {
    let body = text.strip_suffix(')')?;
    let open = body.rfind('(')?;
    let inside = &body[open + 1..];
    let is_pull_request = inside
        .strip_prefix('#')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let is_commit =
        (7..=40).contains(&inside.len()) && inside.bytes().all(|b| b.is_ascii_hexdigit());
    (is_pull_request || is_commit).then(|| body[..open].trim_end())
}

// ------------------------------------------------------------------ bundle

/// The `X.app` directory when `exe` is `X.app/Contents/MacOS/<file>`.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    fn named(path: &Path) -> Option<&str> {
        path.file_name().and_then(|name| name.to_str())
    }
    let is_app = named(app).is_some_and(|name| name.len() > ".app".len() && name.ends_with(".app"));
    (named(macos) == Some("MacOS") && named(contents) == Some("Contents") && is_app)
        .then(|| app.to_owned())
}

/// The `.app` bundle the running program lives in. macOS only: `None`
/// elsewhere and when the program runs outside a bundle (`cargo run`).
pub fn running_bundle() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
        bundle_of(&exe)
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Opens a new instance of `bundle` (`open -n`) without waiting for it. The
/// caller quits itself afterwards.
pub fn restart(bundle: &Path) -> std::io::Result<()> {
    std::process::Command::new("/usr/bin/open")
        .arg("-n")
        .arg(bundle)
        .spawn()
        .map(drop)
}

/// Checks that files can be created next to `bundle`, which the swap needs.
/// Nothing is left behind.
pub fn check_writable(bundle: &Path) -> Result<(), UpdateError> {
    let parent = bundle.parent().ok_or(UpdateError::NotWritable)?;
    let probe = parent.join(format!(".nemo-update-probe-{}", std::process::id()));
    File::create(&probe).map_err(|_| UpdateError::NotWritable)?;
    fs::remove_file(&probe).map_err(|_| UpdateError::NotWritable)
}

// -------------------------------------------------------------- extraction

/// Unpacks a `.tar.xz` holding one `Nemo.app` into `dest` (which must exist)
/// and returns the path of the unpacked app.
///
/// Only regular files and directories under `Nemo.app/` are accepted. An
/// absolute path, a `..` component, a symbolic or hard link, a device or
/// anything outside `Nemo.app/` rejects the whole package, and so do too
/// many entries, too many bytes and a missing `Contents/MacOS/nemo-gui` or
/// `Contents/Info.plist`. Executable bits are kept.
pub fn extract_bundle(archive: impl Read, dest: &Path) -> Result<PathBuf, UpdateError> {
    extract_bundle_limited(archive, dest, MAX_UNPACKED_BYTES, MAX_ENTRIES)
}

fn extract_bundle_limited(
    archive: impl Read,
    dest: &Path,
    max_bytes: u64,
    max_entries: usize,
) -> Result<PathBuf, UpdateError> {
    // xz is decompressed to a file first (`lzma-rs` is not streaming), inside
    // `dest` so it goes away with the staging folder.
    let tar_path = dest.join(".package.tar");
    let tar_file = File::create(&tar_path).map_err(io("cannot create a temporary file"))?;
    let mut writer = LimitedWriter::new(BufWriter::new(tar_file), max_bytes);
    let decompressed = lzma_rs::xz_decompress(&mut BufReader::new(archive), &mut writer);
    if writer.exceeded() {
        return Err(UpdateError::Damaged("the package is too large"));
    }
    match decompressed {
        Ok(()) => {}
        Err(lzma_rs::error::Error::IoError(source)) => {
            return Err(UpdateError::Io {
                what: "cannot unpack the package",
                source,
            });
        }
        Err(_) => return Err(UpdateError::Damaged("the package is not a valid .tar.xz")),
    }
    writer
        .into_inner()
        .into_inner()
        .map_err(|error| error.into_error())
        .map_err(io("cannot write a temporary file"))?;

    let tar_file = File::open(&tar_path).map_err(io("cannot read a temporary file"))?;
    unpack_tar(BufReader::new(tar_file), dest, max_bytes, max_entries)?;
    let _ = fs::remove_file(&tar_path);
    for required in REQUIRED_FILES {
        if !dest.join(required).is_file() {
            return Err(UpdateError::Damaged("the package misses required files"));
        }
    }
    Ok(dest.join(APP_DIR))
}

fn unpack_tar(
    reader: impl Read,
    dest: &Path,
    max_bytes: u64,
    max_entries: usize,
) -> Result<(), UpdateError> {
    let mut archive = tar::Archive::new(reader);
    let mut budget = max_bytes;
    let mut count = 0usize;
    for entry in archive.entries().map_err(io("cannot read the package"))? {
        let mut entry = entry.map_err(io("cannot read the package"))?;
        let kind = entry.header().entry_type();
        if kind == tar::EntryType::XGlobalHeader {
            continue;
        }
        count += 1;
        if count > max_entries {
            return Err(UpdateError::Damaged("the package has too many entries"));
        }
        let path = entry
            .path()
            .map_err(|_| UpdateError::Damaged("unreadable path"))?;
        let relative = confined_path(&path)?;
        let target = dest.join(&relative);
        if kind.is_dir() {
            fs::create_dir_all(&target).map_err(io("cannot create a folder"))?;
        } else if kind.is_file() {
            // A file named exactly `Nemo.app` cannot be the app folder.
            if relative.components().count() < 2 {
                return Err(UpdateError::Damaged("the package has an unexpected entry"));
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(io("cannot create a folder"))?;
            }
            let executable = entry.header().mode().is_ok_and(|mode| mode & 0o111 != 0);
            let output = File::create_new(&target).map_err(io("cannot write a file"))?;
            let mut output = LimitedWriter::new(BufWriter::new(output), budget);
            let copied = std::io::copy(&mut entry, &mut output);
            if output.exceeded() {
                return Err(UpdateError::Damaged("the package is too large"));
            }
            budget -= copied.map_err(io("cannot write a file"))?;
            output
                .into_inner()
                .into_inner()
                .map_err(|error| error.into_error())
                .map_err(io("cannot write a file"))?;
            set_mode(&target, executable)?;
        } else {
            return Err(UpdateError::Damaged(
                "the package has an entry that is not a file or a folder",
            ));
        }
    }
    Ok(())
}

/// Accepts only relative paths of normal components starting at `Nemo.app`
/// (a leading `./` is ignored). Rejects absolute paths and `..`.
fn confined_path(path: &Path) -> Result<PathBuf, UpdateError> {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => clean.push(part),
            _ => return Err(UpdateError::Damaged("the package has an unsafe path")),
        }
    }
    if clean.components().next().map(Component::as_os_str) != Some(APP_DIR.as_ref()) {
        return Err(UpdateError::Damaged("the package has an unexpected entry"));
    }
    Ok(clean)
}

#[cfg(unix)]
fn set_mode(path: &Path, executable: bool) -> Result<(), UpdateError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if executable { 0o755 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(io("cannot set file permissions"))
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: bool) -> Result<(), UpdateError> {
    Ok(())
}

// -------------------------------------------------------------------- swap

/// Replaces `target` with `new_app` by renames: the current app moves into
/// `staging`, the new one takes its place. If the second rename fails the
/// first is undone, so `target` is never left missing. All three paths must
/// be on one volume. The previous app stays in `staging` for the caller to
/// delete.
pub fn swap_bundle(new_app: &Path, target: &Path, staging: &Path) -> Result<(), UpdateError> {
    let previous = staging.join(PREVIOUS_APP);
    fs::rename(target, &previous).map_err(io("cannot move the installed app aside"))?;
    if let Err(source) = fs::rename(new_app, target) {
        return match fs::rename(&previous, target) {
            Ok(()) => Err(UpdateError::Io {
                what: "cannot put the new app in place",
                source,
            }),
            Err(_) => Err(UpdateError::RollbackFailed),
        };
    }
    Ok(())
}

// ----------------------------------------------------------------- install

/// Start of the name of the hidden folders where updates are prepared; the
/// id of the process that made it follows.
const STAGING_PREFIX: &str = ".nemo-update-";
/// A leftover update folder in which nothing changed for this long belongs to
/// a Nemo that quit or crashed during an update (a download running in another
/// Nemo keeps writing to its own).
const STALE_STAGING_SECS: u64 = 60 * 60;

/// Name of the hidden folder next to the app where an update is prepared.
#[cfg(feature = "updater")]
fn staging_dir(bundle: &Path) -> Result<PathBuf, UpdateError> {
    let parent = bundle.parent().ok_or(UpdateError::NotWritable)?;
    Ok(parent.join(format!("{STAGING_PREFIX}{}", std::process::id())))
}

/// Removes the hidden update folders an earlier Nemo left next to `bundle`
/// when it quit or crashed in the middle of an update, so they never pile up.
/// Only folders named like ours, not symlinks, from another process and idle
/// for an hour are removed. Call it from the running `Nemo.app`: a folder kept
/// after a failed swap holds an older copy that is not needed once the app is
/// back in its place. Returns how many folders were removed; problems only
/// leave a folder for next time.
pub fn clean_stale_staging(bundle: &Path) -> usize {
    match bundle.parent() {
        Some(parent) => clean_stale_staging_in(parent, std::process::id(), SystemTime::now()),
        None => 0,
    }
}

fn clean_stale_staging_in(parent: &Path, own_pid: u32, now: SystemTime) -> usize {
    let Ok(entries) = fs::read_dir(parent) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.strip_prefix(STAGING_PREFIX)) else {
            continue;
        };
        let is_pid = !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit());
        if !is_pid || pid == own_pid.to_string() {
            continue;
        }
        // `file_type` does not follow links, so a link is never followed.
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        let idle = last_change(&path)
            .and_then(|changed| now.duration_since(changed).ok())
            .is_some_and(|age| age.as_secs() >= STALE_STAGING_SECS);
        if idle && fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// The newest modification time of `dir` and of what is inside it, two levels
/// deep: the download (`download.tar.xz`) and the extraction
/// (`unpacked/.package.tar`) write there. `None` when any of it is unreadable,
/// so an unclear folder is kept.
fn last_change(dir: &Path) -> Option<SystemTime> {
    fn newest_in(dir: &Path, depth: u8, newest: &mut SystemTime) -> Option<()> {
        for entry in fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let meta = entry.metadata().ok()?;
            *newest = (*newest).max(meta.modified().ok()?);
            if depth > 1 && meta.is_dir() {
                newest_in(&entry.path(), depth - 1, newest)?;
            }
        }
        Some(())
    }
    let mut newest = fs::symlink_metadata(dir).ok()?.modified().ok()?;
    newest_in(dir, 2, &mut newest)?;
    Some(newest)
}

/// The trusted comment the signature of the package of `tag` must carry.
fn signed_comment(tag: &str) -> String {
    format!("nemo-gui {tag} {UPDATE_ASSET}")
}

/// Creates a fresh `staging`, runs `work`, and removes `staging` whatever
/// happens, except when the swap could not restore the old app: then the old
/// app lives in `staging` and deleting it would lose it.
fn with_staging<T>(
    staging: &Path,
    work: impl FnOnce() -> Result<T, UpdateError>,
) -> Result<T, UpdateError> {
    let _ = fs::remove_dir_all(staging);
    fs::create_dir(staging).map_err(io("cannot create the update folder"))?;
    let result = work();
    if !matches!(result, Err(UpdateError::RollbackFailed)) {
        let _ = fs::remove_dir_all(staging);
    }
    result
}

/// Verifies the package at `archive` against `signature`, extracts it and swaps
/// it in for `bundle`. `staging` is the hidden folder to work in; it holds
/// `archive` when called from [`install`], and is created fresh otherwise.
fn install_staged(
    archive: &Path,
    signature: &[u8],
    tag: &str,
    key: &str,
    bundle: &Path,
    staging: &Path,
) -> Result<(), UpdateError> {
    if key.is_empty() {
        return Err(UpdateError::NoKey);
    }
    let signature = std::str::from_utf8(signature)
        .map_err(|_| UpdateError::Signature(SignatureError::Malformed))?;
    let file = File::open(archive).map_err(io("cannot read the package"))?;
    verify_signature_reader(BufReader::new(file), signature, key, &signed_comment(tag))
        .map_err(UpdateError::Signature)?;

    let unpacked = staging.join("unpacked");
    fs::create_dir(&unpacked).map_err(io("cannot create the update folder"))?;
    let file = File::open(archive).map_err(io("cannot read the package"))?;
    let new_app = extract_bundle(file, &unpacked)?;
    swap_bundle(&new_app, bundle, staging)
}

/// Installs the package in the local file `archive` (already downloaded) over
/// `bundle`: verify, extract, swap. `staging` is created and always removed.
/// Used by [`install`] after the download, and by the tests.
pub fn install_from_file(
    archive: &Path,
    signature: &[u8],
    tag: &str,
    key: &str,
    bundle: &Path,
    staging: &Path,
) -> Result<(), UpdateError> {
    with_staging(staging, || {
        install_staged(archive, signature, tag, key, bundle, staging)
    })
}

/// Looks for a newer release of the GUI. `Some` only when the latest release
/// is SemVer greater than `current_version` and has both [`UPDATE_ASSET`] and
/// its `.minisig`.
#[cfg(feature = "updater")]
pub fn check(current_version: &str) -> Result<Option<AvailableUpdate>, UpdateError> {
    use crate::net::{Agent, latest_release};

    let release = latest_release(&Agent::new())?;
    Ok(update_from_release(current_version, &release))
}

#[cfg(feature = "updater")]
fn update_from_release(
    current_version: &str,
    release: &crate::net::Release,
) -> Option<AvailableUpdate> {
    let version = newer_version(current_version, &release.tag_name)?;
    let signature_name = format!("{UPDATE_ASSET}.minisig");
    let find = |name: &str| release.assets.iter().find(|asset| asset.name == name);
    let archive = find(UPDATE_ASSET)?;
    let signature = find(&signature_name)?;
    Some(AvailableUpdate {
        version: version.to_string(),
        tag: release.tag_name.clone(),
        archive_url: archive.browser_download_url.clone(),
        signature_url: signature.browser_download_url.clone(),
        size_bytes: archive.size,
        notes: release
            .body
            .as_deref()
            .map(release_notes)
            .unwrap_or_default(),
        page_url: release.html_url.clone(),
    })
}

/// Downloads, verifies and installs `update` over `bundle`.
///
/// `progress` gets the bytes downloaded so far and the total when known;
/// `cancel` stops the download between chunks with [`UpdateError::Cancelled`].
/// Nothing is downloaded unless the folder next to `bundle` is writable. The
/// hidden update folder is removed in every case, and the installed app is
/// not touched by any error before the final swap.
#[cfg(feature = "updater")]
pub fn install(
    update: &AvailableUpdate,
    bundle: &Path,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(), UpdateError> {
    use std::sync::atomic::Ordering;

    use crate::net::{Agent, download, download_to_file};
    use crate::package::{MAX_SIGNATURE_BYTES, release_public_key};

    check_writable(bundle)?;
    clean_stale_staging(bundle);
    let key = release_public_key().ok_or(UpdateError::NoKey)?;
    let staging = staging_dir(bundle)?;
    with_staging(&staging, || {
        let agent = Agent::for_large_downloads();
        let signature = download(&agent, &update.signature_url, MAX_SIGNATURE_BYTES)?;
        let archive = staging.join("download.tar.xz");
        download_to_file(
            &agent,
            &update.archive_url,
            MAX_ARCHIVE_BYTES,
            &archive,
            progress,
            cancel,
        )?;
        if cancel.load(Ordering::Relaxed) {
            return Err(UpdateError::Cancelled);
        }
        install_staged(&archive, &signature, &update.tag, &key, bundle, &staging)
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// A scratch directory outside the repository, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "nemo-app-update-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("creates the scratch dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // --- building packages

    enum Item<'a> {
        File(&'a str, &'a [u8], u32),
        Dir(&'a str),
        Symlink(&'a str, &'a str),
        Hardlink(&'a str, &'a str),
    }

    /// Writes `name` raw into the header, so `..` and absolute paths (which
    /// the safe setters refuse) can be tested.
    fn raw_header(name: &str, kind: tar::EntryType, mode: u32, size: u64) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_mode(mode);
        header.set_size(size);
        let field = &mut header.as_old_mut().name;
        field[..name.len()].copy_from_slice(name.as_bytes());
        header
    }

    fn package(items: &[Item]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for item in items {
            match item {
                Item::File(name, data, mode) => {
                    let mut header =
                        raw_header(name, tar::EntryType::Regular, *mode, data.len() as u64);
                    header.set_cksum();
                    builder.append(&header, *data).expect("appends");
                }
                Item::Dir(name) => {
                    let mut header = raw_header(name, tar::EntryType::Directory, 0o755, 0);
                    header.set_cksum();
                    builder.append(&header, std::io::empty()).expect("appends");
                }
                Item::Symlink(name, to) | Item::Hardlink(name, to) => {
                    let kind = if matches!(item, Item::Symlink(..)) {
                        tar::EntryType::Symlink
                    } else {
                        tar::EntryType::Link
                    };
                    let mut header = raw_header(name, kind, 0o755, 0);
                    header.set_link_name(to).expect("sets the link");
                    header.set_cksum();
                    builder.append(&header, std::io::empty()).expect("appends");
                }
            }
        }
        let tar = builder.into_inner().expect("finishes the tar");
        let mut xz = Vec::new();
        lzma_rs::xz_compress(&mut Cursor::new(tar), &mut xz).expect("compresses");
        xz
    }

    fn valid_items() -> Vec<Item<'static>> {
        vec![
            Item::Dir("Nemo.app/"),
            Item::Dir("Nemo.app/Contents/"),
            Item::File("Nemo.app/Contents/Info.plist", b"<plist/>", 0o644),
            Item::File("Nemo.app/Contents/MacOS/nemo-gui", b"binary", 0o755),
            Item::File("Nemo.app/Contents/Resources/nemo.icns", b"icon", 0o644),
        ]
    }

    fn extract(items: &[Item]) -> (Scratch, Result<PathBuf, UpdateError>) {
        let scratch = Scratch::new("extract");
        let result = extract_bundle(Cursor::new(package(items)), scratch.path());
        (scratch, result)
    }

    fn assert_damaged(result: Result<PathBuf, UpdateError>) {
        let error = result.expect_err("is rejected");
        assert_eq!(error.kind(), UpdateErrorKind::Damaged, "{error}");
    }

    // --- bundle_of, versions, timing, notes

    #[test]
    fn the_bundle_is_found_only_inside_a_macos_app_folder() {
        assert_eq!(
            bundle_of(Path::new("/Applications/Nemo.app/Contents/MacOS/nemo-gui")),
            Some(PathBuf::from("/Applications/Nemo.app"))
        );
        assert_eq!(
            bundle_of(Path::new("/x/My Apps/Other.app/Contents/MacOS/any")),
            Some(PathBuf::from("/x/My Apps/Other.app"))
        );
        for not_a_bundle in [
            "/repo/target/debug/nemo-gui",
            "/Applications/Nemo/Contents/MacOS/nemo-gui",
            "/Applications/Nemo.app/Contents/Resources/nemo-gui",
            "/Applications/Nemo.app/MacOS/nemo-gui",
            "/Applications/.app/Contents/MacOS/nemo-gui",
            "nemo-gui",
            "/",
        ] {
            assert_eq!(bundle_of(Path::new(not_a_bundle)), None, "{not_a_bundle}");
        }
    }

    #[test]
    fn versions_are_compared_as_semver() {
        assert_eq!(
            newer_version("0.1.1", "v0.2.0").map(|v| v.to_string()),
            Some("0.2.0".to_owned())
        );
        assert_eq!(newer_version("0.1.10", "v0.1.9"), None);
        assert_eq!(newer_version("0.1.1", "v0.1.1"), None);
        assert_eq!(
            newer_version("0.1.1", "0.1.2").map(|v| v.to_string()),
            Some("0.1.2".into())
        );
        assert_eq!(newer_version("0.1.1", "model-ner-v1"), None);
        assert!(matches!(
            compare_versions("0.1.1", "latest"),
            Err(VersionError::Tag(_))
        ));
        assert!(matches!(
            compare_versions("nope", "v1.0.0"),
            Err(VersionError::Current)
        ));
    }

    #[test]
    fn a_check_is_due_once_a_day_when_enabled() {
        let now = 1_000_000;
        assert!(!should_check(false, None, now));
        assert!(!should_check(false, Some(0), now));
        assert!(should_check(true, None, now));
        assert!(!should_check(true, Some(now - 3_600), now));
        assert!(!should_check(
            true,
            Some(now - CHECK_INTERVAL_SECS + 1),
            now
        ));
        assert!(should_check(true, Some(now - CHECK_INTERVAL_SECS), now));
        assert!(should_check(
            true,
            Some(now - 10 * CHECK_INTERVAL_SECS),
            now
        ));
        // The clock moved back: do not wait for the future.
        assert!(should_check(true, Some(now + 5), now));
    }

    #[test]
    fn release_notes_are_plain_list_items() {
        let body = "## [0.7.0](https://github.com/example/repo/compare/v0.6.0...v0.7.0) (2026-12-12)\n\n\
### Features\n\n\
* **gui:** update Nemo from inside the app ([#61](https://github.com/example/repo/issues/61)) ([a1b2c3d](https://github.com/example/repo/commit/a1b2c3d4e5f6))\n\
* keep the original format of `.pdf` outputs (#55)\n\
  - nested __detail__ with a [link](https://example.com/x) inside\n\
* **   **\n\
* a fourth note\n\n\
### Bug Fixes\n\n\
* hidden by the limit\n";
        assert_eq!(
            release_notes(body),
            vec![
                "gui: update Nemo from inside the app".to_owned(),
                "keep the original format of .pdf outputs".to_owned(),
                "nested detail with a link inside".to_owned(),
            ]
        );
        assert!(release_notes("No list here.\n\n**Bold** only").is_empty());
        assert_eq!(release_notes("- (#12)\n- real"), vec!["real".to_owned()]);
    }

    // --- extraction

    #[test]
    fn a_valid_bundle_is_extracted_keeping_the_executable_bit() {
        let (scratch, result) = extract(&valid_items());
        let app = result.expect("extracts");
        assert_eq!(app, scratch.path().join("Nemo.app"));
        assert_eq!(
            fs::read(app.join("Contents/MacOS/nemo-gui")).expect("reads"),
            b"binary"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &str| {
                fs::metadata(app.join(p))
                    .expect("stat")
                    .permissions()
                    .mode()
                    & 0o777
            };
            assert_eq!(mode("Contents/MacOS/nemo-gui"), 0o755);
            assert_eq!(mode("Contents/Info.plist"), 0o644);
        }
    }

    #[test]
    fn files_without_folder_entries_and_a_dot_prefix_are_accepted() {
        let (_scratch, result) = extract(&[
            Item::File("./Nemo.app/Contents/Info.plist", b"<plist/>", 0o644),
            Item::File("./Nemo.app/Contents/MacOS/nemo-gui", b"binary", 0o755),
        ]);
        assert!(result.is_ok());
    }

    #[test]
    fn an_absolute_path_rejects_the_package() {
        let mut items = valid_items();
        items.push(Item::File("/tmp/nemo-evil", b"x", 0o644));
        assert_damaged(extract(&items).1);
    }

    #[test]
    fn a_parent_component_rejects_the_package() {
        let mut items = valid_items();
        items.push(Item::File("Nemo.app/../escape", b"x", 0o644));
        let (scratch, result) = extract(&items);
        assert_damaged(result);
        assert!(!scratch.path().join("escape").exists());
    }

    #[test]
    fn links_reject_the_package() {
        for link in [
            Item::Symlink("Nemo.app/Contents/link", "/etc"),
            Item::Hardlink("Nemo.app/Contents/link", "Nemo.app/Contents/Info.plist"),
        ] {
            let mut items = valid_items();
            items.push(link);
            assert_damaged(extract(&items).1);
        }
    }

    #[test]
    fn an_entry_outside_the_app_rejects_the_package() {
        let mut items = valid_items();
        items.push(Item::File("Other.app/file", b"x", 0o644));
        assert_damaged(extract(&items).1);
        assert_damaged(extract(&[Item::File("Nemo.app", b"x", 0o644)]).1);
    }

    #[test]
    fn missing_required_files_reject_the_package() {
        assert_damaged(
            extract(&[Item::File(
                "Nemo.app/Contents/Info.plist",
                b"<plist/>",
                0o644,
            )])
            .1,
        );
        assert_damaged(extract(&[Item::File("Nemo.app/Contents/MacOS/nemo-gui", b"b", 0o755)]).1);
    }

    #[test]
    fn oversized_and_malformed_packages_are_rejected() {
        let scratch = Scratch::new("limits");
        let bytes = package(&valid_items());
        assert_damaged(extract_bundle_limited(
            Cursor::new(bytes.clone()),
            scratch.path(),
            1024,
            MAX_ENTRIES,
        ));
        let scratch = Scratch::new("entries");
        assert_damaged(extract_bundle_limited(
            Cursor::new(bytes),
            scratch.path(),
            MAX_UNPACKED_BYTES,
            2,
        ));
        let scratch = Scratch::new("garbage");
        assert_damaged(extract_bundle(
            Cursor::new(b"not an archive".to_vec()),
            scratch.path(),
        ));
    }

    // --- writability and swap

    #[test]
    fn writability_is_probed_without_leaving_anything() {
        let scratch = Scratch::new("writable");
        let bundle = scratch.path().join("Nemo.app");
        assert!(check_writable(&bundle).is_ok());
        assert_eq!(fs::read_dir(scratch.path()).expect("lists").count(), 0);
        let missing = scratch.path().join("absent/Nemo.app");
        let error = check_writable(&missing).expect_err("cannot write");
        assert_eq!(error.kind(), UpdateErrorKind::NotWritable);
    }

    fn app_with(dir: &Path, marker: &str) -> PathBuf {
        let app = dir.join("Nemo.app");
        fs::create_dir_all(app.join("Contents")).expect("creates the app");
        fs::write(app.join("Contents/marker"), marker).expect("writes");
        app
    }

    #[test]
    fn the_swap_puts_the_new_app_in_place_and_keeps_the_old_one_aside() {
        let scratch = Scratch::new("swap");
        let installed = app_with(&scratch.path().join("apps"), "old");
        let staging = scratch.path().join("apps/.staging");
        fs::create_dir_all(&staging).expect("creates staging");
        let new_app = app_with(&staging.join("unpacked"), "new");
        swap_bundle(&new_app, &installed, &staging).expect("swaps");
        assert_eq!(
            fs::read_to_string(installed.join("Contents/marker")).expect("reads"),
            "new"
        );
        assert_eq!(
            fs::read_to_string(staging.join("previous.app/Contents/marker")).expect("reads"),
            "old"
        );
    }

    #[test]
    fn a_failed_second_rename_restores_the_installed_app() {
        let scratch = Scratch::new("rollback");
        let installed = app_with(scratch.path(), "old");
        let staging = scratch.path().join(".staging");
        fs::create_dir_all(&staging).expect("creates staging");
        let missing = staging.join("unpacked/Nemo.app");
        assert!(swap_bundle(&missing, &installed, &staging).is_err());
        assert_eq!(
            fs::read_to_string(installed.join("Contents/marker")).expect("reads"),
            "old"
        );
        assert!(!staging.join("previous.app").exists());
    }

    // --- signed install from a file

    const TAG: &str = "v0.9.0";

    struct Signed {
        scratch: Scratch,
        keys: minisign::KeyPair,
        archive: PathBuf,
        bundle: PathBuf,
    }

    fn sign(keys: &minisign::KeyPair, data: &[u8], comment: &str) -> String {
        minisign::sign(
            Some(&keys.pk),
            &keys.sk,
            Cursor::new(data),
            Some(comment),
            None,
        )
        .expect("signs")
        .into_string()
    }

    fn signed() -> Signed {
        let scratch = Scratch::new("install");
        let archive = scratch.path().join("download.tar.xz");
        fs::write(&archive, package(&valid_items())).expect("writes the package");
        let bundle = app_with(&scratch.path().join("apps"), "old");
        Signed {
            scratch,
            keys: minisign::KeyPair::generate_unencrypted_keypair().expect("keypair"),
            archive,
            bundle,
        }
    }

    fn install_with(s: &Signed, signature: &str, key: &str) -> Result<(), UpdateError> {
        let staging = s.scratch.path().join("apps/.nemo-update-test");
        install_from_file(
            &s.archive,
            signature.as_bytes(),
            TAG,
            key,
            &s.bundle,
            &staging,
        )
    }

    fn assert_untouched(s: &Signed) {
        assert_eq!(
            fs::read_to_string(s.bundle.join("Contents/marker")).expect("reads"),
            "old"
        );
        let apps = s.scratch.path().join("apps");
        let names: Vec<_> = fs::read_dir(apps)
            .expect("lists")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(
            names,
            vec![std::ffi::OsString::from("Nemo.app")],
            "staging removed"
        );
    }

    #[test]
    fn a_package_signed_for_this_release_is_installed() {
        let s = signed();
        let data = fs::read(&s.archive).expect("reads");
        let signature = sign(&s.keys, &data, &signed_comment(TAG));
        install_with(&s, &signature, &s.keys.pk.to_base64()).expect("installs");
        assert_eq!(
            fs::read(s.bundle.join("Contents/MacOS/nemo-gui")).expect("reads"),
            b"binary"
        );
        let names = fs::read_dir(s.scratch.path().join("apps"))
            .expect("lists")
            .count();
        assert_eq!(names, 1, "the staging folder is removed");
    }

    #[test]
    fn a_signature_with_another_comment_is_refused_and_nothing_changes() {
        let s = signed();
        let data = fs::read(&s.archive).expect("reads");
        let signature = sign(&s.keys, &data, &format!("nemo-cli {TAG} {UPDATE_ASSET}"));
        let error = install_with(&s, &signature, &s.keys.pk.to_base64()).expect_err("refused");
        assert_eq!(error.kind(), UpdateErrorKind::Damaged);
        assert_untouched(&s);
    }

    #[test]
    fn a_comment_for_another_tag_or_file_is_refused() {
        let s = signed();
        let data = fs::read(&s.archive).expect("reads");
        for comment in [
            format!("nemo-gui v0.8.0 {UPDATE_ASSET}"),
            format!("nemo-gui {TAG} nemo-gui-aarch64-apple-darwin.dmg"),
        ] {
            let signature = sign(&s.keys, &data, &comment);
            assert!(install_with(&s, &signature, &s.keys.pk.to_base64()).is_err());
            assert_untouched(&s);
        }
    }

    #[test]
    fn a_tampered_package_is_refused_and_nothing_changes() {
        let s = signed();
        let data = fs::read(&s.archive).expect("reads");
        let signature = sign(&s.keys, &data, &signed_comment(TAG));
        let mut tampered = data;
        tampered.push(0);
        fs::write(&s.archive, tampered).expect("writes");
        let error = install_with(&s, &signature, &s.keys.pk.to_base64()).expect_err("refused");
        assert_eq!(error.kind(), UpdateErrorKind::Damaged);
        assert_untouched(&s);
    }

    #[test]
    fn a_signature_from_another_key_is_refused() {
        let s = signed();
        let other = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        let data = fs::read(&s.archive).expect("reads");
        let signature = sign(&other, &data, &signed_comment(TAG));
        assert!(install_with(&s, &signature, &s.keys.pk.to_base64()).is_err());
        assert_untouched(&s);
        assert!(matches!(
            install_with(&s, &signature, "").expect_err("no key"),
            UpdateError::NoKey
        ));
        assert_untouched(&s);
    }

    #[test]
    fn a_signed_but_unsafe_package_leaves_the_app_untouched() {
        let s = signed();
        let mut items = valid_items();
        items.push(Item::Symlink("Nemo.app/Contents/link", "/etc"));
        fs::write(&s.archive, package(&items)).expect("writes");
        let data = fs::read(&s.archive).expect("reads");
        let signature = sign(&s.keys, &data, &signed_comment(TAG));
        let error = install_with(&s, &signature, &s.keys.pk.to_base64()).expect_err("rejected");
        assert_eq!(error.kind(), UpdateErrorKind::Damaged);
        assert_untouched(&s);
    }

    #[test]
    fn errors_map_to_their_kind() {
        assert_eq!(UpdateError::Cancelled.kind(), UpdateErrorKind::Cancelled);
        assert_eq!(
            UpdateError::NotWritable.kind(),
            UpdateErrorKind::NotWritable
        );
        assert_eq!(
            UpdateError::Signature(SignatureError::Mismatch).kind(),
            UpdateErrorKind::Damaged
        );
        assert_eq!(
            UpdateError::Io {
                what: "x",
                source: std::io::ErrorKind::PermissionDenied.into()
            }
            .kind(),
            UpdateErrorKind::NotWritable
        );
        assert_eq!(UpdateError::NoKey.kind(), UpdateErrorKind::Other);
        assert_eq!(
            UpdateError::Io {
                what: "x",
                source: std::io::ErrorKind::StorageFull.into()
            }
            .kind(),
            UpdateErrorKind::NoSpace
        );
        assert_eq!(
            UpdateError::Io {
                what: "x",
                source: std::io::ErrorKind::QuotaExceeded.into()
            }
            .kind(),
            UpdateErrorKind::NoSpace
        );
        assert_eq!(
            UpdateError::RollbackFailed.kind(),
            UpdateErrorKind::RollbackFailed
        );
    }

    // --- leftover update folders

    #[test]
    fn update_folders_left_by_another_nemo_are_removed_once_idle() {
        let scratch = Scratch::new("stale");
        let apps = scratch.path();
        let installed = app_with(apps, "current");
        let left = apps.join(".nemo-update-41");
        fs::create_dir_all(left.join("unpacked")).expect("creates");
        fs::write(left.join("download.tar.xz"), b"partial").expect("writes");
        let own = apps.join(".nemo-update-7");
        fs::create_dir_all(&own).expect("creates");

        let soon = SystemTime::now();
        assert_eq!(
            clean_stale_staging_in(apps, 7, soon),
            0,
            "recent folders stay"
        );
        assert!(left.exists());

        let later = soon + std::time::Duration::from_secs(STALE_STAGING_SECS + 1);
        assert_eq!(clean_stale_staging_in(apps, 7, later), 1);
        assert!(!left.exists());
        assert!(own.exists(), "the folder of this process stays");
        assert_eq!(
            fs::read_to_string(installed.join("Contents/marker")).expect("reads"),
            "current"
        );
    }

    #[test]
    fn only_update_folders_are_cleaned() {
        let scratch = Scratch::new("stale-names");
        let apps = scratch.path();
        let outside = scratch.path().join("outside");
        fs::create_dir_all(&outside).expect("creates");
        fs::write(outside.join("keep"), b"keep").expect("writes");
        for name in [
            ".nemo-update-",
            ".nemo-update-abc",
            ".nemo-update-1x",
            "nemo-update-3",
        ] {
            fs::create_dir_all(apps.join(name)).expect("creates");
        }
        fs::write(apps.join(".nemo-update-5"), b"a file").expect("writes");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, apps.join(".nemo-update-6")).expect("links");

        let later = SystemTime::now() + std::time::Duration::from_secs(STALE_STAGING_SECS + 1);
        assert_eq!(clean_stale_staging_in(apps, 1, later), 0);
        for name in [
            ".nemo-update-",
            ".nemo-update-abc",
            ".nemo-update-1x",
            "nemo-update-3",
        ] {
            assert!(apps.join(name).is_dir(), "{name} stays");
        }
        assert!(apps.join(".nemo-update-5").is_file());
        assert_eq!(fs::read(outside.join("keep")).expect("reads"), b"keep");
    }

    #[test]
    fn a_missing_folder_cleans_nothing() {
        let scratch = Scratch::new("stale-missing");
        assert_eq!(
            clean_stale_staging(&scratch.path().join("absent/Nemo.app")),
            0
        );
    }

    #[cfg(feature = "updater")]
    mod network_free {
        use super::*;
        use crate::net::{Asset, Release};

        fn release(tag: &str, assets: &[&str]) -> Release {
            Release {
                tag_name: tag.to_owned(),
                draft: false,
                prerelease: false,
                body: Some("* first note\n* second note".to_owned()),
                html_url: "https://example.com/release".to_owned(),
                assets: assets
                    .iter()
                    .map(|name| Asset {
                        name: (*name).to_owned(),
                        browser_download_url: format!("https://example.com/{name}"),
                        size: 42,
                    })
                    .collect(),
            }
        }

        #[test]
        fn an_update_needs_a_newer_version_and_both_assets() {
            let both = [
                UPDATE_ASSET,
                "nemo-gui-aarch64-apple-darwin.app.tar.xz.minisig",
            ];
            let update = update_from_release("0.1.0", &release("v0.2.0", &both)).expect("update");
            assert_eq!(update.version, "0.2.0");
            assert_eq!(update.tag, "v0.2.0");
            assert_eq!(update.size_bytes, 42);
            assert_eq!(update.notes, vec!["first note", "second note"]);
            assert_eq!(update.page_url, "https://example.com/release");
            assert!(update.signature_url.ends_with(".minisig"));
            assert!(update_from_release("0.2.0", &release("v0.2.0", &both)).is_none());
            assert!(update_from_release("0.1.0", &release("v0.2.0", &both[..1])).is_none());
            assert!(update_from_release("0.1.0", &release("v0.2.0", &both[1..])).is_none());
        }
    }
}
