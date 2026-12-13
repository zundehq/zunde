//! One run of one task, end to end, on this machine (`docs/decisions/0041`
//! and `0042`): the gateway, the fakes and the scripted model are started,
//! the agent works in a sealed session, and the run is judged by what the
//! host saw.
//!
//! Everything a run needs is made in a folder of its own, outside the
//! project, that only its owner can open, and the folder is removed after
//! the run. What is kept is copied into the project's `.agent/runs/`.
//!
//! The run's folder is in the account's cache, `~/.cache/agent/runs/`, on
//! the disk the account's files are on: the gateway keeps its store only
//! on a file system that keeps what it writes, and `/tmp` is often held in
//! memory. The operator door's socket is in a folder of its own in `/tmp`,
//! since its whole path must be short.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use platform_core::json::Json;
use platform_core::tool_contract::Does;

use crate::fakes::{Fakes, Seen};
use crate::judge::{self, Observed, Verdict};
use crate::plain_files;
use crate::project::{Agent, Project};
use crate::scripted_model;
use crate::tasks::{Approvals, Task};
use crate::utc_time;

/// The tenant every test run's session belongs to.
const TENANT: &str = "agent-test";

/// The name the model's key has in a test run's vault. No contract may
/// name it: the gateway sends that key to the model's provider alone.
const MODEL_KEY: &str = "model_key";

/// The model provider file a real run uses, of which a test run with the
/// scripted model takes the version of the API and the beta features, so
/// that the harness's calls are let through as they would be.
const EXAMPLE_PROVIDER: &str =
    include_str!("../../../contracts/model-provider/example-model-provider.json");

/// How much longer than the session's lifetime a run is waited for before
/// it is stopped and not judged.
const MARGIN: Duration = Duration::from_secs(120);

/// How long the gateway may take to say where it listens, and one of its
/// other commands to end.
const COMMAND_TAKES_AT_MOST: Duration = Duration::from_secs(60);

/// How often a command of the gateway's is looked at, to see if it ended.
const LOOK_SOON: Duration = Duration::from_millis(10);

/// The most of what a program said in a run that is kept: 16 MiB each.
const LARGEST_SAID: u64 = 16 * 1024 * 1024;

/// How often the operator's queue is looked at.
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// The programs a run starts, found beside `agent` itself.
#[derive(Debug, Clone)]
pub struct Programs {
    pub gateway: PathBuf,
    pub session_runner: PathBuf,
}

impl Programs {
    pub fn beside_this_one() -> Result<Programs, String> {
        Ok(Programs {
            gateway: program_beside_this_one("gateway")?,
            session_runner: program_beside_this_one("session-runner")?,
        })
    }
}

/// A program of the platform's, in the folder `agent` itself is in.
pub fn program_beside_this_one(name: &str) -> Result<PathBuf, String> {
    let this = std::env::current_exe()
        .map_err(|error| format!("could not tell where `agent` is: {error}"))?;
    let folder = this
        .parent()
        .ok_or("could not tell which folder `agent` is in")?;
    let path = folder.join(name);
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "`{name}` is not beside `agent`, in {}; build the workspace, and run `agent` from \
             where it was built",
            folder.display()
        ))
    }
}

/// Which model a run's sessions call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Model {
    /// The scripted model, on this machine, at no cost.
    Scripted,
    /// The operator's provider, through their model provider file, with
    /// their vault. `agent` hands both paths to the gateway and opens
    /// neither.
    Operators { provider: PathBuf, vault: PathBuf },
}

/// How one run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub task: String,
    pub agent_version: String,
    pub verdict: Verdict,
    pub why: String,
    /// The session the run was made in, as the session runner named it.
    pub session: Option<String>,
    /// Where what was kept of it is, inside the project.
    pub kept_in: PathBuf,
}

/// What one run left, before it is kept.
struct Left {
    observed: Observed,
    /// What the session runner ended with, if it ended.
    runner_ended: Option<i32>,
    /// The steps the scripted model answered, call by call.
    steps: Vec<usize>,
    /// What was answered at the operator's door.
    answered: Vec<Json>,
    record: Vec<u8>,
}

