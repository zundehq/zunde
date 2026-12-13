//! The sandbox runtime, OpenShell, as the session runner uses it.
//!
//! **Every use of the `openshell` program is in this file.** Each function
//! runs one command and waits for it, for a limited time. The program is
//! the one of that name that this account's `PATH` leads to: the runner
//! trusts the account it runs under.
//!
//! What was learned about the runtime by running it is in `docs/facts.md`.
//! Three facts shape this file:
//!
//! - Only deleting a sandbox ends what runs in it. A command started with
//!   `exec` outlives the program that asked for it, a time limit given to
//!   `exec`, and the sandbox's own main process.
//! - A sandbox's rules for the network come from its providers. What the
//!   runtime will enforce can be read back with `sandbox get --policy-only`.
//! - A credential handed to `provider create` through the environment is
//!   never on a command line, where other programs on the machine could
//!   read it.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use platform_core::json::Json;
use platform_core::secret::Secret;

const PROGRAM: &str = "openshell";

/// The release of the sandbox runtime on which the boundary of a sandbox
/// was last probed (`sandbox/README.md`). The runner starts no session on
/// any other: what a different release enforces is not known until the
/// probe has been run on it.
pub const REVIEWED_RELEASE: &str = "openshell 0.1.10";

/// The name of the placeholder a sandbox holds in place of its session
/// token. `sandbox/agent-door-profile.yaml` names the same variable.
pub const TOKEN_VARIABLE: &str = "PLATFORM_SESSION_TOKEN";

/// The name of the second placeholder for the same token, which a sandbox
/// holds where the harness looks for a model key.
/// `sandbox/model-door-profile.yaml` names the same variable.
pub const MODEL_EXIT_VARIABLE: &str = "ANTHROPIC_API_KEY";

/// How long one short command of the runtime may take.
const WAIT: Duration = Duration::from_secs(60);
/// How long one may take when the caller is in a hurry: a command that was
/// cut short is still running in the sandbox, and the sandbox is taken
/// down as soon as the caller has its answer.
const WAIT_IN_A_HURRY: Duration = Duration::from_secs(5);
/// How long what a command said may take to arrive once the command has
/// ended.
const SAID_WITHIN: Duration = Duration::from_secs(5);
/// How long a new sandbox may take to become ready.
const WAIT_FOR_A_SANDBOX: Duration = Duration::from_secs(120);

/// What one finished command said.
struct Said {
    succeeded: bool,
    output: String,
    errors: String,
}

impl Said {
    /// The last line of what the command said on its error output, or on
    /// its output if that was all it said.
    fn why(&self) -> String {
        let last = |text: &str| {
            text.lines()
                .map(str::trim)
                .rfind(|line| !line.is_empty())
                .map(str::to_owned)
        };
        last(&self.errors)
            .or_else(|| last(&self.output))
            .unwrap_or_else(|| "it gave no reason".to_owned())
    }
}

/// Runs one command of the runtime and waits for it, for at most `wait`.
/// `secret`, if given, is put in the command's environment under the
/// variable named with it, and nowhere else.
fn run(
    arguments: &[&str],
    secret: Option<(&str, &Secret)>,
    wait: Duration,
) -> Result<Said, String> {
    let mut command = Command::new(PROGRAM);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some((variable, secret)) = secret {
        command.env(variable, secret.expose());
    }
    let what = arguments.first().copied().unwrap_or_default();
    let mut child = command.spawn().map_err(|error| {
        format!("the sandbox runtime's program `{PROGRAM}` could not be started: {error}")
    })?;
    // Both outputs are read while the command runs, so that a command with
    // much to say is not left waiting for a reader.
    let reader = |stream: Option<Box<dyn Read + Send>>| {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut text = Vec::new();
            if let Some(mut stream) = stream {
                let _ = stream.read_to_end(&mut text);
            }
            let _ = sender.send(String::from_utf8_lossy(&text).into_owned());
        });
        receiver
    };
    let output = reader(
        child
            .stdout
            .take()
            .map(|out| Box::new(out) as Box<dyn Read + Send>),
    );
    let errors = reader(
        child
            .stderr
            .take()
            .map(|err| Box::new(err) as Box<dyn Read + Send>),
    );
    let succeeded = wait_for(&mut child, wait)
        .ok_or_else(|| format!("`{PROGRAM} {what}` did not finish in time and was stopped"))?;
    // The command has ended, so what it said is all there, unless something
    // it started still holds its outputs open. That is not waited for
    // without end: the time limit is on the whole of this function.
    let all = |said: mpsc::Receiver<String>| {
        said.recv_timeout(SAID_WITHIN).map_err(|_| {
            format!("`{PROGRAM} {what}` ended, but what it said could not be read to its end")
        })
    };
    Ok(Said {
        succeeded,
        output: all(output)?,
        errors: all(errors)?,
    })
}

