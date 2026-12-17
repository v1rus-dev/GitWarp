//! The project model: a named group of git repositories that GitWarp stores in
//! its settings and opens in one window.
//!
//! Everything here is pure (no GPUI): the types that are persisted in
//! `settings.json` and the operations the dialogs and the Welcome screen run
//! on a `Vec<ProjectRecord>`. The caller applies them inside
//! `update_settings`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use git_core::PathProbe;
use serde::{Deserialize, Serialize};

use crate::format::display_path;

/// A named group of repositories.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectRecord {
    /// Stable, never empty, unique: a rename keeps open windows and
    /// `last_project` valid. `"p"` plus 16 hex digits.
    pub id: String,
    /// Trimmed, non-empty, unique case-insensitively.
    pub name: String,
    /// The folder that was scanned (enables Rescan); `None` for a project
    /// made from repositories anywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    /// At least one, unique by path, in insertion order.
    pub repos: Vec<ProjectRepo>,
    /// Where the project was opened last; falls back to the first repository.
    #[serde(default)]
    pub last_repo: Option<PathBuf>,
    /// Unix seconds; orders Welcome and gives its "when".
    #[serde(default)]
    pub last_opened: u64,
    /// Repositories the tab strip hides.
    #[serde(default)]
    pub hidden_tabs: Vec<PathBuf>,
    /// Repositories a rescan banner was dismissed for.
    #[serde(default)]
    pub dismissed_found: Vec<PathBuf>,
}

/// One repository of a project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectRepo {
    /// The canonical repository root.
    pub path: PathBuf,
}

/// How a project's repositories are laid out in its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectLayout {
    #[default]
    Panel,
    Tabs,
}

/// Why a project name cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    Empty,
    Duplicate,
}

/// Why a project cannot be created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateError {
    Name(NameError),
    /// A project needs at least one repository.
    NoRepos,
}

/// What a folder offered as an extra repository of a project turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddRepoCheck {
    Ok {
        name: String,
        branch: Option<String>,
    },
    NotARepository,
    /// The path is already in the list; carries the repository's name.
    Duplicate {
        name: String,
    },
    /// A linked worktree: its main repository should be added instead.
    LinkedWorktree {
        main: Option<String>,
    },
    Missing,
}

/// What the Welcome row's second line says about where a project lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectWhere {
    /// The scanned folder, `~`-shortened.
    Folder(String),
    /// No folder and the repositories sit in two or more parent folders: how many.
    Locations(usize),
}

impl ProjectRecord {
    /// The repository the project opens at: the last one used when it is
    /// still part of the project, else the first.
    pub fn open_target(&self) -> Option<&Path> {
        self.last_repo
            .as_deref()
            .filter(|last| self.repos.iter().any(|repo| repo.path == *last))
            .or_else(|| self.repos.first().map(|repo| repo.path.as_path()))
    }
}

/// A new id: `"p"` and 16 hex digits of the clock's nanoseconds xor a counter.
pub fn generate_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("p{:016x}", nanos ^ COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// The name a project gets when it is made from `folder`: its last component.
pub fn default_project_name(folder: &Path) -> String {
    folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| folder.display().to_string())
}

/// The trimmed `name` when it can name a project. `except` is the id of the
/// project being renamed, so it may keep its own name (also in another case).
pub fn validate_project_name(
    projects: &[ProjectRecord],
    name: &str,
    except: Option<&str>,
) -> Result<String, NameError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(NameError::Empty);
    }
    let lower = name.to_lowercase();
    let taken = projects
        .iter()
        .filter(|project| Some(project.id.as_str()) != except)
        .any(|project| project.name.trim().to_lowercase() == lower);
    if taken {
        Err(NameError::Duplicate)
    } else {
        Ok(name.to_owned())
    }
}

/// Adds a project at the front of `projects` and returns its id. `repos` are
/// deduplicated, keeping the first of each path.
pub fn create_project(
    projects: &mut Vec<ProjectRecord>,
    name: &str,
    folder: Option<PathBuf>,
    repos: &[PathBuf],
    now: u64,
) -> Result<String, CreateError> {
    let name = validate_project_name(projects, name, None).map_err(CreateError::Name)?;
    let mut seen = HashSet::new();
    let repos: Vec<ProjectRepo> = repos
        .iter()
        .filter(|path| seen.insert(path.as_path()))
        .map(|path| ProjectRepo { path: path.clone() })
        .collect();
    if repos.is_empty() {
        return Err(CreateError::NoRepos);
    }
    let mut id = generate_id();
    while projects.iter().any(|project| project.id == id) {
        id = generate_id();
    }
    projects.insert(
        0,
        ProjectRecord {
            id: id.clone(),
            name,
            folder,
            repos,
            last_repo: None,
            last_opened: now,
            hidden_tabs: Vec::new(),
            dismissed_found: Vec::new(),
        },
    );
    Ok(id)
}