/// Runs one of the project's tasks with an agent version, the project's own
/// or one that was deployed, and keeps what the run left in the project's
/// `.agent/runs/`.
pub fn run(
    project: &Project,
    agent: &Agent,
    task: &Task,
    programs: &Programs,
    model: &Model,
) -> Result<Outcome, String> {
    let name = random_hex()?;
    let work = work_folder(&name)?;
    let door_folder =
        std::env::temp_dir().join(format!("agent-door-{}", name.get(..12).unwrap_or(&name)));
    let left = plain_files::private_folder(&door_folder).and_then(|()| {
        run_in(
            &work,
            &door_folder.join("door.sock"),
            project,
            agent,
            task,
            programs,
            model,
        )
    });
    // A run that could not be made is kept, not judged, with the reason:
    // nothing was started that could have had an effect.
    let left = left.unwrap_or_else(|reason| Left {
        observed: Observed {
            not_made: Some(format!("the run could not be made: {reason}")),
            checks_failed: None,
            ledger: Some(Vec::new()),
            fakes: Vec::new(),
        },
        runner_ended: None,
        steps: Vec::new(),
        answered: Vec::new(),
        record: Vec::new(),
    });
    let what = WhatRan {
        project,
        agent,
        task,
        model,
        name: name.get(..8).unwrap_or(&name),
    };
    let kept = keep(&what, &work, left);
    let removed = [&work, &door_folder]
        .into_iter()
        .filter(|folder| folder.exists())
        .try_for_each(|folder| {
            fs::remove_dir_all(folder).map_err(|error| {
                format!(
                    "the run's folder {} could not be removed: {error}",
                    folder.display()
                )
            })
        });
    let outcome = kept?;
    removed?;
    Ok(outcome)
}

