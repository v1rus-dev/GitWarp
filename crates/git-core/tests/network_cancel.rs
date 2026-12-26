//! A cancel must stop the processes git started, not only git itself: a
//! `git fetch` or an ssh that lives on still moves refs. `sh` scripts stand in
//! for ssh and `ps`.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use git_core::network::{self, CancelToken, FetchOptions, NetworkContext, NetworkOutcome};
use git_core::{Error, Git, GitChoice, Repo, Result};

/// Generous: the machine is shared. It only has to turn a hang into a failure.
const LIMIT: Duration = Duration::from_secs(60);

/// How soon a cancelled call has to be back.
const PROMPT: Duration = Duration::from_secs(10);

/// How long the fake ssh waits before it answers, in seconds.
const SSH_WAIT: u64 = 5;

/// Set for the test process that has to work without a usable `ps`.
const FAKE_PS: &str = "GITWARP_TEST_FAKE_PS";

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

/// Makes `dir` a repository with one commit and its own identity.
fn init(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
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

fn open(dir: &Path) -> Repo {
    let engine = Git::resolve(GitChoice::System).unwrap().git;
    Repo::open(Arc::new(engine), dir).unwrap()
}

fn isolated_env() -> Vec<(String, String)> {
    vec![
        ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
        ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
    ]
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < LIMIT, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Runs `call` on its own thread, cancels it once `marker` exists and returns
/// its result, which must come within [`PROMPT`] of the cancel.
fn cancel_at_marker(
    marker: &Path,
    call: impl FnOnce(CancelToken) -> Result<NetworkOutcome> + Send + 'static,
) -> Result<NetworkOutcome> {
    let cancel = CancelToken::new();
    let token = cancel.clone();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(call(token));
    });
    wait_until("the marker appears", || marker.exists());
    let cancelled = Instant::now();
    cancel.cancel();
    let result = receiver
        .recv_timeout(LIMIT)
        .expect("the call hung or panicked");
    let took = cancelled.elapsed();
    assert!(took < PROMPT, "the cancel took {took:?}");
    result
}

/// A repository whose remotes are reached through an ssh that writes its
/// process id, waits [`SSH_WAIT`] and then serves the local `upstream`.
struct SlowSsh {
    tmp: tempfile::TempDir,
    context: NetworkContext,
}

