//! One sealed session, from start to finish. **Start reading here.**
//!
//! A sealed session is a session at the gateway together with the one
//! sandbox made for it. [`run`] goes through these steps, and takes down
//! whatever it made however far it got:
//!
//! 1. Look before making anything: the sandbox runtime is the release whose
//!    boundary was probed, and the gateway says where its two doors are,
//!    the agent door and the model door.
//! 2. Have the gateway make a session. Its token is held in this program's
//!    memory and nowhere else.
//! 3. Make the session's folder and start the stand-by (`stand_by.rs`).
//! 4. Store the token with the sandbox runtime, twice: as a provider that
//!    may send it to the gateway's agent door only, and as one that may
//!    send it to the gateway's model door only. From here this program has
//!    let go of it.
//! 5. Create the sandbox. The caller's command is not run in it yet.
//! 6. Read back what the sandbox runtime will enforce, and compare it with
//!    the reviewed policy (invariant 12). Any difference: the command is
//!    not run. It is not run either if what is in a sandbox could propose
//!    changes to that policy.
//! 7. Run the caller's command in the sandbox, until it ends, the session's
//!    time is up, or the gateway is gone. Then look at the policy a second
//!    time, and read the sandbox runtime's log of the sandbox.
//! 8. Take everything down (`take_down.rs`), a second time if something is
//!    left, and leave to the stand-by what is still left then.
//!
//! From step 5 on, the runner hands the gateway events for the record
//! (`record.rs`): what it did, what the program in the sandbox printed as
//! reports, and, once the sandbox is down, what the sandbox runtime's log
//! held. None of that decides anything here.
//!
//! The command in the sandbox is not trusted with anything. It gets two
//! placeholders, both in place of the session's token, and the addresses
//! of the gateway's two doors. What it may do at either is the gateway's
//! decision (invariants 11 and 20); what else it can reach is the sandbox
//! runtime's (invariant 12). No sandbox holds a model key, or a way to the
//! model's provider that does not lead through the gateway.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Duration, Instant};

use platform_core::record::HandedIn;
use platform_core::record::event::{HowItEnded, Moment, PolicyFound};
use platform_core::secret::Secret;

use crate::operator_door::{self, NotDone};
use crate::program_output::ProgramOutput;
use crate::record::Relay;
use crate::sandbox_policy::{self, Exits};
use crate::sandbox_runtime::{self, MODEL_EXIT_VARIABLE, TOKEN_VARIABLE};
use crate::stand_by;
use crate::take_down::{Parts, take_down};

/// The name under which a sandbox reaches the machine it runs on.
const THIS_MACHINE_FROM_A_SANDBOX: &str = "host.openshell.internal";
/// The variable in which the command is told where the agent door is.
const GATEWAY_URL_VARIABLE: &str = "PLATFORM_GATEWAY_URL";
/// The variable in which the command is told where the model door is.
const MODEL_URL_VARIABLE: &str = "PLATFORM_MODEL_URL";
/// How often the runner asks the gateway whether it is still there.
const LOOK_AT_THE_GATEWAY_EVERY: Duration = Duration::from_secs(1);
/// How long past the session's time the stand-by waits before it acts.
const STAND_BY_MARGIN_SECONDS: u64 = 60;
/// How long the runner waits before it takes down a second time what it
/// could not take down the first time.
const TAKE_DOWN_AGAIN_AFTER: Duration = Duration::from_secs(2);
/// How often the reports the program has printed are handed to the gateway.
const HAND_IN_REPORTS_EVERY: Duration = Duration::from_secs(1);

/// What the operator asked for.
pub struct Asked<'a> {
    pub operator_door: &'a Path,
    pub tenant: &'a str,
    /// The name of one of the operator's policies.
    pub policy: &'a str,
    pub lifetime_seconds: u32,
    /// The image the sandbox is made from.
    pub image: &'a str,
    /// Where to save the sandbox runtime's own log of the sandbox, if
    /// anywhere. A file that is not there yet.
    pub sandbox_log: Option<&'a Path>,
    /// The command to run in the sandbox, and its arguments.
    pub command: &'a [String],
}

