//! Submodules as recorded in `.gitmodules` and the index.
//!
//! The state comes from `git submodule status` alone, without a second
//! `git status` run. That means a submodule whose work tree is dirty but
//! still on the recorded commit shows as [`SubmoduleState::Clean`]; a full
//! status belongs to stage 6.

use std::collections::HashSet;
use std::ffi::OsString;

use crate::{check_output, Error, Oid, Repo, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmoduleState {
    /// Checked out at the recorded commit (the work tree may still be dirty).
    Clean,
    /// The checked-out commit differs from the one the superproject records.
    Modified,
    /// Not checked out yet.
    Uninitialized,
    /// A merge left conflicting submodule entries.
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submodule {
    /// Path relative to the work-tree root, `/`-separated.
    pub path: String,
    /// The commit `git submodule status` reported (the checked-out one).
    pub oid: Option<Oid>,
    pub state: SubmoduleState,
}

pub(crate) fn list(repo: &Repo) -> Result<Vec<Submodule>> {
    // `git submodule status` refuses to run without a work tree; a bare
    // repository has no submodules to show.
    if repo.is_bare() {
        return Ok(Vec::new());
    }
    let out = repo
        .read_command()
        .args(["submodule", "status"])
        .output()
        .map_err(Error::Spawn)?;
    match check_output(out, "submodule status") {
        Ok(out) => parse_status(&out.stdout),
        Err(error) => list_mapped(repo, error),
    }
}

/// `git submodule status` dies at the first gitlink `.gitmodules` does not
/// name: ask again for the named ones only. Returns `error`, the failure of the
/// first run, unless such a gitlink explains it.
fn list_mapped(repo: &Repo, error: Error) -> Result<Vec<Submodule>> {
    let Some(mapped) = mapped_gitlinks(repo) else {
        return Err(error);
    };
    // No paths after `--` would mean every gitlink again.
    if mapped.is_empty() {
        return Ok(Vec::new());
    }
    let out = repo
        .read_command()
        .args(["--literal-pathspecs", "submodule", "status", "--"])
        .args(mapped)
        .output()
        .map_err(Error::Spawn)?;
    let out = check_output(out, "submodule status")?;
    parse_status(&out.stdout)
}

/// The gitlinks `.gitmodules` names. `None` when every gitlink is named, or
/// when git cannot tell.
fn mapped_gitlinks(repo: &Repo) -> Option<Vec<OsString>> {
    let index = repo
        .read_command()
        .args(["ls-files", "--stage", "-z"])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    // A conflicted path has one record per stage, next to each other.
    let mut gitlinks: Vec<&[u8]> = index
        .stdout
        .split(|&b| b == 0)
        .filter(|record| record.starts_with(b"160000 "))
        .filter_map(|record| {
            let tab = record.iter().position(|&b| b == b'\t')?;
            record.get(tab + 1..)
        })
        .collect();
    gitlinks.dedup();

    let config = repo
        .read_command()
        .args(["config", "-z", "-f", ".gitmodules", "--get-regexp"])
        .arg(r"^submodule\..*\.path$")
        .output()
        .ok()
        // 1: no such entry, also when there is no `.gitmodules`.
        .filter(|out| matches!(out.status.code(), Some(0 | 1)))?;
    // Each record is `key\nvalue`.
    let named: HashSet<&[u8]> = config
        .stdout
        .split(|&b| b == 0)
        .filter_map(|record| {
            let newline = record.iter().position(|&b| b == b'\n')?;
            record.get(newline + 1..)
        })
        .collect();

    let total = gitlinks.len();
    gitlinks.retain(|path| named.contains(path));
    (gitlinks.len() < total).then(|| gitlinks.into_iter().map(os_path).collect())
}

/// A path as git wrote it, to hand back to git.
#[cfg(unix)]
fn os_path(bytes: &[u8]) -> OsString {
    std::os::unix::ffi::OsStringExt::from_vec(bytes.to_vec())
}

/// Git for Windows writes paths as UTF-8.
#[cfg(not(unix))]
fn os_path(bytes: &[u8]) -> OsString {
    String::from_utf8_lossy(bytes).into_owned().into()
}

fn parse_status(stdout: &[u8]) -> Result<Vec<Submodule>> {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter(|l| !l.is_empty())
        .map(parse_status_line)
        .collect()
}

/// One `git submodule status` line: a prefix character, the commit, a space,
/// the path and optionally ` (describe)`.
fn parse_status_line(line: &str) -> Result<Submodule> {
    let mut chars = line.chars();
    let state = match chars.next() {
        Some(' ') => SubmoduleState::Clean,
        Some('+') => SubmoduleState::Modified,
        Some('-') => SubmoduleState::Uninitialized,
        Some('U') => SubmoduleState::Conflict,
        _ => return Err(Error::Parse("submodule status")),
    };
    let (oid, rest) = line[1..]
        .split_once(' ')
        .ok_or(Error::Parse("submodule status"))?;
    // git prints no ` (describe)` for an uninitialized submodule: whatever
    // follows the oid is the path, parentheses included.
    let path = if state == SubmoduleState::Uninitialized {
        rest
    } else {
        strip_describe(rest)
    }
    .to_owned();
    if path.is_empty() {
        return Err(Error::Parse("submodule path"));
    }
    Ok(Submodule {
        path,
        oid: Oid::from_hex(oid),
        state,
    })
}

/// Drops git's trailing ` (describe)` or ` (heads/main)` decoration. Only a
/// suffix in that exact shape is removed, so paths may contain spaces and
/// parentheses. Only for states where git prints that suffix; an
/// uninitialized submodule has no decoration.
fn strip_describe(path: &str) -> &str {
    if !path.ends_with(')') {
        return path;
    }
    match path.rfind(" (") {
        Some(i) => &path[..i],
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OID: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn parses_every_state() {
        let cases = [
            (' ', SubmoduleState::Clean),
            ('+', SubmoduleState::Modified),
            ('-', SubmoduleState::Uninitialized),
            ('U', SubmoduleState::Conflict),
        ];
        for (prefix, state) in cases {
            let s = parse_status_line(&format!("{prefix}{OID} vendor/lib")).unwrap();
            assert_eq!(s.state, state);
            assert_eq!(s.path, "vendor/lib");
            assert_eq!(s.oid.unwrap().to_string(), OID);
        }
    }

    #[test]
    fn keeps_paths_with_spaces_and_parentheses() {
        let s = parse_status_line(&format!(" {OID} vendor/my lib (v1)")).unwrap();
        assert_eq!(s.path, "vendor/my lib");
        let s = parse_status_line(&format!(" {OID} dir with spaces")).unwrap();
        assert_eq!(s.path, "dir with spaces");
        let s = parse_status_line(&format!(" {OID} odd (name)")).unwrap();
        assert_eq!(s.path, "odd");
    }

    #[test]
    fn an_uninitialized_submodule_keeps_a_parenthesized_path() {
        // git prints no describe suffix for `-`: the whole tail is the path.
        let s = parse_status_line(&format!("-{OID} odd (name)")).unwrap();
        assert_eq!(s.state, SubmoduleState::Uninitialized);
        assert_eq!(s.path, "odd (name)");
    }

    #[test]
    fn rejects_a_malformed_line() {
        assert!(parse_status_line("").is_err());
        assert!(parse_status_line(&format!("x{OID} vendor/lib")).is_err());
        assert!(parse_status_line(&format!(" {OID}")).is_err());
        // A broken commit still yields the entry, with no oid.
        let s = parse_status_line(" deadbeef vendor/lib").unwrap();
        assert_eq!(s.oid, None);
    }

    #[test]
    fn strip_describe_only_touches_a_trailing_decoration() {
        assert_eq!(strip_describe("vendor/lib (v1.0)"), "vendor/lib");
        assert_eq!(strip_describe("vendor/lib"), "vendor/lib");
        assert_eq!(strip_describe("vendor/(lib)"), "vendor/(lib)");
        assert_eq!(strip_describe("vendor/lib (v1"), "vendor/lib (v1");
    }
}
