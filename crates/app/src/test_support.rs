//! Shared harness of the app's gpui tests: a real throw-away repository and a
//! window whose root view is the workspace.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    div, point, prelude::*, px, size, AnyElement, App, Bounds, Context, Entity, Pixels, Render,
    Size, TestAppContext, VisualTestContext, Window, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions,
};

use git_core::{Git, GitChoice, Repo};

use crate::settings::Settings;
use crate::workspace::Workspace;

/// The system git, for tests that need a real repository.
pub(crate) fn git() -> Arc<Git> {
    Arc::new(
        Git::resolve(GitChoice::System)
            .expect("git is installed")
            .git,
    )
}

/// A real repository in a unique temp folder, removed on drop.
pub(crate) struct TempRepo(PathBuf);

impl TempRepo {
    pub(crate) fn new(name: &str) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("gitwarp-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        Repo::init(git(), &path).expect("init the temp repository");
        // The app's own git calls read this repository's config, so the identity and the
        // `main` branch must not depend on the machine's global config (CI runners have none).
        for args in [
            &["config", "user.name", "Test"][..],
            &["config", "user.email", "test@example.com"],
            &["config", "commit.gpgsign", "false"],
            // Keep line endings byte-exact so tests that read files back are not
            // broken by the machine's global `core.autocrlf` (true by default on Windows).
            &["config", "core.autocrlf", "false"],
            &["symbolic-ref", "HEAD", "refs/heads/main"],
        ] {
            run_git(&path, args);
        }
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Runs git in the repository and returns what it printed; panics when it
    /// fails.
    pub(crate) fn run_git(&self, args: &[&str]) -> String {
        run_git(&self.0, args)
    }

    /// Writes `file` with `message` as its content and commits it.
    pub(crate) fn commit(&self, file: &str, message: &str) {
        std::fs::write(self.0.join(file), message).expect("write the committed file");
        self.run_git(&["add", "-A"]);
        self.run_git(&["commit", "-q", "-m", message]);
    }

    /// Makes `main` track `remote` as `origin` and pushes it.
    pub(crate) fn track(&self, remote: &BareRemote) {
        self.run_git(&[
            "remote",
            "add",
            "origin",
            remote.path().to_str().expect("utf-8"),
        ]);
        self.run_git(&["push", "-q", "-u", "origin", "main"]);
    }

    /// Leaves local changes: `a.txt` (committed by the caller) is modified and
    /// `new.txt` is untracked.
    pub(crate) fn make_dirty(&self) {
        std::fs::write(self.0.join("a.txt"), "changed").expect("modify a.txt");
        std::fs::write(self.0.join("new.txt"), "new").expect("add new.txt");
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A plain folder holding real repositories (`repos` are their folder names),
/// removed on drop: what "Open as project" is offered for.
pub(crate) struct TempFolder(PathBuf);

impl TempFolder {
    pub(crate) fn new(name: &str, repos: &[&str]) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("gitwarp-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create the folder");
        for repo in repos {
            Repo::init(git(), &path.join(repo)).expect("init a repository in the folder");
        }
        Self(crate::projects::canonical_root(&path))
    }

    /// The canonical folder.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Installs a settings global without projects (no file, no background
/// fetch, empty Recent). Call it before [`open_workspace`].
pub(crate) fn seed_no_projects(cx: &mut TestAppContext) {
    set_settings(
        cx,
        Settings {
            background_fetch: false,
            ..Settings::default()
        },
    );
}

/// Installs a settings global holding `settings`, with no file behind it.
pub(crate) fn set_settings(cx: &mut TestAppContext, settings: Settings) {
    cx.update(|cx| cx.set_global(crate::AppSettings::new(None, settings)));
}

/// Writes `file` with `message` as its content, commits that file alone and
/// returns the full hash.
pub(crate) fn commit_file(dir: &Path, file: &str, message: &str) -> String {
    std::fs::write(dir.join(file), message).expect("write the committed file");
    run_git(dir, &["add", file]);
    run_git(dir, &["commit", "-q", "-m", message]);
    run_git(dir, &["rev-parse", "HEAD"]).trim().to_owned()
}

/// Runs git in `dir` with a fixed identity and no machine configuration;
/// returns what it printed and panics when it fails.
pub(crate) fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A bare repository in a unique temp folder, removed on drop: the local
/// stand-in for a remote.
pub(crate) struct BareRemote(PathBuf);

impl BareRemote {
    pub(crate) fn new(name: &str) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "gitwarp-remote-{name}-{}-{n}.git",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create the bare repository folder");
        run_git(&path, &["init", "-q", "--bare", "-b", "main"]);
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    pub(crate) fn run_git(&self, args: &[&str]) -> String {
        run_git(&self.0, args)
    }

    /// Pushes a commit of `file` to `main` from somebody else's clone.
    pub(crate) fn push_commit(&self, file: &str, content: &str) {
        let clone = self.0.with_extension("clone");
        let _ = std::fs::remove_dir_all(&clone);
        let url = self.0.to_str().expect("utf-8");
        let parent = self.0.parent().expect("a parent folder");
        run_git(
            parent,
            &["clone", "-q", url, clone.to_str().expect("utf-8")],
        );
        std::fs::write(clone.join(file), content).expect("write the file");
        run_git(&clone, &["add", "-A"]);
        run_git(&clone, &["commit", "-q", "-m", content]);
        run_git(&clone, &["push", "-q", "origin", "main"]);
        let _ = std::fs::remove_dir_all(&clone);
    }
}

impl Drop for BareRemote {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Opens the real window with the workspace (on its welcome screen) as the
/// root view.
pub(crate) fn open_workspace(
    git: Arc<Git>,
    cx: &mut TestAppContext,
) -> (VisualTestContext, Entity<Workspace>) {
    cx.update(ui::init).expect("ui::init");
    open_another_workspace(git, cx)
}

/// Opens one more workspace window, after [`open_workspace`], and activates
/// it.
pub(crate) fn open_another_workspace(
    git: Arc<Git>,
    cx: &mut TestAppContext,
) -> (VisualTestContext, Entity<Workspace>) {
    let (mut cx, workspace) = open_test_window(cx, size(px(960.), px(620.)), |window, cx| {
        cx.new(|cx| Workspace::new(None, Ok(git.clone()), GitChoice::Auto, window, cx))
    });
    cx.run_until_parked();
    cx.update(|window, _| window.activate_window());
    (cx, workspace)
}

/// Opens a window of `window_size` whose root view `build` returns. It neither
/// parks nor activates: callers do that in the order they need.
pub(crate) fn open_test_window<V: Render>(
    cx: &mut TestAppContext,
    window_size: Size<Pixels>,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> (VisualTestContext, Entity<V>) {
    let (handle, root) = cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                window_size,
            ))),
            // The app always asks for client-side decorations.
            window_decorations: Some(WindowDecorations::Client),
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let handle = cx.open_window(options, build).expect("open window");
        let root = handle.entity(cx).expect("the window has a root view");
        (handle, root)
    });
    (VisualTestContext::from_window(handle.into(), cx), root)
}