/// Where the gateway's two doors listen, as the gateway itself said.
#[derive(Clone, Copy)]
struct Doors {
    agent: SocketAddr,
    model: SocketAddr,
}

/// Runs one sealed session. `Ok` holds the exit code of the command that
/// ran in the sandbox, and is given only if the command ran to its end and
/// nothing of the session is left. Anything else is an `Err` that says what
/// happened and what, if anything, is left.
pub fn run(asked: &Asked) -> Result<u8, String> {
    // 1. Nothing is made until these have passed.
    sandbox_runtime::require_the_reviewed_release()?;
    let doors = where_the_doors_are(asked.operator_door)?;
    if let Some(file) = asked.sandbox_log {
        start_the_log(file)?;
    }

    // 2. The session.
    let made_at = Instant::now();
    let session = operator_door::new_session(
        asked.operator_door,
        asked.tenant,
        asked.policy,
        asked.lifetime_seconds,
    )
    .map_err(|not_done| match not_done {
        NotDone::Refused(why) => format!("the gateway made no session: {why}"),
        NotDone::NoAnswer(why) => format!(
            "{why}. If a session was made, its token reached nobody, and it ends when its time is up"
        ),
    })?;
    let Some(parts) = Parts::of(asked.operator_door, &session.name) else {
        return Err("the gateway's name for the session is not a session's name".to_owned());
    };

    // 3. From here there is something to take down, whatever happens. The
    //    folder for the three files the sandbox runtime is handed is made
    //    first, readable by this account only, while nobody else knows the
    //    session's name: the stand-by's command line shows that name to
    //    every account on the machine.
    let folder_made = std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&parts.folder)
        .map_err(|error| {
            format!(
                "the folder {} could not be made: {error}",
                parts.folder.display()
            )
        });
    let lifetime = u64::from(asked.lifetime_seconds);
    let stand_by = stand_by::start(
        &parts.operator_door,
        &parts.session,
        lifetime.saturating_add(STAND_BY_MARGIN_SECONDS),
    );
    let mut relay = Relay::for_session(asked.operator_door, &parts.session);
    let ended = match (folder_made, &stand_by) {
        (Ok(()), Ok(_)) => in_a_sandbox(asked, &parts, session.token, doors, made_at, &mut relay),
        (Err(why), _) => Err(why),
        (Ok(()), Err(why)) => Err(why.clone()),
    };

    // 8. Down again. What could not be taken down is tried a second time.
    //    The stand-by is told that the session is down only if nothing is
    //    left. If something is, the stand-by goes on trying after this
    //    program has ended.
    let mut left = take_down(&parts);
    if !left.is_empty() {
        std::thread::sleep(TAKE_DOWN_AGAIN_AFTER);
        left = take_down(&parts);
    }
    // The session is ended at the gateway by now. Its last events are
    // still taken: the rest of the program's reports, what the sandbox
    // runtime's log held, and that the session is down.
    relay.close(left.is_empty(), sandbox_runtime::MOST_LOG_LINES);
    let who_goes_on = match stand_by {
        Ok(stand_by) if left.is_empty() => {
            stand_by.stand_down();
            String::new()
        }
        Ok(stand_by) => {
            stand_by.take_over();
            format!(
                "The stand-by goes on trying, up to {} times {} seconds apart, and then says what is still left",
                stand_by::MOST_TRIES,
                stand_by::TRIES_AGAIN_AFTER.as_secs()
            )
        }
        Err(_) => "No stand-by could be started, so nothing tries again".to_owned(),
    };
    let not_taken_down = || {
        format!(
            "was not taken down completely: {}. {who_goes_on}",
            left.join("; ")
        )
    };
    match (ended, left.is_empty()) {
        (Ok(code), true) => Ok(code),
        (Ok(code), false) => Err(format!(
            "the command ended with exit code {code}, but session {} {}",
            parts.session,
            not_taken_down()
        )),
        (Err(why), true) => Err(format!("{why}. Session {} was taken down", parts.session)),
        (Err(why), false) => Err(format!(
            "{why}. Session {} {}",
            parts.session,
            not_taken_down()
        )),
    }
}

