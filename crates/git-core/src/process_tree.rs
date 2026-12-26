//! Stopping a cancelled git together with the processes it started. Killing
//! git alone leaves its `git fetch` children and ssh running, and they still
//! move refs or ask for a password.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// What a cancel stops besides git itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// Everything git started.
    Tree,
    /// Only the `git fetch` of a pull, with what it started. The fast-forward
    /// that follows writes the work tree and must run to its end.
    PullFetch,
    /// Nothing else.
    GitOnly,
}

/// How long git may take to clean up after it was asked to end.
const EXIT_LIMIT: Duration = Duration::from_secs(2);
const EXIT_PAUSE: Duration = Duration::from_millis(10);
/// How long each system tool used here may take.
const TOOL_LIMIT: Duration = Duration::from_secs(2);

/// Ends `git`, which must not have been waited for yet, and the processes in
/// `reach`. When those cannot be found, git alone is killed.
pub(crate) fn stop(git: &mut Child, reach: Reach) {
    if reach != Reach::GitOnly && end_processes(git.id(), reach) {
        let deadline = Instant::now() + EXIT_LIMIT;
        while matches!(git.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(EXIT_PAUSE);
        }
    }
    let _ = git.kill();
    let _ = git.wait();
}

/// Asks the processes in `reach` to end; `false` when none was asked.
#[cfg(unix)]
fn end_processes(git: u32, reach: Reach) -> bool {
    // One `-o` per column: BSD and macOS take everything after the first `=`
    // of a list as the header of that column.
    let mut ps = Command::new("ps");
    ps.args(["-A", "-ww", "-o", "pid=", "-o", "ppid=", "-o", "args="]);
    let Some(listing) = output_of(ps) else {
        return false;
    };
    let targets = targets(&String::from_utf8_lossy(&listing), git, reach);
    if targets.is_empty() {
        return false;
    }
    // SIGTERM, not SIGKILL: git removes its lock files on it.
    let mut kill = Command::new("kill");
    kill.arg("-TERM").args(targets.iter().map(u32::to_string));
    // It also fails when only some of them had ended by themselves.
    let _ = output_of(kill);
    true
}

/// Ends the processes in `reach`; `false` when git is still to be killed.
#[cfg(windows)]
fn end_processes(git: u32, reach: Reach) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // Which phase a pull is in is not known here.
    if reach != Reach::Tree {
        return false;
    }
    let Some(root) = std::env::var_os("SystemRoot") else {
        return false;
    };
    let mut taskkill = Command::new(std::path::Path::new(&root).join(r"System32\taskkill.exe"));
    taskkill
        .args(["/T", "/F", "/PID", &git.to_string()])
        .creation_flags(CREATE_NO_WINDOW);
    output_of(taskkill).is_some()
}

/// The processes to end, git first so that it starts nothing new. `listing`
/// has a process id, its parent's id and the command line on each line. Empty
/// for a pull that is not fetching.
#[cfg(unix)]
fn targets(listing: &str, git: u32, reach: Reach) -> Vec<u32> {
    let processes: Vec<(u32, u32, &str)> = listing.lines().filter_map(parse_process).collect();
    let mut found = vec![git];
    let mut next = 0;
    while let Some(&parent) = found.get(next) {
        for &(pid, ppid, args) in &processes {
            let wanted = reach == Reach::Tree || parent != git || is_git_fetch(args);
            if ppid == parent && wanted && !found.contains(&pid) {
                found.push(pid);
            }
        }
        next += 1;
    }
    if reach == Reach::PullFetch && found.len() == 1 {
        found.clear();
    }
    found
}

#[cfg(unix)]
fn parse_process(line: &str) -> Option<(u32, u32, &str)> {
    let (pid, rest) = line.trim_start().split_once(char::is_whitespace)?;
    let (ppid, args) = rest.trim_start().split_once(char::is_whitespace)?;
    Some((pid.parse().ok()?, ppid.parse().ok()?, args.trim()))
}

/// Whether `args` runs `git fetch`; the path of git may contain spaces.
#[cfg(unix)]
fn is_git_fetch(args: &str) -> bool {
    args.split_once(" fetch").is_some_and(|(program, rest)| {
        program.rsplit('/').next() == Some("git") && (rest.is_empty() || rest.starts_with(' '))
    })
}

/// What `command` printed, or `None` when it failed or took longer than
/// [`TOOL_LIMIT`].
fn output_of(mut command: Command) -> Option<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = stdout.read_to_end(&mut bytes);
        let _ = sender.send(read.map(|_| bytes));
    });
    let printed = receiver.recv_timeout(TOOL_LIMIT);
    if printed.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    printed.ok()?.ok().filter(|_| status.success())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const FETCH_ALL: &str = "
    1     0 /sbin/init
   70     1 /opt/app/gitwarp
  100    70 git -c color.ui=false fetch --all --progress
  103   102 ssh host git-upload-pack 'x'
  102   100 /usr/lib/git-core/git -c fetch.bundleURI= fetch --append a
  200    70 git fetch --progress -- other
  201   200 ssh other
";

    #[test]
    fn a_tree_holds_git_first_and_every_descendant() {
        assert_eq!(targets(FETCH_ALL, 100, Reach::Tree), [100, 102, 103]);
    }

    #[test]
    fn git_without_descendants_is_the_only_target() {
        assert_eq!(targets(FETCH_ALL, 201, Reach::Tree), [201]);
        assert_eq!(targets("no numbers here\n12", 100, Reach::Tree), [100]);
    }

    #[test]
    fn a_pull_gives_up_its_fetch_with_what_that_started() {
        let listing = "100 70 git pull --ff-only
            101 100 /Applications/Some App/git-core/git fetch --update-head-ok
            102 101 ssh host
            103 100 git maintenance run --auto";

        assert_eq!(targets(listing, 100, Reach::PullFetch), [100, 101, 102]);
    }

    #[test]
    fn a_pull_keeps_its_fast_forward_and_a_fetch_below_it() {
        let listing = "100 70 git pull --ff-only
            101 100 /usr/lib/git-core/git merge --progress --ff-only FETCH_HEAD
            102 101 git fetch origin --filter=blob:none --stdin";

        assert!(targets(listing, 100, Reach::PullFetch).is_empty());
    }

    #[test]
    fn a_tool_that_is_missing_fails_or_hangs_has_no_output() {
        let mut hangs = Command::new("sleep");
        hangs.arg("30");
        let started = Instant::now();

        assert_eq!(output_of(Command::new("gitwarp-no-such-tool")), None);
        assert_eq!(output_of(Command::new("false")), None);
        assert_eq!(output_of(hangs), None);
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