/// Renames the project `id`. An unknown id changes nothing.
pub fn rename_project(
    projects: &mut [ProjectRecord],
    id: &str,
    name: &str,
) -> Result<(), NameError> {
    let name = validate_project_name(projects, name, Some(id))?;
    if let Some(project) = projects.iter_mut().find(|project| project.id == id) {
        project.name = name;
    }
    Ok(())
}

/// Removes the project `id` and returns it.
pub fn remove_project(projects: &mut Vec<ProjectRecord>, id: &str) -> Option<ProjectRecord> {
    let index = projects.iter().position(|project| project.id == id)?;
    Some(projects.remove(index))
}

/// Records that the project `id` was opened at `repo` at `now`. A repository
/// that is not part of the project is not remembered. Returns whether the
/// project exists.
pub fn set_last_repo(projects: &mut [ProjectRecord], id: &str, repo: &Path, now: u64) -> bool {
    let Some(project) = projects.iter_mut().find(|project| project.id == id) else {
        return false;
    };
    if project.repos.iter().any(|r| r.path == repo) {
        project.last_repo = Some(repo.to_path_buf());
    }
    project.last_opened = now;
    true
}

/// Keeps `hidden_tabs` valid: repeated entries and paths that are not a
/// repository of the project go, and when no repository would be left with a
/// tab, all tabs show again (at least one stays visible).
pub fn keep_a_tab_visible(project: &mut ProjectRecord) {
    let mut seen = std::collections::HashSet::new();
    let repos = &project.repos;
    project
        .hidden_tabs
        .retain(|tab| repos.iter().any(|repo| repo.path == *tab) && seen.insert(tab.clone()));
    if project.hidden_tabs.len() >= project.repos.len() {
        project.hidden_tabs.clear();
    }
}

/// Why a repository cannot be removed from a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveRepoError {
    /// The project is not stored (any more).
    UnknownProject,
    /// The path is not one of the project's repositories.
    UnknownRepo,
    /// A project keeps at least one repository.
    LastRepo,
}

/// Removes the repository `repo` from the project `id`; the folder on disk is
/// not touched. The repository is forgotten wherever else the record keeps it
/// (last used, hidden tabs, dismissed finds).
pub fn remove_repo(
    projects: &mut [ProjectRecord],
    id: &str,
    repo: &Path,
) -> Result<(), RemoveRepoError> {
    let project = projects
        .iter_mut()
        .find(|project| project.id == id)
        .ok_or(RemoveRepoError::UnknownProject)?;
    let index = project
        .repos
        .iter()
        .position(|r| r.path == repo)
        .ok_or(RemoveRepoError::UnknownRepo)?;
    if project.repos.len() < 2 {
        return Err(RemoveRepoError::LastRepo);
    }
    project.repos.remove(index);
    if project.last_repo.as_deref() == Some(repo) {
        project.last_repo = None;
    }
    project.hidden_tabs.retain(|path| path != repo);
    project.dismissed_found.retain(|path| path != repo);
    keep_a_tab_visible(project);
    Ok(())
}

/// Appends `paths` to the repositories of the project `id`, skipping those it
/// already has (and repeats in `paths`). An added repository is no longer a
/// dismissed find. Returns how many were added.
pub fn add_repos(projects: &mut [ProjectRecord], id: &str, paths: &[PathBuf]) -> usize {
    let Some(project) = projects.iter_mut().find(|project| project.id == id) else {
        return 0;
    };
    let mut added = 0;
    for path in paths {
        if project.repos.iter().any(|repo| repo.path == *path) {
            continue;
        }
        project.repos.push(ProjectRepo { path: path.clone() });
        project
            .dismissed_found
            .retain(|dismissed| dismissed != path);
        added += 1;
    }
    added
}

/// What [`relocate_repo`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relocated {
    /// The new path is the old one: nothing changed.
    Unchanged,
    /// The repository now has the new path, at its old position.
    Moved,
    /// The project already has the new path: nothing changed (the missing
    /// entry stays, so no repository silently disappears).
    Duplicate,
}