impl SlowSsh {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        init(&root.join("upstream"));
        init(&root.join("local"));
        let url = format!("ssh://host.invalid{}", root.join("upstream").display());
        // Git fetches a single remote in its own process; two make children.
        for remote in ["origin", "second"] {
            git(&root.join("local"), &["remote", "add", remote, &url]);
        }
        let script = root.join("ssh");
        write_script(
            &script,
            &format!(
                "echo $$ > '{root}/pid.new'\n\
                 mv '{root}/pid.new' '{root}/pid'\n\
                 sleep {SSH_WAIT}\n\
                 touch '{root}/answered'\n\
                 for last; do :; done\n\
                 eval \"$last\"",
                root = root.display()
            ),
        );
        let mut env = isolated_env();
        env.push((
            "GIT_SSH_COMMAND".to_owned(),
            format!("'{}'", script.display()),
        ));
        env.push(("GIT_SSH_VARIANT".to_owned(), "ssh".to_owned()));
        Self {
            context: NetworkContext::with_env(env),
            tmp,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn remote_refs(&self) -> String {
        git(
            &self.path("local"),
            &["for-each-ref", "--format=%(refname)", "refs/remotes"],
        )
    }

    /// Whether the ssh still runs; one that nobody has waited for does not.
    fn ssh_runs(&self) -> bool {
        let pid = std::fs::read_to_string(self.path("pid")).unwrap();
        let out = Command::new("ps")
            .args(["-o", "stat=", "-p", pid.trim()])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        !state.is_empty() && !state.starts_with('Z')
    }

    /// Cancels `call` while the ssh waits; nothing may be left that could still
    /// fill `refs/remotes`.
    fn assert_cancel_stops_all(
        &self,
        call: impl FnOnce(Repo, NetworkContext, CancelToken) -> Result<NetworkOutcome> + Send + 'static,
    ) {
        let repo = open(&self.path("local"));
        let context = self.context.clone();

        let result = cancel_at_marker(&self.path("pid"), move |cancel| call(repo, context, cancel));

        let returned = Instant::now();
        assert!(matches!(result, Err(Error::Cancelled { .. })), "{result:?}");
        wait_until("the ssh ends", || !self.ssh_runs());
        assert!(!self.path("answered").exists(), "the ssh was not stopped");
        // Well past the moment when a living ssh would have answered.
        let settled = Duration::from_secs(SSH_WAIT + 2);
        std::thread::sleep(settled.saturating_sub(returned.elapsed()));
        assert!(!self.path("answered").exists());
        assert_eq!(self.remote_refs(), "");
    }
}

fn fetch_all(repo: Repo, context: NetworkContext, cancel: CancelToken) -> Result<NetworkOutcome> {
    network::fetch(&repo, &FetchOptions::default(), &context, &cancel, |_| {})
}

#[test]
fn the_slow_ssh_fills_the_remote_refs_when_nobody_cancels() {
    let setup = SlowSsh::new();
    let options = FetchOptions {
        remote: Some("origin".to_owned()),
        ..FetchOptions::default()
    };

    network::fetch(
        &open(&setup.path("local")),
        &options,
        &setup.context,
        &CancelToken::new(),
        |_| {},
    )
    .unwrap();

    let refs = setup.remote_refs();
    assert!(refs.contains("refs/remotes/origin/main"), "{refs}");
}

#[test]
fn a_cancelled_fetch_of_all_remotes_stops_its_children() {
    SlowSsh::new().assert_cancel_stops_all(fetch_all);
}

#[test]
fn a_cancelled_pull_stops_its_fetch() {
    SlowSsh::new().assert_cancel_stops_all(|repo, context, cancel| {
        network::pull(
            &repo,
            Some("origin"),
            Some("main"),
            &context,
            &cancel,
            |_| {},
        )
    });
}

#[test]
fn a_pull_cancelled_in_its_fast_forward_still_updates_the_whole_work_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let upstream = tmp.path().join("upstream");
    let local = tmp.path().join("local");
    init(&upstream);
    std::fs::write(upstream.join(".gitattributes"), "*.slow filter=slow\n").unwrap();
    git(&upstream, &["add", "."]);
    git(&upstream, &["commit", "-q", "-m", "attributes"]);
    git(tmp.path(), &["clone", "-q", "upstream", "local"]);
    // Several files over more than two seconds: only then git reports the
    // progress of the update, and writes to its pipe after the cancel.
    for n in 0..5 {
        std::fs::write(upstream.join(format!("{n}.slow")), "content\n").unwrap();
    }
    git(&upstream, &["add", "."]);
    git(&upstream, &["commit", "-q", "-m", "slow files"]);
    let marker = tmp.path().join("started");
    let smudge = format!("touch '{}'; sleep 1; cat", marker.display());
    git(&local, &["config", "filter.slow.smudge", &smudge]);
    let repo = open(&local);

    let result = cancel_at_marker(&marker, move |cancel| {
        let context = NetworkContext::with_env(isolated_env());
        network::pull(
            &repo,
            Some("origin"),
            Some("main"),
            &context,
            &cancel,
            |_| {},
        )
    });

    assert!(matches!(result, Err(Error::Cancelled { .. })), "{result:?}");
    let target = git(&upstream, &["rev-parse", "HEAD"]);
    wait_until("the fast-forward ends", || {
        git(&local, &["rev-parse", "HEAD"]) == target
    });
    assert!(!local.join(".git/index.lock").exists());
    assert_eq!(git(&local, &["status", "--porcelain"]), "");
}

