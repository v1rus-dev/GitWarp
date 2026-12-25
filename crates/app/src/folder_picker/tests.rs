use gpui::{div, px, size, AppContext, Context, IntoElement, Render, TestAppContext};

use super::*;

struct Blank;

impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Runs `act` in a fresh window; returns its result and the toast texts.
fn in_window<R>(
    cx: &mut TestAppContext,
    act: impl FnOnce(&mut Window, &mut App) -> R,
) -> (R, Vec<String>) {
    cx.update(ui::init).expect("ui::init");
    let (mut cx, _) =
        crate::test_support::open_test_window(cx, size(px(400.), px(300.)), |_, cx| {
            cx.new(|_| Blank)
        });
    cx.update(|window, cx| {
        let result = act(window, cx);
        let texts = toast::toasts(window, cx)
            .into_iter()
            .map(|toast| toast.message.to_string())
            .collect();
        (result, texts)
    })
}

fn locate(cx: &mut TestAppContext, outcome: LocateOutcome) -> (Option<PathBuf>, Vec<String>) {
    in_window(cx, |window, cx| {
        locate_root(
            outcome,
            Path::new("/home/mira/notes"),
            Some(Path::new("/home/mira")),
            window,
            cx,
        )
    })
}

#[test]
fn locate_requires_the_picked_folder_to_be_the_root_and_not_a_worktree() {
    let picked = Path::new("/work/proj/sub");
    let never = |_: &Path| false;
    assert_eq!(
        locate_outcome(picked, Ok(picked.to_path_buf()), never),
        LocateOutcome::Repository(picked.to_path_buf())
    );
    // `Repo::open` found an enclosing repository (a parent dotfiles repo).
    assert_eq!(
        locate_outcome(picked, Ok(PathBuf::from("/work")), never),
        LocateOutcome::NotRepository
    );
    assert_eq!(
        locate_outcome(
            picked,
            Err(Error::NotARepository {
                path: picked.to_path_buf()
            }),
            never
        ),
        LocateOutcome::NotRepository
    );
    assert_eq!(
        locate_outcome(picked, Ok(picked.to_path_buf()), |_| true),
        LocateOutcome::LinkedWorktree
    );
    assert!(matches!(
        locate_outcome(
            picked,
            Err(Error::PathNotFound {
                path: picked.to_path_buf()
            }),
            never
        ),
        LocateOutcome::Failed(_)
    ));
}

#[gpui::test]
fn a_located_repository_returns_its_root_without_a_toast(cx: &mut TestAppContext) {
    let root = PathBuf::from("/home/mira/notes");
    let (located, toasts) = locate(cx, LocateOutcome::Repository(root.clone()));
    assert_eq!(located, Some(root));
    assert_eq!(toasts, Vec::<String>::new());
}

#[gpui::test]
fn locating_a_plain_folder_toasts_that_it_is_no_repository(cx: &mut TestAppContext) {
    let (located, toasts) = locate(cx, LocateOutcome::NotRepository);
    assert_eq!(located, None);
    let shown = Path::new("~").join("notes");
    assert_eq!(
        toasts,
        [format!("{} is not a git repository", shown.display())]
    );
}

#[gpui::test]
fn locating_a_linked_worktree_toasts_to_pick_the_main_folder(cx: &mut TestAppContext) {
    let (located, toasts) = locate(cx, LocateOutcome::LinkedWorktree);
    assert_eq!(located, None);
    let shown = Path::new("~").join("notes");
    assert_eq!(
        toasts,
        [format!(
            "{} is a linked worktree; pick the main repository folder instead",
            shown.display()
        )]
    );
}

#[gpui::test]
fn a_failed_locate_check_toasts_the_error(cx: &mut TestAppContext) {
    let (located, toasts) = locate(cx, LocateOutcome::Failed("git is gone".to_owned()));
    assert_eq!(located, None);
    assert_eq!(toasts, ["Couldn't use that folder: git is gone"]);
}

#[gpui::test]
fn a_failed_folder_picker_toasts_the_error(cx: &mut TestAppContext) {
    let ((), toasts) = in_window(cx, |window, cx| {
        picker_failed("no portal".to_owned(), window, cx)
    });
    assert_eq!(toasts, ["Could not open the folder picker: no portal"]);
}
