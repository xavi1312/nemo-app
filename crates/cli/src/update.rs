//! `nemo update`: replace the running executable with the latest release.
//!
//! This module holds the only code in nemo that opens network connections,
//! and it only runs when the user asks for it: `nemo update` here, and the
//! release requests of `nemo model install` and `nemo model status --check`
//! (see `crate::model`). `nemo update` sends one request for the latest
//! release metadata and downloads two files (the archive for this platform
//! and its minisign signature); it never sends document or system data, and
//! it never touches the NER model.
//!
//! The archive is installed only after its signature checks out against the
//! public key embedded at build time. If the executable was installed by a
//! package manager, the user is told to update with that manager instead.

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use serde::Deserialize;

use crate::package::{LimitedWriter, MAX_SIGNATURE_BYTES, SignatureError, verify_signature};

/// Repository whose GitHub Releases are checked.
const REPOSITORY: &str = "xavi1312/nemo-app";
/// Package name used in the release archive names.
const PACKAGE: &str = "nemo-cli";
/// Largest archive accepted.
const MAX_ARCHIVE_BYTES: u64 = 100 * 1024 * 1024;
/// Largest decompressed executable accepted.
const MAX_BINARY_BYTES: u64 = 200 * 1024 * 1024;
/// Largest release metadata response accepted.
const MAX_METADATA_BYTES: u64 = 1024 * 1024;
/// Largest release list page accepted (100 releases with their assets).
#[cfg(feature = "ner")]
const MAX_RELEASE_LIST_BYTES: u64 = 16 * 1024 * 1024;
/// Releases per page of the release list, the most GitHub allows.
#[cfg(feature = "ner")]
const RELEASES_PER_PAGE: usize = 100;
/// Pages of the release list read at most (1,000 releases).
#[cfg(feature = "ner")]
const MAX_RELEASE_PAGES: usize = 10;
/// Longest wait for more data during a large download. A slow but steady
/// download never hits it; a stalled one fails instead of hanging.
#[cfg(feature = "ner")]
const STALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Time allowed to open a connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Time allowed for a whole request, long enough for a slow archive download.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Target triple this executable was built for.
const TARGET: &str = env!("NEMO_TARGET");
/// Base64 minisign public key that signs releases (empty if the build had none).
pub(crate) const RELEASE_PUBLIC_KEY: &str = env!("NEMO_RELEASE_PUBLIC_KEY");

pub fn run(check_only: bool) -> ExitCode {
    match execute(check_only) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("nemo: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn execute(check_only: bool) -> anyhow::Result<()> {
    let current = env!("CARGO_PKG_VERSION");
    let agent = agent();
    let release = latest_release(&agent)?;
    let Some(latest) = newer_version(current, &release.tag_name)? else {
        println!("nemo {current} is up to date.");
        return Ok(());
    };
    println!("A new version is available: {current} → {latest}.");
    if check_only {
        println!("Run `nemo update` to install it.");
        return Ok(());
    }

    let exe = std::env::current_exe().context("cannot find the running executable")?;
    let exe = exe.canonicalize().unwrap_or(exe);
    if let Some(manager) = managed_by(&exe) {
        println!(
            "This copy was installed with {}; update it with:\n  {}",
            manager.name(),
            manager.command()
        );
        return Ok(());
    }
    if RELEASE_PUBLIC_KEY.is_empty() {
        bail!(
            "this build has no release signing key, so it cannot verify updates; download the new version from https://github.com/{REPOSITORY}/releases"
        );
    }

    let name = archive_name(TARGET)?;
    let archive_url = asset_url(&release, &name)?;
    let signature_url = asset_url(&release, &format!("{name}.minisig"))
        .context("the release has no signature yet; try again in a few minutes")?;
    let archive = download(&agent, archive_url, MAX_ARCHIVE_BYTES)?;
    let signature = download(&agent, signature_url, MAX_SIGNATURE_BYTES)?;
    let signature =
        String::from_utf8(signature).map_err(|_| anyhow!("the signature file is not text"))?;
    verify(
        &archive,
        &signature,
        RELEASE_PUBLIC_KEY,
        &signed_comment(&release.tag_name, &name),
    )?;

    let binary = extract_binary(&name, &archive)?;
    replace_executable(&exe, &binary)?;
    println!("Updated nemo to {latest}.");
    Ok(())
}

/// A package manager that owns the installed executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Manager {
    Winget,
    Homebrew,
}

