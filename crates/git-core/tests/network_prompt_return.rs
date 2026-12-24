//! A network call must return when it is cancelled or git is done, even though a
//! grandchild of git (ssh, a hook's background job) still holds its pipes. `sh`
//! scripts stand in for ssh, the hooks and git.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use git_core::network::{
    self, CancelToken, CloneOptions, FetchOptions, NetworkContext, NetworkOutcome, PushOptions,
    PushStatus,
};
use git_core::{Error, Git, GitChoice, Repo, Result};

/// Generous: the machine is shared. It only has to turn a hang into a failure.
const LIMIT: Duration = Duration::from_secs(60);

/// How soon a call has to be back while its grandchild sleeps for 30 s.
const PROMPT: Duration = Duration::from_secs(10);

fn git(dir: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A repository with one commit and its own identity, so that commits do not
/// depend on the developer's configuration.
fn new_repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-q", "-b", "main"]);
    git(d, &["config", "user.name", "Test"]);
    git(d, &["config", "user.email", "test@example.com"]);
    git(d, &["config", "commit.gpgsign", "false"]);
    git(d, &["commit", "-q", "--allow-empty", "-m", "first"]);
    tmp
}

/// An empty bare repository to push to.
fn new_remote() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    git(tmp.path(), &["init", "-q", "--bare", "-b", "main"]);
    tmp
}

fn path_text(path: &Path) -> &str {
    path.to_str().unwrap()
}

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

fn open(dir: &Path, choice: GitChoice) -> Repo {
    Repo::open(Arc::new(Git::resolve(choice).unwrap().git), dir).unwrap()
}

/// Opens `dir` with a git that runs `body` when `push` is among its arguments,
/// then (unless `body` exits) behaves like the real one.
fn open_with_fake_push(dir: &Path, bin: &Path, body: &str) -> Repo {
    let script = bin.join("git");
    write_script(
        &script,
        &format!(
            "export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
             for a; do\n\
             if [ \"$a\" = push ]; then\n{body}\nbreak\nfi\n\
             done\n\
             exec git \"$@\""
        ),
    );
    open(dir, GitChoice::Custom(script))
}

fn isolated_env() -> Vec<(String, String)> {
    vec![
        ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
        ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
    ]
}

fn isolated() -> NetworkContext {
    NetworkContext::with_env(isolated_env())
}

/// An ssh that touches `marker` and then never answers.
fn silent_ssh(bin: &Path, marker: &Path) -> NetworkContext {
    let script = bin.join("ssh");
    write_script(
        &script,
        &format!("touch '{}'\nexec sleep 30", marker.display()),
    );
    let mut env = isolated_env();
    env.push((
        "GIT_SSH_COMMAND".to_owned(),
        format!("'{}'", script.display()),
    ));
    env.push(("GIT_SSH_VARIANT".to_owned(), "ssh".to_owned()));
    NetworkContext::with_env(env)
}

fn wait_for(path: &Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(start.elapsed() < LIMIT, "{} never appeared", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Runs `call` on its own thread and returns its result, with a way to fail
/// instead of hanging with it.
fn start<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(call());
    });
    receiver
}

fn finish<T>(receiver: mpsc::Receiver<T>) -> T {
    receiver
        .recv_timeout(LIMIT)
        .expect("the call hung or panicked")
}

/// Runs `call` and fails when it is not back within [`PROMPT`].
fn promptly<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> T {
    let started = Instant::now();
    let result = finish(start(call));
    let took = started.elapsed();
    assert!(took < PROMPT, "the call took {took:?}");
    result
}

/// Cancels `call` once `marker` exists and returns its result, which must come
/// within [`PROMPT`] of the cancel.
fn cancel_at_marker(
    marker: &Path,
    call: impl FnOnce(CancelToken) -> Result<NetworkOutcome> + Send + 'static,
) -> Result<NetworkOutcome> {
    let cancel = CancelToken::new();
    let token = cancel.clone();
    let running = start(move || call(token));
    wait_for(marker);
    let cancelled = Instant::now();
    cancel.cancel();
    let result = finish(running);
    let took = cancelled.elapsed();
    assert!(took < PROMPT, "the cancel took {took:?}");
    result
}

fn push_main() -> PushOptions {
    PushOptions {
        remote: Some("origin".to_owned()),
        refspec: Some("main".to_owned()),
        set_upstream: false,
    }
}

fn push_origin_main(repo: Repo) -> Result<NetworkOutcome> {
    network::push(
        &repo,
        &push_main(),
        &isolated(),
        &CancelToken::new(),
        |_| {},
    )
}