/// Waits for a command to end. `None` if it did not end in time, in which
/// case it is stopped.
fn wait_for(child: &mut Child, wait: Duration) -> Option<bool> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.success()),
            Ok(None) if started.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Runs a command that must succeed, and waits for it for at most `wait`.
fn must(arguments: &[&str], doing: &str, wait: Duration) -> Result<Said, String> {
    let said = run(arguments, None, wait)?;
    if said.succeeded {
        Ok(said)
    } else {
        Err(format!("{doing}: the sandbox runtime said: {}", said.why()))
    }
}

/// Refuses to go on unless the runtime is the release the boundary was
/// probed on.
pub fn require_the_reviewed_release() -> Result<(), String> {
    let said = must(
        &["--version"],
        "the sandbox runtime's release could not be read",
        WAIT,
    )?;
    let release = said.output.trim();
    if release == REVIEWED_RELEASE {
        Ok(())
    } else {
        Err(format!(
            "the sandbox runtime here is `{release}`, and a sandbox's boundary was last probed on `{REVIEWED_RELEASE}`. \
             No session is started on a release that has not been probed; see sandbox/README.md"
        ))
    }
}

/// Stores a provider profile from a file.
pub fn import_profile(file: &Path) -> Result<(), String> {
    let file = file
        .to_str()
        .ok_or("the profile's path is not plain text")?;
    must(
        &["profile", "import", "-f", file],
        "the session's provider profile could not be stored",
        WAIT,
    )
    .map(|_| ())
}

/// Stores one session's token as a provider of one of the session's own
/// profiles. `variable` is the placeholder's name in that profile:
/// [`TOKEN_VARIABLE`] or [`MODEL_EXIT_VARIABLE`].
/// **The one place the token leaves this program:** it goes into the
/// environment of the runtime's own command, which stores it. From then on
/// the runtime attaches it at the sandbox's edge, and no sandbox holds it.
pub fn create_provider(
    name: &str,
    profile: &str,
    variable: &str,
    token: &Secret,
) -> Result<(), String> {
    let said = run(
        &[
            "provider",
            "create",
            "--name",
            name,
            "--type",
            profile,
            "--credential",
            variable,
        ],
        Some((variable, token)),
        WAIT,
    )?;
    if said.succeeded {
        Ok(())
    } else {
        // Whatever the runtime says, the token is not passed on with it.
        Err(format!(
            "the session's token could not be stored with the sandbox runtime: it said: {}",
            said.why().replace(token.expose(), "[the session's token]")
        ))
    }
}

