//! The stand-by: a second process that takes a sealed session down when the
//! session runner cannot.
//!
//! Why it exists. Deleting a sandbox is the only thing that ends what runs
//! in it (`sandbox_runtime.rs`). A runner that is stopped from outside, by
//! Ctrl-C or by a kill, gets no chance to do that, and nothing in this
//! repository can catch a signal. So the runner starts this second process
//! as soon as a session exists and holds a pipe to it. The stand-by is put
//! in a process group of its own, so a Ctrl-C at the terminal does not
//! reach it.
//!
//! - The runner takes its session down, leaving nothing, and writes `done`
//!   into the pipe. The stand-by ends, having done nothing.
//! - The pipe closes with no `done`: the runner is gone, or it could not
//!   take everything down. The stand-by takes the session down.
//! - The session's time passes, and a minute more, with no word: the runner
//!   is stuck or was paused. The stand-by takes the session down.
//!
//! The stand-by never takes a session down once only. It looks again twenty
//! seconds later: a runner that was stopped while the sandbox runtime was
//! still making its sandbox leaves a sandbox that appears only afterwards.
//! And while something is left it goes on trying, six times in all.
//!
//! What it does not cover: both processes killed together, the stand-by
//! killed alone (the runner does not watch it), or the machine going down.
//! The session then ends at the gateway when its time is up. A sandbox
//! that is still running stays until someone deletes it.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use crate::take_down::{Parts, take_down};

/// What the runner writes to say its session has been taken down and
/// nothing of it is left.
const DONE: &str = "done\n";
/// How long the stand-by waits before it takes a session down again.
pub const TRIES_AGAIN_AFTER: Duration = Duration::from_secs(20);
/// How many times the stand-by takes a session down at most.
pub const MOST_TRIES: u32 = 6;

/// A stand-by that is running. Letting go of it without [`StandBy::stand_down`]
/// closes the pipe, and the stand-by takes the session down.
pub struct StandBy {
    process: Child,
}

/// Starts the stand-by for one session: this same program, with the
/// command `stand-by`. It takes the session down on its own once `seconds`
/// have passed.
pub fn start(operator_door: &Path, session: &str, seconds: u64) -> Result<StandBy, String> {
    let not_started = |error: std::io::Error| format!("the stand-by could not be started: {error}");
    let program = std::env::current_exe().map_err(not_started)?;
    Command::new(program)
        .arg("stand-by")
        .arg("--operator-door")
        .arg(operator_door)
        .args(["--session", session, "--seconds", &seconds.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()
        .map(|process| StandBy { process })
        .map_err(not_started)
}

impl StandBy {
    /// Tells the stand-by that the session has been taken down and nothing
    /// of it is left, and waits for the stand-by to end.
    pub fn stand_down(mut self) {
        if let Some(mut pipe) = self.process.stdin.take() {
            let _ = pipe.write_all(DONE.as_bytes());
        }
        let _ = self.process.wait();
    }

    /// Leaves the session to the stand-by: the pipe is closed with no word,
    /// so the stand-by takes the session down again, and goes on trying
    /// after this program has ended. It is not waited for.
    pub fn take_over(mut self) {
        drop(self.process.stdin.take());
    }
}

/// The stand-by itself: what `session-runner stand-by` runs.
pub fn stand_by(parts: &Parts, seconds: u64) {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        // Everything the runner writes, up to the pipe's closing.
        let mut said = String::new();
        let _ = std::io::stdin().read_to_string(&mut said);
        let _ = sender.send(said);
    });
    let why = match receiver.recv_timeout(Duration::from_secs(seconds)) {
        Ok(said) if said == DONE => return,
        Ok(_) | Err(RecvTimeoutError::Disconnected) => {
            "the session runner ended without taking its session down"
        }
        Err(RecvTimeoutError::Timeout) => {
            "the session's time was up and the session runner had not taken it down"
        }
    };
    // Twice at the least, and again while something is left.
    let mut left = take_down(parts);
    for _ in 1..MOST_TRIES {
        std::thread::sleep(TRIES_AGAIN_AFTER);
        left = take_down(parts);
        if left.is_empty() {
            break;
        }
    }
    // Said only after the work, and without minding whether anyone still
    // reads it: the runner's terminal may be gone with the runner.
    let mut terminal = std::io::stderr();
    if left.is_empty() {
        let _ = writeln!(
            terminal,
            "session-runner, stand-by: {why}. Session {} was taken down by the stand-by.",
            parts.session
        );
    } else {
        let _ = writeln!(
            terminal,
            "session-runner, stand-by: {why}. The stand-by tried {MOST_TRIES} times and could not take session {} down completely:",
            parts.session
        );
    }
    for one in left {
        let _ = writeln!(terminal, "session-runner, stand-by: {one}");
    }
}
