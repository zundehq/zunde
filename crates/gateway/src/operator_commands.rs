//! The operator's commands, run on the host beside the gateway.
//!
//! There are three kinds, and the difference matters (invariant 3):
//!
//! - **Commands that act** go through the operator door to the running
//!   gateway, which carries them out: `new-session`, `end-session`,
//!   `approvals`, `approve`, `deny`, `resolve`. Nothing here acts on the
//!   store itself.
//! - **Commands that read** open the store's file and change nothing:
//!   `show-ledger`, `show-unresolved`, `check-ledger`, `check-record`,
//!   `check-gate`, `export-record`. They work whether or not a gateway is
//!   running. `check-gate` reads the policy file and the contracts as
//!   well.
//! - **`rebuild`** reads a file that `export-record` printed, and neither
//!   the store nor the gateway.
//!
//! What a command prints on the operator's terminal may hold text that came
//! from an agent or an outside system. It is printed as JSON in plain
//! ASCII, which gives a terminal nothing it could act on.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::ops::ControlFlow;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use platform_core::json::Json;
use platform_core::ledger::{self, ChainedEntry, EntryKind, Found};
use platform_core::operation::OperationKey;
use platform_core::record::rebuild::Rebuilding;
use platform_core::record::{EventHash, Head};
use platform_core::session::SessionId;
use platform_store_sqlite::Store;

use crate::gate_check;
use crate::ledger_check;
use crate::private_path;
use crate::record;
use crate::serve;

/// How long a command waits if the gateway is using the store.
const STORE_WAIT: Duration = Duration::from_secs(5);
/// How long a command waits at the operator door: for the gateway to take
/// the command, and then each time for more of its answer.
const DOOR_WAIT: Duration = Duration::from_secs(30);

/// Sends one command through the operator door and returns the gateway's
/// answer, or the gateway's reason for refusing it.
fn through_the_door(
    door: &Path,
    command: &str,
    members: Vec<(&str, Json)>,
) -> Result<BTreeMap<String, Json>, String> {
    let place = door.display();
    let mut stream = UnixStream::connect(door).map_err(|error| {
        format!("the operator door at {place} cannot be reached: {error}. Is the gateway running?")
    })?;
    let no_answer = |error: std::io::Error| {
        let timed_out = matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);
        let what_happened = if timed_out {
            "did not answer in time"
        } else {
            "closed the connection without an answer"
        };
        format!(
            "the gateway at {place} {what_happened}; the command may or may not have been carried out"
        )
    };
    stream
        .set_read_timeout(Some(DOOR_WAIT))
        .and_then(|()| stream.set_write_timeout(Some(DOOR_WAIT)))
        .map_err(no_answer)?;

    let mut all = BTreeMap::from([("command".to_owned(), Json::string(command))]);
    all.extend(
        members
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value)),
    );
    let mut line = Json::Object(all)
        .to_canonical()
        .map_err(|_| "the command could not be written")?;
    line.push('\n');
    // The gateway reads to the end of what is sent before it does
    // anything. Closing this side for sending is what says: that was all.
    let sent = stream
        .write_all(line.as_bytes())
        .and_then(|()| stream.shutdown(Shutdown::Write));

    // The answer is read whole, however long. It comes from the operator's
    // own gateway, and the longest one, the list of requests for approval,
    // is as long as the queue the gateway already holds in memory.
    let mut answer = Vec::new();
    let read = stream.read_to_end(&mut answer);
    // A gateway that refuses a command without reading it answers and
    // closes at once. The sending can then fail, and the reading can end
    // in an error, with the answer already here. So a whole line is the
    // answer, however the sending and the reading ended.
    if !answer.ends_with(b"\n") {
        let closed = || std::io::Error::from(ErrorKind::UnexpectedEof);
        return Err(no_answer(match (sent, read) {
            (Err(error), _) | (Ok(()), Err(error)) => error,
            (Ok(()), Ok(_)) => closed(),
        }));
    }
    let answer = Json::parse(answer.trim_ascii_end())
        .map_err(|_| format!("what came back from {place} is not a gateway's answer"))?;
    let Json::Object(mut members) = answer else {
        return Err(format!(
            "what came back from {place} is not a gateway's answer"
        ));
    };
    match members.remove("ok") {
        Some(Json::Bool(true)) => Ok(members),
        _ => Err(members.get("error").and_then(Json::as_str).map_or_else(
            || format!("what came back from {place} is not a gateway's answer"),
            |why| format!("the gateway did not do it: {}", in_plain_ascii(why)),
        )),
    }
}