/// Points the repository `old` of the project `id` at `new` (Locate…). The
/// position in the list, the last-used mark and a hidden tab move with it; when
/// the project already holds `new` the record is left as it is and
/// [`Relocated::Duplicate`] says so. `None` when the project or `old` is unknown.
pub fn relocate_repo(
    projects: &mut [ProjectRecord],
    id: &str,
    old: &Path,
    new: &Path,
) -> Option<Relocated> {
    let project = projects.iter_mut().find(|project| project.id == id)?;
    let index = project.repos.iter().position(|repo| repo.path == old)?;
    if old == new {
        return Some(Relocated::Unchanged);
    }
    if project.repos.iter().any(|repo| repo.path == new) {
        return Some(Relocated::Duplicate);
    }
    project.repos[index].path = new.to_path_buf();
    if project.last_repo.as_deref() == Some(old) {
        project.last_repo = Some(new.to_path_buf());
    }
    let was_hidden = project.hidden_tabs.iter().any(|path| path == old);
    project.hidden_tabs.retain(|path| path != old);
    if was_hidden && !project.hidden_tabs.iter().any(|path| path == new) {
        project.hidden_tabs.push(new.to_path_buf());
    }
    project
        .dismissed_found
        .retain(|path| path != old && path != new);
    keep_a_tab_visible(project);
    Some(Relocated::Moved)
}

/// Remembers that the rescan banner was dismissed for `paths`.
pub fn dismiss_found(projects: &mut [ProjectRecord], id: &str, paths: &[PathBuf]) {
    let Some(project) = projects.iter_mut().find(|project| project.id == id) else {
        return;
    };
    for path in paths {
        if !project.dismissed_found.contains(path) {
            project.dismissed_found.push(path.clone());
        }
    }
}

/// The repositories a rescan newly found: `scanned` minus what the project
/// already has minus what was dismissed, in the scan's order.
pub fn rescan_diff(
    scanned: &[PathBuf],
    existing: &[ProjectRepo],
    dismissed: &[PathBuf],
) -> Vec<PathBuf> {
    scanned
        .iter()
        .filter(|path| !existing.iter().any(|repo| repo.path == **path))
        .filter(|path| !dismissed.contains(path))
        .cloned()
        .collect()
}

/// What hiding a tab did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HideTab {
    Hidden,
    /// The strip keeps at least one tab: nothing changed.
    LastVisible,
    /// Not a repository of the project (or the project is unknown), or already
    /// hidden: nothing changed.
    Ignored,
}

/// Hides the tab of `repo` in the project `id`; the repository stays in the
/// project. The last visible tab is never hidden.
pub fn hide_tab(projects: &mut [ProjectRecord], id: &str, repo: &Path) -> HideTab {
    let Some(project) = projects.iter_mut().find(|project| project.id == id) else {
        return HideTab::Ignored;
    };
    if !project.repos.iter().any(|r| r.path == repo)
        || project.hidden_tabs.iter().any(|p| p == repo)
    {
        return HideTab::Ignored;
    }
    let visible = project
        .repos
        .iter()
        .filter(|r| !project.hidden_tabs.contains(&r.path))
        .count();
    if visible < 2 {
        return HideTab::LastVisible;
    }
    project.hidden_tabs.push(repo.to_path_buf());
    HideTab::Hidden
}

/// Shows the tab of `repo` again. Returns whether it was hidden.
pub fn show_tab(projects: &mut [ProjectRecord], id: &str, repo: &Path) -> bool {
    let Some(project) = projects.iter_mut().find(|project| project.id == id) else {
        return false;
    };
    let before = project.hidden_tabs.len();
    project.hidden_tabs.retain(|path| path != repo);
    project.hidden_tabs.len() != before
}

/// The repository Ctrl+Tab (`forward`) or Ctrl+Shift+Tab goes to from
/// `current`: the next one in the project's order that is not in `hidden`,
/// wrapping around. A `current` that is hidden (or not listed) still gives a
/// starting point. A lone repository gives itself; no repositories, `None`.
pub fn next_repo(
    repos: &[ProjectRepo],
    hidden: &[PathBuf],
    current: &Path,
    forward: bool,
) -> Option<PathBuf> {
    let count = repos.len();
    let start = repos.iter().position(|repo| repo.path == current);
    for step in 1..=count {
        let index = match (start, forward) {
            (Some(start), true) => (start + step) % count,
            (Some(start), false) => (start + count - step % count) % count,
            (None, true) => step - 1,
            (None, false) => count - step,
        };
        let path = &repos[index].path;
        if !hidden.contains(path) {
            return Some(path.clone());
        }
    }
    // Everything is hidden: stay.
    repos
        .iter()
        .find(|r| r.path == current)
        .map(|r| r.path.clone())
}

/// The project that was made from exactly this scanned `folder`.
pub fn project_for_folder<'a>(
    projects: &'a [ProjectRecord],
    folder: &Path,
) -> Option<&'a ProjectRecord> {
    projects
        .iter()
        .find(|project| project.folder.as_deref() == Some(folder))
}