#[test]
fn a_cancelled_submodule_update_still_completes_the_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = tmp.path().join("lib");
    let main = tmp.path().join("main");
    init(&lib);
    init(&main);
    std::fs::write(lib.join(".gitattributes"), "*.slow filter=slow\n").unwrap();
    for n in 0..3 {
        std::fs::write(lib.join(format!("{n}.slow")), "content\n").unwrap();
    }
    git(&lib, &["add", "."]);
    git(&lib, &["commit", "-q", "-m", "lib"]);
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    git(&main, &[&add[..], &[lib.to_str().unwrap(), "lib"]].concat());
    git(&main, &["commit", "-q", "-m", "submodule"]);
    // The state of a fresh clone: recorded, neither cloned nor checked out.
    git(&main, &["submodule", "deinit", "-q", "--all", "--force"]);
    std::fs::remove_dir_all(main.join(".git/modules")).unwrap();

    // The filter reports on stderr, as git-lfs does: after the cancel such a
    // report meets the pipe, and a required filter that fails ends the checkout.
    let marker = tmp.path().join("started");
    let smudge = format!(
        "touch '{}'; sleep 1; echo smudging >&2 && cat",
        marker.display()
    );
    // The clone does not exist yet, so its configuration comes from the
    // environment.
    let config = [
        ("protocol.file.allow", "always"),
        ("filter.slow.smudge", smudge.as_str()),
        ("filter.slow.required", "true"),
    ];
    let mut env = isolated_env();
    env.push(("GIT_CONFIG_COUNT".to_owned(), config.len().to_string()));
    for (n, (key, value)) in config.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{n}"), key.to_owned()));
        env.push((format!("GIT_CONFIG_VALUE_{n}"), value.to_owned()));
    }
    let repo = open(&main);

    let result = cancel_at_marker(&marker, move |cancel| {
        let context = NetworkContext::with_env(env);
        network::update_submodule(&repo, "lib", &context, &cancel, |_| {})
    });

    assert!(matches!(result, Err(Error::Cancelled { .. })), "{result:?}");
    let lock = main.join(".git/modules/lib/index.lock");
    wait_until("the submodule is checked out", || {
        (0..3).all(|n| main.join(format!("lib/{n}.slow")).exists()) && !lock.exists()
    });
    assert_eq!(git(&main.join("lib"), &["status", "--porcelain"]), "");
}

/// Runs `a_cancel_with_a_fake_ps` in a process that finds a `ps` with `body`
/// first. The variable cannot be changed for one test of this process.
fn cancel_with_ps(body: &str) {
    let bin = tempfile::tempdir().unwrap();
    let called = bin.path().join("called");
    write_script(
        &bin.path().join("ps"),
        &format!("touch '{}'\n{body}", called.display()),
    );
    let path = std::env::var_os("PATH").unwrap();
    let dirs = std::iter::once(bin.path().to_owned()).chain(std::env::split_paths(&path));

    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_cancel_with_a_fake_ps"])
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .env(FAKE_PS, "1")
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(called.exists(), "the fake ps was not asked");
}

#[test]
fn a_cancel_still_kills_git_when_ps_fails() {
    cancel_with_ps("exit 1");
}

#[test]
fn a_cancel_still_kills_git_when_ps_hangs() {
    cancel_with_ps("exec sleep 30");
}

/// Does nothing unless [`cancel_with_ps`] runs it.
#[test]
fn a_cancel_with_a_fake_ps() {
    if std::env::var_os(FAKE_PS).is_none() {
        return;
    }
    let setup = SlowSsh::new();
    let repo = open(&setup.path("local"));
    let context = setup.context.clone();

    // Prompt although the ssh of the fetch is still waiting: git was killed.
    let result = cancel_at_marker(&setup.path("pid"), move |cancel| {
        fetch_all(repo, context, cancel)
    });

    assert!(matches!(result, Err(Error::Cancelled { .. })), "{result:?}");
}