/// Makes a session and prints its token, once, on standard output.
pub fn new_session(
    door: &Path,
    tenant: &str,
    policy: &str,
    lifetime_seconds: i64,
) -> Result<(), String> {
    let answer = through_the_door(
        door,
        "new_session",
        vec![
            ("tenant", Json::string(tenant)),
            ("policy", Json::string(policy)),
            ("lifetime_seconds", Json::Integer(lifetime_seconds)),
        ],
    )?;
    let field = |name: &str| {
        answer
            .get(name)
            .and_then(Json::as_str)
            .ok_or("the gateway's answer is missing a part")
    };
    eprintln!(
        "session {} for tenant {tenant} under the policy {policy}, valid for {lifetime_seconds} seconds; \
         its token is on standard output and is shown this once",
        in_plain_ascii(field("session")?)
    );
    println!("{}", in_plain_ascii(field("token")?));
    Ok(())
}

/// Ends a session before its time.
pub fn end_session(door: &Path, session: &str) -> Result<(), String> {
    through_the_door(
        door,
        "end_session",
        vec![("session", Json::string(session))],
    )?;
    println!("the session is ended: its token is no longer valid, and nothing more is sent for it");
    Ok(())
}

/// Prints every request in the approval queue, oldest first, one for each
/// line, as JSON.
pub fn approvals(door: &Path) -> Result<(), String> {
    let answer = through_the_door(door, "approvals", Vec::new())?;
    let Some(Json::Array(requests)) = answer.get("requests") else {
        return Err("the gateway's answer is missing a part".to_owned());
    };
    if requests.is_empty() {
        eprintln!("no request for approval is waiting");
    }
    for request in requests {
        print_as_json(request)?;
    }
    Ok(())
}

/// Says yes or no to one request for approval.
pub fn answer_request(door: &Path, approval: &str, approve: bool) -> Result<(), String> {
    let command = if approve { "approve" } else { "deny" };
    through_the_door(door, command, vec![("approval", Json::string(approval))])?;
    if approve {
        println!("approved: the call it was asked for may be sent, once");
    } else {
        println!("denied: the call it was asked for will not be sent");
    }
    Ok(())
}

/// Settles an unresolved operation on the operator's word.
pub fn resolve(door: &Path, operation: &str, effect: &str, answer: &str) -> Result<(), String> {
    through_the_door(
        door,
        "resolve",
        vec![
            ("operation", Json::string(operation)),
            ("effect", Json::string(effect)),
            ("answer", Json::string(answer)),
        ],
    )?;
    println!("the operation is settled, on the operator's word");
    Ok(())
}

/// Opens a store that is already there. The gateway makes the store when it
/// first serves. A command given a path with no store says so, and does not
/// make an empty one: that would read as a ledger with nothing in it.
///
/// What these commands print is what the operator goes by, so the store
/// must be one that nobody else on the machine could have put there.
fn open(store: &Path) -> Result<Store, String> {
    if !store.is_file() {
        return Err(format!(
            "there is no store at {}; the gateway makes one when it first serves",
            store.display()
        ));
    }
    private_path::only_this_account_can_change(store)?;
    Store::open(store, STORE_WAIT).map_err(|error| error.what)
}

/// Prints the ledger, one entry for each line, as JSON.
pub fn show_ledger(store: &Path) -> Result<(), String> {
    for stored in open(store)?.whole_ledger().map_err(|error| error.what)? {
        print_as_json(&as_json(&stored))?;
    }
    Ok(())
}

/// Prints the intent of every attempt that is unresolved, one for each
/// line, as JSON. These are the operations that `resolve` can settle.
pub fn show_unresolved(store: &Path) -> Result<(), String> {
    let mut store = open(store)?;
    let whole = store.whole_ledger().map_err(|error| error.what)?;
    // The newest intent of each operation, in the order the operations
    // first appear.
    let mut newest_intent: Vec<(OperationKey, &ChainedEntry)> = Vec::new();
    for stored in &whole {
        if !matches!(stored.entry.kind, EntryKind::Intent { .. }) {
            continue;
        }
        match newest_intent
            .iter_mut()
            .find(|(operation, _)| *operation == stored.entry.operation)
        {
            Some((_, newest)) => *newest = stored,
            None => newest_intent.push((stored.entry.operation, stored)),
        }
    }
    let mut unresolved = 0u64;
    for (operation, intent) in newest_intent {
        let found = ledger::search(&mut store, &operation)
            .map_err(|error| format!("the ledger could not be read: {error:?}"))?;
        if matches!(found, Found::Unresolved(_)) {
            print_as_json(&as_json(intent))?;
            unresolved = unresolved.saturating_add(1);
        }
    }
    if unresolved == 0 {
        eprintln!("no operation is unresolved");
    }
    Ok(())
}