/// Where the project lives, for the Welcome row.
pub fn project_where(project: &ProjectRecord, home: Option<&Path>) -> ProjectWhere {
    match &project.folder {
        Some(folder) => ProjectWhere::Folder(display_path(folder, home)),
        None => {
            let parents: HashSet<&Path> = project
                .repos
                .iter()
                .filter_map(|repo| repo.path.parent())
                .collect();
            // Repositories that all sit in one folder read as that folder.
            match parents.iter().next() {
                Some(parent) if parents.len() == 1 => {
                    ProjectWhere::Folder(display_path(parent, home))
                }
                _ => ProjectWhere::Locations(parents.len()),
            }
        }
    }
}

/// `path` resolved through symlinks, without the `\\?\` prefix Windows adds
/// (git does not take it); `path` itself when it cannot be resolved.
pub fn canonical_root(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    match resolved.to_str() {
        Some(text) => match text.strip_prefix(r"\\?\UNC\") {
            Some(rest) => PathBuf::from(format!(r"\\{rest}")),
            None => PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text)),
        },
        None => resolved,
    }
}

/// The branch `HEAD` of the repository at `path` points at; `None` when it is
/// detached or unreadable. File system only.
pub fn repo_branch(path: &Path) -> Option<String> {
    let dot_git = path.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        // A `gitdir: <path>` pointer file (submodule, worktree).
        let text = fs::read_to_string(&dot_git).ok()?;
        let target = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
        if target.is_absolute() {
            target
        } else {
            path.join(target)
        }
    };
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let name = head.trim().strip_prefix("ref:")?.trim();
    name.strip_prefix("refs/heads/").map(str::to_owned)
}