impl Manager {
    fn name(self) -> &'static str {
        match self {
            Self::Winget => "winget",
            Self::Homebrew => "Homebrew",
        }
    }

    fn command(self) -> &'static str {
        match self {
            Self::Winget => "winget upgrade xavi1312.nemo",
            Self::Homebrew => "brew upgrade nemo",
        }
    }
}

/// Recognises executables installed by winget (a portable package under
/// `…\WinGet\Packages`, user or machine scope) or by Homebrew, so they are not
/// replaced behind the manager's back.
fn managed_by(exe: &Path) -> Option<Manager> {
    let path = exe.to_string_lossy().replace('\\', "/").to_lowercase();
    if path.contains("/winget/packages/") {
        Some(Manager::Winget)
    } else if path.contains("/cellar/")
        || path.contains("/homebrew/")
        || path.contains("/linuxbrew/")
    {
        Some(Manager::Homebrew)
    } else {
        None
    }
}

/// The latest version if it is newer than `current`; `None` when up to date.
fn newer_version(current: &str, latest_tag: &str) -> anyhow::Result<Option<semver::Version>> {
    let current = semver::Version::parse(current).context("invalid current version")?;
    let latest = semver::Version::parse(latest_tag.trim_start_matches('v'))
        .with_context(|| format!("the latest release tag {latest_tag:?} is not a version"))?;
    Ok((latest > current).then_some(latest))
}

/// The release archive for `target`, as named by cargo-dist.
fn archive_name(target: &str) -> anyhow::Result<String> {
    if target.is_empty() {
        bail!("unknown platform");
    }
    let extension = if target.contains("windows") {
        "zip"
    } else {
        "tar.xz"
    };
    Ok(format!("{PACKAGE}-{target}.{extension}"))
}

/// Trusted comment each release signature must carry: it binds the signature
/// to one release and one archive, so an older signed archive cannot be
/// passed off as the latest one. The signing job uses the same format.
fn signed_comment(tag: &str, archive: &str) -> String {
    format!("{PACKAGE} {tag} {archive}")
}

/// Checks `data` against a minisign signature made with `public_key_base64`.
fn verify(
    data: &[u8],
    signature: &str,
    public_key_base64: &str,
    expected_comment: &str,
) -> anyhow::Result<()> {
    verify_signature(data, signature, public_key_base64, expected_comment).map_err(|error| {
        anyhow!(match error {
            SignatureError::InvalidKey => "the embedded release key is invalid",
            SignatureError::Malformed => "the release signature is malformed",
            SignatureError::Mismatch =>
                "the release signature does not match; the download was not installed",
            SignatureError::OtherRelease =>
                "the signature belongs to another release; the download was not installed",
            SignatureError::Unreadable => "cannot read the download",
        })
    })
}

/// Takes the `nemo` executable out of a release archive.
fn extract_binary(archive_name: &str, archive: &[u8]) -> anyhow::Result<Vec<u8>> {
    let wanted = if archive_name.ends_with(".zip") {
        "nemo.exe"
    } else {
        "nemo"
    };
    if archive_name.ends_with(".zip") {
        let mut zip =
            zip::ZipArchive::new(Cursor::new(archive)).context("the archive is not a valid zip")?;
        for index in 0..zip.len() {
            let entry = zip.by_index(index).context("cannot read the archive")?;
            if file_name(&entry.name().map(|n| n.into_owned()).unwrap_or_default()) == wanted {
                return read_limited(entry);
            }
        }
    } else {
        let mut tar_bytes = LimitedWriter::new(Vec::new(), MAX_BINARY_BYTES);
        lzma_rs::xz_decompress(&mut Cursor::new(archive), &mut tar_bytes)
            .map_err(|_| anyhow!("the archive is not a valid .tar.xz"))?;
        let mut tar = tar::Archive::new(Cursor::new(tar_bytes.into_inner()));
        for entry in tar.entries().context("cannot read the archive")? {
            let entry = entry.context("cannot read the archive")?;
            let path = entry
                .path()
                .context("cannot read the archive")?
                .to_string_lossy()
                .into_owned();
            if file_name(&path) == wanted {
                return read_limited(entry);
            }
        }
    }
    bail!("the archive does not contain {wanted}")
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn read_limited(reader: impl Read) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_BINARY_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("cannot read the executable from the archive")?;
    if bytes.len() as u64 > MAX_BINARY_BYTES {
        bail!("the executable in the archive is too large");
    }
    Ok(bytes)
}