/// The laid-out height of each element `build` returns (at most four), every
/// one in its own 300px wide box. Initializes `ui` itself.
pub(crate) fn measured_heights(
    cx: &mut TestAppContext,
    build: impl Fn(&App) -> Vec<AnyElement> + 'static,
) -> Vec<Pixels> {
    const BOXES: [&str; 4] = ["measured-0", "measured-1", "measured-2", "measured-3"];

    type Build = Box<dyn Fn(&App) -> Vec<AnyElement>>;

    struct Boxes(Build);

    impl Render for Boxes {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let children = (self.0)(cx);
            assert!(
                children.len() <= BOXES.len(),
                "too many elements to measure"
            );
            div()
                .flex()
                .flex_col()
                .items_start()
                .children(children.into_iter().zip(BOXES).map(|(child, name)| {
                    div()
                        .w(px(300.))
                        .debug_selector(|| name.to_owned())
                        .child(child)
                }))
        }
    }

    cx.update(ui::init).expect("ui::init");
    let (mut cx, _) = open_test_window(cx, size(px(400.), px(600.)), |_, cx| {
        cx.new(|_| Boxes(Box::new(build)))
    });
    cx.run_until_parked();
    BOXES
        .iter()
        .map_while(|name| cx.debug_bounds(name))
        .map(|bounds| bounds.size.height)
        .collect()
}

/// Stores a project over `repos` in a fresh settings global (no file, no
/// background fetch, empty Recent) and returns its id. Call it before
/// [`open_workspace`].
pub(crate) fn seed_project(cx: &mut TestAppContext, name: &str, repos: &[PathBuf]) -> String {
    seed_project_in(cx, name, None, repos)
}

/// Like [`seed_project`], for a project that was scanned from `folder`.
pub(crate) fn seed_project_in(
    cx: &mut TestAppContext,
    name: &str,
    folder: Option<PathBuf>,
    repos: &[PathBuf],
) -> String {
    let mut settings = Settings {
        background_fetch: false,
        ..Settings::default()
    };
    let id = crate::projects::create_project(&mut settings.projects, name, folder, repos, 0)
        .expect("a valid project");
    set_settings(cx, settings);
    id
}

/// Stores one project per `(name, repos)` in a fresh settings global (no file,
/// no background fetch, empty Recent) and returns their ids in the same order.
/// The projects count as opened at 10, 20, … seconds, so the later one is
/// listed first. Call it before [`open_workspace`].
pub(crate) fn seed_projects(
    cx: &mut TestAppContext,
    projects: &[(&str, Vec<PathBuf>)],
) -> Vec<String> {
    let mut settings = Settings {
        background_fetch: false,
        ..Settings::default()
    };
    let ids = projects
        .iter()
        .enumerate()
        .map(|(index, (name, repos))| {
            crate::projects::create_project(
                &mut settings.projects,
                name,
                None,
                repos,
                (index as u64 + 1) * 10,
            )
            .expect("a valid project")
        })
        .collect();
    set_settings(cx, settings);
    ids
}

/// Opens the project `id` in `workspace` and waits for its first repository.
pub(crate) fn open_project(
    workspace: &Entity<Workspace>,
    id: &str,
    cx: &mut VisualTestContext,
) -> Entity<crate::project_session::ProjectSession> {
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.open_project(id, window, cx))
    });
    cx.run_until_parked();
    cx.run_until_parked();
    cx.update(|_, cx| workspace.read(cx).project_for_test())
        .expect("the project is open")
}