/// One stored entry, with every field it has.
fn as_json(stored: &ChainedEntry) -> Json {
    let entry = &stored.entry;
    let mut line = vec![
        (
            "sequence",
            Json::Integer(i64::try_from(stored.sequence).unwrap_or(i64::MAX)),
        ),
        ("hash", Json::String(stored.hash.to_hex())),
        ("operation", Json::String(entry.operation.to_hex())),
        ("attempt", Json::Integer(i64::from(entry.attempt.number()))),
        ("at", Json::Integer(entry.at.millis())),
        ("kind", Json::string(entry.kind.name())),
    ];
    match &entry.kind {
        EntryKind::Intent {
            tenant,
            session,
            tool,
            arguments,
            scope,
            approval,
        } => {
            line.extend([
                ("tenant", Json::string(tenant.as_str())),
                ("session", Json::string(session.as_str())),
                ("tool", Json::string(tool.as_str())),
                ("arguments", Json::string(arguments)),
                ("scope", Json::string(scope.name())),
            ]);
            if let Some(approval) = approval {
                line.push(("approval", Json::string(approval.as_str())));
            }
        }
        EntryKind::Receipt { effect, answer } => line.extend([
            ("effect", Json::string(effect.name())),
            ("answer", Json::string(answer)),
        ]),
        EntryKind::Resolution {
            effect,
            answer,
            settled_by,
        } => line.extend([
            ("effect", Json::string(effect.name())),
            ("answer", Json::string(answer)),
            ("settled_by", Json::string(settled_by.name())),
        ]),
    }
    Json::Object(
        line.into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn print_as_json(value: &Json) -> Result<(), String> {
    let line = value
        .to_canonical()
        .map_err(|_| "a line could not be written")?;
    println!("{}", in_plain_ascii(&line));
    Ok(())
}

/// The same text, with every character outside printable ASCII written as
/// a `\u` escape. An answer comes from an outside system, and a call's
/// arguments from an agent, and both are printed on the operator's
/// terminal; this gives the terminal nothing it could act on.
fn in_plain_ascii(json: &str) -> String {
    let mut plain = String::with_capacity(json.len());
    for character in json.chars() {
        if character == ' ' || character.is_ascii_graphic() {
            plain.push(character);
        } else {
            let mut units = [0u16; 2];
            for unit in character.encode_utf16(&mut units) {
                plain.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    plain
}

/// Checks the whole ledger and says what it found.
pub fn check_ledger(store: &Path) -> Result<(), String> {
    let checked = ledger_check::check(&mut open(store)?)?;
    println!(
        "the ledger holds {} entries; none was changed, and every operation's history is one the rules allow",
        checked.entries
    );
    Ok(())
}

/// Checks the ledger and the whole record, says what it found, and prints
/// the record's head: the place and hash of its newest event.
///
/// The ledger is checked first, in a reading of its own. The record is
/// then checked against the ledger with both read as they are at one
/// moment (`record::check`), so the command can be run beside a gateway
/// that is writing. The number of entries printed is from the first
/// reading.
///
/// A head noted somewhere else can be handed back with `--continues`. The
/// check then fails unless the record still holds that hash at that place,
/// which is what shows a record whose end was cut off, or that was
/// replaced by an older copy of itself (`docs/decisions/0024`).
pub fn check_record(store: &Path, continues: Option<&str>) -> Result<(), String> {
    let must_hold = match continues {
        None => None,
        Some(noted) => Some(head_from(noted).ok_or(
            "--continues takes a head as check-record prints it: a place, a colon, and 64 hexadecimal characters",
        )?),
    };
    let mut store = open(store)?;
    let ledger = ledger_check::check(&mut store)?;
    let checked = record::check(&mut store, must_hold)?;
    println!(
        "the ledger holds {} entries; none was changed, and every operation's history is one the rules allow",
        ledger.entries
    );
    match checked.head {
        None => println!("the record holds no event"),
        Some(head) => {
            println!(
                "the record holds {} events; none was changed, and it reports every entry of the ledger",
                head.sequence
            );
            if must_hold.is_some() {
                println!("it continues the head that was given");
            }
            println!("head {}:{}", head.sequence, head.hash.to_hex());
        }
    }
    Ok(())
}

/// Checks the untrusted-content gate after the fact (invariant 17), and
/// says what it found. Two things violate the gate: an answer that the
/// contracts call untrusted content, handed to a session that the record
/// had not flagged first; and an intent, written for a session after it
/// was flagged, that the policy file does not grant a flagged session.
///
/// Each of them is printed, as a line of JSON, and the command then fails.
/// The ledger and the record are checked first: an intent or an event
/// means nothing in a store that was changed. What the check cannot see
/// is listed in `gate_check`.
pub fn check_gate(store: &Path, policy: &Path, contracts: &Path) -> Result<(), String> {
    let policies = serve::read_policies(policy)?;
    let tools = serve::load_contracts(contracts)?;
    let mut store = open(store)?;
    ledger_check::check(&mut store)?;
    record::check(&mut store, None)?;
    let checked = gate_check::check(&mut store, &policies, &tools)?;
    for violation in &checked.violations {
        print_as_json(violation)?;
    }
    if !checked.violations.is_empty() {
        return Err(format!(
            "the untrusted-content gate was violated: {} of the {} intents written for a flagged session \
             after its flag are not granted by the policy file; {} of the {} answers that are untrusted \
             content were handed to a session that was not flagged first",
            checked.intents_that_violate,
            checked.intents_after_a_flag,
            checked.answers_that_violate,
            checked.answers_handed_over
        ));
    }
    println!(
        "{} sessions were flagged; {} intents were written for them after their flag; {} answers that are \
         untrusted content were handed over, each to a session flagged first; none violates the gate",
        checked.flagged_sessions, checked.intents_after_a_flag, checked.answers_handed_over
    );
    Ok(())
}

/// A head as `check-record` prints it and `--continues` takes it.
fn head_from(text: &str) -> Option<Head> {
    let (place, hash) = text.split_once(':')?;
    Some(Head {
        sequence: place.parse().ok().filter(|place| *place >= 1)?,
        hash: EventHash::from_hex(hash)?,
    })
}

/// Prints the record, one event for each line, as JSON: each event with
/// its place and its two hashes beside it.
///
/// With `session`, the events are that session's, together with the
/// events about no session that were recorded between its first and its
/// last. With `after`, the events up to and including that place are left
/// out. The lines are not checked here: `check-record` does that, and a
/// reader of the lines can work the hashes out again.
///
/// A session that the record holds no event of is refused: every session
/// has at least the event of its making, so the name is not a session's
/// here, and an export of nothing would read as a session in which
/// nothing happened.
pub fn export_record(
    store: &Path,
    session: Option<&str>,
    after: Option<&str>,
) -> Result<(), String> {
    let session = match session {
        None => None,
        Some(name) => Some(
            SessionId::new(name)
                .ok_or("--session takes a session's name: 32 hexadecimal characters")?,
        ),
    };
    let after: u64 = match after {
        None => 0,
        Some(place) => place
            .parse()
            .map_err(|_| "--after takes a place in the record: a whole number")?,
    };
    let mut store = open(store)?;
    let mut failed = None;
    let mut lines = 0u64;
    let mut out = std::io::stdout().lock();
    store
        .each_event(after, session.as_ref(), &mut |stored| {
            lines = lines.saturating_add(1);
            let written = stored
                .to_export_line()
                .ok_or_else(|| format!("event {} cannot be written as a line", stored.sequence))
                .and_then(|line| {
                    writeln!(out, "{}", in_plain_ascii(&line))
                        .map_err(|error| format!("standard output cannot be written: {error}"))
                });
            match written {
                Ok(()) => ControlFlow::Continue(()),
                Err(why) => {
                    failed = Some(why);
                    ControlFlow::Break(())
                }
            }
        })
        .map_err(|error| error.what)?;
    if lines == 0 && after == 0 && session.is_some() {
        return Err("the record holds no event of a session of that name".to_owned());
    }
    failed.map_or(Ok(()), Err)
}

/// Says what an export tells, from the export alone: no store is opened
/// and no gateway is asked.
///
/// It prints one line about the export, then one for each session and one
/// for each operation, as JSON. Each line of the export is checked as it
/// is read, and the first whose hash is not that of what it says, or that
/// does not follow the line before it, ends the command with nothing
/// printed. A line changed on purpose, with its hash worked out again, is
/// not found where the line after it is missing. What the export does not
/// hold is counted or named in what is printed
/// (`contracts/events/README.md`).
pub fn rebuild(export: &Path) -> Result<(), String> {
    let cannot_be_read =
        |error: std::io::Error| format!("{} cannot be read: {error}", export.display());
    let file = std::fs::File::open(export).map_err(cannot_be_read)?;
    let mut rebuilding = Rebuilding::new();
    for line in BufReader::new(file).lines() {
        rebuilding.next(&line.map_err(cannot_be_read)?)?;
    }
    let mut out = std::io::stdout().lock();
    for told in rebuilding.told() {
        let line = told
            .to_canonical()
            .map_err(|_| "what was rebuilt cannot be written as JSON")?;
        writeln!(out, "{}", in_plain_ascii(&line))
            .map_err(|error| format!("standard output cannot be written: {error}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_but_printable_ascii_reaches_the_terminal() {
        let printed =
            in_plain_ascii("{\"answer\":\"ok \u{9b}31m \u{202e} \u{1f600} \u{e9} \u{7f}\"}");
        assert!(
            printed
                .bytes()
                .all(|byte| byte == b' ' || byte.is_ascii_graphic())
        );
        assert_eq!(
            printed,
            r#"{"answer":"ok \u009b31m \u202e \ud83d\ude00 \u00e9 \u007f"}"#
        );
    }
}
