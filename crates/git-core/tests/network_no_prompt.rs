//! A non-interactive network call must never run an askpass program from the
//! environment or the config. Inherited variables can only be set on a child
//! process, so each test runs itself again with them. `sh` scripts stand in for
//! the askpass programs and ssh, a local listener for an HTTP server.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use git_core::network::{self, CancelToken, FetchOptions, NetworkContext};
use git_core::{Git, GitChoice, Repo};

/// Set in the child process; holds the test's scratch folder.
const CHILD: &str = "GITWARP_NO_PROMPT_CHILD";

/// Writes an executable `sh` script.
fn write_script(path: &Path, body: &str) {
    // A shell writes the script: a write handle in this process could leak into
    // a child of a parallel test and make running it fail with ETXTBSY.
    let out = Command::new("sh")
        .args(["-c", r#"printf '%s' "$2" > "$1" && chmod +x "$1""#, "sh"])
        .arg(path)
        .arg(format!("#!/bin/sh\n{body}\n"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// An askpass program that only records that it ran.
struct Askpass {
    script: PathBuf,
    marker: PathBuf,
}

impl Askpass {
    fn new(dir: &Path, name: &str) -> Self {
        let script = dir.join(name);
        let marker = dir.join(format!("{name}.ran"));
        write_script(&script, &format!(": > '{}'\nexit 1", marker.display()));
        Self { script, marker }
    }

    fn path(&self) -> String {
        self.script.display().to_string()
    }

    fn ran(&self) -> bool {
        self.marker.exists()
    }
}

/// Runs the test `name` again in a child process that inherits an askpass
/// program in each of `variables`, and fails when the child does.
fn run_in_child(name: &str, variables: &[&str]) {
    let scratch = tempfile::tempdir().unwrap();
    let inherited = Askpass::new(scratch.path(), "inherited");
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([name, "--exact", "--nocapture"])
        .env(CHILD, scratch.path())
        // Nothing of the developer's: no config, no `.netrc`, no proxy.
        .env("HOME", scratch.path())
        .env("XDG_CONFIG_HOME", scratch.path())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1");
    for variable in [
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "SSH_ASKPASS_REQUIRE",
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        cmd.env_remove(variable);
    }
    for variable in variables {
        cmd.env(variable, &inherited.script);
    }
    let out = cmd.output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // A name that matches no test would pass without checking anything.
    assert!(text.contains("1 passed"), "{text}");
}

/// The scratch folder, when this process is the child of [`run_in_child`].
fn child_scratch() -> Option<PathBuf> {
    std::env::var_os(CHILD).map(PathBuf::from)
}

/// The askpass program the child inherited.
fn inherited(scratch: &Path) -> Askpass {
    Askpass {
        script: scratch.join("inherited"),
        marker: scratch.join("inherited.ran"),
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git is installed");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repository whose `origin` is `url`.
fn repo_with_origin(dir: &Path, url: &str) -> Repo {
    git(dir, &["init", "-q", "-b", "main", "repo"]);
    let root = dir.join("repo");
    git(&root, &["remote", "add", "origin", url]);
    Repo::open(
        Arc::new(Git::resolve(GitChoice::System).unwrap().git),
        &root,
    )
    .unwrap()
}

/// Answers every request with a demand for a password and returns the URL.
fn password_server() -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}/repo.git", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|read| read > 0) && line != "\r\n" {
                line.clear();
            }
            let _ = stream.write_all(
                b"HTTP/1.1 401 Unauthorized\r\n\
                  WWW-Authenticate: Basic realm=\"test\"\r\n\
                  Content-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    url
}

/// Fetches `origin` and returns git's message; the call cannot succeed.
fn failed_fetch(repo: &Repo, context: &NetworkContext) -> String {
    let options = FetchOptions {
        remote: Some("origin".to_owned()),
        ..FetchOptions::default()
    };
    network::fetch(repo, &options, context, &CancelToken::new(), |_| {})
        .unwrap_err()
        .to_string()
}

/// Fetches from a server that wants a password.
fn fetch_over_http(dir: &Path, core_askpass: Option<&Askpass>, context: &NetworkContext) {
    let repo = repo_with_origin(dir, &password_server());
    if let Some(askpass) = core_askpass {
        git(
            &dir.join("repo"),
            &["config", "core.askPass", &askpass.path()],
        );
    }
    let message = failed_fetch(&repo, context);
    // git got as far as needing the password.
    assert!(
        message.contains("Username") || message.contains("Authentication"),
        "{message}"
    );
}

/// Fetches through an ssh that asks for a passphrase the way OpenSSH does with
/// `SSH_ASKPASS_REQUIRE=force`: from `SSH_ASKPASS`, when that names a program.
fn fetch_over_ssh(dir: &Path, mut context: NetworkContext) {
    let ssh = dir.join("ssh");
    let ran = dir.join("ssh.ran");
    write_script(
        &ssh,
        &format!(
            ": > '{}'\n\
             if [ -n \"$SSH_ASKPASS\" ]; then \"$SSH_ASKPASS\" passphrase; fi\n\
             exit 255",
            ran.display()
        ),
    );
    context
        .env
        .push(("GIT_SSH_COMMAND".to_owned(), format!("'{}'", ssh.display())));
    context
        .env
        .push(("GIT_SSH_VARIANT".to_owned(), "ssh".to_owned()));
    let repo = repo_with_origin(dir, "ssh://host.invalid/repo.git");
    failed_fetch(&repo, &context);
    assert!(ran.exists(), "ssh was not run");
}

#[test]
fn core_askpass_is_not_run_by_a_non_interactive_call() {
    let Some(scratch) = child_scratch() else {
        return run_in_child("core_askpass_is_not_run_by_a_non_interactive_call", &[]);
    };
    let configured = Askpass::new(&scratch, "configured");

    fetch_over_http(&scratch, Some(&configured), &NetworkContext::default());

    assert!(!configured.ran(), "core.askPass was run");
}

#[test]
fn inherited_git_askpass_is_not_run_by_a_non_interactive_call() {
    let Some(scratch) = child_scratch() else {
        return run_in_child(
            "inherited_git_askpass_is_not_run_by_a_non_interactive_call",
            &["GIT_ASKPASS"],
        );
    };

    fetch_over_http(&scratch, None, &NetworkContext::default());

    assert!(!inherited(&scratch).ran(), "GIT_ASKPASS was run");
}

#[test]
fn inherited_ssh_askpass_is_not_run_for_a_password() {
    let Some(scratch) = child_scratch() else {
        return run_in_child(
            "inherited_ssh_askpass_is_not_run_for_a_password",
            &["SSH_ASKPASS"],
        );
    };

    fetch_over_http(&scratch, None, &NetworkContext::default());

    assert!(!inherited(&scratch).ran(), "SSH_ASKPASS was run");
}

#[test]
fn inherited_ssh_askpass_is_not_run_by_ssh() {
    let Some(scratch) = child_scratch() else {
        return run_in_child("inherited_ssh_askpass_is_not_run_by_ssh", &["SSH_ASKPASS"]);
    };

    fetch_over_ssh(&scratch, NetworkContext::default());

    assert!(!inherited(&scratch).ran(), "SSH_ASKPASS was run");
}

#[test]
fn a_contexts_own_helper_still_runs_and_ssh_stays_silent() {
    let Some(scratch) = child_scratch() else {
        return run_in_child(
            "a_contexts_own_helper_still_runs_and_ssh_stays_silent",
            &["GIT_ASKPASS", "SSH_ASKPASS"],
        );
    };
    let own = Askpass::new(&scratch, "own");
    let context = NetworkContext::with_env([("GIT_ASKPASS".to_owned(), own.path())]);
    let http = scratch.join("http");
    let ssh = scratch.join("ssh-case");
    std::fs::create_dir(&http).unwrap();
    std::fs::create_dir(&ssh).unwrap();

    fetch_over_http(&http, None, &context);
    fetch_over_ssh(&ssh, context);

    assert!(own.ran(), "the context's helper was not run");
    assert!(!inherited(&scratch).ran(), "an inherited askpass was run");
}

#[test]
fn an_interactive_call_keeps_the_inherited_ssh_askpass() {
    let Some(scratch) = child_scratch() else {
        return run_in_child(
            "an_interactive_call_keeps_the_inherited_ssh_askpass",
            &["SSH_ASKPASS"],
        );
    };

    fetch_over_ssh(&scratch, NetworkContext::interactive([]));

    assert!(inherited(&scratch).ran(), "SSH_ASKPASS was not run");
}