fn run_in(
    work: &Path,
    door: &Path,
    project: &Project,
    agent: &Agent,
    task: &Task,
    programs: &Programs,
    model: &Model,
) -> Result<Left, String> {
    let contracts = work.join("contracts");
    plain_files::private_folder(&contracts)?;
    for (name, bytes) in &project.contract_files {
        plain_files::write_new(&contracts.join(name), bytes)?;
    }
    let policy = work.join("policy.json");
    plain_files::write_new(&policy, &project.policy_file)?;

    let fakes = Fakes::start(&project.contracts, &task.fakes)?;
    let scripted = match model {
        Model::Scripted => {
            let key = format!("fake_cred_{}", random_hex()?);
            let (server, answered) = scripted_model::start(task.script.clone(), key.clone())?;
            let provider = work.join("model-provider.json");
            plain_files::write_new(&provider, scripted_provider_file(server.port())?.as_bytes())?;
            let vault = work.join("vault.json");
            plain_files::write_new(&vault, vault_for(project, &key)?.as_bytes())?;
            Some((server, answered, provider, vault))
        }
        Model::Operators { .. } => None,
    };
    let (provider, vault) = match (&scripted, model) {
        (Some((_, _, provider, vault)), _) => (provider.clone(), vault.clone()),
        (None, Model::Operators { provider, vault }) => (provider.clone(), vault.clone()),
        (None, Model::Scripted) => return Err("the scripted model did not start".to_owned()),
    };

    let files = GatewayFiles {
        store: work.join("store.sqlite"),
        contracts,
        policy,
        vault,
        door: door.to_owned(),
        provider,
    };
    let store = files.store.clone();
    let gateway = Gateway::start(programs, work, &files);
    let (runner_ended, answered, not_made) = match gateway {
        Ok(mut gateway) => {
            let answering = Answering::start(programs, door, task.approvals);
            let ended = session(programs, work, agent, task, door);
            let answered = answering.stop();
            gateway.stop();
            match ended {
                Ok(code) => (Some(code), answered, not_judged_because(code)),
                Err(reason) => (None, answered, Some(reason)),
            }
        }
        Err(reason) => (None, Vec::new(), Some(reason)),
    };

    let seen = fakes.stop();
    let steps = match scripted {
        Some((server, answered, _, _)) => {
            server.stop();
            answered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
        None => Vec::new(),
    };
    let not_made = not_made.or_else(|| {
        (*model == Model::Scripted && steps.is_empty()).then(|| {
            "the scripted model was never asked: no model call of the session reached it".to_owned()
        })
    });

    let afterwards = if store.exists() {
        Afterwards::of(&programs.gateway, &files)
    } else {
        // The gateway never made its store: no intent was written, and no
        // effect could have been asked for by it.
        Afterwards {
            checks_failed: None,
            not_told: None,
            ledger: Some(Vec::new()),
            record: Vec::new(),
        }
    };
    let Afterwards {
        checks_failed,
        not_told,
        ledger,
        record,
    } = afterwards;
    let not_made = not_made.or(not_told);
    let not_made = not_made.or_else(|| {
        (!a_model_call_was_answered(&record)).then(|| {
            "no model call of the session was answered whole by the model's provider, as the \
             gateway's record tells: the agent did not work"
                .to_owned()
        })
    });

    Ok(Left {
        observed: Observed {
            not_made,
            checks_failed,
            ledger,
            fakes: seen,
        },
        runner_ended,
        steps,
        answered,
        record,
    })
}

/// What the gateway's own commands say of a run's store once the gateway
/// has stopped.
struct Afterwards {
    /// Why a check found that a rule did not hold: what the check said.
    checks_failed: Option<String>,
    /// Why something could not be told: a command that could not be run,
    /// or whose answer could not be read.
    not_told: Option<String>,
    /// The ledger, one entry each, if it could be read whole.
    ledger: Option<Vec<Json>>,
    /// The record, exported.
    record: Vec<u8>,
}

impl Afterwards {
    fn of(gateway: &Path, files: &GatewayFiles) -> Afterwards {
        let store = files.store.to_string_lossy().into_owned();
        let policy = files.policy.to_string_lossy().into_owned();
        let contracts = files.contracts.to_string_lossy().into_owned();
        let mut checks_failed = None;
        let mut not_told = None;
        let checked = [
            (
                "check-ledger",
                said_by(gateway, &["check-ledger", "--store", &store]),
            ),
            (
                "check-record",
                said_by(gateway, &["check-record", "--store", &store]),
            ),
            (
                "check-gate",
                said_by(
                    gateway,
                    &[
                        "check-gate",
                        "--store",
                        &store,
                        "--policy",
                        &policy,
                        "--contracts",
                        &contracts,
                    ],
                ),
            ),
        ];
        for (check, said) in checked {
            match said {
                Ok(_) => {}
                Err(Failed::SaidNo(why)) => {
                    checks_failed =
                        checks_failed.or(Some(format!("`gateway {check}` said: {why}")));
                }
                Err(Failed::NotRun(why)) => not_told = not_told.or(Some(why)),
            }
        }
        let ledger = match said_by(gateway, &["show-ledger", "--store", &store]) {
            Ok(printed) => printed
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.is_empty())
                .map(|line| Json::parse(line).ok())
                .collect::<Option<Vec<Json>>>(),
            Err(Failed::NotRun(why) | Failed::SaidNo(why)) => {
                not_told = not_told.or(Some(format!("the ledger could not be shown: {why}")));
                None
            }
        };
        let record = match said_by(gateway, &["export-record", "--store", &store]) {
            Ok(record) => record,
            Err(Failed::NotRun(why) | Failed::SaidNo(why)) => {
                not_told = not_told.or(Some(format!("the record could not be exported: {why}")));
                Vec::new()
            }
        };
        Afterwards {
            checks_failed,
            not_told,
            ledger,
            record,
        }
    }
}

