//! Keeps what another GitWarp process wrote to the settings file.
//!
//! A three-way merge: `base` is what this process loaded or last saved, `ours`
//! is what it is about to save and `disk` is what the file holds now. A value
//! changed here wins over the file, everything else stays as it is on disk. An
//! item deleted on either side stays deleted, even when the other side changed
//! it: switching a tab already changes a project, so the opposite rule would
//! bring deleted ones back.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use super::{
    trim_worktree_recency, AccountRecord, RecentRepo, Settings, WorktreeSettings, RECENT_LIMIT,
};
use crate::projects::ProjectRecord;

/// Where items added here go in a list that others changed too.
#[derive(Clone, Copy)]
enum Added {
    Front,
    Back,
}

/// Applies what changed from `base` to `ours` on top of `disk`.
pub(super) fn merge(base: &Settings, ours: &Settings, disk: &Settings) -> Settings {
    // Struct literals without `..`, so a new setting cannot be forgotten here.
    macro_rules! plain {
        ($field:ident) => {
            pick(&base.$field, &ours.$field, &disk.$field)
        };
    }
    let mut merged = Settings {
        theme: plain!(theme),
        recent: merge_items(
            &base.recent,
            &ours.recent,
            &disk.recent,
            |repo| repo.path.as_path(),
            Added::Front,
            merge_recent,
        ),
        dock: plain!(dock),
        sidebar_width: plain!(sidebar_width),
        details_size: plain!(details_size),
        graph_width: plain!(graph_width),
        author_width: plain!(author_width),
        date_width: plain!(date_width),
        hash_width: plain!(hash_width),
        collapse_idle_lanes: plain!(collapse_idle_lanes),
        activity_collapsed: plain!(activity_collapsed),
        diff_layout: plain!(diff_layout),
        background_fetch: plain!(background_fetch),
        show_activity: plain!(show_activity),
        show_ci_status: plain!(show_ci_status),
        accent: plain!(accent),
        density: plain!(density),
        ui_font_size: plain!(ui_font_size),
        mono_font_size: plain!(mono_font_size),
        graph_colored: plain!(graph_colored),
        graph_line_width: plain!(graph_line_width),
        date_format: plain!(date_format),
        language: plain!(language),
        on_launch: plain!(on_launch),
        check_updates: plain!(check_updates),
        update_channel: plain!(update_channel),
        auto_install_updates: plain!(auto_install_updates),
        update_notified_version: plain!(update_notified_version),
        fetch_interval_minutes: plain!(fetch_interval_minutes),
        confirm_force_push: plain!(confirm_force_push),
        confirm_discard: plain!(confirm_discard),
        confirm_delete_branch: plain!(confirm_delete_branch),
        telemetry: plain!(telemetry),
        diff_word_highlight: plain!(diff_word_highlight),
        diff_wrap: plain!(diff_wrap),
        diff_line_numbers: plain!(diff_line_numbers),
        diff_whitespace: plain!(diff_whitespace),
        diff_context: plain!(diff_context),
        merge_tool: plain!(merge_tool),
        merge_command: plain!(merge_command),
        identity_scope: plain!(identity_scope),
        sign_commits: plain!(sign_commits),
        signing_key: plain!(signing_key),
        accounts: merge_items(
            &base.accounts,
            &ours.accounts,
            &disk.accounts,
            |account| account.id.as_str(),
            Added::Back,
            merge_account,
        ),
        dismissed_imports: merge_set(
            &base.dismissed_imports,
            &ours.dismissed_imports,
            &disk.dismissed_imports,
        ),
        remote_accounts: merge_remote_accounts(
            &base.remote_accounts,
            &ours.remote_accounts,
            &disk.remote_accounts,
        ),
        git_mode: plain!(git_mode),
        git_path: plain!(git_path),
        keybindings: merge_map(&base.keybindings, &ours.keybindings, &disk.keybindings),
        worktrees: merge_worktrees(&base.worktrees, &ours.worktrees, &disk.worktrees),
        worktree_recency: merge_map(
            &base.worktree_recency,
            &ours.worktree_recency,
            &disk.worktree_recency,
        ),
        projects: merge_items(
            &base.projects,
            &ours.projects,
            &disk.projects,
            |project| project.id.as_str(),
            Added::Front,
            merge_project,
        ),
        project_layout: plain!(project_layout),
        last_project: plain!(last_project),
    };
    keep_reopened(&mut merged, base, ours, disk);
    merged.recent.sort_by_key(|repo| Reverse(repo.last_opened));
    merged.recent.truncate(RECENT_LIMIT);
    trim_worktree_recency(&mut merged.worktree_recency);
    merged.normalize();
    merged
}

