//! The only network code of the Nemo libraries, behind the `updater` feature.
//!
//! It talks to GitHub Releases over HTTPS to find and download release
//! packages (the CLI itself and the models). It never sends document or system
//! data, only plain GET requests, and it is only called when the user asks for
//! an update, a model install or a model check.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;

/// Repository whose GitHub Releases are checked.
pub const REPOSITORY: &str = "xavi1312/nemo-app";
/// Largest release metadata response accepted.
const MAX_METADATA_BYTES: u64 = 1024 * 1024;
/// Largest release list page accepted (100 releases with their assets).
const MAX_RELEASE_LIST_BYTES: u64 = 16 * 1024 * 1024;
/// Releases per page of the release list, the most GitHub allows.
const RELEASES_PER_PAGE: usize = 100;
/// Pages of the release list read at most (1,000 releases).
const MAX_RELEASE_PAGES: usize = 10;
/// Longest wait for more data during a large download. A slow but steady
/// download never hits it; a stalled one fails instead of hanging.
const STALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Time allowed to open a connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Time allowed for a whole request, long enough for a slow archive download.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Bytes read between two progress reports and cancellation checks.
const CHUNK_BYTES: usize = 64 * 1024;

/// Why a request failed.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("refusing to download over an insecure connection")]
    Insecure,
    #[error("cannot download {url}")]
    Request {
        url: String,
        #[source]
        source: ureq::Error,
    },
    #[error("cannot download {url}")]
    Read {
        url: String,
        #[source]
        source: std::io::Error,
    },
    #[error("the download from {url} is larger than expected")]
    TooLarge { url: String },
    #[error("cannot create {}", .path.display())]
    Create {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot write {}", .path.display())]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot check the latest release")]
    CheckLatest(#[source] Box<NetError>),
    #[error("cannot list the releases")]
    ListReleases(#[source] Box<NetError>),
    #[error("unexpected response from GitHub")]
    UnexpectedResponse(#[source] serde_json::Error),
    #[error("the latest release has no {0}")]
    MissingAsset(String),
    #[error("the download was cancelled")]
    Cancelled,
}

/// An HTTPS client.
#[derive(Debug, Clone)]
pub struct Agent(ureq::Agent);

impl Agent {
    /// A client for small requests, with a deadline for the whole request.
    pub fn new() -> Self {
        Self(
            ureq::Agent::config_builder()
                .timeout_connect(Some(CONNECT_TIMEOUT))
                .timeout_global(Some(REQUEST_TIMEOUT))
                .user_agent(concat!("nemo/", env!("CARGO_PKG_VERSION")))
                .build()
                .into(),
        )
    }

    /// A client for downloads too large for a fixed overall deadline (the
    /// models): it gives up only when the connection stalls.
    pub fn for_large_downloads() -> Self {
        Self(
            ureq::Agent::config_builder()
                .timeout_connect(Some(CONNECT_TIMEOUT))
                .timeout_per_read(Some(STALL_TIMEOUT))
                .user_agent(concat!("nemo/", env!("CARGO_PKG_VERSION")))
                .build()
                .into(),
        )
    }
}

impl Default for Agent {
    fn default() -> Self {
        Self::new()
    }
}

/// A GitHub release, with the fields nemo reads.
#[derive(Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    /// The release notes (Markdown), when GitHub sends them.
    #[serde(default)]
    pub body: Option<String>,
    /// The release page, empty when GitHub does not send it.
    #[serde(default)]
    pub html_url: String,
    pub assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    /// Size in bytes, `0` when GitHub does not send it.
    #[serde(default)]
    pub size: u64,
}

/// The download URL of the asset called `name` in `release`.
pub fn asset_url<'a>(release: &'a Release, name: &str) -> Result<&'a str, NetError> {
    release
        .assets
        .iter()
        .find(|a| a.name == name)
        .map(|a| a.browser_download_url.as_str())
        .ok_or_else(|| NetError::MissingAsset(name.to_owned()))
}

/// The latest published release of the repository.
pub fn latest_release(agent: &Agent) -> Result<Release, NetError> {
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
    let body = download(agent, &url, MAX_METADATA_BYTES)
        .map_err(|error| NetError::CheckLatest(Box::new(error)))?;
    serde_json::from_slice(&body).map_err(NetError::UnexpectedResponse)
}

/// The releases of the repository (the CLI and the model packages share
/// it), newest first. Follows the pages of the list, up to 1,000 releases,
/// until `enough` says the releases read so far suffice, so a common check
/// costs one request of the hourly GitHub allowance.
pub fn list_releases(
    agent: &Agent,
    enough: impl Fn(&[Release]) -> bool,
) -> Result<Vec<Release>, NetError> {
    collect_pages(
        |page| {
            let url = format!(
                "https://api.github.com/repos/{REPOSITORY}/releases?per_page={RELEASES_PER_PAGE}&page={page}"
            );
            let body = download(agent, &url, MAX_RELEASE_LIST_BYTES)
                .map_err(|error| NetError::ListReleases(Box::new(error)))?;
            serde_json::from_slice(&body).map_err(NetError::UnexpectedResponse)
        },
        enough,
    )
}