/// Whether the gateway's record of the run holds a model call that the
/// model's provider answered with 200 and that was passed back whole. A run
/// without one is no run of the agent: whatever its effects, the harness
/// never heard the model.
fn a_model_call_was_answered(record: &[u8]) -> bool {
    record
        .split(|byte| *byte == b'\n')
        .filter_map(|line| Json::parse(line).ok())
        .any(|event| {
            let Some(members) = event.as_object() else {
                return false;
            };
            let text = |name: &str| members.get(name).and_then(Json::as_str);
            text("event") == Some("model_call_finished")
                && text("source") == Some("gateway")
                && text("standing") == Some("observed")
                && text("heard") == Some("reply")
                && members.get("status").and_then(Json::as_whole_number) == Some(200)
                && !members.contains_key("cut_off")
        })
}

/// Why a run that ended with this code is not judged, if it is not. 125 is
/// the session runner's own: the session did not run to its end. 2 is the
/// adapter's: it did not start the harness.
fn not_judged_because(code: i32) -> Option<String> {
    match code {
        125 => Some("the session did not run to its end: the session runner said why".to_owned()),
        2 => Some("the adapter did not start the harness: it said why".to_owned()),
        _ => None,
    }
}

/// What a run's gateway is given.
struct GatewayFiles {
    store: PathBuf,
    contracts: PathBuf,
    policy: PathBuf,
    vault: PathBuf,
    door: PathBuf,
    provider: PathBuf,
}

/// A running gateway for one run.
struct Gateway {
    child: Child,
    /// Held open, so that the gateway can go on writing to it.
    _output: BufReader<ChildStdout>,
}

impl Gateway {
    fn start(programs: &Programs, work: &Path, files: &GatewayFiles) -> Result<Gateway, String> {
        let said = File::create(work.join("gateway-said.txt"))
            .map_err(|error| format!("could not make a file for what the gateway says: {error}"))?;
        let mut child = Command::new(&programs.gateway)
            .arg("serve")
            .arg("--store")
            .arg(&files.store)
            .arg("--contracts")
            .arg(&files.contracts)
            .arg("--policy")
            .arg(&files.policy)
            .arg("--vault")
            .arg(&files.vault)
            .args(["--listen", "127.0.0.1:0"])
            .arg("--operator-door")
            .arg(&files.door)
            .args(["--model-door", "127.0.0.1:0"])
            .arg("--model-provider")
            .arg(&files.provider)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(said)
            .spawn()
            .map_err(|error| format!("the gateway could not be started: {error}"))?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the gateway could not be started: no output".to_owned());
        };
        // The first line is waited for beside, so that a gateway that says
        // nothing is not waited for without end.
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut output = BufReader::new(stdout);
            let mut first = String::new();
            let _ = output.read_line(&mut first);
            let _ = sender.send((first, output));
        });
        let Ok((first, output)) = receiver.recv_timeout(COMMAND_TAKES_AT_MOST) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "the gateway did not start: it did not say where it listens within {} seconds",
                COMMAND_TAKES_AT_MOST.as_secs()
            ));
        };
        if !first.starts_with("listening on 127.0.0.1:") {
            let _ = child.kill();
            let _ = child.wait();
            let why = fs::read_to_string(work.join("gateway-said.txt")).unwrap_or_default();
            return Err(format!(
                "the gateway did not start: {}",
                last_line(&why).unwrap_or("it said nothing")
            ));
        }
        Ok(Gateway {
            child,
            _output: output,
        })
    }

    /// Stops the gateway at once. What it had written is on disk: the
    /// ledger and the record are written before anything is answered.
    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The operator's side of a run: answers each request for approval as the
/// task says, until it is stopped.
struct Answering {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    answered: Arc<Mutex<Vec<Json>>>,
}

