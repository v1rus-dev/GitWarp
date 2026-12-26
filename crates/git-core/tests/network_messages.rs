//! What a failed network call tells the user. The remote is a local port that
//! nothing listens on, so no network is needed.

use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use git_core::network::{self, CancelToken, FetchOptions, NetworkContext};
use git_core::{Error, Git, GitChoice, Repo};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git is installed");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Keeps the developer's configuration and proxy out of the fetch.
fn isolated() -> NetworkContext {
    NetworkContext::with_env(
        [
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("no_proxy", "*"),
            ("NO_PROXY", "*"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned())),
    )
}

/// A port that was free a moment ago and has no listener.
fn closed_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn a_failed_fetch_keeps_gits_message_about_a_url_with_a_percent() {
    let tmp = tempfile::tempdir().unwrap();
    git(tmp.path(), &["init", "-q"]);
    let url = format!("http://127.0.0.1:{}/a%20b", closed_port());
    git(tmp.path(), &["remote", "add", "origin", &url]);
    let repo = Repo::open(
        Arc::new(Git::resolve(GitChoice::System).unwrap().git),
        tmp.path(),
    )
    .unwrap();
    let options = FetchOptions {
        remote: Some("origin".to_owned()),
        ..FetchOptions::default()
    };

    let error = network::fetch(&repo, &options, &isolated(), &CancelToken::new(), |_| {})
        .expect_err("nothing listens on the port");

    match error {
        Error::Git { stderr, .. } => assert!(stderr.contains("a%20b"), "{stderr}"),
        other => panic!("expected git's error, got {other}"),
    }
}