/// Writes the new executable next to the current one and swaps them.
fn replace_executable(exe: &Path, binary: &[u8]) -> anyhow::Result<()> {
    let dir = exe.parent().unwrap_or_else(|| Path::new("."));
    let tmp: PathBuf = dir.join(format!(".nemo-update-{}", std::process::id()));
    let result = (|| -> anyhow::Result<()> {
        std::fs::write(&tmp, binary)
            .context("cannot write the new executable (do you have permission?)")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
                .context("cannot make the new executable runnable")?;
        }
        self_replace::self_replace(&tmp).context("cannot replace the running executable")?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&tmp);
    result
}

/// A GitHub release, with the fields nemo reads.
#[derive(Debug, Deserialize)]
pub(crate) struct Release {
    pub(crate) tag_name: String,
    // Read only by `nemo model`, which needs the `ner` feature.
    #[cfg_attr(not(feature = "ner"), allow(dead_code))]
    #[serde(default)]
    pub(crate) draft: bool,
    #[cfg_attr(not(feature = "ner"), allow(dead_code))]
    #[serde(default)]
    pub(crate) prerelease: bool,
    pub(crate) assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Asset {
    pub(crate) name: String,
    pub(crate) browser_download_url: String,
}

pub(crate) fn asset_url<'a>(release: &'a Release, name: &str) -> anyhow::Result<&'a str> {
    release
        .assets
        .iter()
        .find(|a| a.name == name)
        .map(|a| a.browser_download_url.as_str())
        .ok_or_else(|| anyhow!("the latest release has no {name}"))
}