/// Makes the file for the sandbox's log, empty, before anything else is
/// made: a place that cannot be written is found before the session runs,
/// not after it. The file must not be there yet, so nothing is written
/// over and no link is followed, and only this account can read it.
fn start_the_log(file: &Path) -> Result<(), String> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .map(|_| ())
        .map_err(|error| {
            format!(
                "the sandbox's log cannot be kept in {}: {error}. Name a file that is not there yet, in a folder that is",
                file.display()
            )
        })
}

/// Asks the gateway where its two doors are, and refuses an address a
/// sandbox has not been shown to reach.
///
/// A gateway that has no model door has nowhere to send a session's model
/// calls, and no session is sealed for it: a sandbox has no other way to a
/// model.
fn where_the_doors_are(operator_door: &Path) -> Result<Doors, String> {
    let agent = operator_door::agent_door(operator_door).map_err(|not_done| match not_done {
        NotDone::Refused(why) => format!("the gateway did not say where its agent door is: {why}"),
        NotDone::NoAnswer(why) => why,
    })?;
    let model = operator_door::model_door(operator_door).map_err(|not_done| match not_done {
        NotDone::Refused(why) => format!(
            "the gateway did not say where its model door is: {why}. A sealed session's model calls go through that door; start the gateway with --model-door 127.0.0.1:PORT --model-provider FILE"
        ),
        NotDone::NoAnswer(why) => why,
    })?;
    two_doors(agent, model)
}

/// The two doors, if a sandbox's two exits can be pointed at them: each an
/// address a sandbox has been shown to reach, and not one address twice.
/// A gateway that listens says neither a port of 0 nor one address for both
/// doors, so either is an answer that is not to be acted on.
fn two_doors(agent: SocketAddr, model: SocketAddr) -> Result<Doors, String> {
    let doors = Doors {
        agent: reached_from_a_sandbox(agent, "agent door", "--listen")?,
        model: reached_from_a_sandbox(model, "model door", "--model-door")?,
    };
    if doors.agent == doors.model {
        return Err(format!(
            "the gateway named one address, {}, for its agent door and for its model door",
            doors.agent
        ));
    }
    Ok(doors)
}

/// The address, if it is one a sandbox has been shown to reach: a port on
/// this machine's 127.0.0.1. `door` and `option` say which of the gateway's
/// doors it is, for the words of the refusal.
fn reached_from_a_sandbox(
    address: SocketAddr,
    door: &str,
    option: &str,
) -> Result<SocketAddr, String> {
    if address.port() == 0 {
        return Err(format!(
            "the gateway's {door} is at {address}, which names no port"
        ));
    }
    if address.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST) {
        Ok(address)
    } else {
        Err(format!(
            "the gateway's {door} is at {address}. A sandbox reaches this machine's 127.0.0.1 and has not been tried with any other address; start the gateway with {option} 127.0.0.1:PORT"
        ))
    }
}