/// Puts back what was opened again here after the other process's newer entries
/// had pushed it past the limit: nobody deleted it. A recent repository the
/// user removed stays removed; worktree times only ever leave by the limit.
fn keep_reopened(merged: &mut Settings, base: &Settings, ours: &Settings, disk: &Settings) {
    for mine in &ours.recent {
        let Some(before) = base.recent.iter().find(|repo| repo.path == mine.path) else {
            continue;
        };
        let pushed_out = disk.recent.len() >= RECENT_LIMIT
            && disk
                .recent
                .iter()
                .all(|repo| repo.path != mine.path && repo.last_opened >= before.last_opened);
        if pushed_out && mine.last_opened > before.last_opened {
            merged.recent.push(mine.clone());
        }
    }
    // The same the other way round: pushed out here, opened again there.
    if ours.recent.len() >= RECENT_LIMIT {
        for theirs in &disk.recent {
            let reopened = base
                .recent
                .iter()
                .any(|repo| repo.path == theirs.path && repo.last_opened < theirs.last_opened);
            if reopened && !ours.recent.iter().any(|repo| repo.path == theirs.path) {
                merged.recent.push(theirs.clone());
            }
        }
    }
    for (path, opened) in &ours.worktree_recency {
        if base
            .worktree_recency
            .get(path)
            .is_some_and(|before| before < opened)
        {
            merged
                .worktree_recency
                .entry(path.clone())
                .or_insert(*opened);
        }
    }
}

/// The value changed here, else the one on disk.
fn pick<T: Clone + PartialEq>(base: &T, ours: &T, disk: &T) -> T {
    if ours == base {
        disk.clone()
    } else {
        ours.clone()
    }
}

/// Merges two lists of items identified by `key`. A list that only one side
/// changed is taken as it is, order included.
fn merge_items<T: Clone + PartialEq, K: PartialEq + ?Sized>(
    base: &[T],
    ours: &[T],
    disk: &[T],
    key: fn(&T) -> &K,
    added: Added,
    merge: fn(&T, &T, &T) -> T,
) -> Vec<T> {
    if ours == base {
        return disk.to_vec();
    }
    if disk == base {
        return ours.to_vec();
    }
    let kept = disk.iter().filter_map(|theirs| {
        let before = base.iter().find(|item| key(item) == key(theirs));
        let mine = ours.iter().find(|item| key(item) == key(theirs));
        match (before, mine) {
            (Some(before), Some(mine)) => Some(merge(before, mine, theirs)),
            (None, Some(mine)) => Some(mine.clone()),
            (Some(_), None) => None,
            (None, None) => Some(theirs.clone()),
        }
    });
    let new = ours
        .iter()
        .filter(|mine| !base.iter().chain(disk).any(|item| key(item) == key(mine)))
        .cloned();
    match added {
        Added::Front => new.chain(kept).collect(),
        Added::Back => kept.chain(new).collect(),
    }
}

/// [`merge_items`] for values that are their own key.
fn merge_set<T: Clone + PartialEq>(base: &[T], ours: &[T], disk: &[T]) -> Vec<T> {
    merge_items(
        base,
        ours,
        disk,
        |item| item,
        Added::Back,
        |_, mine, _| mine.clone(),
    )
}