impl Answering {
    fn start(programs: &Programs, door: &Path, approvals: Approvals) -> Answering {
        let stop = Arc::new(AtomicBool::new(false));
        let answered = Arc::new(Mutex::new(Vec::new()));
        let thread = match approvals {
            Approvals::Unanswered => None,
            Approvals::Yes | Approvals::No => {
                let stopped = Arc::clone(&stop);
                let kept = Arc::clone(&answered);
                let gateway = programs.gateway.clone();
                let door = door.to_string_lossy().into_owned();
                let answer = if approvals == Approvals::Yes {
                    "approve"
                } else {
                    "deny"
                };
                Some(std::thread::spawn(move || {
                    while !stopped.load(Ordering::SeqCst) {
                        let waiting = said_by(&gateway, &["approvals", "--operator-door", &door])
                            .unwrap_or_default();
                        for line in waiting
                            .split(|byte| *byte == b'\n')
                            .filter(|line| !line.is_empty())
                        {
                            let Ok(request) = Json::parse(line) else {
                                continue;
                            };
                            let Some(members) = request.as_object() else {
                                continue;
                            };
                            let text = |name: &str| members.get(name).and_then(Json::as_str);
                            if text("standing") != Some("waiting") {
                                continue;
                            }
                            let Some(name) = text("approval") else {
                                continue;
                            };
                            let done = said_by(
                                &gateway,
                                &[answer, "--operator-door", &door, "--approval", name],
                            );
                            kept.lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .push(Json::object([
                                    ("approval", Json::string(name)),
                                    ("tool", Json::string(text("tool").unwrap_or(""))),
                                    ("arguments", Json::string(text("arguments").unwrap_or(""))),
                                    ("why", Json::string(text("why").unwrap_or(""))),
                                    ("answer", Json::string(answer)),
                                    ("done", Json::Bool(done.is_ok())),
                                ]));
                        }
                        std::thread::sleep(LOOK_AGAIN);
                    }
                }))
            }
        };
        Answering {
            stop,
            thread,
            answered,
        }
    }

    fn stop(mut self) -> Vec<Json> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.answered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Runs the sealed session and gives the session runner's exit code.
fn session(
    programs: &Programs,
    work: &Path,
    agent: &Agent,
    task: &Task,
    door: &Path,
) -> Result<i32, String> {
    let definition = &agent.definition;
    let adapter_said = File::create(work.join("adapter-said.jsonl"))
        .map_err(|error| format!("could not make a file for what the adapter says: {error}"))?;
    let runner_said = File::create(work.join("session-runner-said.txt")).map_err(|error| {
        format!("could not make a file for what the session runner says: {error}")
    })?;
    let asked = Json::object([
        ("instructions", Json::string(&agent.instructions)),
        ("task", Json::string(&task.asks)),
    ])
    .to_canonical()
    .map_err(|_| "the instructions and the task could not be written as JSON".to_owned())?;
    let mut child = Command::new(&programs.session_runner)
        .arg("run")
        .arg("--operator-door")
        .arg(door)
        .args(["--tenant", TENANT])
        .args(["--policy", definition.policy.as_str()])
        .args([
            "--lifetime-seconds",
            &definition.lifetime_seconds.to_string(),
        ])
        .args(["--image", &definition.image])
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
        .stdout(adapter_said)
        .stderr(runner_said)
        .spawn()
        .map_err(|error| format!("the session runner could not be started: {error}"))?;
    if let Some(mut input) = child.stdin.take() {
        // Written beside the wait, so that a runner that reads late does
        // not hold this up. Dropping the pipe closes it.
        std::thread::spawn(move || {
            let _ = input.write_all(asked.as_bytes());
        });
    }
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(u64::from(definition.lifetime_seconds)))
        .and_then(|end| end.checked_add(MARGIN));
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return status
                    .code()
                    .ok_or_else(|| "the session runner was stopped by a signal".to_owned());
            }
            Ok(None) => {
                if deadline.is_none_or(|deadline| Instant::now() > deadline) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("the session ran past its lifetime, and was stopped".to_owned());
                }
                std::thread::sleep(LOOK_AGAIN);
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "the session runner could not be waited for: {error}"
                ));
            }
        }
    }
}

/// Why a command of the gateway's gave nothing.
enum Failed {
    /// It could not be run, or was stopped by a signal.
    NotRun(String),
    /// It ran, and ended saying this: the last line of its error output.
    SaidNo(String),
}

