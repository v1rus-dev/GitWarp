// Release builds on Windows are GUI-subsystem: no console window behind the app.
// Debug builds keep the console for logs. Git's askpass calls of this binary
// still work: piped stdout/stdin handles are inherited either way.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod about_dialog;
mod accounts;
mod activity_grid;
mod activity_strip;
mod add_repo_dialog;
mod app_icon;
mod app_menu;
mod bulk_details_dialog;
mod changes_view;
mod checkout_dialog;
mod cli_import;
mod clone_dialog;
mod confirm_dialog;
mod conflict_editor;
mod create_pr_dialog;
mod credential_dialog;
mod details;
mod diff_model;
mod diff_rows;
mod error_dialog;
mod folder_picker;
mod form_field;
mod format;
mod graph_paint;
mod history_search;
mod history_state;
mod history_view;
mod host_key_dialog;
mod hosting_status;
mod init_flow;
mod menu_bar;
mod menu_model;
mod merge_dialog;
mod network_ops;
mod network_service;
mod new_project_dialog;
mod open_dialog;
mod open_folder_project_dialog;
mod palette;
mod path_preview;
mod pr_logic;
mod pr_panel;
mod project_bulk;
mod project_overview;
mod project_panel;
mod project_picker;
mod project_session;
mod project_status;
mod projects;
mod prompt_router;
mod recent_state;
mod ref_dialog;
mod ref_menus;
mod ref_ops;
mod remote_accounts;
mod repo_view;
mod repo_watch;
mod rescan;
mod settings;
mod settings_ui;
mod sidebar;
mod sidebar_tree;
mod stall;
mod syntax;
mod telemetry;
#[cfg(test)]
mod test_support;
mod text_runs;
mod theme;
mod update_check;
mod updater;
mod wake;
mod web_links;
mod welcome;
mod welcome_activity;
mod welcome_projects;
mod workspace;
mod worktree_dialog;
mod worktree_glyphs;
mod worktree_path;
mod worktree_switcher;
mod worktrees_model;
mod worktrees_view;

use gpui::{
    actions, prelude::*, px, size, App, Bounds, Global, KeyBinding, Menu, MenuItem, SystemMenuType,
    TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions,
};

actions!(app, [Quit]);

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use git_core::{Git, GitChoice};
use settings::{Settings, SettingsStore, ThemePref};
use workspace::Workspace;