/// Classifies `path` (a canonical folder) as an extra repository of a project
/// whose list already holds `existing`. File system only.
pub fn check_add_repo(existing: &[PathBuf], path: &Path) -> AddRepoCheck {
    let name_of = |path: &Path| default_project_name(path);
    match git_core::probe_repo_path(path) {
        PathProbe::Missing | PathProbe::NotADirectory => AddRepoCheck::Missing,
        PathProbe::Unreadable(_) => AddRepoCheck::NotARepository,
        PathProbe::BrokenWorktree { main_repo, .. } => AddRepoCheck::LinkedWorktree {
            main: main_repo.as_deref().map(name_of),
        },
        PathProbe::Candidate { linked: true } => AddRepoCheck::LinkedWorktree {
            main: git_core::linked_worktree_main(path).as_deref().map(name_of),
        },
        PathProbe::Candidate { linked: false } => {
            if existing.iter().any(|known| known == path) {
                AddRepoCheck::Duplicate {
                    name: name_of(path),
                }
            } else if fs::symlink_metadata(path.join(".git")).is_err() {
                // The folder itself must be the root: `Repo::open` would
                // accept a folder inside some other repository.
                AddRepoCheck::NotARepository
            } else {
                AddRepoCheck::Ok {
                    name: name_of(path),
                    branch: repo_branch(path),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn project(id: &str, name: &str) -> ProjectRecord {
        ProjectRecord {
            id: id.to_owned(),
            name: name.to_owned(),
            folder: None,
            repos: vec![ProjectRepo {
                path: PathBuf::from("/r/a"),
            }],
            last_repo: None,
            last_opened: 0,
            hidden_tabs: Vec::new(),
            dismissed_found: Vec::new(),
        }
    }

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    /// A unique temp directory removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "gitwarp-projects-{}-{name}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fake_repo(root: &Path, rel: &str, head: &str) -> PathBuf {
        let repo = root.join(rel);
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".git/HEAD"), head).unwrap();
        repo
    }

    fn two_repo_project() -> Vec<ProjectRecord> {
        let mut record = project("p1", "web");
        record.repos = paths(&["/r/a", "/r/b", "/r/c"])
            .into_iter()
            .map(|path| ProjectRepo { path })
            .collect();
        vec![record]
    }

    fn repo_paths(projects: &[ProjectRecord]) -> Vec<PathBuf> {
        projects[0].repos.iter().map(|r| r.path.clone()).collect()
    }

    #[test]
    fn rescan_finds_what_is_neither_in_the_project_nor_dismissed() {
        let existing: Vec<ProjectRepo> = paths(&["/w/a", "/w/b"])
            .into_iter()
            .map(|path| ProjectRepo { path })
            .collect();
        let scanned = paths(&["/w/a", "/w/b", "/w/c", "/w/d"]);
        assert_eq!(
            rescan_diff(&scanned, &existing, &paths(&["/w/d"])),
            paths(&["/w/c"])
        );
        assert_eq!(
            rescan_diff(&scanned, &existing, &[]),
            paths(&["/w/c", "/w/d"])
        );
        assert!(rescan_diff(&paths(&["/w/a"]), &existing, &[]).is_empty());
    }

    #[test]
    fn dismissing_remembers_each_path_once() {
        let mut projects = two_repo_project();
        dismiss_found(&mut projects, "p1", &paths(&["/w/x", "/w/y"]));
        dismiss_found(&mut projects, "p1", &paths(&["/w/y", "/w/z"]));
        assert_eq!(
            projects[0].dismissed_found,
            paths(&["/w/x", "/w/y", "/w/z"])
        );
    }

    #[test]
    fn adding_repos_appends_and_skips_known_paths() {
        let mut projects = two_repo_project();
        projects[0].dismissed_found = paths(&["/r/d"]);
        let added = add_repos(
            &mut projects,
            "p1",
            &paths(&["/r/b", "/r/d", "/r/d", "/r/e"]),
        );
        assert_eq!(added, 2);
        assert_eq!(
            repo_paths(&projects),
            paths(&["/r/a", "/r/b", "/r/c", "/r/d", "/r/e"])
        );
        assert!(projects[0].dismissed_found.is_empty());
        assert_eq!(add_repos(&mut projects, "nope", &paths(&["/r/f"])), 0);
    }

    #[test]
    fn relocating_keeps_the_order_and_the_last_repo() {
        let mut projects = two_repo_project();
        projects[0].last_repo = Some(PathBuf::from("/r/b"));
        projects[0].hidden_tabs = paths(&["/r/b"]);
        let outcome = relocate_repo(
            &mut projects,
            "p1",
            Path::new("/r/b"),
            Path::new("/moved/b"),
        );
        assert_eq!(outcome, Some(Relocated::Moved));
        assert_eq!(repo_paths(&projects), paths(&["/r/a", "/moved/b", "/r/c"]));
        assert_eq!(projects[0].last_repo, Some(PathBuf::from("/moved/b")));
        assert_eq!(projects[0].hidden_tabs, paths(&["/moved/b"]));
    }

    #[test]
    fn relocating_onto_a_known_path_is_a_duplicate_and_changes_nothing() {
        let mut projects = two_repo_project();
        projects[0].last_repo = Some(PathBuf::from("/r/a"));
        let before = projects.clone();
        let outcome = relocate_repo(&mut projects, "p1", Path::new("/r/a"), Path::new("/r/c"));
        assert_eq!(outcome, Some(Relocated::Duplicate));
        assert_eq!(projects, before, "the missing entry stays");
    }

    #[test]
    fn relocating_to_the_same_or_an_unknown_path() {
        let mut projects = two_repo_project();
        assert_eq!(
            relocate_repo(&mut projects, "p1", Path::new("/r/a"), Path::new("/r/a")),
            Some(Relocated::Unchanged)
        );
        assert_eq!(
            relocate_repo(&mut projects, "p1", Path::new("/r/x"), Path::new("/r/y")),
            None
        );
        assert_eq!(
            relocate_repo(&mut projects, "p9", Path::new("/r/a"), Path::new("/r/y")),
            None
        );
        assert_eq!(repo_paths(&projects), paths(&["/r/a", "/r/b", "/r/c"]));
    }

    #[test]
    fn a_project_needs_a_name() {
        let projects = vec![project("p1", "web")];
        assert_eq!(
            validate_project_name(&projects, "", None),
            Err(NameError::Empty)
        );
        assert_eq!(
            validate_project_name(&projects, "  \t ", None),
            Err(NameError::Empty)
        );
    }

    #[test]
    fn a_name_is_trimmed() {
        assert_eq!(
            validate_project_name(&[], "  docs  ", None),
            Ok("docs".to_owned())
        );
    }

    #[test]
    fn names_are_unique_case_insensitively() {
        let projects = vec![project("p1", "Home-Lab")];
        assert_eq!(
            validate_project_name(&projects, " home-lab ", None),
            Err(NameError::Duplicate)
        );
        assert_eq!(
            validate_project_name(&projects, "other", None),
            Ok("other".to_owned())
        );
    }

    #[test]
    fn a_rename_to_its_own_name_is_allowed() {
        let projects = vec![project("p1", "web"), project("p2", "docs")];
        assert_eq!(
            validate_project_name(&projects, "WEB", Some("p1")),
            Ok("WEB".to_owned())
        );
        assert_eq!(
            validate_project_name(&projects, "docs", Some("p1")),
            Err(NameError::Duplicate)
        );
    }

    #[test]
    fn create_dedupes_the_paths_sets_the_time_and_picks_a_unique_id() {
        let mut projects = vec![project("p1", "old")];
        let repos = paths(&["/r/a", "/r/b", "/r/a"]);
        let first = create_project(&mut projects, " web ", None, &repos, 77).unwrap();
        let second = create_project(&mut projects, "docs", None, &repos, 78).unwrap();
        assert_ne!(first, second);
        assert!(first.starts_with('p') && first.len() == 17, "{first}");
        // The newest project is first.
        assert_eq!(projects[0].name, "docs");
        let web = &projects[1];
        assert_eq!(web.name, "web");
        assert_eq!(web.last_opened, 77);
        assert_eq!(
            web.repos.iter().map(|r| r.path.clone()).collect::<Vec<_>>(),
            paths(&["/r/a", "/r/b"])
        );
    }

    #[test]
    fn create_rejects_a_bad_name_and_an_empty_list() {
        let mut projects = vec![project("p1", "web")];
        assert_eq!(
            create_project(&mut projects, "Web", None, &paths(&["/r/a"]), 1),
            Err(CreateError::Name(NameError::Duplicate))
        );
        assert_eq!(
            create_project(&mut projects, "docs", None, &[], 1),
            Err(CreateError::NoRepos)
        );
        assert_eq!(projects.len(), 1);
    }

    #[test]
    fn rename_changes_the_name_and_keeps_the_id() {
        let mut projects = vec![project("p1", "web"), project("p2", "docs")];
        assert_eq!(rename_project(&mut projects, "p1", " site "), Ok(()));
        assert_eq!(projects[0].name, "site");
        assert_eq!(projects[0].id, "p1");
        assert_eq!(
            rename_project(&mut projects, "p1", "DOCS"),
            Err(NameError::Duplicate)
        );
        assert_eq!(
            rename_project(&mut projects, "p1", " "),
            Err(NameError::Empty)
        );
        assert_eq!(projects[0].name, "site");
    }

    #[test]
    fn remove_returns_the_project() {
        let mut projects = vec![project("p1", "web"), project("p2", "docs")];
        assert_eq!(remove_project(&mut projects, "nope"), None);
        assert_eq!(remove_project(&mut projects, "p1").unwrap().name, "web");
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].id, "p2");
    }

    #[test]
    fn set_last_repo_remembers_members_only_and_stamps_the_time() {
        let mut projects = vec![project("p1", "web")];
        projects[0].repos.push(ProjectRepo {
            path: PathBuf::from("/r/b"),
        });
        assert!(set_last_repo(&mut projects, "p1", Path::new("/r/b"), 50));
        assert_eq!(projects[0].last_repo, Some(PathBuf::from("/r/b")));
        assert_eq!(projects[0].last_opened, 50);
        assert!(set_last_repo(&mut projects, "p1", Path::new("/x"), 60));
        assert_eq!(projects[0].last_repo, Some(PathBuf::from("/r/b")));
        assert_eq!(projects[0].last_opened, 60);
        assert!(!set_last_repo(&mut projects, "zz", Path::new("/r/b"), 70));
    }

    #[test]
    fn the_open_target_is_the_last_repo_or_the_first() {
        let mut p = project("p1", "web");
        p.repos.push(ProjectRepo {
            path: PathBuf::from("/r/b"),
        });
        assert_eq!(p.open_target(), Some(Path::new("/r/a")));
        p.last_repo = Some(PathBuf::from("/r/b"));
        assert_eq!(p.open_target(), Some(Path::new("/r/b")));
        p.last_repo = Some(PathBuf::from("/gone"));
        assert_eq!(p.open_target(), Some(Path::new("/r/a")));
    }

    #[test]
    fn the_default_name_is_the_folder_name() {
        assert_eq!(
            default_project_name(Path::new("/home/u/work/web-platform")),
            "web-platform"
        );
        assert_eq!(default_project_name(Path::new("/")), "/");
    }

    #[test]
    fn where_is_the_folder_or_the_number_of_locations() {
        let mut p = project("p1", "web");
        p.folder = Some(PathBuf::from("/home/u/work/web"));
        assert_eq!(
            project_where(&p, Some(Path::new("/home/u"))),
            ProjectWhere::Folder(format!("~{0}work{0}web", std::path::MAIN_SEPARATOR))
        );
        p.folder = None;
        p.repos = ["/a/x", "/a/y", "/b/z"]
            .iter()
            .map(|path| ProjectRepo {
                path: PathBuf::from(path),
            })
            .collect();
        assert_eq!(project_where(&p, None), ProjectWhere::Locations(2));
        // One shared parent folder reads as that folder.
        p.repos.pop();
        assert_eq!(
            project_where(&p, None),
            ProjectWhere::Folder(Path::new("/a").display().to_string())
        );
    }

    #[test]
    fn a_project_is_found_by_its_scanned_folder() {
        let mut a = project("p1", "web");
        a.folder = Some(PathBuf::from("/w/web"));
        let b = project("p2", "docs");
        let projects = vec![b, a];
        assert_eq!(
            project_for_folder(&projects, Path::new("/w/web")).map(|p| p.id.as_str()),
            Some("p1")
        );
        assert!(project_for_folder(&projects, Path::new("/w")).is_none());
    }

    #[test]
    fn the_record_round_trips_and_old_files_get_defaults() {
        let record = ProjectRecord {
            folder: Some(PathBuf::from("/w")),
            last_repo: Some(PathBuf::from("/r/a")),
            last_opened: 9,
            ..project("p1", "web")
        };
        let json = serde_json::to_string(&record).unwrap();
        assert_eq!(
            serde_json::from_str::<ProjectRecord>(&json).unwrap(),
            record
        );
        let minimal: ProjectRecord =
            serde_json::from_str(r#"{"id":"p1","name":"web","repos":[{"path":"/r/a"}]}"#).unwrap();
        assert_eq!(minimal, project("p1", "web"));
        assert!(!serde_json::to_string(&minimal).unwrap().contains("folder"));
    }

    #[test]
    fn add_check_accepts_a_repository_root_and_reads_its_branch() {
        let dir = TempDir::new("add-ok");
        let repo = fake_repo(&dir.0, "tools", "ref: refs/heads/feat/x\n");
        assert_eq!(
            check_add_repo(&[], &repo),
            AddRepoCheck::Ok {
                name: "tools".to_owned(),
                branch: Some("feat/x".to_owned())
            }
        );
        let detached = fake_repo(&dir.0, "det", "0123456789abcdef\n");
        assert_eq!(
            check_add_repo(&[], &detached),
            AddRepoCheck::Ok {
                name: "det".to_owned(),
                branch: None
            }
        );
    }

    #[test]
    fn add_check_rejects_plain_missing_and_duplicate_folders() {
        let dir = TempDir::new("add-bad");
        let plain = dir.0.join("notes");
        fs::create_dir_all(&plain).unwrap();
        assert_eq!(check_add_repo(&[], &plain), AddRepoCheck::NotARepository);
        assert_eq!(
            check_add_repo(&[], &dir.0.join("nope")),
            AddRepoCheck::Missing
        );
        let repo = fake_repo(&dir.0, "api", "ref: refs/heads/main\n");
        assert_eq!(
            check_add_repo(std::slice::from_ref(&repo), &repo),
            AddRepoCheck::Duplicate {
                name: "api".to_owned()
            }
        );
    }

    #[test]
    fn add_check_sends_a_linked_worktree_to_its_main_repository() {
        let dir = TempDir::new("add-linked");
        let main = fake_repo(&dir.0, "api", "ref: refs/heads/main\n");
        let gitdir = main.join(".git/worktrees/hotfix");
        fs::create_dir_all(&gitdir).unwrap();
        fs::write(gitdir.join("commondir"), "../..\n").unwrap();
        let linked = dir.0.join("api-hotfix");
        fs::create_dir_all(&linked).unwrap();
        fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        assert_eq!(
            check_add_repo(&[], &linked),
            AddRepoCheck::LinkedWorktree {
                main: Some("api".to_owned())
            }
        );
    }

    #[test]
    fn removing_a_repository_never_leaves_every_tab_hidden() {
        let mut projects = two_repo_project();
        // B and C are hidden; removing the only visible one (A) would hide all.
        projects[0].hidden_tabs = paths(&["/r/b", "/r/c"]);
        assert_eq!(remove_repo(&mut projects, "p1", Path::new("/r/a")), Ok(()));
        assert!(projects[0].hidden_tabs.is_empty());
    }

    #[test]
    fn keep_a_tab_visible_dedupes_drops_strangers_and_never_hides_all() {
        let mut project = project("p1", "web");
        project.repos = vec![
            ProjectRepo {
                path: PathBuf::from("/r/a"),
            },
            ProjectRepo {
                path: PathBuf::from("/r/b"),
            },
        ];
        project.hidden_tabs = paths(&["/r/b", "/r/b", "/r/gone"]);
        keep_a_tab_visible(&mut project);
        assert_eq!(project.hidden_tabs, paths(&["/r/b"]), "A stays visible");
        project.hidden_tabs = paths(&["/r/a", "/r/b"]);
        keep_a_tab_visible(&mut project);
        assert!(project.hidden_tabs.is_empty());
    }

    #[test]
    fn remove_repo_forgets_the_repository_and_keeps_the_last_one() {
        let mut projects = vec![project("p1", "web")];
        projects[0].repos.push(ProjectRepo {
            path: PathBuf::from("/r/b"),
        });
        projects[0].last_repo = Some(PathBuf::from("/r/b"));
        projects[0].hidden_tabs = paths(&["/r/b"]);
        projects[0].dismissed_found = paths(&["/r/b", "/r/z"]);

        assert_eq!(
            remove_repo(&mut projects, "nope", Path::new("/r/b")),
            Err(RemoveRepoError::UnknownProject)
        );
        assert_eq!(
            remove_repo(&mut projects, "p1", Path::new("/r/x")),
            Err(RemoveRepoError::UnknownRepo)
        );
        assert_eq!(remove_repo(&mut projects, "p1", Path::new("/r/b")), Ok(()));
        assert_eq!(projects[0].repos.len(), 1);
        assert_eq!(projects[0].last_repo, None);
        assert!(projects[0].hidden_tabs.is_empty());
        assert_eq!(projects[0].dismissed_found, paths(&["/r/z"]));
        assert_eq!(
            remove_repo(&mut projects, "p1", Path::new("/r/a")),
            Err(RemoveRepoError::LastRepo)
        );
        assert_eq!(projects[0].repos.len(), 1);
    }

    fn repos(names: &[&str]) -> Vec<ProjectRepo> {
        names
            .iter()
            .map(|name| ProjectRepo {
                path: PathBuf::from(name),
            })
            .collect()
    }

    #[test]
    fn next_repo_wraps_and_skips_hidden_tabs() {
        let all = repos(&["/r/a", "/r/b", "/r/c"]);
        let none: Vec<PathBuf> = Vec::new();
        let next = |hidden: &[PathBuf], current: &str, forward: bool| {
            next_repo(&all, hidden, Path::new(current), forward)
        };
        assert_eq!(next(&none, "/r/a", true), Some(PathBuf::from("/r/b")));
        assert_eq!(next(&none, "/r/c", true), Some(PathBuf::from("/r/a")));
        assert_eq!(next(&none, "/r/a", false), Some(PathBuf::from("/r/c")));
        assert_eq!(next(&none, "/r/b", false), Some(PathBuf::from("/r/a")));
        let hidden = paths(&["/r/b"]);
        assert_eq!(next(&hidden, "/r/a", true), Some(PathBuf::from("/r/c")));
        assert_eq!(next(&hidden, "/r/c", false), Some(PathBuf::from("/r/a")));
        // The shown repository is hidden: the move starts from its place.
        assert_eq!(next(&hidden, "/r/b", true), Some(PathBuf::from("/r/c")));
        assert_eq!(next(&hidden, "/r/b", false), Some(PathBuf::from("/r/a")));
        // A path that is not in the project starts at the edge.
        assert_eq!(next(&none, "/r/zzz", true), Some(PathBuf::from("/r/a")));
        assert_eq!(next(&none, "/r/zzz", false), Some(PathBuf::from("/r/c")));
    }

    #[test]
    fn next_repo_of_a_lone_or_empty_project() {
        let none: Vec<PathBuf> = Vec::new();
        let one = repos(&["/r/a"]);
        assert_eq!(
            next_repo(&one, &none, Path::new("/r/a"), true),
            Some(PathBuf::from("/r/a"))
        );
        assert_eq!(
            next_repo(&one, &none, Path::new("/r/a"), false),
            Some(PathBuf::from("/r/a"))
        );
        assert_eq!(next_repo(&[], &none, Path::new("/r/a"), true), None);
    }

    #[test]
    fn hiding_a_tab_refuses_the_last_visible_one_and_show_restores_it() {
        let mut projects = vec![project("p1", "web")];
        projects[0].repos.push(ProjectRepo {
            path: PathBuf::from("/r/b"),
        });
        let (a, b) = (Path::new("/r/a"), Path::new("/r/b"));
        assert_eq!(hide_tab(&mut projects, "p1", a), HideTab::Hidden);
        assert_eq!(projects[0].hidden_tabs, paths(&["/r/a"]));
        assert_eq!(hide_tab(&mut projects, "p1", a), HideTab::Ignored);
        assert_eq!(hide_tab(&mut projects, "p1", b), HideTab::LastVisible);
        assert_eq!(projects[0].hidden_tabs, paths(&["/r/a"]));
        assert!(show_tab(&mut projects, "p1", a));
        assert!(projects[0].hidden_tabs.is_empty());
        assert!(!show_tab(&mut projects, "p1", a));
        assert_eq!(hide_tab(&mut projects, "p1", b), HideTab::Hidden);
    }

    #[test]
    fn hiding_a_path_outside_the_project_does_nothing() {
        let mut projects = vec![project("p1", "web")];
        projects[0].repos.push(ProjectRepo {
            path: PathBuf::from("/r/b"),
        });
        assert_eq!(
            hide_tab(&mut projects, "p1", Path::new("/r/zzz")),
            HideTab::Ignored
        );
        assert_eq!(
            hide_tab(&mut projects, "nope", Path::new("/r/a")),
            HideTab::Ignored
        );
        assert!(projects[0].hidden_tabs.is_empty());
        assert!(!show_tab(&mut projects, "nope", Path::new("/r/a")));
    }
}