/// A repository with an `origin` to push to and a `pre-push` hook.
fn repo_with_hook(hook: &str) -> (tempfile::TempDir, tempfile::TempDir) {
    let tmp = new_repo();
    let remote = new_remote();
    git(
        tmp.path(),
        &["remote", "add", "origin", path_text(remote.path())],
    );
    let hooks = tmp.path().join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    write_script(&hooks.join("pre-push"), hook);
    (tmp, remote)
}

#[test]
fn a_cancelled_fetch_returns_while_ssh_still_runs() {
    let tmp = new_repo();
    git(
        tmp.path(),
        &["remote", "add", "origin", "ssh://host.invalid/repo.git"],
    );
    let bin = tempfile::tempdir().unwrap();
    let marker = bin.path().join("started");
    let context = silent_ssh(bin.path(), &marker);
    let repo = open(tmp.path(), GitChoice::System);

    let result = cancel_at_marker(&marker, move |cancel| {
        let options = FetchOptions {
            remote: Some("origin".to_owned()),
            ..FetchOptions::default()
        };
        network::fetch(&repo, &options, &context, &cancel, |_| {})
    });

    assert!(matches!(result, Err(Error::Cancelled { .. })), "{result:?}");
}

#[test]
fn a_cancelled_clone_returns_and_removes_its_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("started");
    let context = silent_ssh(tmp.path(), &marker);
    let dest: PathBuf = tmp.path().join("dest");
    let options = CloneOptions {
        url: "ssh://host.invalid/repo.git".to_owned(),
        dest: dest.clone(),
        branch: None,
        depth: None,
        recurse_submodules: false,
    };
    let engine = Git::resolve(GitChoice::System).unwrap().git;

    let result = cancel_at_marker(&marker, move |cancel| {
        network::clone(&engine, &options, &context, &cancel, |_| {})
    });

    assert!(matches!(result, Err(Error::Cancelled { .. })), "{result:?}");
    assert!(!dest.exists());
}

#[test]
fn a_push_returns_while_a_hooks_background_job_holds_the_pipe() {
    let (tmp, remote) = repo_with_hook("sleep 30 &\nexit 0");
    let repo = open(tmp.path(), GitChoice::System);

    let outcome = promptly(move || push_origin_main(repo)).unwrap();

    assert!(outcome.changed, "{outcome:?}");
    assert_eq!(
        git(remote.path(), &["rev-parse", "refs/heads/main"]),
        git(tmp.path(), &["rev-parse", "HEAD"])
    );
}

#[test]
fn a_push_to_each_url_returns_while_both_pipes_are_held() {
    let tmp = new_repo();
    let remote = new_remote();
    let bin = tempfile::tempdir().unwrap();
    let repo = open_with_fake_push(tmp.path(), bin.path(), "sleep 30 &");
    let urls = vec![path_text(remote.path()).to_owned()];
    let options = PushOptions {
        remote: None,
        ..push_main()
    };

    let outcome = promptly(move || {
        network::push_each(
            &repo,
            &urls,
            &options,
            &isolated(),
            &CancelToken::new(),
            |_| {},
        )
    })
    .unwrap();

    // One commit that the target did not have: the new branch.
    assert_eq!(
        outcome.targets[0].result,
        Ok(PushStatus::Pushed { commits: Some(1) })
    );
    assert_eq!(
        git(remote.path(), &["rev-parse", "refs/heads/main"]),
        git(tmp.path(), &["rev-parse", "HEAD"])
    );
}

#[test]
fn a_failed_push_keeps_gits_whole_message_while_the_pipe_is_held() {
    let tmp = new_repo();
    let bin = tempfile::tempdir().unwrap();
    let body = "sleep 30 &\n\
                echo 'error: the first line' >&2\n\
                echo 'hint: a middle line' >&2\n\
                echo 'fatal: the last line' >&2\n\
                exit 1";
    let repo = open_with_fake_push(tmp.path(), bin.path(), body);

    let error = promptly(move || push_origin_main(repo)).unwrap_err();

    match error {
        Error::Git { stderr, .. } => {
            assert!(stderr.contains("error: the first line"), "{stderr}");
            assert!(stderr.contains("fatal: the last line"), "{stderr}");
        }
        other => panic!("expected git's error, got {other}"),
    }
}

#[test]
fn a_hooks_background_job_that_writes_late_is_not_killed() {
    let scratch = tempfile::tempdir().unwrap();
    let marker = scratch.path().join("done");
    let hook = format!(
        "(sleep 2; echo late >&2; echo done > '{}') &",
        marker.display()
    );
    let (tmp, _remote) = repo_with_hook(&hook);
    let repo = open(tmp.path(), GitChoice::System);

    finish(start(move || push_origin_main(repo))).unwrap();

    wait_for(&marker);
}