/// Creates a sandbox with the two providers and nothing running in it but
/// a main process that sleeps: the `sleep` of the image the operator named.
/// The operator's command is not run yet.
pub fn create_sandbox(
    name: &str,
    image: &str,
    policy: &Path,
    providers: [&str; 2],
    keep_alive_seconds: u64,
) -> Result<(), String> {
    let policy = policy
        .to_str()
        .ok_or("the policy's path is not plain text")?;
    let [first, second] = providers;
    let keep_alive = keep_alive_seconds.to_string();
    let said = run(
        &[
            "sandbox",
            "create",
            "--name",
            name,
            "--from",
            image,
            "--policy",
            policy,
            "--provider",
            first,
            "--provider",
            second,
            "--no-tty",
            // Without this the runtime offers to make providers of its
            // own from credentials it finds on the machine. It asks at a
            // terminal, and fails where there is none. With it, the two
            // providers named above are the only ones, and nothing asks.
            "--no-auto-providers",
            "--detach",
            "--",
            "sleep",
            &keep_alive,
        ],
        None,
        WAIT_FOR_A_SANDBOX,
    )?;
    if !said.succeeded {
        return Err(format!(
            "the sandbox could not be created: the sandbox runtime said: {}",
            said.why()
        ));
    }
    wait_until_ready(name)
}

