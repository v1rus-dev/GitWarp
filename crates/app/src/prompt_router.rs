//! Brings git's questions to the window that started the job.

use gpui::{App, WindowHandle, WindowId};

use crate::network_service::{NetworkService, Prompt};
use crate::update_check::live_workspace_window;
use crate::workspace::Workspace;

/// Starts the one task that waits for prompts. Call it once, after the
/// [`NetworkService`] global is set.
pub(crate) fn start(cx: &mut App) {
    let Some(mut prompts) = cx
        .try_global::<NetworkService>()
        .and_then(NetworkService::take_prompts)
    else {
        return;
    };
    cx.spawn(async move |cx| {
        while let Some(prompt) = prompts.recv().await {
            cx.update(|cx| route(prompt, cx));
        }
    })
    .detach();
}

/// Shows `prompt` in the window it names, else in the active workspace window,
/// else in any. Without one it is dropped, which answers "cancel".
fn route(prompt: Prompt, cx: &mut App) {
    let open: Vec<WindowHandle<Workspace>> = cx
        .windows()
        .into_iter()
        .filter_map(|window| window.downcast::<Workspace>())
        .collect();
    let find = |id: WindowId| open.iter().find(|window| window.window_id() == id);
    let target = prompt
        .window()
        .and_then(find)
        // The platform may still call a window active that was just closed, so
        // its answer counts only for an open one.
        .or_else(|| live_workspace_window(cx).and_then(|window| find(window.window_id())))
        .or_else(|| open.first());
    let Some(window) = target else {
        return;
    };
    let shown = window.update(cx, |workspace, window, cx| {
        workspace.show_prompt(prompt, window, cx)
    });
    if let Err(error) = shown {
        log::warn!("could not show a git prompt: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver, TryRecvError};
    use std::time::Duration;

    use git_core::ssh::{HostKeyStatus, SshTarget};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::network_service::{CredentialPrompt, HostKeyRequest};
    use crate::test_support::{git, open_another_workspace, open_workspace, seed_no_projects};

    /// Longer than the interval at which a window checks its prompt dialogs.
    const AFTER_POLL: Duration = Duration::from_millis(500);

    fn start_router(cx: &mut TestAppContext) {
        seed_no_projects(cx);
        cx.update(|cx| {
            cx.set_global(NetworkService::start());
            start(cx);
        });
    }

    fn id(cx: &mut VisualTestContext) -> WindowId {
        cx.update(|window, _| window.window_handle().window_id())
    }

    fn send(prompt: Prompt, cx: &mut TestAppContext) {
        cx.update(|cx| cx.global::<NetworkService>().send_prompt(prompt));
        cx.run_until_parked();
    }

    fn ask_credential(
        text: &str,
        window: Option<WindowId>,
        cx: &mut TestAppContext,
    ) -> Receiver<Option<String>> {
        let (reply, answer) = mpsc::channel();
        let prompt = CredentialPrompt {
            prompt: text.to_owned(),
            reply,
            repo: None,
            window,
        };
        send(Prompt::Credential(prompt), cx);
        answer
    }

    fn ask_host_key(
        host: &str,
        window: Option<WindowId>,
        cx: &mut TestAppContext,
    ) -> Receiver<bool> {
        let (reply, answer) = mpsc::channel();
        let request = HostKeyRequest {
            target: SshTarget {
                host: host.to_owned(),
                port: 22,
            },
            status: HostKeyStatus::Unknown { keys: Vec::new() },
            reply,
            repo: None,
            window,
        };
        send(Prompt::HostKey(request), cx);
        answer
    }

    /// The open credential and host-key questions of a window.
    fn shown(
        workspace: &Entity<Workspace>,
        cx: &TestAppContext,
    ) -> (Option<String>, Option<String>) {
        workspace.read_with(cx, |workspace, cx| {
            (
                workspace.credential_for_test(cx).map(|t| t.to_string()),
                workspace.host_key_for_test(cx).map(|t| t.to_string()),
            )
        })
    }

    fn polls(workspace: &Entity<Workspace>, cx: &TestAppContext) -> bool {
        workspace.read_with(cx, |workspace, _| workspace.polls_prompts_for_test())
    }

    fn both(credential: &str, host: &str) -> (Option<String>, Option<String>) {
        (Some(credential.to_owned()), Some(host.to_owned()))
    }

    fn close(cx: &mut VisualTestContext) {
        cx.update(|window, _| window.remove_window());
        cx.cx.run_until_parked();
    }

    /// Dismisses the open dialog and lets the window notice.
    fn dismiss(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("escape");
        cx.executor().advance_clock(AFTER_POLL);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn prompts_open_in_the_window_they_name(cx: &mut TestAppContext) {
        for second_active in [false, true] {
            start_router(cx);
            let (mut first_cx, first) = open_workspace(git(), cx);
            let (mut second_cx, second) = open_another_workspace(git(), cx);
            let active = if second_active {
                &mut second_cx
            } else {
                &mut first_cx
            };
            active.update(|window, _| window.activate_window());
            cx.run_until_parked();
            let second_id = id(&mut second_cx);
            let active_id = cx.update(|cx| cx.active_window().map(|window| window.window_id()));
            assert_eq!(active_id == Some(second_id), second_active);

            let _credential = ask_credential("Password: ", Some(second_id), cx);
            let _host_key = ask_host_key("git.test", Some(second_id), cx);
            cx.executor().advance_clock(AFTER_POLL);
            cx.run_until_parked();
            assert_eq!(shown(&second, cx), both("Password: ", "git.test"));
            assert_eq!(shown(&first, cx), (None, None));

            drop((first, second));
            close(&mut first_cx);
            close(&mut second_cx);
        }
    }

    #[gpui::test]
    fn a_prompt_of_a_closed_window_opens_in_the_remaining_one(cx: &mut TestAppContext) {
        start_router(cx);
        let (_first_cx, first) = open_workspace(git(), cx);
        let (mut second_cx, second) = open_another_workspace(git(), cx);
        let second_id = id(&mut second_cx);
        drop(second);
        close(&mut second_cx);

        let _credential = ask_credential("Password: ", Some(second_id), cx);
        let _host_key = ask_host_key("git.test", Some(second_id), cx);
        assert_eq!(shown(&first, cx), both("Password: ", "git.test"));
    }

    #[gpui::test]
    fn without_a_workspace_window_a_prompt_is_cancelled_at_once(cx: &mut TestAppContext) {
        start_router(cx);
        // A window that is not a workspace does not count.
        cx.add_empty_window();
        let credential = ask_credential("Password: ", None, cx);
        let host_key = ask_host_key("git.test", Some(WindowId::from(7)), cx);
        assert_eq!(credential.try_recv(), Err(TryRecvError::Disconnected));
        assert_eq!(host_key.try_recv(), Err(TryRecvError::Disconnected));
    }

    #[gpui::test]
    fn prompts_of_one_window_open_one_after_another(cx: &mut TestAppContext) {
        start_router(cx);
        let (mut window_cx, workspace) = open_workspace(git(), cx);
        let window = Some(id(&mut window_cx));
        let first = ask_credential("first", window, cx);
        let second = ask_credential("second", window, cx);
        cx.executor().advance_clock(AFTER_POLL);
        cx.run_until_parked();
        assert_eq!(shown(&workspace, cx).0.as_deref(), Some("first"));
        assert_eq!(first.try_recv(), Err(TryRecvError::Empty));

        dismiss(&mut window_cx);
        assert_eq!(first.try_recv(), Ok(None));
        assert_eq!(shown(&workspace, cx).0.as_deref(), Some("second"));
        assert_eq!(second.try_recv(), Err(TryRecvError::Empty));
    }

    #[gpui::test]
    fn a_window_polls_only_while_a_prompt_dialog_is_open(cx: &mut TestAppContext) {
        start_router(cx);
        let (mut first_cx, first) = open_workspace(git(), cx);
        let (_second_cx, second) = open_another_workspace(git(), cx);
        first_cx.update(|window, _| window.activate_window());
        assert!(!polls(&first, cx));

        let window = Some(id(&mut first_cx));
        // Twice: a prompt after the poll ended starts a new one.
        for _ in 0..2 {
            let credential = ask_credential("Password: ", window, cx);
            assert!(polls(&first, cx));
            dismiss(&mut first_cx);
            assert_eq!(credential.try_recv(), Ok(None));
            assert_eq!(shown(&first, cx), (None, None));
            assert!(!polls(&first, cx));
        }
        assert!(!polls(&second, cx), "it never had a prompt");
    }

    #[gpui::test]
    fn the_queue_of_a_closed_window_moves_to_another(cx: &mut TestAppContext) {
        start_router(cx);
        let (_first_cx, first) = open_workspace(git(), cx);
        let (mut second_cx, second) = open_another_workspace(git(), cx);
        let window = Some(id(&mut second_cx));
        let open = ask_credential("open", window, cx);
        let queued = ask_credential("queued", window, cx);
        let open_key = ask_host_key("open.test", window, cx);
        let queued_key = ask_host_key("queued.test", window, cx);
        assert_eq!(shown(&second, cx), both("open", "open.test"));
        assert_eq!(shown(&first, cx), (None, None));

        drop(second);
        close(&mut second_cx);
        assert_eq!(shown(&first, cx), both("queued", "queued.test"));
        // The dialogs that were open are cancelled with their window.
        assert_eq!(open.try_recv(), Ok(None));
        assert_eq!(open_key.try_recv(), Ok(false));
        assert_eq!(queued.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(queued_key.try_recv(), Err(TryRecvError::Empty));
    }
}