pub(crate) fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_global(Some(REQUEST_TIMEOUT))
        .user_agent(concat!("nemo/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn latest_release(agent: &ureq::Agent) -> anyhow::Result<Release> {
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
    let body =
        download(agent, &url, MAX_METADATA_BYTES).context("cannot check the latest release")?;
    serde_json::from_slice(&body).context("unexpected response from GitHub")
}

/// The releases of the repository (the CLI and the model packages share
/// it), newest first. Follows the pages of the list, up to 1,000 releases,
/// until `enough` says the releases read so far suffice, so a common check
/// costs one request of the hourly GitHub allowance.
#[cfg(feature = "ner")]
pub(crate) fn list_releases(
    agent: &ureq::Agent,
    enough: impl Fn(&[Release]) -> bool,
) -> anyhow::Result<Vec<Release>> {
    collect_pages(
        |page| {
            let url = format!(
                "https://api.github.com/repos/{REPOSITORY}/releases?per_page={RELEASES_PER_PAGE}&page={page}"
            );
            let body = download(agent, &url, MAX_RELEASE_LIST_BYTES)
                .context("cannot list the releases")?;
            serde_json::from_slice(&body).context("unexpected response from GitHub")
        },
        enough,
    )
}

/// Reads pages from `fetch` (numbered from 1) until a short page, `enough`,
/// or [`MAX_RELEASE_PAGES`].
#[cfg(feature = "ner")]
fn collect_pages(
    mut fetch: impl FnMut(usize) -> anyhow::Result<Vec<Release>>,
    enough: impl Fn(&[Release]) -> bool,
) -> anyhow::Result<Vec<Release>> {
    let mut releases = Vec::new();
    for page in 1..=MAX_RELEASE_PAGES {
        let batch = fetch(page)?;
        let last = batch.len() < RELEASES_PER_PAGE;
        releases.extend(batch);
        if last || enough(&releases) {
            break;
        }
    }
    Ok(releases)
}

/// An agent for downloads too large for a fixed overall deadline (the NER
/// model): it gives up only when the connection stalls.
#[cfg(feature = "ner")]
pub(crate) fn large_download_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(STALL_TIMEOUT))
        .user_agent(concat!("nemo/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Downloads `url` over HTTPS straight into the file `path`, refusing bodies
/// larger than `limit` bytes.
#[cfg(feature = "ner")]
pub(crate) fn download_to_file(
    agent: &ureq::Agent,
    url: &str,
    limit: u64,
    path: &Path,
) -> anyhow::Result<()> {
    let mut response = get(agent, url)?;
    let file =
        std::fs::File::create(path).with_context(|| format!("cannot create {}", path.display()))?;
    let mut file = std::io::BufWriter::new(file);
    let copied = std::io::copy(
        &mut response.body_mut().as_reader().take(limit + 1),
        &mut file,
    )
    .with_context(|| format!("cannot download {url}"))?;
    if copied > limit {
        bail!("the download from {url} is larger than expected");
    }
    file.into_inner()
        .map_err(|error| error.into_error())
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

/// Downloads `url` over HTTPS, refusing bodies larger than `limit` bytes.
pub(crate) fn download(agent: &ureq::Agent, url: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
    let mut response = get(agent, url)?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("cannot download {url}"))?;
    if bytes.len() as u64 > limit {
        bail!("the download from {url} is larger than expected");
    }
    Ok(bytes)
}

/// Starts a GET request, refusing anything but HTTPS.
fn get(agent: &ureq::Agent, url: &str) -> anyhow::Result<ureq::http::Response<ureq::Body>> {
    if !url.starts_with("https://") {
        bail!("refusing to download over an insecure connection");
    }
    agent
        .get(url)
        .call()
        .with_context(|| format!("cannot download {url}"))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn keypair() -> minisign::KeyPair {
        minisign::KeyPair::generate_unencrypted_keypair().expect("keypair")
    }

    const COMMENT: &str = "nemo-cli v9.9.9 nemo-cli-x86_64-unknown-linux-gnu.tar.xz";

    fn sign(keys: &minisign::KeyPair, data: &[u8]) -> String {
        sign_with_comment(keys, data, COMMENT)
    }

    fn sign_with_comment(keys: &minisign::KeyPair, data: &[u8], comment: &str) -> String {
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

    #[test]
    fn a_valid_signature_is_accepted() {
        let keys = keypair();
        let data = b"release archive";
        assert!(verify(data, &sign(&keys, data), &keys.pk.to_base64(), COMMENT).is_ok());
    }

    #[test]
    fn a_tampered_archive_is_rejected() {
        let keys = keypair();
        let signature = sign(&keys, b"release archive");
        let err = verify(
            b"release archive!",
            &signature,
            &keys.pk.to_base64(),
            COMMENT,
        )
        .expect_err("rejected");
        assert!(err.to_string().contains("does not match"), "{err}");
    }

    #[test]
    fn a_signature_from_another_key_is_rejected() {
        let signer = keypair();
        let data = b"release archive";
        assert!(
            verify(
                data,
                &sign(&signer, data),
                &keypair().pk.to_base64(),
                COMMENT
            )
            .is_err()
        );
    }

    #[test]
    fn a_signature_made_by_the_minisign_cli_is_accepted() {
        // Made with `minisign -S -t "<comment>"` (the command the release
        // workflow runs) and a throwaway key whose secret half was discarded.
        let public_key = include_str!("../tests/fixtures/update/test-key.pub");
        let public_key = public_key.lines().nth(1).expect("key line");
        let signature = include_str!("../tests/fixtures/update/cli-signature.minisig");
        assert!(verify(b"fake", signature, public_key, COMMENT).is_ok());
        assert!(verify(b"fake!", signature, public_key, COMMENT).is_err());
    }

    #[test]
    fn a_signature_for_another_release_is_rejected() {
        // A validly signed older archive must not be accepted as the latest one.
        let keys = keypair();
        let data = b"release archive";
        let old = sign_with_comment(
            &keys,
            data,
            "nemo-cli v0.1.0 nemo-cli-x86_64-unknown-linux-gnu.tar.xz",
        );
        let err = verify(data, &old, &keys.pk.to_base64(), COMMENT).expect_err("rejected");
        assert!(err.to_string().contains("another release"), "{err}");
    }

    #[test]
    fn the_expected_comment_names_the_tag_and_the_archive() {
        assert_eq!(
            signed_comment("v9.9.9", "nemo-cli-x86_64-unknown-linux-gnu.tar.xz"),
            COMMENT
        );
    }

    #[test]
    fn garbage_signatures_and_keys_are_rejected() {
        let keys = keypair();
        assert!(verify(b"x", "not a signature", &keys.pk.to_base64(), COMMENT).is_err());
        assert!(verify(b"x", &sign(&keys, b"x"), "not a key", COMMENT).is_err());
    }

    #[test]
    fn versions_are_compared_as_semver() {
        assert_eq!(
            newer_version("0.1.1", "v0.2.0")
                .expect("ok")
                .map(|v| v.to_string()),
            Some("0.2.0".into())
        );
        assert_eq!(newer_version("0.1.10", "v0.1.9").expect("ok"), None);
        assert_eq!(newer_version("0.1.1", "v0.1.1").expect("ok"), None);
        assert!(newer_version("0.1.1", "latest").is_err());
    }

    #[test]
    fn archive_names_follow_cargo_dist() {
        assert_eq!(
            archive_name("aarch64-apple-darwin").expect("ok"),
            "nemo-cli-aarch64-apple-darwin.tar.xz"
        );
        assert_eq!(
            archive_name("x86_64-pc-windows-msvc").expect("ok"),
            "nemo-cli-x86_64-pc-windows-msvc.zip"
        );
        assert!(archive_name("").is_err());
    }

    #[cfg(feature = "ner")]
    fn releases(count: usize, model_at: Option<usize>) -> Vec<Release> {
        (0..count)
            .map(|index| Release {
                tag_name: if Some(index) == model_at {
                    "model-ner-v1".to_owned()
                } else {
                    format!("v0.{index}.0")
                },
                draft: false,
                prerelease: false,
                assets: Vec::new(),
            })
            .collect()
    }

    #[cfg(feature = "ner")]
    #[test]
    fn release_pages_are_read_until_a_short_page() {
        let mut asked = Vec::new();
        let all = collect_pages(
            |page| {
                asked.push(page);
                Ok(releases(if page < 3 { RELEASES_PER_PAGE } else { 7 }, None))
            },
            |_| false,
        )
        .expect("pages");
        assert_eq!(asked, [1, 2, 3]);
        assert_eq!(all.len(), 2 * RELEASES_PER_PAGE + 7);
    }

    #[cfg(feature = "ner")]
    #[test]
    fn release_pages_stop_when_enough_is_found_or_at_the_cap() {
        let mut asked = Vec::new();
        let enough = |all: &[Release]| all.iter().any(|r| r.tag_name.starts_with("model-"));
        collect_pages(
            |page| {
                asked.push(page);
                Ok(releases(RELEASES_PER_PAGE, (page == 2).then_some(5)))
            },
            enough,
        )
        .expect("pages");
        assert_eq!(asked, [1, 2]);

        let mut pages = 0;
        let all = collect_pages(
            |_| {
                pages += 1;
                Ok(releases(RELEASES_PER_PAGE, None))
            },
            |_| false,
        )
        .expect("pages");
        assert_eq!(pages, MAX_RELEASE_PAGES);
        assert_eq!(all.len(), MAX_RELEASE_PAGES * RELEASES_PER_PAGE);

        assert!(collect_pages(|_| Err(anyhow!("offline")), |_| false).is_err());
    }

    #[test]
    fn package_manager_installs_are_recognised() {
        assert_eq!(
            managed_by(Path::new(
                r"C:\Users\ana\AppData\Local\Microsoft\WinGet\Packages\xavi1312.nemo\nemo.exe"
            )),
            Some(Manager::Winget)
        );
        assert_eq!(
            managed_by(Path::new(
                r"C:\Program Files\WinGet\Packages\xavi1312.nemo_Microsoft.Winget.Source_8wekyb3d8bbwe\nemo.exe"
            )),
            Some(Manager::Winget)
        );
        // Anything else in Program Files was not installed by winget.
        assert_eq!(
            managed_by(Path::new(r"C:\Program Files\nemo\bin\nemo.exe")),
            None
        );
        assert_eq!(
            managed_by(Path::new("/opt/homebrew/Cellar/nemo/0.1.1/bin/nemo")),
            Some(Manager::Homebrew)
        );
        assert_eq!(managed_by(Path::new("/Users/ana/.cargo/bin/nemo")), None);
    }

    #[test]
    fn the_executable_is_extracted_from_a_tar_xz() {
        let mut tar = tar::Builder::new(Vec::new());
        for (name, content) in [
            ("nemo-cli-x/README.md", &b"readme"[..]),
            ("nemo-cli-x/nemo", b"binary"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, name, content).expect("append");
        }
        let tar = tar.into_inner().expect("tar");
        let mut xz = Vec::new();
        lzma_rs::xz_compress(&mut Cursor::new(tar), &mut xz).expect("xz");
        assert_eq!(
            extract_binary("nemo-cli-x.tar.xz", &xz).expect("extracts"),
            b"binary"
        );
    }

    #[test]
    fn the_executable_is_extracted_from_a_zip() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(
            "nemo-cli-x/nemo.exe",
            zip::write::SimpleFileOptions::default(),
        )
        .expect("start");
        zip.write_all(b"windows binary").expect("write");
        let bytes = zip.finish().expect("finish").into_inner();
        assert_eq!(
            extract_binary("nemo-cli-x.zip", &bytes).expect("extracts"),
            b"windows binary"
        );
    }

    #[test]
    fn an_archive_without_the_executable_is_rejected() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("README.md", zip::write::SimpleFileOptions::default())
            .expect("start");
        let bytes = zip.finish().expect("finish").into_inner();
        assert!(extract_binary("nemo-cli-x.zip", &bytes).is_err());
    }
}
