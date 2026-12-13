//! `agent run` (`docs/decisions/0041`, item 10): one session of the current
//! version, through a gateway the operator runs, with the task on standard
//! input.
//!
//! The session is made as any other, by the session runner, at the
//! operator's door: under the policy the definition names, with its model,
//! settings, image and lifetime, and with its instructions handed to the
//! adapter together with the task. It is started from the copy kept when
//! the version was deployed, never from the project's files, which may have
//! changed since.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use platform_core::json::Json;

use crate::deployments::{self, Opened, To};

/// The longest task that is read from standard input.
const LONGEST_TASK: u64 = 1024 * 1024;

/// What the operator says of the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Where {
    pub operator_door: PathBuf,
    pub tenant: String,
    pub sandbox_log: Option<PathBuf>,
}

/// Runs one session of the current version and gives the session
/// runner's exit code.
pub fn run(project_folder: &Path, session_runner: &Path, at: &Where) -> Result<i32, String> {
    let agent = {
        let opened = Opened::open(project_folder, To::Read)?;
        let current = opened
            .journal
            .current()
            .ok_or("nothing is deployed: `agent deploy` makes a version current")?;
        deployments::copy_of(project_folder, current)?
    };
    let mut task = String::new();
    std::io::stdin()
        .take(LONGEST_TASK.saturating_add(1))
        .read_to_string(&mut task)
        .map_err(|error| format!("standard input could not be read as text: {error}"))?;
    if u64::try_from(task.len()).map_or(true, |length| length > LONGEST_TASK) {
        return Err(format!("the task is longer than {LONGEST_TASK} bytes"));
    }
    if task.trim().is_empty() {
        return Err("no task was given on standard input".to_owned());
    }
    let asked = Json::object([
        ("instructions", Json::string(&agent.instructions)),
        ("task", Json::string(&task)),
    ])
    .to_canonical()
    .map_err(|_| "the instructions and the task could not be written as JSON".to_owned())?;

    let definition = &agent.definition;
    let mut command = Command::new(session_runner);
    command
        .arg("run")
        .arg("--operator-door")
        .arg(&at.operator_door)
        .args(["--tenant", &at.tenant])
        .args(["--policy", definition.policy.as_str()])
        .args([
            "--lifetime-seconds",
            &definition.lifetime_seconds.to_string(),
        ])
        .args(["--image", &definition.image]);
    if let Some(log) = &at.sandbox_log {
        command.arg("--sandbox-log").arg(log);
    }
    let mut child = command
        .args(["--", "node", "/app/adapter/main.js"])
        .args(["--model", &definition.model])
        .args(["--max-turns", &definition.max_turns.to_string()])
        .args(["--max-budget-usd", &definition.max_budget_usd])
        .args([
            "--max-reply-tokens",
            &definition.max_reply_tokens.to_string(),
        ])
        .arg("--instructions-on-input")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|error| format!("the session runner could not be started: {error}"))?;
    if let Some(mut input) = child.stdin.take() {
        // Written beside the wait, so that a runner that reads late does
        // not hold this up. Dropping the pipe closes it.
        std::thread::spawn(move || {
            let _ = input.write_all(asked.as_bytes());
        });
    }
    let status = child
        .wait()
        .map_err(|error| format!("the session runner could not be waited for: {error}"))?;
    status
        .code()
        .ok_or_else(|| "the session runner was stopped by a signal".to_owned())
}