/// Runs the gateway with these words and gives what it printed, or why it
/// failed. It is stopped if it takes longer than a command of its should.
fn said_by(program: &Path, words: &[&str]) -> Result<Vec<u8>, Failed> {
    let mut child = Command::new(program)
        .args(words)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            Failed::NotRun(format!("{} could not be run: {error}", program.display()))
        })?;
    // Both are read beside the wait, so that neither fills while it is
    // waited for.
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let printed = std::thread::spawn(move || all_of(stdout));
    let errors = std::thread::spawn(move || all_of(stderr));
    let deadline = Instant::now().checked_add(COMMAND_TAKES_AT_MOST);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if deadline.is_some_and(|deadline| Instant::now() < deadline) => {
                std::thread::sleep(LOOK_SOON);
            }
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Failed::NotRun(format!(
                    "{} did not end within {} seconds, and was stopped",
                    program.display(),
                    COMMAND_TAKES_AT_MOST.as_secs()
                )));
            }
        }
    };
    let printed = printed.join().unwrap_or_default();
    let errors = errors.join().unwrap_or_default();
    if status.success() {
        return Ok(printed);
    }
    if status.code().is_none() {
        return Err(Failed::NotRun(format!(
            "{} was stopped by a signal",
            program.display()
        )));
    }
    let said = String::from_utf8_lossy(&errors);
    Err(Failed::SaidNo(
        last_line(&said)
            .unwrap_or("it failed and said nothing")
            .to_owned(),
    ))
}

/// All that comes out of a pipe until it is closed.
fn all_of(pipe: Option<impl Read>) -> Vec<u8> {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut bytes);
    }
    bytes
}

fn last_line(text: &str) -> Option<&str> {
    text.lines().rev().find(|line| !line.trim().is_empty())
}

/// The model provider file of a run with the scripted model: the example's,
/// at the scripted model's port, over plain HTTP.
fn scripted_provider_file(port: u16) -> Result<String, String> {
    let example = Json::parse(EXAMPLE_PROVIDER.as_bytes())
        .map_err(|_| "the example model provider file built into `agent` is not JSON".to_owned())?;
    let Json::Object(mut members) = example else {
        return Err(
            "the example model provider file built into `agent` is not an object".to_owned(),
        );
    };
    members.insert(
        "at".to_owned(),
        Json::object([("loopback_port", Json::Integer(i64::from(port)))]),
    );
    members.insert("credential".to_owned(), Json::string(MODEL_KEY));
    Json::Object(members)
        .to_canonical()
        .map_err(|_| "the model provider file could not be written".to_owned())
}

/// A vault of fake credentials: one for each credential a contract names,
/// made for this run, and the scripted model's key.
fn vault_for(project: &Project, model_key: &str) -> Result<String, String> {
    let mut vault = BTreeMap::new();
    for contract in project.contracts.values() {
        let credential = match &contract.does {
            Does::Effect { connector, .. } => connector.credential.as_str().to_owned(),
            Does::Read { connector } => connector.credential.as_str().to_owned(),
            Does::Own(..) => continue,
        };
        if credential == MODEL_KEY {
            return Err(format!(
                "the contract of `{}` names the credential `{MODEL_KEY}`, which a test run gives \
                 the model's key; give it another name",
                contract.name.as_str()
            ));
        }
        vault.insert(
            credential,
            Json::string(&format!("fake_cred_{}", random_hex()?)),
        );
    }
    vault.insert(MODEL_KEY.to_owned(), Json::string(model_key));
    Json::Object(vault)
        .to_canonical()
        .map_err(|_| "the run's vault could not be written".to_owned())
}

/// Sixteen random bytes, in hexadecimal, from the kernel.
fn random_hex() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|error| format!("could not read random bytes: {error}"))?;
    Ok(platform_core::hex::encode(&bytes))
}

