//! Published releases of a GitHub repository, for GitWarp's own update check.
//!
//! `GET /repos/{owner}/{repo}/releases?per_page=100` —
//! <https://docs.github.com/en/rest/releases/releases#list-releases>.
//! Anonymous: no token is ever sent.

use super::{ApiError, Auth, Client};
use crate::instance::GITHUB_API_BASE;
use crate::ServiceKind;
use serde::Deserialize;
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::Duration;
use ureq::Agent;

/// One release as far as the update check needs it; unknown fields are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Release {
    pub tag_name: String,
    pub prerelease: bool,
    pub draft: bool,
    /// Files attached to the release; empty when the response has none.
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

/// One file attached to a release.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    pub browser_download_url: String,
}

/// Redirects followed by a download (GitHub answers with one, to its CDN).
const MAX_DOWNLOAD_REDIRECTS: usize = 5;
/// Read buffer of a download; progress is reported once per read.
const DOWNLOAD_CHUNK: usize = 64 * 1024;
/// A download fails when the server sends nothing for this long.
const DOWNLOAD_STALL_LIMIT: Duration = Duration::from_secs(30);
/// How often a waiting download looks at its cancel flag.
const CANCEL_POLL: Duration = Duration::from_millis(100);
/// Chunks the network thread may read ahead of the file writes.
const DOWNLOAD_QUEUE: usize = 4;

/// What the network thread of a download tells the caller, in order: `Head`,
/// any number of `Chunk`s, `End`. `Failed` can replace any of them.
enum Incoming {
    Head { total: Option<u64> },
    Chunk(Vec<u8>),
    End,
    Failed(ApiError),
}

impl Client {
    /// The newest 100 releases (GitHub's maximum page) of `owner/repo` on
    /// github.com, drafts included (callers filter them). 100 so that a long
    /// run of pre-releases cannot hide the latest stable one.
    pub fn list_releases(&self, owner: &str, repo: &str) -> Result<Vec<Release>, ApiError> {
        self.list_releases_at(GITHUB_API_BASE, owner, repo)
    }

    pub(super) fn list_releases_at(
        &self,
        api_base: &str,
        owner: &str,
        repo: &str,
    ) -> Result<Vec<Release>, ApiError> {
        let url = format!("{api_base}/repos/{owner}/{repo}/releases?per_page=100");
        // Anonymous, with the same GitHub headers as every other GitHub call.
        let headers = Auth::anonymous().headers(ServiceKind::GitHub);
        let (releases, _) = self.get_json::<Vec<Release>>(&url, &headers)?;
        Ok(releases)
    }

    /// Downloads `url` (https only) to `dest`, creating parent directories.
    /// The data goes to `dest` + `.part` and is renamed on success; the part
    /// file is removed on any failure. `on_progress(done, total)` is called
    /// after every chunk, `total` from Content-Length when sent. Redirects are
    /// followed by hand, https only, and no credentials are sent. When
    /// `cancel` becomes true the download stops with
    /// `ApiError::Unreachable("download cancelled")`. A failure to create,
    /// write or rename the local file is `ApiError::LocalFile`.
    pub fn download(
        &self,
        url: &str,
        dest: &Path,
        on_progress: impl FnMut(u64, Option<u64>),
        cancel: &AtomicBool,
    ) -> Result<(), ApiError> {
        self.download_inner(url, dest, on_progress, cancel, false)
    }

    pub(super) fn download_inner(
        &self,
        url: &str,
        dest: &Path,
        on_progress: impl FnMut(u64, Option<u64>),
        cancel: &AtomicBool,
        allow_http: bool,
    ) -> Result<(), ApiError> {
        self.download_with_stall_limit(
            url,
            dest,
            on_progress,
            cancel,
            allow_http,
            DOWNLOAD_STALL_LIMIT,
        )
    }