/// Steps 4 to 7: the two exits, the sandbox, the look at its policy, and
/// the command. Whatever this makes is named in `parts`, and the caller
/// takes it down.
fn in_a_sandbox(
    asked: &Asked,
    parts: &Parts,
    token: Secret,
    doors: Doors,
    made_at: Instant,
    relay: &mut Relay,
) -> Result<u8, String> {
    let name = parts.sandbox_and_provider.as_str();
    let port = doors.agent.port();
    let reviewed = sandbox_policy::expected_effective_policy(&Exits {
        model_exit: &parts.model_exit,
        model_door: doors.model.port(),
        gateway_exit: name,
        agent_door: port,
    })
    .ok_or("the reviewed policy built into this program is not laid out as expected")?;

    // The three files the sandbox runtime is handed, in the session's
    // folder. None holds a secret.
    let cannot_write = |error: std::io::Error| {
        format!(
            "the folder {} could not be written: {error}",
            parts.folder.display()
        )
    };
    let policy = parts.folder.join("policy.yaml");
    let agent_door_profile = parts.folder.join("agent-door-profile.yaml");
    let model_door_profile = parts.folder.join("model-door-profile.yaml");
    std::fs::write(&policy, sandbox_policy::SANDBOX_POLICY).map_err(cannot_write)?;
    std::fs::write(
        &agent_door_profile,
        sandbox_policy::agent_door_profile(&parts.profile, port),
    )
    .map_err(cannot_write)?;
    std::fs::write(
        &model_door_profile,
        sandbox_policy::model_door_profile(&parts.model_exit_profile, doors.model.port()),
    )
    .map_err(cannot_write)?;

    // 4. The two exits. For each: a profile that names one of the gateway's
    //    own ports, and the session's token stored under it. The token is
    //    let go of here.
    sandbox_runtime::import_profile(&agent_door_profile)?;
    sandbox_runtime::import_profile(&model_door_profile)?;
    let stored = sandbox_runtime::create_provider(name, &parts.profile, TOKEN_VARIABLE, &token)
        .and_then(|()| {
            sandbox_runtime::create_provider(
                &parts.model_exit,
                &parts.model_exit_profile,
                MODEL_EXIT_VARIABLE,
                &token,
            )
        });
    drop(token);
    stored?;

    // 5. The sandbox. Its main process only sleeps, for longer than the
    //    session lasts: the `sleep` of the image the operator named.
    let keep_alive = u64::from(asked.lifetime_seconds).saturating_add(STAND_BY_MARGIN_SECONDS);
    sandbox_runtime::create_sandbox(
        name,
        asked.image,
        &policy,
        [&parts.model_exit, name],
        keep_alive,
    )?;
    relay.say(HandedIn::SandboxMade {
        sandbox: name.to_owned(),
        image: asked.image.to_owned(),
        agent_door: format!("{THIS_MACHINE_FROM_A_SANDBOX}:{port}"),
    });

    // 6. Invariant 12. What the sandbox runtime says it will enforce must
    //    be the reviewed policy, to the letter: two exits, each enforcing,
    //    and each to one of the gateway's two doors.
    let as_reviewed = |when: &str, in_a_hurry: bool| -> (PolicyFound, Result<(), String>) {
        let reported = match sandbox_runtime::effective_policy(name, in_a_hurry) {
            Ok(reported) => reported,
            Err(why) => return (PolicyFound::NotRead, Err(why)),
        };
        match sandbox_policy::first_difference(&reported, &reviewed) {
            None => (PolicyFound::AsReviewed, Ok(())),
            Some(difference) => (
                PolicyFound::NotAsReviewed,
                Err(format!(
                    "{when}, the sandbox's policy was not the reviewed one: {difference}"
                )),
            ),
        }
    };
    let (found, as_it_must_be) = as_reviewed("before the command was run in the sandbox", false);
    relay.say(HandedIn::SandboxPolicyChecked {
        moment: Moment::BeforeTheCommand,
        found,
    });
    as_it_must_be?;
    sandbox_runtime::require_no_policy_proposals(name)?;
    // The gateway said where its doors are before anything was made, some
    // seconds ago. It is asked again now, before anything runs that could
    // send a request, and the session's token with it, to those two ports.
    if let Some(why) = gateway_gone(asked.operator_door, doors) {
        // Nothing more is handed to a gateway that does not answer, or
        // that is no longer the one this session was made at.
        relay.the_gateway_is_gone();
        return Err(format!("before the command was run in the sandbox, {why}"));
    }
    eprintln!(
        "session-runner: session {} is sealed in sandbox {name}",
        parts.session
    );

    // 7. The command, and afterwards a second look at the policy and the
    //    sandbox runtime's own log of what the sandbox did.
    //
    //    A command that was cut short is still running in the sandbox, and
    //    only taking the sandbox down ends it. So then the runner is in a
    //    hurry: the policy is asked for once and the log is read once, with
    //    the two further answers that say whether its lines can be believed
    //    (`sandbox_runtime::read_log`). Each answer is given five seconds,
    //    and the caller takes the sandbox down straight after.
    let ended = run_the_command(asked, name, doors, made_at, relay);
    let in_a_hurry = ended.is_err();
    let (found, still_as_reviewed) = as_reviewed("when the command was over", in_a_hurry);
    relay.say(HandedIn::SandboxPolicyChecked {
        moment: Moment::AfterTheCommand,
        found,
    });
    // The log is read while the sandbox is still there, and kept: its
    // events are handed to the gateway once the sandbox is down.
    let log_saved = sandbox_runtime::read_log(name, in_a_hurry).and_then(|log| {
        let saved = match asked.sandbox_log {
            Some(file) => std::fs::write(file, &log.text).map_err(|error| {
                format!(
                    "the sandbox's log cannot be written to {}: {error}",
                    file.display()
                )
            }),
            None => Ok(()),
        };
        relay.keep_the_log(log);
        saved
    });
    // Everything that went wrong is said, and a policy that is no longer
    // the reviewed one is said first: a program cannot hide it by
    // outstaying its time.
    let mut wrong = Vec::new();
    if let Err(policy) = still_as_reviewed {
        wrong.push(policy);
    }
    if let Err(why) = &ended {
        wrong.push(why.clone());
    }
    if let Err(log) = log_saved {
        wrong.push(log);
    }
    match ended {
        Ok(code) if wrong.is_empty() => Ok(code),
        _ => Err(wrong.join(". Also: ")),
    }
}

