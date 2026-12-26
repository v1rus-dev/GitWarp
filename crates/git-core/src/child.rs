//! Running a child process without pipe deadlocks: a full pipe blocks the
//! child until somebody reads it, so no stream may wait for another one.

use std::io::{self, Read, Write};
use std::process::{Child, ChildStderr, Command, Output, Stdio};
use std::thread::JoinHandle;

use crate::{decode_bytes, Error, Result};

/// Reads `stderr` to the end on its own thread, for a caller that reads stdout
/// itself.
pub(crate) fn drain_stderr(mut stderr: ChildStderr) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        decode_bytes(bytes)
    })
}

/// Waits for `child`, whose stdout the caller has read, and turns a failure
/// into git's own message, collected by [`drain_stderr`].
pub(crate) fn finish(
    mut child: Child,
    stderr: Option<JoinHandle<String>>,
    command: &'static str,
) -> Result<()> {
    let status = child.wait().map_err(Error::Io)?;
    if status.success() {
        return Ok(());
    }
    Err(Error::Git {
        command,
        code: status.code(),
        stderr: stderr.and_then(|t| t.join().ok()).unwrap_or_default(),
    })
}

/// Runs `command` with `input` on its stdin and collects its output.
///
/// The second value is the result of writing `input`. A git that exits early
/// breaks the pipe, and its own message says why: check the status first, and
/// let a write error count only when git succeeded.
pub(crate) fn run_with_stdin(
    command: &mut Command,
    input: &[u8],
) -> Result<(Output, io::Result<()>)> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(Error::Spawn)?;
    let stdin = child.stdin.take();
    std::thread::scope(|scope| {
        // Dropping the handle at the end of the write closes the pipe.
        let writer = scope.spawn(move || match stdin {
            Some(mut stdin) => stdin.write_all(input),
            None => Err(io::ErrorKind::BrokenPipe.into()),
        });
        let out = child.wait_with_output().map_err(Error::Io)?;
        let written = writer
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("stdin writer panicked")));
        Ok((out, written))
    })
}