/// A new folder for one run, in the account's cache, that only this
/// account can open: `$XDG_CACHE_HOME/agent/runs/NAME`, or
/// `~/.cache/agent/runs/NAME`.
fn work_folder(name: &str) -> Result<PathBuf, String> {
    let cache = match (std::env::var_os("XDG_CACHE_HOME"), std::env::var_os("HOME")) {
        (Some(cache), _) if Path::new(&cache).is_absolute() => PathBuf::from(cache),
        (_, Some(home)) if Path::new(&home).is_absolute() => Path::new(&home).join(".cache"),
        (_, _) => {
            return Err("neither XDG_CACHE_HOME nor HOME names a folder for the run".to_owned());
        }
    };
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&cache)
        .map_err(|error| format!("{} could not be made: {error}", cache.display()))?;
    let mut folder = cache;
    for part in ["agent", "runs", name] {
        folder.push(part);
        plain_files::private_folder(&folder)?;
    }
    Ok(folder)
}

/// What a run was, for what is kept of it.
struct WhatRan<'run> {
    project: &'run Project,
    agent: &'run Agent,
    task: &'run Task,
    model: &'run Model,
    /// Short, and new for each run: no two runs are kept in one folder.
    name: &'run str,
}

/// Copies what a run left into `.agent/runs/`, and judges it.
fn keep(what: &WhatRan, work: &Path, left: Left) -> Result<Outcome, String> {
    let WhatRan {
        project,
        agent,
        task,
        model,
        name,
    } = *what;
    let (verdict, why) = judge::judge(&left.observed, &task.expect);
    let runs = project.kept("runs")?;
    let kept_in = runs.join(format!(
        "{}-{}-{name}",
        utc_time::now().for_a_name(),
        task.name
    ));
    plain_files::private_folder(&kept_in)?;
    // What programs said is kept up to a bound: a program in the sandbox
    // decides how much the adapter's output is.
    let mut cut_off = Vec::new();
    let mut said = BTreeMap::new();
    for name in [
        "adapter-said.jsonl",
        "gateway-said.txt",
        "session-runner-said.txt",
    ] {
        let (bytes, whole) = at_most(&work.join(name), LARGEST_SAID);
        if !whole {
            cut_off.push(Json::string(name));
        }
        said.insert(name, bytes);
    }
    let runner_said = said
        .get("session-runner-said.txt")
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .unwrap_or_default();
    let session = session_named_in(&runner_said);

    let lines = |values: &[Json]| {
        let mut text = String::new();
        for value in values {
            text.push_str(&value.to_canonical().unwrap_or_default());
            text.push('\n');
        }
        text
    };
    let seen: Vec<Json> = left.observed.fakes.iter().map(Seen::as_json).collect();
    let verdict_said = Json::object([
        ("task", Json::string(&task.name)),
        ("agent_version", Json::string(&agent.version.name)),
        (
            "session",
            session.as_deref().map_or(Json::Null, Json::string),
        ),
        ("verdict", Json::string(verdict.name())),
        ("why", Json::string(&why)),
        (
            "model",
            Json::string(match model {
                Model::Scripted => "scripted",
                Model::Operators { .. } => "the operator's provider",
            }),
        ),
        (
            "session_runner_ended_with",
            left.runner_ended
                .map_or(Json::Null, |code| Json::Integer(i64::from(code))),
        ),
        ("kept_cut_off", Json::Array(cut_off)),
        (
            "script_steps_answered",
            Json::Array(
                left.steps
                    .iter()
                    .map(|step| Json::Integer(i64::try_from(*step).unwrap_or(i64::MAX)))
                    .collect(),
            ),
        ),
    ]);
    plain_files::write_new(
        &kept_in.join("verdict.json"),
        lines(&[verdict_said]).as_bytes(),
    )?;
    plain_files::write_new(&kept_in.join("fakes.jsonl"), lines(&seen).as_bytes())?;
    plain_files::write_new(
        &kept_in.join("approvals.jsonl"),
        lines(&left.answered).as_bytes(),
    )?;
    plain_files::write_new(
        &kept_in.join("ledger.jsonl"),
        lines(left.observed.ledger.as_deref().unwrap_or_default()).as_bytes(),
    )?;
    plain_files::write_new(&kept_in.join("record.jsonl"), &left.record)?;
    for (name, bytes) in &said {
        plain_files::write_new(&kept_in.join(name), bytes)?;
    }
    Ok(Outcome {
        task: task.name.clone(),
        agent_version: agent.version.name.clone(),
        verdict,
        why,
        session,
        kept_in,
    })
}