/// Runs the caller's command in the sandbox and waits for it. The wait
/// ends early, with the command still running in the sandbox, when the
/// session's time is up or the gateway is gone. Taking the sandbox down,
/// which follows, is what ends the command then.
///
/// What the command prints is passed on as it comes, and the reports in it
/// are handed to the gateway once a second (`program_output.rs`).
fn run_the_command(
    asked: &Asked,
    sandbox: &str,
    doors: Doors,
    made_at: Instant,
    relay: &mut Relay,
) -> Result<u8, String> {
    let lifetime = Duration::from_secs(u64::from(asked.lifetime_seconds));
    let gateway_url = format!(
        "http://{THIS_MACHINE_FROM_A_SANDBOX}:{}/mcp",
        doors.agent.port()
    );
    let model_url = format!(
        "http://{THIS_MACHINE_FROM_A_SANDBOX}:{}",
        doors.model.port()
    );
    let mut command = sandbox_runtime::start_in_sandbox(
        sandbox,
        &[
            (GATEWAY_URL_VARIABLE, &gateway_url),
            (MODEL_URL_VARIABLE, &model_url),
        ],
        asked.command,
    )?;
    relay.say(HandedIn::CommandStarted);
    let output = command.stdout.take().map(ProgramOutput::read);
    let mut looked_at_the_gateway = Instant::now();
    let mut handed_in_reports = Instant::now();
    let (how, ended) = loop {
        let cut_short = match command.try_wait() {
            Ok(Some(status)) => {
                break match status.code().and_then(|code| u8::try_from(code).ok()) {
                    Some(code) => (HowItEnded::RanToItsEnd, Ok(code)),
                    None => (
                        HowItEnded::StoppedFromOutside,
                        Err("the command in the sandbox was ended from outside".to_owned()),
                    ),
                };
            }
            Ok(None) if made_at.elapsed() >= lifetime => Some((
                HowItEnded::TimeWasUp,
                "the session's time ran out".to_owned(),
            )),
            Ok(None) if looked_at_the_gateway.elapsed() >= LOOK_AT_THE_GATEWAY_EVERY => {
                looked_at_the_gateway = Instant::now();
                gateway_gone(asked.operator_door, doors)
                    .map(|why| (HowItEnded::GatewayWasGone, why))
            }
            Ok(None) => None,
            Err(error) => Some((
                HowItEnded::StoppedFromOutside,
                format!("the command could no longer be waited for: {error}"),
            )),
        };
        if let Some((how, why)) = cut_short {
            let _ = command.kill();
            let _ = command.wait();
            break (
                how,
                Err(format!("{why} while the command was still running")),
            );
        }
        if handed_in_reports.elapsed() >= HAND_IN_REPORTS_EVERY {
            handed_in_reports = Instant::now();
            if let Some(output) = &output {
                relay.reports(output.reports_so_far());
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if how == HowItEnded::GatewayWasGone {
        // Nothing more is handed to a gateway that does not answer: each
        // try would be a wait, with the sandbox still up.
        relay.the_gateway_is_gone();
    }
    relay.say(HandedIn::CommandOver {
        how,
        exit_code: ended.as_ref().ok().copied(),
    });
    // The rest of what the command printed is handed in when the sandbox
    // is down. A command that was cut short is still running, and its
    // output with it.
    if let Some(output) = output {
        relay.keep_the_output(output);
    }
    ended
}

/// Whether the gateway that made the session is still the one behind its
/// two doors, asked at its operator door. `None` if it is.
///
/// Why this is asked: the sandbox runtime attaches the session's token to
/// whatever answers at the two doors' ports. If the gateway died, another
/// program on this machine could come to listen at either. The session is
/// taken down as soon as that could be so. Up to a second can pass before
/// the runner notices, and the sandbox runtime needs some seconds more to
/// delete the sandbox; `docs/threat-model.md` says what that leaves open.
fn gateway_gone(operator_door: &Path, doors: Doors) -> Option<String> {
    match operator_door::agent_door(operator_door) {
        Ok(now) if now == doors.agent => {}
        Ok(now) => {
            return Some(format!(
                "the gateway's agent door moved from {} to {now}",
                doors.agent
            ));
        }
        // An answer, though a refusal, came from the gateway: it is there.
        Err(NotDone::Refused(_)) => {}
        Err(NotDone::NoAnswer(why)) => return Some(format!("the gateway is gone ({why})")),
    }
    match operator_door::model_door(operator_door) {
        Ok(now) if now == doors.model => None,
        Ok(now) => Some(format!(
            "the gateway's model door moved from {} to {now}",
            doors.model
        )),
        // A gateway that answers and has no model door is not the one this
        // session's sandbox was pointed at.
        Err(NotDone::Refused(why)) => {
            Some(format!("the gateway has no model door any more ({why})"))
        }
        Err(NotDone::NoAnswer(why)) => Some(format!("the gateway is gone ({why})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_door_that_is_not_on_this_machines_own_address_is_refused() -> Result<(), String> {
        let here: SocketAddr = "127.0.0.1:8443".parse().map_err(|_| "not an address")?;
        assert_eq!(
            reached_from_a_sandbox(here, "agent door", "--listen"),
            Ok(here)
        );
        let Err(said) = reached_from_a_sandbox(
            "127.0.0.2:8444".parse().map_err(|_| "not an address")?,
            "model door",
            "--model-door",
        ) else {
            return Err("a model door at another address was not refused".to_owned());
        };
        assert!(
            said.contains("the gateway's model door is at 127.0.0.2:8444")
                && said.contains("--model-door 127.0.0.1:PORT"),
            "{said}"
        );
        for elsewhere in [
            "0.0.0.0:8443",
            "127.0.0.2:8443",
            "10.0.0.5:8443",
            "192.168.1.20:8443",
            "[::1]:8443",
            "[::]:8443",
        ] {
            let address: SocketAddr = elsewhere.parse().map_err(|_| "not an address")?;
            let Err(said) = reached_from_a_sandbox(address, "agent door", "--listen") else {
                return Err(format!("{elsewhere} was not refused"));
            };
            assert!(said.contains("--listen 127.0.0.1:PORT"), "{said}");
        }
        Ok(())
    }

    #[test]
    fn two_doors_are_two_addresses_and_each_names_a_port() -> Result<(), String> {
        let address = |text: &str| -> Result<SocketAddr, String> {
            text.parse()
                .map_err(|_| format!("{text} is not an address"))
        };
        let (agent, model) = (address("127.0.0.1:8443")?, address("127.0.0.1:8444")?);
        assert_eq!(
            two_doors(agent, model).map(|doors| (doors.agent, doors.model)),
            Ok((agent, model))
        );
        // One address for both doors.
        let Err(said) = two_doors(agent, agent) else {
            return Err("one address for both doors was not refused".to_owned());
        };
        assert!(said.contains("one address, 127.0.0.1:8443"), "{said}");
        // A port of 0, at either door.
        let no_port = address("127.0.0.1:0")?;
        for (agent, model, door) in [
            (no_port, model, "agent door"),
            (agent, no_port, "model door"),
        ] {
            let Err(said) = two_doors(agent, model) else {
                return Err(format!("a {door} with no port was not refused"));
            };
            assert!(
                said.contains(&format!("the gateway's {door} is at 127.0.0.1:0")),
                "{said}"
            );
        }
        // And a door elsewhere is refused here as well.
        assert!(two_doors(agent, address("10.0.0.5:8444")?).is_err());
        Ok(())
    }
}