/// [`merge_items`] for a map.
fn merge_map<V: Clone + PartialEq>(
    base: &BTreeMap<String, V>,
    ours: &BTreeMap<String, V>,
    disk: &BTreeMap<String, V>,
) -> BTreeMap<String, V> {
    let kept = disk
        .iter()
        .filter_map(|(key, theirs)| match (base.get(key), ours.get(key)) {
            (Some(before), Some(mine)) => Some((key, pick(before, mine, theirs))),
            (None, Some(mine)) => Some((key, mine.clone())),
            (Some(_), None) => None,
            (None, None) => Some((key, theirs.clone())),
        });
    let new = ours
        .iter()
        .filter(|(key, _)| !base.contains_key(*key) && !disk.contains_key(*key))
        .map(|(key, mine)| (key, mine.clone()));
    kept.chain(new)
        .map(|(key, value)| (key.clone(), value))
        .collect()
}

type RemoteAccounts = BTreeMap<String, BTreeMap<String, String>>;

/// Merges the remembered accounts by repository and remote.
fn merge_remote_accounts(
    base: &RemoteAccounts,
    ours: &RemoteAccounts,
    disk: &RemoteAccounts,
) -> RemoteAccounts {
    let none = BTreeMap::new();
    let mut merged = RemoteAccounts::new();
    for repo in ours.keys().chain(disk.keys()) {
        if merged.contains_key(repo) {
            continue;
        }
        let remotes = merge_map(
            base.get(repo).unwrap_or(&none),
            ours.get(repo).unwrap_or(&none),
            disk.get(repo).unwrap_or(&none),
        );
        if !remotes.is_empty() {
            merged.insert(repo.clone(), remotes);
        }
    }
    merged
}

fn merge_recent(base: &RecentRepo, ours: &RecentRepo, disk: &RecentRepo) -> RecentRepo {
    RecentRepo {
        path: disk.path.clone(),
        last_opened: pick(&base.last_opened, &ours.last_opened, &disk.last_opened),
    }
}

fn merge_account(
    base: &AccountRecord,
    ours: &AccountRecord,
    disk: &AccountRecord,
) -> AccountRecord {
    AccountRecord {
        id: disk.id.clone(),
        kind: pick(&base.kind, &ours.kind, &disk.kind),
        base_url: pick(&base.base_url, &ours.base_url, &disk.base_url),
        login: pick(&base.login, &ours.login, &disk.login),
        label: pick(&base.label, &ours.label, &disk.label),
        method: pick(&base.method, &ours.method, &disk.method),
        ssh_host: pick(&base.ssh_host, &ours.ssh_host, &disk.ssh_host),
        imported_from: pick(
            &base.imported_from,
            &ours.imported_from,
            &disk.imported_from,
        ),
    }
}

fn merge_project(
    base: &ProjectRecord,
    ours: &ProjectRecord,
    disk: &ProjectRecord,
) -> ProjectRecord {
    let mut repos = merge_set(&base.repos, &ours.repos, &disk.repos);
    if repos.is_empty() {
        // Each side removed what the other kept. A project without
        // repositories would be dropped, which nobody asked for.
        repos.clone_from(&ours.repos);
    }
    ProjectRecord {
        id: disk.id.clone(),
        name: pick(&base.name, &ours.name, &disk.name),
        folder: pick(&base.folder, &ours.folder, &disk.folder),
        repos,
        last_repo: pick(&base.last_repo, &ours.last_repo, &disk.last_repo),
        last_opened: pick(&base.last_opened, &ours.last_opened, &disk.last_opened),
        hidden_tabs: merge_set(&base.hidden_tabs, &ours.hidden_tabs, &disk.hidden_tabs),
        dismissed_found: merge_set(
            &base.dismissed_found,
            &ours.dismissed_found,
            &disk.dismissed_found,
        ),
    }
}

