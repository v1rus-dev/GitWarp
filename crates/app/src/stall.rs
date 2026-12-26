//! Cancels a git call that has stopped printing anything.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use git_core::network::CancelToken;

/// Cancels `cancel` once `limit` passes with nothing sent on the returned
/// channel. Send on it for every line of output; drop it when the call is over.
///
/// A thread of its own, because the call it watches blocks its thread.
pub(crate) fn watch(limit: Duration, cancel: CancelToken) -> Sender<()> {
    let (output, heard) = mpsc::channel();
    thread::spawn(move || loop {
        match heard.recv_timeout(limit) {
            Ok(()) => {}
            Err(RecvTimeoutError::Timeout) => {
                cancel.cancel();
                break;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    });
    output
}