/// The native macOS menu bar: the app menu, then the shared menu model.
fn macos_menus() -> Vec<Menu> {
    fn convert(spec: app_menu::MenuSpec) -> Menu {
        Menu::new(spec.name).items(spec.entries.into_iter().map(|entry| match entry {
            app_menu::Entry::Separator => MenuItem::separator(),
            app_menu::Entry::Item { label, action } => MenuItem::Action {
                name: label,
                action,
                os_action: None,
                checked: false,
                disabled: false,
            },
            app_menu::Entry::Submenu(sub) => MenuItem::submenu(convert(sub)),
        }))
    }
    let mut menus = vec![Menu::new("GitWarp").items([
        MenuItem::action(ui::t!("app.menu.about"), workspace::ShowAbout),
        MenuItem::action(ui::t!("app.menu.check_updates"), workspace::CheckForUpdates),
        MenuItem::separator(),
        MenuItem::action(ui::t!("app.menu.settings"), workspace::OpenSettings),
        MenuItem::separator(),
        MenuItem::os_submenu("Services", SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action(ui::t!("app.menu.quit_app"), Quit),
    ])];
    menus.extend(app_menu::menus(true).into_iter().map(convert));
    menus
}

/// The loaded settings and where they are saved.
struct AppSettings {
    /// `None` keeps the settings in memory only.
    store: Option<SettingsStore>,
    settings: Settings,
    /// A save is running on the background executor.
    save_in_flight: bool,
    /// The file is behind `settings`: they changed while a save ran (which
    /// then saves once more), or the last save failed (the next change or the
    /// quit flush writes them).
    dirty: bool,
}

impl AppSettings {
    /// `store` is the one `settings` were loaded from.
    fn new(store: Option<SettingsStore>, settings: Settings) -> Self {
        Self {
            store,
            settings,
            save_in_flight: false,
            dirty: false,
        }
    }
}

impl Global for AppSettings {}

/// Puts `text` on the clipboard and confirms with an Ok toast saying `message`.
fn copy_with_toast(
    text: String,
    message: impl Into<gpui::SharedString>,
    window: &mut gpui::Window,
    cx: &mut App,
) {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    ui::toast::show(ui::ToastKind::Ok, message, window, cx);
}

/// Applies `f` to the loaded settings and saves them on the background
/// executor. The in-memory copy changes at once; a save that is already in
/// flight makes this one just mark the state dirty, so a burst of changes
/// costs one more write, not one write each.
fn update_settings(cx: &mut App, f: impl FnOnce(&mut Settings)) {
    let (store, snapshot) = {
        if cx.try_global::<AppSettings>().is_none() {
            return;
        }
        let state = cx.global_mut::<AppSettings>();
        f(&mut state.settings);
        telemetry::set_enabled(state.settings.telemetry);
        let Some(store) = state.store.clone() else {
            return;
        };
        if state.save_in_flight {
            state.dirty = true;
            return;
        }
        state.save_in_flight = true;
        state.dirty = false;
        (store, state.settings.clone())
    };
    save_settings(cx, store, snapshot);
}

/// Writes one snapshot off the UI thread, then saves again if the settings
/// changed while it ran.
fn save_settings(cx: &mut App, store: SettingsStore, snapshot: Settings) {
    let sequence = settings::next_sequence();
    cx.spawn(async move |cx| {
        let saved = cx
            .background_executor()
            .spawn({
                let store = store.clone();
                async move { store.save_snapshot(sequence, &snapshot) }
            })
            .await;
        if let Err(e) = &saved {
            log::warn!("failed to save settings to {}: {e}", store.path().display());
        }
        cx.update(|cx| finish_save(cx, saved.is_ok()));
    })
    .detach();
}

fn finish_save(cx: &mut App, saved: bool) {
    let next = {
        if cx.try_global::<AppSettings>().is_none() {
            return;
        }
        let state = cx.global_mut::<AppSettings>();
        state.save_in_flight = false;
        if !state.dirty {
            // No retry here: a path that stays unwritable would loop.
            state.dirty = !saved;
            return;
        }
        state.dirty = false;
        let Some(store) = state.store.clone() else {
            return;
        };
        state.save_in_flight = true;
        Some((store, state.settings.clone()))
    };
    if let Some((store, snapshot)) = next {
        save_settings(cx, store, snapshot);
    }
}

/// Writes the settings right now when a save is in flight or a change is
/// still dirty: on quit there is no executor left to finish the background
/// save, and the last change would otherwise be lost.
fn flush_settings(cx: &mut App) {
    if cx.try_global::<AppSettings>().is_none() {
        return;
    }
    let (store, settings) = {
        let state = cx.global_mut::<AppSettings>();
        if !(state.save_in_flight || state.dirty) {
            return;
        }
        state.save_in_flight = false;
        state.dirty = false;
        let Some(store) = state.store.clone() else {
            return;
        };
        (store, state.settings.clone())
    };
    if let Err(e) = store.save(&settings) {
        log::warn!("failed to save settings to {}: {e}", store.path().display());
        cx.global_mut::<AppSettings>().dirty = true;
    }
}

/// The quit sequence. The settings come first: the updater may replace the
/// app, and the last change has to be on disk by then.
fn save_then_update(cx: &mut App, apply_update: impl FnOnce(&mut App)) {
    flush_settings(cx);
    apply_update(cx);
}

const USAGE: &str = "Usage: gitwarp [--git <auto|system|bundled|PATH>] [REPO]

Options:
  --git <VALUE>  Which git to run (default: auto; env: GITWARP_GIT, the flag wins)
  -h, --help     Print this help

Without REPO the welcome screen opens.";

/// The project `OnLaunch::Last` reopens: the one that was open when the app
/// closed, if it still exists.
fn launch_project(settings: &Settings) -> Option<String> {
    if settings.on_launch != settings::OnLaunch::Last {
        return None;
    }
    settings
        .last_project
        .clone()
        .filter(|id| settings.projects.iter().any(|project| project.id == *id))
}

/// The first recent entry to reopen on launch: an existing folder that is not a
/// linked worktree (older versions recorded those; Recent never lists them
/// now, so reopening one would be a surprise). Both checks are cheap file-system
/// reads on the candidates up to the first match, run before the window exists.
fn last_repository(
    recent: &[settings::RecentRepo],
    is_dir: impl Fn(&Path) -> bool,
    is_linked: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    recent
        .iter()
        .map(|repo| &repo.path)
        .find(|path| is_dir(path) && !is_linked(path))
        .cloned()
}

fn main() {
    // git starts this same executable as its askpass helper. That happens
    // before any window exists, so it must be the first thing `main` checks.
    if network_service::is_helper() {
        network_service::run_helper();
        return;
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let (path, git_choice) =
        match parse_args(std::env::args_os().skip(1), std::env::var_os("GITWARP_GIT")) {
            Ok(Cli::Run { path, git }) => (path, git),
            Ok(Cli::Help) => {
                println!("{USAGE}");
                return;
            }
            Err(message) => {
                eprintln!("gitwarp: {message}\n\n{USAGE}");
                std::process::exit(2);
            }
        };

    let store = settings::config_dir().map(|dir| SettingsStore::new(dir.join("settings.json")));
    let loaded = match &store {
        Some(store) => store.load(),
        None => {
            log::warn!("no configuration directory found; using default settings");
            Settings::default()
        }
    };
    // Kept alive until `main` returns: dropping the guard flushes queued events.
    let _sentry = telemetry::init(loaded.telemetry);
    // Before the first window renders, so every view reads the chosen language.
    ui::i18n::set_language(loaded.language.code());
    // The command line and GITWARP_GIT win over the Git page's choice.
    let git_choice = git_choice.unwrap_or_else(|| loaded.git_choice());
    // Resolved once, before any window exists, so the probe cannot freeze the UI.
    let git: Result<Arc<Git>, Arc<git_core::Error>> = Git::resolve(git_choice.clone())
        .map(|r| {
            if let Some(reason) = r.fallback {
                log::warn!("bundled git unusable, using system git: {reason}");
            }
            Arc::new(r.git)
        })
        .map_err(Arc::new);

    // `OnLaunch::Last` reopens the project that was open, else the last
    // repository; a repository on the command line wins over both.
    let project = match path {
        Some(_) => None,
        None => launch_project(&loaded),
    };
    let path = match path {
        Some(path) => Some(path),
        None if project.is_some() => None,
        None if loaded.on_launch == settings::OnLaunch::Last => {
            last_repository(&loaded.recent, |p| p.is_dir(), git_core::is_linked_worktree)
        }
        None => None,
    };

    gpui_platform::application()
        .with_assets(ui::Assets)
        .run(move |cx: &mut App| {
            if let Err(e) = ui::init(cx) {
                log::warn!("failed to load the bundled fonts: {e}");
            }
            if loaded.theme != ThemePref::System {
                ui::theme::set_mode(loaded.theme.into(), cx);
            }
            ui::theme::set_style(
                ui::theme::ThemeStyle {
                    accent: loaded.accent.into(),
                    density: loaded.density.into(),
                    ui_font_size: f32::from(loaded.ui_font_size),
                    mono_font_size: f32::from(loaded.mono_font_size),
                },
                cx,
            );
            // Repository shortcuts. `secondary-` is Ctrl on Linux and Windows
            // and Cmd on macOS. The views handle them, with a window-root
            // fallback for when nothing holds the focus.
            // A shortcut the user changed on the Keybindings page replaces the
            // default, including the cross-platform `secondary-` aliases.
            let keys = |id: &str, default: &str| {
                loaded
                    .keybindings
                    .get(id)
                    .filter(|keys| !keys.is_empty())
                    .cloned()
                    .unwrap_or_else(|| default.to_owned())
            };
            let shortcuts = vec![
                ui::actions::key_binding(
                    cx,
                    &keys("palette", "secondary-p"),
                    palette::OpenPalette,
                    None,
                ),
                ui::actions::key_binding(
                    cx,
                    &keys("sidebar", "secondary-b"),
                    repo_view::ToggleSidebar,
                    None,
                ),
                ui::actions::key_binding(
                    cx,
                    &keys("dock", "secondary-j"),
                    repo_view::ToggleDetails,
                    None,
                ),
                ui::actions::key_binding(
                    cx,
                    &keys("search", "secondary-k"),
                    repo_view::FocusSearch,
                    None,
                ),
                ui::actions::key_binding(
                    cx,
                    &keys("settings", "secondary-,"),
                    workspace::OpenSettings,
                    None,
                ),
                // Ctrl O opens the "Open from folder" dialog everywhere: on
                // the welcome screen and in a repository window alike.
                ui::actions::key_binding(cx, "secondary-o", workspace::OpenRepositoryDialog, None),
                ui::actions::key_binding(
                    cx,
                    &keys("branch", "secondary-shift-b"),
                    repo_view::OpenBranchSwitcher,
                    None,
                ),
                ui::actions::key_binding(
                    cx,
                    &keys("worktree_switcher", "ctrl-alt-w"),
                    repo_view::OpenWorktreeSwitcher,
                    None,
                ),
                // The repository / project switcher dropdown.
                ui::actions::key_binding(
                    cx,
                    &keys("repo_switcher", "ctrl-alt-r"),
                    repo_view::OpenRepoSwitcher,
                    None,
                ),
                // The Switch Project… picker, from any window content.
                ui::actions::key_binding(
                    cx,
                    &keys("switch_project", "ctrl-alt-p"),
                    workspace::SwitchProject,
                    None,
                ),
                ui::actions::key_binding(cx, "secondary-shift-s", repo_view::StashChanges, None),
                // Fetch every remote, as the sidebar's menu advertises.
                ui::actions::key_binding(
                    cx,
                    &keys("fetch", "secondary-shift-f"),
                    repo_view::FetchAll,
                    None,
                ),
                ui::actions::key_binding(
                    cx,
                    &keys("pull", "secondary-shift-l"),
                    repo_view::PullBranch,
                    None,
                ),
                ui::actions::key_binding(
                    cx,
                    &keys("push", "secondary-shift-p"),
                    repo_view::PushBranch,
                    None,
                ),
                // Ctrl Shift O opens the Clone dialog on the welcome screen
                // and in a repository window.
                ui::actions::key_binding(cx, "secondary-shift-o", workspace::OpenCloneDialog, None),
                // Welcome screen: Ctrl N opens the Initialize dialog and Del
                // drops the selected recent entries.
                ui::actions::key_binding(
                    cx,
                    "secondary-n",
                    welcome::NewRepository,
                    Some("welcome"),
                ),
                KeyBinding::new("delete", welcome::RemoveSelected, Some("welcome")),
                // Multi-select in the recent list. Shift+arrows act on the list only
                // while it has the focus (the handler checks it); a focused filter
                // input keeps its own Ctrl+A in a deeper context.
                ui::actions::key_binding(
                    cx,
                    "secondary-a",
                    welcome::SelectAllRecent,
                    Some("welcome"),
                ),
                // Shift+F10 / Menu: the row menu of the cursor row. Ctrl+Z restores
                // the last removal while its Undo toast is visible.
                ui::actions::key_binding(cx, "shift-f10", welcome::OpenRowMenu, Some("welcome")),
                ui::actions::key_binding(cx, "menu", welcome::OpenRowMenu, Some("welcome")),
                ui::actions::key_binding(cx, "secondary-z", welcome::UndoRemoval, Some("welcome")),
                KeyBinding::new("shift-down", welcome::ExtendNext, Some("welcome")),
                KeyBinding::new("shift-up", welcome::ExtendPrev, Some("welcome")),
                // gpui has no default Cmd+Q, so quit must be bound explicitly.
                ui::actions::key_binding(cx, "secondary-q", Quit, None),
                ui::actions::key_binding(cx, "secondary-w", workspace::CloseWindow, None),
                ui::actions::key_binding(cx, "secondary-shift-w", workspace::CloseRepository, None),
                ui::actions::key_binding(cx, "f5", repo_view::Refresh, None),
                // Fixed keys of a project window (not on the Keybindings page).
                KeyBinding::new("ctrl-tab", workspace::NextProjectRepo, None),
                KeyBinding::new("ctrl-pagedown", workspace::NextProjectRepo, None),
                KeyBinding::new("ctrl-shift-tab", workspace::PrevProjectRepo, None),
                KeyBinding::new("ctrl-pageup", workspace::PrevProjectRepo, None),
            ];
            cx.bind_keys(shortcuts);
            cx.on_action(|_: &Quit, cx| cx.quit());
            if cfg!(target_os = "macos") {
                cx.set_menus(macos_menus());
            }
            // The search field's own keys (Shift+Enter, F3, Esc, ↓) live in
            // its key context.
            repo_view::bind_search_keys(cx);
            // The palette's own keys (PgUp/PgDn, Tab) live in its key context.
            palette::bind_keys(cx);
            // The worktree switcher's own keys (Alt 1…9) live in its context.
            worktree_switcher::bind_keys(cx);
            // The Switch Project picker's own keys (Tab) live in its context.
            project_picker::bind_keys(cx);
            // The history list's extra keys (j/k, PgUp/PgDn, Ctrl+C) live in
            // the list's own context.
            history_view::bind_history_keys(cx, &loaded);
            changes_view::bind_keys(cx, &loaded);
            cx.set_global(AppSettings::new(store, loaded));
            accounts::init_secret_store(cx);
            cx.set_global(network_service::NetworkService::start());
            prompt_router::start(cx);
            // A background save may still be in flight when the user quits;
            // closing the last window does reach `on_app_quit` on Linux, so
            // this is the one place that has to write the last change.
            cx.on_app_quit(|cx| {
                save_then_update(cx, update_check::apply_on_quit);
                async {}
            })
            .detach();
            let window_size = if path.is_some() || project.is_some() {
                size(px(1200.), px(800.))
            } else {
                size(px(960.), px(680.))
            };
            let bounds = Bounds::centered(None, window_size, cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    // Always request client-side decorations: on GNOME Wayland
                    // server-side ones leave the window without any frame.
                    window_decorations: Some(WindowDecorations::Client),
                    window_background: WindowBackgroundAppearance::Transparent,
                    window_min_size: Some(size(px(620.), px(420.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("GitWarp".into()),
                        appears_transparent: true,
                        traffic_light_position: workspace::traffic_light_position(),
                    }),
                    app_id: Some("dev.v1rus.gitwarp".into()),
                    icon: app_icon::window_icon(),
                    ..Default::default()
                },
                |window, cx| {
                    ui::theme::follow_system(window, cx);
                    cx.new(|cx| match &project {
                        Some(id) => Workspace::new_project(id, git, git_choice, window, cx),
                        None => Workspace::new(path, git, git_choice, window, cx),
                    })
                },
            )
            .expect("failed to open the main window");
            update_check::start(cx);
            cx.activate(true);
        });
}

#[derive(Debug, PartialEq, Eq)]
enum Cli {
    Run {
        path: Option<PathBuf>,
        /// `None` when neither `--git` nor `GITWARP_GIT` was given.
        git: Option<GitChoice>,
    },
    Help,
}

/// `[--git <auto|system|bundled|PATH>] [repo]`. The flag wins over
/// `GITWARP_GIT`; without a repo the welcome screen opens.
fn parse_args(
    mut args: impl Iterator<Item = OsString>,
    env_git: Option<OsString>,
) -> Result<Cli, String> {
    let mut path = None;
    let mut git = env_git.map(|v| GitChoice::parse_os(&v));
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Cli::Help),
            Some("--git") => {
                let value = args.next().ok_or("--git needs a value")?;
                git = Some(GitChoice::parse_os(&value));
            }
            Some(a) if a.starts_with('-') => match a.strip_prefix("--git=") {
                Some(v) => git = Some(GitChoice::parse(v)),
                None => return Err(format!("unknown option {a}")),
            },
            _ => path = Some(PathBuf::from(arg)),
        }
    }
    Ok(Cli::Run { path, git })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str], env: Option<&str>) -> Result<Cli, String> {
        parse_args(args.iter().map(OsString::from), env.map(OsString::from))
    }

    fn run(path: Option<&str>, git: Option<GitChoice>) -> Result<Cli, String> {
        Ok(Cli::Run {
            path: path.map(Into::into),
            git,
        })
    }

    #[test]
    fn launch_reopens_the_last_project_only_when_asked_and_present() {
        let record = |id: &str| projects::ProjectRecord {
            id: id.to_owned(),
            name: id.to_owned(),
            folder: None,
            repos: vec![projects::ProjectRepo {
                path: PathBuf::from("/r"),
            }],
            last_repo: None,
            last_opened: 0,
            hidden_tabs: Vec::new(),
            dismissed_found: Vec::new(),
        };
        let mut settings = Settings {
            on_launch: settings::OnLaunch::Last,
            projects: vec![record("p1")],
            last_project: Some("p1".to_owned()),
            ..Settings::default()
        };
        assert_eq!(launch_project(&settings), Some("p1".to_owned()));
        settings.last_project = Some("gone".to_owned());
        assert_eq!(launch_project(&settings), None);
        settings.last_project = Some("p1".to_owned());
        settings.on_launch = settings::OnLaunch::Welcome;
        assert_eq!(launch_project(&settings), None);
    }

    #[test]
    fn launch_skips_missing_folders_and_linked_worktrees() {
        let recent: Vec<settings::RecentRepo> = ["/gone", "/wt", "/repo", "/later"]
            .iter()
            .map(|path| settings::RecentRepo {
                path: PathBuf::from(path),
                last_opened: 0,
            })
            .collect();
        let is_dir = |path: &Path| path != Path::new("/gone");
        let is_linked = |path: &Path| path == Path::new("/wt");
        assert_eq!(
            last_repository(&recent, is_dir, is_linked),
            Some(PathBuf::from("/repo"))
        );
        // Nothing usable: the welcome screen opens.
        assert_eq!(last_repository(&recent[..2], is_dir, is_linked), None);
    }

    #[test]
    fn flag_wins_over_env() {
        assert_eq!(parse(&[], None), run(None, None));
        assert_eq!(
            parse(&["repo"], Some("system")),
            run(Some("repo"), Some(GitChoice::System))
        );
        assert_eq!(parse(&[], Some("")), run(None, Some(GitChoice::Auto)));
        assert_eq!(
            parse(&["--git", "bundled", "repo"], Some("system")),
            run(Some("repo"), Some(GitChoice::Bundled))
        );
        assert_eq!(
            parse(&["repo", "--git=/opt/git"], None),
            run(Some("repo"), Some(GitChoice::Custom("/opt/git".into())))
        );
    }

    #[test]
    fn rejects_bad_options() {
        assert!(parse(&["--git"], None).is_err());
        assert!(parse(&["--frobnicate"], None).is_err());
        assert_eq!(parse(&["-h"], None), Ok(Cli::Help));
        assert_eq!(parse(&["x", "--help"], None), Ok(Cli::Help));
    }

    #[cfg(unix)]
    #[test]
    fn keeps_non_utf8_paths() {
        use std::os::unix::ffi::OsStringExt;
        let raw = OsString::from_vec(vec![b'r', 0xff]);
        let cli = parse_args([raw.clone()].into_iter(), None);
        assert_eq!(
            cli,
            Ok(Cli::Run {
                path: Some(raw.into()),
                git: None
            })
        );
    }

    /// The last change is still dirty (or a save is still running) when the
    /// app quits: quitting has to write it instead of dropping it.
    #[gpui::test]
    fn quitting_writes_the_change_a_background_save_did_not_finish(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("gitwarp-quit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        cx.update(|cx| {
            cx.set_global(AppSettings {
                store: Some(SettingsStore::new(&path)),
                settings: Settings {
                    theme: ThemePref::Dark,
                    ..Default::default()
                },
                save_in_flight: true,
                dirty: true,
            });
            flush_settings(cx);
        });

        assert_eq!(SettingsStore::new(&path).load().theme, ThemePref::Dark);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn empty_temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gitwarp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn set_settings(cx: &mut App, path: &Path, save_in_flight: bool, dirty: bool) {
        cx.set_global(AppSettings {
            store: Some(SettingsStore::new(path)),
            settings: Settings::default(),
            save_in_flight,
            dirty,
        });
    }

    /// `(save_in_flight, dirty)`.
    fn save_state(cx: &App) -> (bool, bool) {
        let state = cx.global::<AppSettings>();
        (state.save_in_flight, state.dirty)
    }

    #[gpui::test]
    fn a_failed_save_stays_dirty_without_retrying_and_quit_writes_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = empty_temp_dir("failed-save");
        // A regular file where the parent folder should be makes saving fail.
        let parent = dir.join("config");
        std::fs::write(&parent, "").unwrap();
        let path = parent.join("settings.json");

        cx.update(|cx| {
            set_settings(cx, &path, false, false);
            update_settings(cx, |s| s.theme = ThemePref::Dark);
        });
        cx.run_until_parked();

        cx.update(|cx| {
            assert_eq!(save_state(cx), (false, true));
            flush_settings(cx);
            assert_eq!(save_state(cx), (false, true));

            std::fs::remove_file(&parent).unwrap();
            flush_settings(cx);
            assert_eq!(save_state(cx), (false, false));
        });
        assert_eq!(SettingsStore::new(&path).load().theme, ThemePref::Dark);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn a_change_made_while_a_failing_save_ran_is_saved_once_more(cx: &mut gpui::TestAppContext) {
        let dir = empty_temp_dir("failed-save-changed");
        let path = dir.join("settings.json");

        cx.update(|cx| {
            set_settings(cx, &path, true, true);
            cx.global_mut::<AppSettings>().settings.theme = ThemePref::Dark;
            finish_save(cx, false);
            assert_eq!(save_state(cx), (true, false));
        });
        cx.run_until_parked();

        cx.update(|cx| assert_eq!(save_state(cx), (false, false)));
        assert_eq!(SettingsStore::new(&path).load().theme, ThemePref::Dark);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn starting_a_save_clears_what_an_earlier_failure_left(cx: &mut gpui::TestAppContext) {
        let dir = empty_temp_dir("save-after-failure");
        let path = dir.join("settings.json");

        cx.update(|cx| {
            set_settings(cx, &path, false, true);
            update_settings(cx, |s| s.theme = ThemePref::Dark);
            assert_eq!(save_state(cx), (true, false));
        });
        cx.run_until_parked();

        cx.update(|cx| assert_eq!(save_state(cx), (false, false)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The background save of the first change has not run yet when quitting
    /// writes the second one; running late, it must not put the first one back.
    #[gpui::test]
    fn a_background_save_running_after_the_quit_flush_keeps_the_newer_file(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = empty_temp_dir("late-save");
        let path = dir.join("settings.json");

        cx.update(|cx| {
            set_settings(cx, &path, false, false);
            update_settings(cx, |s| s.theme = ThemePref::Light);
            update_settings(cx, |s| s.theme = ThemePref::Dark);
            flush_settings(cx);
        });
        cx.run_until_parked();

        assert_eq!(SettingsStore::new(&path).load().theme, ThemePref::Dark);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn quitting_saves_the_settings_before_applying_the_update(cx: &mut gpui::TestAppContext) {
        let dir = empty_temp_dir("quit-order");
        let path = dir.join("settings.json");
        let mut seen = None;

        cx.update(|cx| {
            set_settings(cx, &path, false, true);
            cx.global_mut::<AppSettings>().settings.theme = ThemePref::Dark;
            save_then_update(cx, |_| seen = Some(SettingsStore::new(&path).load().theme));
        });

        assert_eq!(seen, Some(ThemePref::Dark));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