/// Waits until the runtime says the sandbox is ready.
fn wait_until_ready(name: &str) -> Result<(), String> {
    let started = Instant::now();
    loop {
        let said = must(
            &["sandbox", "get", name, "-o", "json"],
            "the new sandbox could not be looked at",
            WAIT,
        )?;
        if is_ready(&said.output) {
            return Ok(());
        }
        if started.elapsed() >= WAIT_FOR_A_SANDBOX {
            return Err("the sandbox did not become ready in time".to_owned());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Whether what `sandbox get -o json` printed has the condition `Ready`
/// with the status `True`.
fn is_ready(described: &str) -> bool {
    let Ok(described) = Json::parse(described.trim().as_bytes()) else {
        return false;
    };
    let conditions = described
        .as_object()
        .and_then(|members| members.get("conditions"));
    let Some(Json::Array(conditions)) = conditions else {
        return false;
    };
    conditions.iter().any(|condition| {
        let member = |name: &str| {
            condition
                .as_object()
                .and_then(|members| members.get(name))
                .and_then(Json::as_str)
        };
        member("type") == Some("Ready") && member("status") == Some("True")
    })
}

/// What the runtime says it enforces for a sandbox: its file system rules
/// and every address it opens, as the runtime prints them. A caller in a
/// hurry gives the runtime five seconds to answer, not a minute.
pub fn effective_policy(name: &str, in_a_hurry: bool) -> Result<String, String> {
    must(
        &["sandbox", "get", name, "--policy-only"],
        "the sandbox's policy could not be read back from the sandbox runtime",
        if in_a_hurry { WAIT_IN_A_HURRY } else { WAIT },
    )
    .map(|said| said.output)
}

/// The setting by which a sandbox's contents may propose policy changes.
const PROPOSALS_SETTING: &str = "agent_policy_proposals_enabled";

/// Refuses to go on if the runtime would take proposals to change this
/// sandbox's policy. It has a setting by which what runs in a sandbox may
/// propose changes to the sandbox's own rules. A sealed session's rules are
/// the reviewed ones and nobody inside it has a say in them, so the setting
/// must be off: not set, or set to false.
pub fn require_no_policy_proposals(name: &str) -> Result<(), String> {
    let said = must(
        &["settings", "get", name, "--json"],
        "the sandbox's settings could not be read from the sandbox runtime",
        WAIT,
    )?;
    if policy_proposals_are_off(&said.output) {
        Ok(())
    } else {
        Err(format!(
            "the sandbox runtime's setting `{PROPOSALS_SETTING}` is on for this sandbox, or could not be read. \
             With it, what runs in a sandbox may propose changes to the sandbox's own policy; nothing is run while it is on"
        ))
    }
}

/// Whether what `settings get NAME --json` printed shows that setting's
/// value for the sandbox as not set, or as false. Anything else, and
/// anything unreadable, is a no.
fn policy_proposals_are_off(settings: &str) -> bool {
    let Ok(settings) = Json::parse(settings.trim().as_bytes()) else {
        return false;
    };
    let value = settings
        .as_object()
        .and_then(|members| members.get("settings"))
        .and_then(Json::as_object)
        .and_then(|settings| settings.get(PROPOSALS_SETTING))
        .and_then(Json::as_object)
        .and_then(|setting| setting.get("value"));
    match value {
        Some(Json::Bool(false)) => true,
        Some(Json::String(value)) => value == "<unset>" || value == "false",
        _ => false,
    }
}

/// Starts a command in the sandbox. What it reads comes straight from this
/// program's own input, and what it says on its error output goes straight
/// to this program's. Its standard output is handed to the caller to read.
pub fn start_in_sandbox(
    name: &str,
    variables: &[(&str, &str)],
    command: &[String],
) -> Result<Child, String> {
    let mut exec = Command::new(PROGRAM);
    exec.args([
        "sandbox",
        "exec",
        "-n",
        name,
        "--no-tty",
        "--no-login-shell",
    ]);
    for (variable, value) in variables {
        exec.args(["--env", &format!("{variable}={value}")]);
    }
    exec.arg("--").args(command).stdout(Stdio::piped());
    exec.spawn()
        .map_err(|error| format!("the command could not be started in the sandbox: {error}"))
}

/// The most records of a sandbox's log that are asked for.
pub const MOST_LOG_LINES: u64 = 20_000;
/// The level the log is asked for: the lowest there is, so that the
/// runtime prints every record it counts. It counts the records it was
/// asked for first and then leaves out those below the level asked for
/// (`docs/facts.md`). A record that is counted and not printed would let a
/// record of two lines pass for two records of one line each.
const LOWEST_LEVEL: &str = "trace";

/// How long the log must have read the same before it is taken as whole.
const LOG_STANDS_STILL_FOR: Duration = Duration::from_millis(500);
/// How many times the log is read while waiting for it to stand still.
const MOST_LOG_READS: u32 = 20;

/// The runtime's own log of a sandbox, as it was read.
pub struct LogRead {
    /// The log as it was first read. This is what is saved for the
    /// operator. Whether its lines can be believed is `believed`.
    pub text: String,
    /// Whether it was read until it stood still: until two readings, half
    /// a second apart, gave the same text.
    pub stood_still: bool,
    pub believed: Believed,
}

/// How much of a log was shown to be the runtime's own, record by record.
#[derive(Debug, PartialEq, Eq)]
pub enum Believed {
    /// Every line of the log as it was first read is one record.
    All,
    /// The log grew while it was asked about. These lines, its newest when
    /// it was asked the second time, are each one record. Nothing is known
    /// of the lines before them.
    TheseLines(String),
    /// Nothing was shown. Any line may be a program's and not the
    /// runtime's.
    Nothing,
}

/// Reads the runtime's own log of a sandbox: what the runtime noted
/// inside the sandbox, and what its service on the host noted about it.
///
/// The runtime's log runs behind what happens in the sandbox: a line was
/// seen to arrive up to about half a second after its event. So the log is
/// read again until it has stopped growing for that long. Two limits
/// remain: a line that arrives later still is missed, and of a log longer
/// than 20,000 records only the last 20,000 are read.
///
/// **A program in a sandbox can write lines into this log.** The runtime
/// notes each connection with the path of the program that opened it, as
/// it is. A path with a line feed in it makes that one record several
/// lines of text, and all but the first begin as the program chose
/// (`docs/facts.md`). Read as text, such a line cannot be told from one of
/// the runtime's own.
///
/// So the log is asked three questions: for all of it; then for one
/// record fewer than the first answer had lines; then for all of it once
/// more. The runtime counts records, not lines, and `what_is_shown` says
/// what the three answers show. No event is made of a line unless they
/// show that it is a record of its own.
///
/// A round is the reading until the log stands still, and then the two
/// further questions. If a round does not show every line to be a record,
/// a second round is made, and what the last round showed is what counts.
///
/// A caller in a hurry gets one round, with the log as it is at one
/// reading: three questions in all. What still runs in the sandbox could
/// keep the log growing, and with it the wait.
pub fn read_log(name: &str, in_a_hurry: bool) -> Result<LogRead, String> {
    let (most_reads, rounds, wait) = if in_a_hurry {
        (1, 1, WAIT_IN_A_HURRY)
    } else {
        (MOST_LOG_READS, 2, WAIT)
    };
    let last = |records: u64| -> Result<String, String> {
        let records = records.to_string();
        must(
            &[
                "logs",
                name,
                "--source",
                "all",
                "--level",
                LOWEST_LEVEL,
                "-n",
                &records,
            ],
            "the sandbox's log could not be read from the sandbox runtime",
            wait,
        )
        .map(|said| said.output)
    };
    let mut log = String::new();
    let mut stood_still = false;
    let mut believed = Believed::Nothing;
    for _ in 0..rounds {
        stood_still = false;
        for read in 0..most_reads {
            if read > 0 {
                std::thread::sleep(LOG_STANDS_STILL_FOR);
            }
            let before = log;
            log = last(MOST_LOG_LINES)?;
            if !log.is_empty() && log == before {
                stood_still = true;
                break;
            }
        }
        let lines = u64::try_from(log.lines().count()).unwrap_or(u64::MAX);
        believed = match lines.checked_sub(1) {
            // No line, or one: a record of several lines would be two.
            None | Some(0) => Believed::All,
            Some(one_fewer) => match (last(one_fewer), last(MOST_LOG_LINES)) {
                (Ok(second), Ok(third)) => what_is_shown(&log, &second, &third),
                _ => Believed::Nothing,
            },
        };
        if believed == Believed::All {
            break;
        }
    }
    Ok(LogRead {
        text: log,
        stood_still,
        believed,
    })
}

/// What three answers of the runtime show about a log: `first`, the log;
/// `second`, the log asked for again with one record fewer than `first`
/// has lines; `third`, the log asked for once more as the first time.
///
/// Three things are taken for granted of the runtime. Asked for N records,
/// it gives the newest N, or all it has if it has fewer (`docs/facts.md`).
/// Every record it gives is at least one line: the log is asked for at the
/// lowest level, so none is left out after it was counted. And a log
/// changes in two ways only: it gains records at its end, and it may lose
/// them at its start.
///
/// **The log stood still:** the third answer is the first. Then the second
/// answer was of the same log. If every record is one line, it is the first
/// answer without its first line. If any record is more than one line, the
/// log has fewer records than were asked for, and the second answer is the
/// whole log: one line too many. So "the first without its first line"
/// shows that every line of the first answer is a record.
///
/// **The log only grew:** the third answer is the first and more lines
/// after it. Then nothing was lost from the log's start in between, and at
/// the second answer the log held every line of the first. Had it then
/// held fewer records than were asked for, the second answer would be the
/// whole log, which is at least as many lines as the first had: one too
/// many again. So a second answer of exactly as many lines as records were
/// asked for holds exactly that many records, and each is one line. Those
/// lines are believed, and no others: a record of several lines may stand
/// before them, where the second answer no longer reached.
///
/// Anything else shows nothing.
///
/// **What this does not rule out.** A log that lost records from its start
/// and still begins as it did before, because it says the same thing over
/// again, line for line. Every record begins with the time the runtime
/// wrote it, to the millisecond, so a program would have to write lines
/// that foretell those times, and have the runtime drop records at the
/// right moment. The runtime was not seen to drop any (`docs/facts.md`).
fn what_is_shown(first: &str, second: &str, third: &str) -> Believed {
    if first == third {
        return if is_without_its_first_line(first, second) {
            Believed::All
        } else {
            Believed::Nothing
        };
    }
    let asked_for = first.lines().count().saturating_sub(1);
    let only_grew = first.ends_with('\n') && third.starts_with(first);
    let is_one_line_for_each_record = second.ends_with('\n') && second.lines().count() == asked_for;
    // The two further answers must also be of one log: the second stands
    // in the third, whole, somewhere after the third's first line.
    let stands_in_the_third = third.contains(&format!("\n{second}"));
    if only_grew && is_one_line_for_each_record && stands_in_the_third {
        Believed::TheseLines(second.to_owned())
    } else {
        Believed::Nothing
    }
}

/// Whether the second text is the first without its first line.
fn is_without_its_first_line(first: &str, second: &str) -> bool {
    let mut lines = first.lines();
    lines.next().is_some() && lines.eq(second.lines())
}

/// What can be removed from the runtime when a session is over.
pub enum Thing {
    Sandbox,
    Provider,
    Profile,
}

/// Removes one thing. The runtime counts removing a thing that is not
/// there as done, which suits: taking a session down may be done twice, and
/// may come before the thing was made.
///
/// A sandbox is waited for until the runtime no longer has it. Deleting it
/// is the only thing that ends what runs in it, and the runtime can accept
/// the deletion before it has carried it out.
pub fn remove(thing: &Thing, name: &str) -> Result<(), String> {
    let (kind, what) = match thing {
        Thing::Sandbox => ("sandbox", "the sandbox"),
        Thing::Provider => ("provider", "the provider that holds the session's token"),
        Thing::Profile => ("profile", "the session's provider profile"),
    };
    let not_removed = |why: &str| {
        format!(
            "{what}, `{name}`, could not be removed: {why}. Remove it with: {PROGRAM} {kind} delete {name}"
        )
    };
    let said = run(&[kind, "delete", name], None, WAIT).map_err(|why| not_removed(&why))?;
    if !said.succeeded {
        return Err(not_removed(&format!(
            "the sandbox runtime said: {}",
            said.why()
        )));
    }
    if !matches!(thing, Thing::Sandbox) {
        return Ok(());
    }
    let started = Instant::now();
    loop {
        match sandbox_is_gone(name) {
            Ok(true) => return Ok(()),
            Ok(false) if started.elapsed() < WAIT => {
                std::thread::sleep(Duration::from_millis(250));
            }
            Ok(false) => return Err(not_removed("the sandbox runtime still has it")),
            Err(why) => return Err(not_removed(&why)),
        }
    }
}

/// Whether the runtime says it has no sandbox of that name. An answer that
/// is neither "here it is" nor "not found" is an error, not a yes.
fn sandbox_is_gone(name: &str) -> Result<bool, String> {
    let said = run(&["sandbox", "get", name, "-o", "json"], None, WAIT)?;
    if said.succeeded {
        Ok(false)
    } else if said.errors.contains("sandbox not found") {
        Ok(true)
    } else {
        Err(format!(
            "the sandbox runtime could not say whether it is gone: {}",
            said.why()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_with_a_record_of_several_lines_is_told_from_one_without() {
        // Three records of one line each. Asked for two records, the
        // runtime gives the last two lines.
        assert!(is_without_its_first_line("a\nb\nc\n", "b\nc\n"));
        // Two records, the second of two lines. Asked for two records, the
        // runtime gives both, which is all three lines.
        assert!(!is_without_its_first_line("a\nb\nc\n", "a\nb\nc\n"));
        // The log grew between the two answers.
        assert!(!is_without_its_first_line("a\nb\nc\n", "c\nd\n"));
        assert!(!is_without_its_first_line("a\nb\nc\n", "b\nc\nd\n"));
        // An answer that is no answer.
        assert!(!is_without_its_first_line("a\nb\n", ""));
        assert!(!is_without_its_first_line("", ""));
    }

    /// A log, for these tests: its records, each of one line or more. What
    /// the runtime answers when asked for the newest `records` of them.
    fn newest(log: &[&str], records: usize) -> String {
        let from = log.len().saturating_sub(records);
        log.iter()
            .skip(from)
            .map(|record| format!("{record}\n"))
            .collect()
    }

    /// What the runner makes of a log that is `before` at the first answer,
    /// `between` at the second and `after` at the third.
    fn shown(before: &[&str], between: &[&str], after: &[&str]) -> Believed {
        let first = newest(before, 20_000);
        let asked_for = first.lines().count().saturating_sub(1);
        what_is_shown(&first, &newest(between, asked_for), &newest(after, 20_000))
    }

    fn these(lines: &str) -> Believed {
        Believed::TheseLines(lines.to_owned())
    }

    #[test]
    fn a_log_that_stood_still_is_believed_only_if_every_record_is_one_line() {
        let honest = ["a", "b", "c", "d"];
        assert_eq!(shown(&honest, &honest, &honest), Believed::All);
        // One record of two lines, wherever it stands: at the start, in
        // the middle, at the end.
        for forged in [["a\nx", "b", "c"], ["a", "b\nx", "c"], ["a", "b", "c\nx"]] {
            assert_eq!(shown(&forged, &forged, &forged), Believed::Nothing);
        }
        // The whole log is one record of several lines.
        assert_eq!(
            shown(&["a\nb\nc"], &["a\nb\nc"], &["a\nb\nc"]),
            Believed::Nothing
        );
    }

    #[test]
    fn of_a_log_that_grew_only_its_newest_lines_are_believed() {
        // One record came between the first answer and the second, and one
        // more before the third. The second answer was asked for three
        // records and is three lines: each is a record.
        assert_eq!(
            shown(
                &["a", "b", "c", "d"],
                &["a", "b", "c", "d", "e"],
                &["a", "b", "c", "d", "e", "f"]
            ),
            these("c\nd\ne\n")
        );
        // The log grew only after the second answer.
        assert_eq!(
            shown(&["a", "b", "c"], &["a", "b", "c"], &["a", "b", "c", "d"]),
            these("b\nc\n")
        );
    }

    #[test]
    fn a_record_of_several_lines_is_never_among_the_lines_that_are_believed() {
        // A program wrote a record of two lines, `b` and `x`, and then made
        // the log grow fast, so that the second answer no longer reaches
        // back to that record. What is believed is what the second answer
        // holds, and the forged line is not in it.
        let before = ["a", "b\nx", "c", "d"];
        let grown = ["a", "b\nx", "c", "d", "e", "f"];
        assert_eq!(shown(&before, &grown, &grown), these("c\nd\ne\nf\n"));
        // The same, with less growth: the second answer still holds the
        // record of two lines, and is one line too many.
        let grown = ["a", "b\nx", "c", "d", "e"];
        assert_eq!(shown(&before, &grown, &grown), Believed::Nothing);
        // The record of several lines is among the ones that came while
        // the log was asked about.
        let before = ["a", "b", "c", "d"];
        let grown = ["a", "b", "c", "d", "e\nx"];
        assert_eq!(shown(&before, &grown, &grown), Believed::Nothing);
        let grown = ["a", "b", "c", "d", "e\nx", "f", "g", "h"];
        assert_eq!(shown(&before, &grown, &grown), these("f\ng\nh\n"));
    }

    #[test]
    fn a_log_that_lost_a_record_shows_nothing() {
        // A record of two lines, `b` and `c`. Between the first answer and
        // the second the log lost its first record. The second answer,
        // asked for two records, has only the one that is left, and reads
        // like the first answer without its first line. The third answer
        // gives the loss away.
        let before = ["a", "b\nc"];
        let after = ["b\nc"];
        assert!(is_without_its_first_line(
            &newest(&before, 20_000),
            &newest(&after, 2)
        ));
        assert_eq!(shown(&before, &after, &after), Believed::Nothing);
        // The same loss in a log that also grew.
        let before = ["a", "b\nc", "d"];
        let after = ["b\nc", "d", "e"];
        assert_eq!(shown(&before, &after, &after), Believed::Nothing);
        // A log that lost its first record and nothing else.
        assert_eq!(
            shown(&["a", "b", "c"], &["b", "c"], &["b", "c"]),
            Believed::Nothing
        );
    }

    #[test]
    fn answers_that_do_not_fit_together_show_nothing() {
        // The third answer does not begin with the first.
        assert_eq!(
            what_is_shown("a\nb\nc\n", "b\nc\n", "a\nx\nc\nd\n"),
            Believed::Nothing
        );
        // The second answer is not found in the third.
        assert_eq!(
            what_is_shown("a\nb\nc\n", "x\ny\n", "a\nb\nc\nd\n"),
            Believed::Nothing
        );
        // The second answer is the first two lines of the third: it must
        // come after the first line.
        assert_eq!(
            what_is_shown("a\nb\nc\n", "a\nb\n", "a\nb\nc\nd\n"),
            Believed::Nothing
        );
        // A last line that was still being written at the first answer.
        assert_eq!(
            what_is_shown("a\nb\nc", "b\ncd\n", "a\nb\ncd\ne\n"),
            Believed::Nothing
        );
        // Answers that are no answers.
        assert_eq!(what_is_shown("a\nb\n", "", ""), Believed::Nothing);
        assert_eq!(what_is_shown("a\nb\n", "", "a\nb\nc\n"), Believed::Nothing);
        assert_eq!(what_is_shown("a\n", "", "a\nb\n"), Believed::Nothing);
    }

    #[test]
    fn a_sandbox_is_ready_only_when_the_runtime_says_so() {
        let ready = r#"{"conditions":[{"message":"Supervisor session connected","reason":"DependenciesReady","status":"True","type":"Ready"},{"status":"True","type":"ConfigurationReady"}],"config_revision":16902450271095085611,"phase":"Ready"}"#;
        assert!(is_ready(ready));
        assert!(!is_ready(&ready.replacen(
            r#""status":"True","type":"Ready""#,
            r#""status":"False","type":"Ready""#,
            1
        )));
        assert!(!is_ready(
            r#"{"conditions":[{"status":"True","type":"ConfigurationReady"}]}"#
        ));
        assert!(!is_ready(r#"{"phase":"Ready"}"#));
        assert!(!is_ready("Error: sandbox not found"));
        assert!(!is_ready(""));
    }

    #[test]
    fn policy_proposals_count_as_off_only_when_the_runtime_says_so() {
        let with = |value: &str| {
            format!(
                r#"{{"config_revision":16902450271095085611,"policy_source":"sandbox","sandbox":"ps-0123456789ab","settings":{{"agent_policy_proposals_enabled":{{"scope":"unset","value":{value}}},"proposal_approval_mode":{{"scope":"unset","value":"<unset>"}}}},"workspace":"default"}}"#
            )
        };
        assert!(policy_proposals_are_off(&with("\"<unset>\"")));
        assert!(policy_proposals_are_off(&with("\"false\"")));
        assert!(policy_proposals_are_off(&with("false")));
        for on_or_unclear in ["\"true\"", "true", "\"yes\"", "\"1\"", "null", "\"\""] {
            assert!(
                !policy_proposals_are_off(&with(on_or_unclear)),
                "{on_or_unclear}"
            );
        }
        // The setting is not named at all, or nothing readable came back.
        assert!(!policy_proposals_are_off(r#"{"settings":{}}"#));
        assert!(!policy_proposals_are_off(
            r#"{"settings":{"agent_policy_proposals_enabled":"<unset>"}}"#
        ));
        assert!(!policy_proposals_are_off(
            r#"{"sandbox":"ps-0123456789ab"}"#
        ));
        assert!(!policy_proposals_are_off("Error: sandbox not found"));
    }

    #[test]
    fn the_reason_given_is_the_last_thing_said() {
        let said = Said {
            succeeded: false,
            output: "Created\n".to_owned(),
            errors: "Error:\n  x sandbox not found\n\n".to_owned(),
        };
        assert_eq!(said.why(), "x sandbox not found");
        let said = Said {
            succeeded: false,
            output: String::new(),
            errors: String::new(),
        };
        assert_eq!(said.why(), "it gave no reason");
    }
}