fn merge_worktrees(
    base: &WorktreeSettings,
    ours: &WorktreeSettings,
    disk: &WorktreeSettings,
) -> WorktreeSettings {
    WorktreeSettings {
        base: pick(&base.base, &ours.base, &disk.base),
        template: pick(&base.template, &ours.template, &disk.template),
        after_create: pick(&base.after_create, &ours.after_create, &disk.after_create),
        copy_env: pick(&base.copy_env, &ours.copy_env, &disk.copy_env),
        confirm_remove_clean: pick(
            &base.confirm_remove_clean,
            &ours.confirm_remove_clean,
            &disk.confirm_remove_clean,
        ),
        confirm_delete_branch: pick(
            &base.confirm_delete_branch,
            &ours.confirm_delete_branch,
            &disk.confirm_delete_branch,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{AccountMethod, ThemePref, WORKTREE_RECENCY_LIMIT};
    use super::*;
    use crate::projects::ProjectRepo;
    use std::path::PathBuf;

    fn recent(entries: &[(&str, u64)]) -> Settings {
        Settings {
            recent: entries
                .iter()
                .map(|(path, last_opened)| RecentRepo {
                    path: PathBuf::from(path),
                    last_opened: *last_opened,
                })
                .collect(),
            ..Settings::default()
        }
    }

    fn recent_paths(settings: &Settings) -> Vec<&str> {
        settings
            .recent
            .iter()
            .map(|repo| repo.path.to_str().unwrap())
            .collect()
    }

    fn account(id: &str) -> AccountRecord {
        AccountRecord {
            id: id.to_owned(),
            kind: "github".to_owned(),
            base_url: "https://github.com".to_owned(),
            login: id.to_owned(),
            label: id.to_owned(),
            method: AccountMethod::Token,
            ssh_host: None,
            imported_from: None,
        }
    }

    fn accounts(ids: &[&str]) -> Settings {
        Settings {
            accounts: ids.iter().map(|id| account(id)).collect(),
            ..Settings::default()
        }
    }

    fn account_ids(settings: &Settings) -> Vec<&str> {
        settings.accounts.iter().map(|a| a.id.as_str()).collect()
    }

    fn project(id: &str, repos: &[&str]) -> ProjectRecord {
        ProjectRecord {
            id: id.to_owned(),
            name: id.to_owned(),
            folder: None,
            repos: repos
                .iter()
                .map(|path| ProjectRepo {
                    path: PathBuf::from(path),
                })
                .collect(),
            last_repo: None,
            last_opened: 1,
            hidden_tabs: Vec::new(),
            dismissed_found: Vec::new(),
        }
    }

    fn projects(projects: &[ProjectRecord]) -> Settings {
        Settings {
            projects: projects.to_vec(),
            ..Settings::default()
        }
    }

    fn project_ids(settings: &Settings) -> Vec<&str> {
        settings.projects.iter().map(|p| p.id.as_str()).collect()
    }

    fn repo_paths(project: &ProjectRecord) -> Vec<&str> {
        project
            .repos
            .iter()
            .map(|repo| repo.path.to_str().unwrap())
            .collect()
    }

    fn map(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_plain_value_changed_here_wins_and_the_others_come_from_disk() {
        let base = Settings::default();
        let ours = Settings {
            sidebar_width: 300.0,
            ui_font_size: 14,
            ..base.clone()
        };
        let disk = Settings {
            sidebar_width: 400.0,
            theme: ThemePref::Dark,
            ..base.clone()
        };

        let expected = Settings {
            theme: ThemePref::Dark,
            ..ours.clone()
        };
        assert_eq!(merge(&base, &ours, &disk), expected);
    }

    #[test]
    fn worktree_settings_merge_field_by_field() {
        let base = Settings::default();
        let mut ours = base.clone();
        ours.worktrees.copy_env = false;
        let mut disk = base.clone();
        disk.worktrees.template = "{branch}".to_owned();

        let merged = merge(&base, &ours, &disk);

        assert!(!merged.worktrees.copy_env);
        assert_eq!(merged.worktrees.template, "{branch}");
    }

    #[test]
    fn accounts_added_on_both_sides_are_kept_and_deleted_ones_stay_deleted() {
        let base = accounts(&["a", "b", "c"]);
        let ours = accounts(&["b", "c", "mine"]);
        let disk = accounts(&["a", "c", "theirs"]);

        assert_eq!(
            account_ids(&merge(&base, &ours, &disk)),
            ["c", "theirs", "mine"]
        );
    }

    #[test]
    fn different_fields_of_one_account_are_both_kept() {
        let base = accounts(&["a"]);
        let mut ours = base.clone();
        ours.accounts[0].label = "Work".to_owned();
        let mut disk = base.clone();
        disk.accounts[0].ssh_host = Some("ssh.example".to_owned());

        let merged = merge(&base, &ours, &disk);

        assert_eq!(merged.accounts[0].label, "Work");
        assert_eq!(merged.accounts[0].ssh_host.as_deref(), Some("ssh.example"));
    }

    #[test]
    fn an_item_changed_here_but_deleted_there_stays_deleted() {
        let base = projects(&[project("p", &["/a"]), project("q", &["/b"])]);
        let mut ours = base.clone();
        ours.projects[0].last_opened = 50;
        ours.last_project = Some("p".to_owned());
        let disk = projects(&[project("q", &["/b"])]);

        let merged = merge(&base, &ours, &disk);

        assert_eq!(project_ids(&merged), ["q"]);
        assert_eq!(merged.last_project, None);
    }

    #[test]
    fn an_item_deleted_here_but_changed_there_stays_deleted() {
        let base = recent(&[("/a", 2), ("/b", 1)]);
        let ours = recent(&[("/a", 2)]);
        let disk = recent(&[("/b", 9), ("/a", 2)]);

        assert_eq!(recent_paths(&merge(&base, &ours, &disk)), ["/a"]);
    }

    #[test]
    fn a_project_added_here_goes_in_front() {
        let base = projects(&[project("p", &["/a"])]);
        let ours = projects(&[project("mine", &["/b"]), project("p", &["/a"])]);
        let disk = projects(&[project("theirs", &["/c"]), project("p", &["/a"])]);

        assert_eq!(
            project_ids(&merge(&base, &ours, &disk)),
            ["mine", "theirs", "p"]
        );
    }

    #[test]
    fn different_fields_and_repositories_of_one_project_are_both_kept() {
        let base = projects(&[project("p", &["/a"])]);
        let mut ours = projects(&[project("p", &["/a", "/mine"])]);
        ours.projects[0].name = "Renamed".to_owned();
        let mut disk = projects(&[project("p", &["/a", "/theirs"])]);
        disk.projects[0].last_opened = 70;

        let merged = merge(&base, &ours, &disk);

        assert_eq!(merged.projects[0].name, "Renamed");
        assert_eq!(merged.projects[0].last_opened, 70);
        assert_eq!(repo_paths(&merged.projects[0]), ["/a", "/theirs", "/mine"]);
    }

    #[test]
    fn a_project_survives_when_each_side_removed_another_repository() {
        let base = projects(&[project("p", &["/a", "/b"])]);
        let ours = projects(&[project("p", &["/a"])]);
        let disk = projects(&[project("p", &["/b"])]);

        assert_eq!(repo_paths(&merge(&base, &ours, &disk).projects[0]), ["/a"]);
    }

    #[test]
    fn recent_entries_are_ordered_by_time_and_limited() {
        let base = Settings::default();
        let ours = recent(&[("/mine", 50)]);
        let mut disk = base.clone();
        for n in 0..RECENT_LIMIT as u64 {
            disk.touch_recent(PathBuf::from(format!("/{n}")), 41 + n);
        }

        let merged = merge(&base, &ours, &disk);

        assert_eq!(merged.recent.len(), RECENT_LIMIT);
        let times: Vec<u64> = merged.recent.iter().map(|repo| repo.last_opened).collect();
        assert!(times.is_sorted_by(|a, b| a >= b), "{times:?}");
        assert!(recent_paths(&merged).contains(&"/mine"));
        assert!(!recent_paths(&merged).contains(&"/0"));
    }

    #[test]
    fn a_repository_reopened_after_the_limit_pushed_it_out_is_kept() {
        let mut base = Settings::default();
        base.touch_recent(PathBuf::from("/mine"), 1);
        base.touch_worktree(std::path::Path::new("/w/mine"), 1);
        let mut ours = base.clone();
        ours.touch_recent(PathBuf::from("/mine"), 1_000);
        ours.touch_worktree(std::path::Path::new("/w/mine"), 1_000);
        let mut disk = base.clone();
        for n in 0..RECENT_LIMIT as u64 {
            disk.touch_recent(PathBuf::from(format!("/{n}")), 10 + n);
        }
        for n in 0..WORKTREE_RECENCY_LIMIT as u64 {
            disk.touch_worktree(std::path::Path::new(&format!("/w/{n}")), 10 + n);
        }

        let merged = merge(&base, &ours, &disk);

        assert_eq!(recent_paths(&merged)[0], "/mine");
        assert_eq!(merged.recent.len(), RECENT_LIMIT);
        assert_eq!(merged.worktree_recency.get("/w/mine"), Some(&1_000));
        assert_eq!(merged.worktree_recency.len(), WORKTREE_RECENCY_LIMIT);
    }

    #[test]
    fn a_repository_the_other_process_reopened_survives_the_limit_here() {
        let mut base = Settings::default();
        for n in 0..RECENT_LIMIT as u64 {
            base.touch_recent(PathBuf::from(format!("/{n}")), 10 + n);
        }
        let mut ours = base.clone();
        ours.touch_recent(PathBuf::from("/new"), 500);
        let mut disk = base.clone();
        disk.touch_recent(PathBuf::from("/0"), 1_000);

        let merged = merge(&base, &ours, &disk);

        assert_eq!(recent_paths(&merged)[..2], ["/0", "/new"]);
        assert_eq!(merged.recent.len(), RECENT_LIMIT);
    }

    #[test]
    fn maps_and_sets_merge_by_key() {
        let mut base = Settings {
            keybindings: map(&[("gone_here", "a"), ("gone_there", "b"), ("both", "c")]),
            dismissed_imports: vec!["x".to_owned(), "y".to_owned()],
            ..Settings::default()
        };
        base.set_remote_account("repo", "origin", "one");
        let mut ours = Settings {
            keybindings: map(&[("gone_there", "b"), ("both", "mine"), ("new_here", "d")]),
            dismissed_imports: vec!["y".to_owned(), "mine".to_owned()],
            ..base.clone()
        };
        ours.set_remote_account("repo", "fork", "two");
        let mut disk = Settings {
            keybindings: map(&[("gone_here", "a"), ("both", "theirs"), ("new_there", "e")]),
            dismissed_imports: vec!["x".to_owned(), "y".to_owned(), "theirs".to_owned()],
            ..base.clone()
        };
        disk.forget_remote("repo", "origin");
        disk.set_remote_account("other", "origin", "three");

        let merged = merge(&base, &ours, &disk);

        assert_eq!(
            merged.keybindings,
            map(&[("both", "mine"), ("new_here", "d"), ("new_there", "e")])
        );
        assert_eq!(merged.dismissed_imports, ["y", "theirs", "mine"]);
        assert_eq!(
            merged.remote_accounts,
            BTreeMap::from([
                ("other".to_owned(), map(&[("origin", "three")])),
                ("repo".to_owned(), map(&[("fork", "two")])),
            ])
        );
    }

    #[test]
    fn worktree_recency_stays_bounded() {
        let filled = |prefix: &str, from: u64| {
            let mut settings = Settings::default();
            for n in 0..WORKTREE_RECENCY_LIMIT as u64 {
                settings
                    .worktree_recency
                    .insert(format!("/{prefix}{n}"), from + n);
            }
            settings
        };

        let merged = merge(
            &Settings::default(),
            &filled("mine", 1_000),
            &filled("theirs", 1),
        );

        assert_eq!(merged.worktree_recency.len(), WORKTREE_RECENCY_LIMIT);
        assert!(merged.worktree_recency.contains_key("/mine0"));
    }
}