    pub(super) fn download_with_stall_limit(
        &self,
        url: &str,
        dest: &Path,
        mut on_progress: impl FnMut(u64, Option<u64>),
        cancel: &AtomicBool,
        allow_http: bool,
        stall_limit: Duration,
    ) -> Result<(), ApiError> {
        // A blocking read cannot be interrupted, so the network work runs on a
        // thread of its own: a cancelled caller leaves it behind, and it ends at
        // its next send or at the stall limit.
        let (sender, incoming) = sync_channel(DOWNLOAD_QUEUE);
        let agent = self.agent.clone();
        let url = url.to_string();
        std::thread::Builder::new()
            .spawn(move || {
                if let Err(error) = fetch(&agent, url, allow_http, stall_limit, &sender) {
                    // Fails only when the caller has already returned.
                    let _ = sender.send(Incoming::Failed(error));
                }
            })
            .map_err(io_error)?;
        let total = match next(&incoming, cancel)? {
            Incoming::Head { total } => total,
            Incoming::Failed(error) => return Err(error),
            Incoming::Chunk(_) | Incoming::End => return Err(stopped()),
        };

        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(local_error)?;
        }
        let mut part_name: OsString = dest.as_os_str().to_owned();
        part_name.push(".part");
        let part = Path::new(&part_name);
        let result = (|| {
            let mut file = File::create(part).map_err(local_error)?;
            let mut done = 0u64;
            on_progress(0, total);
            loop {
                match next(&incoming, cancel)? {
                    Incoming::Chunk(chunk) => {
                        file.write_all(&chunk).map_err(local_error)?;
                        done += chunk.len() as u64;
                        on_progress(done, total);
                    }
                    Incoming::End => break,
                    Incoming::Failed(error) => return Err(error),
                    Incoming::Head { .. } => return Err(stopped()),
                }
            }
            if total.is_some_and(|t| t != done) {
                return Err(ApiError::Decode("the download was cut short".to_string()));
            }
            file.flush().map_err(local_error)?;
            drop(file);
            std::fs::rename(part, dest).map_err(local_error)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(part);
        }
        result
    }
}

/// The next message of the network thread, unless `cancel` is set first.
fn next(incoming: &Receiver<Incoming>, cancel: &AtomicBool) -> Result<Incoming, ApiError> {
    loop {
        let message = incoming.recv_timeout(CANCEL_POLL);
        if cancel.load(Ordering::Relaxed) {
            return Err(ApiError::Unreachable("download cancelled".to_string()));
        }
        match message {
            Ok(message) => return Ok(message),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(stopped()),
        }
    }
}

/// The network thread ended without saying how.
fn stopped() -> ApiError {
    ApiError::Unreachable("the download stopped unexpectedly".to_string())
}

/// Body of the network thread: follows redirects, then sends the response to
/// `sender`. Returns early, with `Ok`, once nobody is listening.
fn fetch(
    agent: &Agent,
    mut current: String,
    allow_http: bool,
    stall_limit: Duration,
    sender: &SyncSender<Incoming>,
) -> Result<(), ApiError> {
    let scheme_ok = |u: &str| u.starts_with("https://") || (allow_http && u.starts_with("http://"));
    let mut redirects = 0;
    let response = loop {
        if !scheme_ok(&current) {
            return Err(ApiError::Rejected("downloads must use https".to_string()));
        }
        // The agent-wide 15 s limit would cut a large file short. The limit per
        // read instead restarts whenever data arrives, so only silence ends it.
        let response = agent
            .get(&current)
            .config()
            .timeout_global(None)
            .timeout_per_read(Some(stall_limit))
            .build()
            .call()
            .map_err(super::map_transport)?;
        if !response.status().is_redirection() {
            break super::check_status(response)?;
        }
        redirects += 1;
        let status = response.status().as_u16();
        let location = super::header_str(&response, "location")
            .filter(|_| redirects <= MAX_DOWNLOAD_REDIRECTS)
            .ok_or(ApiError::Status(status))?;
        current = location.to_string();
    };
    let total =
        super::header_str(&response, "content-length").and_then(|v| v.trim().parse::<u64>().ok());
    if sender.send(Incoming::Head { total }).is_err() {
        return Ok(());
    }
    let mut reader = response.into_body().into_reader();
    let mut buffer = vec![0u8; DOWNLOAD_CHUNK];
    loop {
        let n = reader.read(&mut buffer).map_err(io_error)?;
        let message = match n {
            0 => Incoming::End,
            _ => Incoming::Chunk(buffer[..n].to_vec()),
        };
        if sender.send(message).is_err() || n == 0 {
            return Ok(());
        }
    }
}

fn io_error(error: std::io::Error) -> ApiError {
    ApiError::Unreachable(error.to_string())
}

fn local_error(error: std::io::Error) -> ApiError {
    ApiError::LocalFile(error.to_string())
}