/// Reads pages from `fetch` (numbered from 1) until a short page, `enough`,
/// or [`MAX_RELEASE_PAGES`].
fn collect_pages(
    mut fetch: impl FnMut(usize) -> Result<Vec<Release>, NetError>,
    enough: impl Fn(&[Release]) -> bool,
) -> Result<Vec<Release>, NetError> {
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

/// Downloads `url` over HTTPS straight into the file `path`, refusing bodies
/// larger than `limit` bytes. `progress` gets the bytes downloaded so far and
/// the total when the server says it; `cancel` is checked between chunks, and
/// when it is set the download stops with [`NetError::Cancelled`]. A failed or
/// cancelled download leaves a partial file at `path` for the caller to remove.
pub fn download_to_file(
    agent: &Agent,
    url: &str,
    limit: u64,
    path: &Path,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancel: &AtomicBool,
) -> Result<(), NetError> {
    let mut response = get(agent, url)?;
    let total = response.body().content_length();
    let file = std::fs::File::create(path).map_err(|source| NetError::Create {
        path: path.to_owned(),
        source,
    })?;
    let mut file = std::io::BufWriter::new(file);
    copy_chunks(
        &mut response.body_mut().as_reader(),
        &mut file,
        limit,
        total,
        url,
        progress,
        cancel,
    )?;
    file.into_inner()
        .map_err(|error| NetError::Write {
            path: path.to_owned(),
            source: error.into_error(),
        })
        .map(drop)
}

/// Copies `reader` to `writer` in chunks, at most `limit` bytes.
fn copy_chunks(
    reader: &mut impl Read,
    writer: &mut impl Write,
    limit: u64,
    total: Option<u64>,
    url: &str,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancel: &AtomicBool,
) -> Result<(), NetError> {
    let mut buffer = vec![0u8; CHUNK_BYTES];
    let mut downloaded: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(NetError::Cancelled);
        }
        let read = match reader.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(source) => {
                return Err(NetError::Read {
                    url: url.to_owned(),
                    source,
                });
            }
        };
        downloaded += read as u64;
        if downloaded > limit {
            return Err(NetError::TooLarge {
                url: url.to_owned(),
            });
        }
        writer
            .write_all(&buffer[..read])
            .map_err(|source| NetError::Read {
                url: url.to_owned(),
                source,
            })?;
        progress(downloaded, total);
    }
}

/// Downloads `url` over HTTPS, refusing bodies larger than `limit` bytes.
pub fn download(agent: &Agent, url: &str, limit: u64) -> Result<Vec<u8>, NetError> {
    let mut response = get(agent, url)?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| NetError::Read {
            url: url.to_owned(),
            source,
        })?;
    if bytes.len() as u64 > limit {
        return Err(NetError::TooLarge {
            url: url.to_owned(),
        });
    }
    Ok(bytes)
}

/// Starts a GET request, refusing anything but HTTPS.
fn get(agent: &Agent, url: &str) -> Result<ureq::http::Response<ureq::Body>, NetError> {
    if !url.starts_with("https://") {
        return Err(NetError::Insecure);
    }
    agent.0.get(url).call().map_err(|source| NetError::Request {
        url: url.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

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
                body: None,
                html_url: String::new(),
                assets: Vec::new(),
            })
            .collect()
    }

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

        assert!(collect_pages(|_| Err(NetError::Insecure), |_| false).is_err());
    }

    #[test]
    fn only_https_is_accepted() {
        let error = download(&Agent::new(), "http://example.com/x", 10).expect_err("refused");
        assert!(matches!(error, NetError::Insecure));
    }

    #[test]
    fn chunks_report_progress_and_respect_the_limit() {
        let data = vec![7u8; CHUNK_BYTES + 10];
        let mut seen = Vec::new();
        let mut out = Vec::new();
        copy_chunks(
            &mut Cursor::new(&data),
            &mut out,
            data.len() as u64,
            Some(data.len() as u64),
            "https://example.com/x",
            &mut |downloaded, total| seen.push((downloaded, total)),
            &AtomicBool::new(false),
        )
        .expect("copies");
        assert_eq!(out, data);
        assert_eq!(
            seen,
            [
                (CHUNK_BYTES as u64, Some(data.len() as u64)),
                (data.len() as u64, Some(data.len() as u64))
            ]
        );

        let error = copy_chunks(
            &mut Cursor::new(&data),
            &mut Vec::new(),
            5,
            None,
            "https://example.com/x",
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .expect_err("too large");
        assert!(matches!(error, NetError::TooLarge { .. }));
    }

    #[test]
    fn a_cancelled_download_stops_between_chunks() {
        let data = vec![7u8; 3 * CHUNK_BYTES];
        let cancel = AtomicBool::new(false);
        let mut out = Vec::new();
        let error = copy_chunks(
            &mut Cursor::new(&data),
            &mut out,
            u64::MAX,
            None,
            "https://example.com/x",
            &mut |_, _| cancel.store(true, Ordering::Relaxed),
            &cancel,
        )
        .expect_err("cancelled");
        assert!(matches!(error, NetError::Cancelled));
        assert_eq!(out.len(), CHUNK_BYTES);
    }
}
