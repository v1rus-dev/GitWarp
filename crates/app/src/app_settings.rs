//! The loaded settings, and how they are changed and written to disk.

use gpui::{App, Global};

use crate::settings::{self, Settings, SettingsStore};
use crate::telemetry;

/// The loaded settings and where they are saved.
pub(crate) struct AppSettings {
    /// `None` keeps the settings in memory only.
    store: Option<SettingsStore>,
    pub(crate) settings: Settings,
    /// A save is running on the background executor.
    save_in_flight: bool,
    /// The file is behind `settings`: they changed while a save ran (which
    /// then saves once more), or the last save failed (the next change or the
    /// quit flush writes them).
    dirty: bool,
}

impl AppSettings {
    /// `store` is the one `settings` were loaded from.
    pub(crate) fn new(store: Option<SettingsStore>, settings: Settings) -> Self {
        Self {
            store,
            settings,
            save_in_flight: false,
            dirty: false,
        }
    }
}

impl Global for AppSettings {}

/// Runs `f` on the loaded settings, or on the defaults without the global.
pub(crate) fn read_settings<R>(cx: &App, f: impl FnOnce(&Settings) -> R) -> R {
    match cx.try_global::<AppSettings>() {
        Some(state) => f(&state.settings),
        None => f(&Settings::default()),
    }
}

/// Applies `f` to the loaded settings and saves them on the background
/// executor. The in-memory copy changes at once; a save that is already in
/// flight makes this one just mark the state dirty, so a burst of changes
/// costs one more write, not one write each.
pub(crate) fn update_settings(cx: &mut App, f: impl FnOnce(&mut Settings)) {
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
pub(crate) fn flush_settings(cx: &mut App) {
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::settings::ThemePref;
    use std::path::{Path, PathBuf};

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

    pub(crate) fn empty_temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gitwarp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(crate) fn set_settings(cx: &mut App, path: &Path, save_in_flight: bool, dirty: bool) {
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
    fn reading_gives_the_defaults_until_the_global_exists(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            assert_eq!(read_settings(cx, Settings::clone), Settings::default());

            let settings = Settings {
                theme: ThemePref::Dark,
                ..Default::default()
            };
            cx.set_global(AppSettings::new(None, settings));
            assert_eq!(read_settings(cx, |s| s.theme), ThemePref::Dark);
        });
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
}
