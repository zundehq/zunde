//! The gateway: the platform's process between a sandbox and the outside
//! world. It checks, records and sends.
//!
//! ```text
//! gateway serve --store FILE --contracts FOLDER --policy FILE --vault FILE
//!               --listen 127.0.0.1:PORT --operator-door SOCKET
//!               [--outside-wait-ms N] [--store-wait-ms N]
//!               [--approval-wait-ms N] [--approval-lifetime-ms N]
//!               [--model-door 127.0.0.1:PORT --model-provider FILE]
//!
//! gateway new-session --operator-door SOCKET --tenant NAME --policy NAME --lifetime-seconds N
//! gateway end-session --operator-door SOCKET --session NAME
//! gateway approvals   --operator-door SOCKET
//! gateway approve     --operator-door SOCKET --approval NAME
//! gateway deny        --operator-door SOCKET --approval NAME
//! gateway resolve     --operator-door SOCKET --operation KEY --effect happened|did_not_happen [--answer TEXT]
//!
//! gateway show-ledger     --store FILE
//! gateway show-unresolved --store FILE
//! gateway check-ledger    --store FILE
//! gateway check-record    --store FILE [--continues PLACE:HASH]
//! gateway check-gate      --store FILE --policy FILE --contracts FOLDER
//! gateway export-record   --store FILE [--session NAME] [--after PLACE]
//!
//! gateway rebuild --export FILE
//! ```
//!
//! `serve` is the gateway itself. The rest are the operator's commands: the
//! first six ask the running gateway to act, through its operator door, the
//! next six only read the store's file (`check-gate` reads the policy file
//! and the contracts too), and `rebuild` reads an export and nothing else.
//! A tool call's path through this package is traced in `docs/tour.md`.

mod agent_door;
mod approval_queue;
mod clock;
mod crash_point;
mod gate_check;
mod gateway;
mod http;
mod in_flight;
mod ledger_check;
mod lock_file;
mod model_door;
mod operator_commands;
mod operator_door;
mod outside;
mod private_path;
mod random;
mod record;
mod serve;
mod tool_call;
mod vault;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "\
usage:
  gateway serve --store FILE --contracts FOLDER --policy FILE --vault FILE
                --listen 127.0.0.1:PORT --operator-door SOCKET
                [--model-door 127.0.0.1:PORT --model-provider FILE]
                [--outside-wait-ms N] [--store-wait-ms N]
                [--approval-wait-ms N] [--approval-lifetime-ms N]

  gateway new-session --operator-door SOCKET --tenant NAME --policy NAME --lifetime-seconds N
  gateway end-session --operator-door SOCKET --session NAME
  gateway approvals   --operator-door SOCKET
  gateway approve     --operator-door SOCKET --approval NAME
  gateway deny        --operator-door SOCKET --approval NAME
  gateway resolve     --operator-door SOCKET --operation KEY --effect happened|did_not_happen [--answer TEXT]

  gateway show-ledger     --store FILE
  gateway show-unresolved --store FILE
  gateway check-ledger    --store FILE
  gateway check-record    --store FILE [--continues PLACE:HASH]
  gateway check-gate      --store FILE --policy FILE --contracts FOLDER
  gateway export-record   --store FILE [--session NAME] [--after PLACE]

  gateway rebuild --export FILE";