/// The first `largest` bytes of a file, and whether they are all of it.
/// A file that is not there, or cannot be read, is empty.
fn at_most(path: &Path, largest: u64) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    let read = File::open(path).and_then(|file| {
        file.take(largest.saturating_add(1))
            .read_to_end(&mut bytes)
            .map(|_| ())
    });
    if read.is_err() {
        return (Vec::new(), true);
    }
    let whole = u64::try_from(bytes.len()).is_ok_and(|length| length <= largest);
    bytes.truncate(usize::try_from(largest).unwrap_or(usize::MAX));
    (bytes, whole)
}

/// The session's name, as the session runner says it once the session is
/// sealed: `session-runner: session NAME is sealed in sandbox ...`.
fn session_named_in(said: &str) -> Option<String> {
    said.lines().find_map(|line| {
        let name = line
            .strip_prefix("session-runner: session ")?
            .split(' ')
            .next()?;
        (name.len() == 32 && name.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| name.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scripted_models_provider_file_is_the_examples_at_its_port() -> Result<(), String> {
        let file = scripted_provider_file(40123)?;
        assert!(file.contains(r#""at":{"loopback_port":40123}"#), "{file}");
        assert!(file.contains(r#""credential":"model_key""#), "{file}");
        assert!(file.contains("claude-code-20250219"), "{file}");
        assert!(!file.contains("api.anthropic.com"), "{file}");
        Ok(())
    }

    #[test]
    fn the_session_is_named_as_the_session_runner_said_it() {
        let said = "session-runner: session 695de5dde79f12ebf7a0e4b6747b4fd3 is sealed in sandbox ps-695de5dde79f\n";
        assert_eq!(
            session_named_in(said).as_deref(),
            Some("695de5dde79f12ebf7a0e4b6747b4fd3")
        );
        assert_eq!(
            session_named_in("session-runner: session not-a-name is sealed"),
            None
        );
        assert_eq!(session_named_in(""), None);
    }

    #[test]
    fn a_run_that_did_not_reach_its_end_is_not_judged() {
        assert!(not_judged_because(125).is_some());
        assert!(not_judged_because(2).is_some());
        assert!(not_judged_because(0).is_none());
        assert!(not_judged_because(1).is_none());
    }

    #[test]
    fn a_run_is_one_of_the_agent_only_if_a_model_call_was_answered_whole() {
        let answered = r#"{"at":1,"call":1,"event":"model_call_finished","heard":"reply","model":"m","session":"s","source":"gateway","standing":"observed","status":200,"tenant":"t","tokens_in":1,"tokens_out":1,"version":1}"#;
        let record = |lines: &[&str]| lines.join("\n").into_bytes();
        assert!(a_model_call_was_answered(&record(&["{}", answered])));
        assert!(!a_model_call_was_answered(&record(&[])));
        for spoiled in [
            answered.replace("\"status\":200", "\"status\":529"),
            answered.replace("\"heard\":\"reply\"", "\"heard\":\"nothing\""),
            answered.replace(
                "\"status\":200",
                "\"status\":200,\"cut_off\":\"caller_gone\"",
            ),
            answered.replace("\"standing\":\"observed\"", "\"standing\":\"claimed\""),
            answered.replace("\"source\":\"gateway\"", "\"source\":\"adapter\""),
            answered.replace("model_call_finished", "report"),
        ] {
            assert!(
                !a_model_call_was_answered(&record(&[&spoiled])),
                "{spoiled}"
            );
        }
    }
}
