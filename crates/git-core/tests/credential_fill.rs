//! `credential fill` must only ask the configured helper, never an askpass
//! program that would open a dialog. A `sh` script stands in for git and cuts
//! it off from the user's own configuration and helpers.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

use git_core::credential::{fill, Credential};
use git_core::{Git, GitChoice};

/// A shell writes the script: a write handle in this process could leak into
/// a child of a parallel test and make running it fail with ETXTBSY.
fn write_script(path: &Path, text: &str) {
    let out = Command::new("sh")
        .args(["-c", r#"printf '%s' "$2" > "$1" && chmod +x "$1""#, "sh"])
        .arg(path)
        .arg(text)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

struct Sandbox {
    dir: tempfile::TempDir,
    marker: PathBuf,
    askpass: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("asked");
        let askpass = dir.path().join("askpass");
        write_script(
            &askpass,
            &format!("#!/bin/sh\n: > '{}'\nexit 1\n", marker.display()),
        );
        Self {
            dir,
            marker,
            askpass,
        }
    }

    /// A git that sees only `config`, and `SSH_ASKPASS` when given.
    fn git(&self, config: &str, ssh_askpass: Option<&Path>) -> Git {
        let home = self.dir.path().display();
        let global = self.dir.path().join("config");
        std::fs::write(&global, config).unwrap();
        let ssh = match ssh_askpass {
            Some(path) => format!("export SSH_ASKPASS='{}'", path.display()),
            None => "unset SSH_ASKPASS".to_owned(),
        };
        let script = self.dir.path().join("git");
        write_script(
            &script,
            &format!(
                "#!/bin/sh\n\
                 export HOME='{home}' XDG_CONFIG_HOME='{home}'\n\
                 export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL='{global}'\n\
                 unset GIT_CONFIG_PARAMETERS GIT_CONFIG_COUNT\n\
                 {ssh}\n\
                 if [ -n \"$GIT_ASKPASS\" ]; then unset GIT_ASKPASS; fi\n\
                 cd '{home}' || exit 1\n\
                 exec git \"$@\"\n",
                global = global.display(),
            ),
        );
        Git::resolve(GitChoice::Custom(script)).unwrap().git
    }
}

#[test]
fn ssh_askpass_is_not_asked() {
    let sandbox = Sandbox::new();
    let git = sandbox.git("", Some(&sandbox.askpass));

    assert_eq!(fill(&git, "example.invalid").unwrap(), None);
    assert!(!sandbox.marker.exists(), "askpass was run");
}

#[test]
fn core_askpass_is_not_asked() {
    let sandbox = Sandbox::new();
    let config = format!("[core]\n\taskPass = \"{}\"\n", sandbox.askpass.display());
    let git = sandbox.git(&config, None);

    assert_eq!(fill(&git, "example.invalid").unwrap(), None);
    assert!(!sandbox.marker.exists(), "askpass was run");
}

#[test]
fn a_helper_credential_is_returned() {
    let sandbox = Sandbox::new();
    let git = sandbox.git(
        "[credential]\n\thelper = \"!f() { echo username=alice; echo password=s3cret; }; f\"\n",
        Some(&sandbox.askpass),
    );

    assert_eq!(
        fill(&git, "example.invalid").unwrap(),
        Some(Credential {
            username: "alice".to_owned(),
            password: "s3cret".to_owned(),
        })
    );
    assert!(!sandbox.marker.exists(), "askpass was run");
}