/// The longest a wait can be set to: ten minutes.
const LONGEST_WAIT_MS: u64 = 600_000;
/// The longest a request for approval can be set to live: one day.
const LONGEST_APPROVAL_LIFETIME_MS: u64 = 86_400_000;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("gateway: {problem}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: &[String]) -> Result<(), String> {
    let Some((command, rest)) = arguments.split_first() else {
        return Err(USAGE.to_owned());
    };
    match command.as_str() {
        "serve" => {
            let options = options(
                rest,
                &[
                    "store",
                    "contracts",
                    "policy",
                    "vault",
                    "listen",
                    "operator-door",
                ],
                &[
                    "model-door",
                    "model-provider",
                    "outside-wait-ms",
                    "store-wait-ms",
                    "approval-wait-ms",
                    "approval-lifetime-ms",
                ],
            )?;
            // The model door is two options that go together: where it
            // listens, and where it sends model calls on.
            let model_door = match (options.get("model-door"), options.get("model-provider")) {
                (Some(listen), Some(provider)) => Some(serve::ModelDoorSettings {
                    listen: listen.clone(),
                    provider: PathBuf::from(provider),
                }),
                (None, None) => None,
                (Some(_), None) | (None, Some(_)) => {
                    return Err(
                        "--model-door and --model-provider are given together, or neither is"
                            .to_owned(),
                    );
                }
            };
            let wait = |name, default| milliseconds(&options, name, default, LONGEST_WAIT_MS);
            serve::serve(&serve::Settings {
                store: path(&options, "store")?,
                contracts: path(&options, "contracts")?,
                policy: path(&options, "policy")?,
                vault: path(&options, "vault")?,
                listen: text(&options, "listen")?.to_owned(),
                model_door,
                operator_door: path(&options, "operator-door")?,
                outside_wait: wait("outside-wait-ms", 10_000)?,
                store_wait: wait("store-wait-ms", 2_000)?,
                approval_wait: wait("approval-wait-ms", 10_000)?,
                approval_lifetime: milliseconds(
                    &options,
                    "approval-lifetime-ms",
                    600_000,
                    LONGEST_APPROVAL_LIFETIME_MS,
                )?,
            })
        }
        "new-session" => {
            let options = options(
                rest,
                &["operator-door", "tenant", "policy", "lifetime-seconds"],
                &[],
            )?;
            let lifetime = text(&options, "lifetime-seconds")?
                .parse()
                .map_err(|_| "--lifetime-seconds must be a whole number")?;
            operator_commands::new_session(
                &path(&options, "operator-door")?,
                text(&options, "tenant")?,
                text(&options, "policy")?,
                lifetime,
            )
        }
        "end-session" => {
            let options = options(rest, &["operator-door", "session"], &[])?;
            operator_commands::end_session(
                &path(&options, "operator-door")?,
                text(&options, "session")?,
            )
        }
        "approvals" => operator_commands::approvals(&path(
            &options(rest, &["operator-door"], &[])?,
            "operator-door",
        )?),
        "approve" | "deny" => {
            let options = options(rest, &["operator-door", "approval"], &[])?;
            operator_commands::answer_request(
                &path(&options, "operator-door")?,
                text(&options, "approval")?,
                command == "approve",
            )
        }
        "resolve" => {
            let options = options(rest, &["operator-door", "operation", "effect"], &["answer"])?;
            operator_commands::resolve(
                &path(&options, "operator-door")?,
                text(&options, "operation")?,
                text(&options, "effect")?,
                options.get("answer").map_or("", String::as_str),
            )
        }
        "show-ledger" => {
            operator_commands::show_ledger(&path(&options(rest, &["store"], &[])?, "store")?)
        }
        "show-unresolved" => {
            operator_commands::show_unresolved(&path(&options(rest, &["store"], &[])?, "store")?)
        }
        "check-ledger" => {
            operator_commands::check_ledger(&path(&options(rest, &["store"], &[])?, "store")?)
        }
        "check-record" => {
            let options = options(rest, &["store"], &["continues"])?;
            operator_commands::check_record(
                &path(&options, "store")?,
                options.get("continues").map(String::as_str),
            )
        }
        "check-gate" => {
            let options = options(rest, &["store", "policy", "contracts"], &[])?;
            operator_commands::check_gate(
                &path(&options, "store")?,
                &path(&options, "policy")?,
                &path(&options, "contracts")?,
            )
        }
        "export-record" => {
            let options = options(rest, &["store"], &["session", "after"])?;
            operator_commands::export_record(
                &path(&options, "store")?,
                options.get("session").map(String::as_str),
                options.get("after").map(String::as_str),
            )
        }
        "rebuild" => {
            operator_commands::rebuild(&path(&options(rest, &["export"], &[])?, "export")?)
        }
        _ => Err(USAGE.to_owned()),
    }
}

/// Reads `--name value` pairs. Every required name must be given, and no
/// name may be given that is neither required nor optional.
fn options(
    arguments: &[String],
    required: &[&str],
    optional: &[&str],
) -> Result<BTreeMap<String, String>, String> {
    let mut options = BTreeMap::new();
    let mut rest = arguments;
    while let [name, value, after @ ..] = rest {
        let known = name
            .strip_prefix("--")
            .filter(|name| required.contains(name) || optional.contains(name));
        let Some(name) = known else {
            return Err(format!("{name} is not an option of this command\n{USAGE}"));
        };
        if options.insert(name.to_owned(), value.clone()).is_some() {
            return Err(format!("--{name} was given twice"));
        }
        rest = after;
    }
    if let [dangling] = rest {
        return Err(format!("{dangling} has no value\n{USAGE}"));
    }
    match required.iter().find(|name| !options.contains_key(**name)) {
        Some(missing) => Err(format!("--{missing} is needed\n{USAGE}")),
        None => Ok(options),
    }
}

fn text<'a>(options: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str, String> {
    options
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| format!("--{name} is needed"))
}

fn path(options: &BTreeMap<String, String>, name: &str) -> Result<PathBuf, String> {
    text(options, name).map(PathBuf::from)
}

fn milliseconds(
    options: &BTreeMap<String, String>,
    name: &str,
    default: u64,
    most: u64,
) -> Result<Duration, String> {
    match options.get(name) {
        None => Ok(Duration::from_millis(default)),
        Some(value) => value
            .parse()
            .ok()
            .filter(|milliseconds| (1..=most).contains(milliseconds))
            .map(Duration::from_millis)
            .ok_or_else(|| format!("--{name} must be a number of milliseconds from 1 to {most}")),
    }
}
