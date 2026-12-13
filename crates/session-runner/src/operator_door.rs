//! The session runner's side of the operator door.
//!
//! The runner is the operator's program: it asks the running gateway where
//! its agent door and its model door are, has a session made, has it
//! ended, and hands in events for the record. It speaks the format in
//! `contracts/operator-door.md`: one line of JSON in, one out.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use platform_core::json::Json;
use platform_core::secret::Secret;

/// How long the runner waits at the door: for the gateway to take the
/// command, and then each time for more of its answer.
const DOOR_WAIT: Duration = Duration::from_secs(30);

/// Why a command was not carried out.
pub enum NotDone {
    /// The gateway answered, and did nothing. Its reason.
    Refused(String),
    /// No answer came. The command may or may not have been carried out.
    NoAnswer(String),
}

impl NotDone {
    pub fn in_words(&self) -> &str {
        match self {
            NotDone::Refused(why) | NotDone::NoAnswer(why) => why,
        }
    }
}

/// A session the gateway has just made.
pub struct NewSession {
    /// Its name: 32 hexadecimal characters.
    pub name: String,
    /// Its token, which the gateway shows this once.
    pub token: Secret,
}

/// Asks the gateway where its agent door listens.
///
/// The address is taken from the gateway itself, over a socket only the
/// gateway's account can use, and from nowhere else. A program that merely
/// listens on some port of this machine cannot answer here, so a sandbox,
/// and the token attached at its edge, are never pointed at it.
pub fn agent_door(door: &Path) -> Result<SocketAddr, NotDone> {
    let answer = ask(door, "agent_door", Vec::new())?;
    answer
        .get("address")
        .and_then(Json::as_str)
        .and_then(|address| address.parse().ok())
        .ok_or_else(|| not_an_answer(door))
}

/// Asks the gateway where its model door listens, for the same reason and
/// in the same way. A gateway that has no model door refuses.
pub fn model_door(door: &Path) -> Result<SocketAddr, NotDone> {
    let answer = ask(door, "model_door", Vec::new())?;
    answer
        .get("address")
        .and_then(Json::as_str)
        .and_then(|address| address.parse().ok())
        .ok_or_else(|| not_an_answer(door))
}

/// Has a session made, under one of the operator's policies.
pub fn new_session(
    door: &Path,
    tenant: &str,
    policy: &str,
    lifetime_seconds: u32,
) -> Result<NewSession, NotDone> {
    let mut answer = ask(
        door,
        "new_session",
        vec![
            ("tenant", Json::string(tenant)),
            ("policy", Json::string(policy)),
            (
                "lifetime_seconds",
                Json::Integer(i64::from(lifetime_seconds)),
            ),
        ],
    )?;
    let name = answer.get("session").and_then(Json::as_str);
    let is_a_name = |name: &&str| name.len() == 32 && name.bytes().all(is_lowercase_hex);
    let Some(name) = name.filter(is_a_name).map(str::to_owned) else {
        return Err(not_an_answer(door));
    };
    match answer.remove("token") {
        Some(Json::String(token)) => Ok(NewSession {
            name,
            token: Secret::new(token),
        }),
        _ => Err(not_an_answer(door)),
    }
}

/// Has a session ended before its time.
pub fn end_session(door: &Path, session: &str) -> Result<(), NotDone> {
    ask(
        door,
        "end_session",
        vec![("session", Json::string(session))],
    )
    .map(|_| ())
}

/// Hands in events of one source for one session, for the record. Each
/// event is as `HandedIn::to_hand_in` writes it. The gateway takes them all
/// or none.
pub fn record_events(
    door: &Path,
    session: &str,
    source: &str,
    events: Vec<Json>,
) -> Result<(), NotDone> {
    ask(
        door,
        "record_events",
        vec![
            ("session", Json::string(session)),
            ("source", Json::string(source)),
            ("events", Json::Array(events)),
        ],
    )
    .map(|_| ())
}

fn is_lowercase_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

fn not_an_answer(door: &Path) -> NotDone {
    NotDone::NoAnswer(format!(
        "what came back from the operator door at {} is not a gateway's answer",
        door.display()
    ))
}

/// Sends one command through the operator door and returns the gateway's
/// answer.
fn ask(
    door: &Path,
    command: &str,
    members: Vec<(&str, Json)>,
) -> Result<BTreeMap<String, Json>, NotDone> {
    let place = door.display();
    let no_answer =
        |what: &str| NotDone::NoAnswer(format!("the gateway's operator door at {place} {what}"));
    let mut stream = UnixStream::connect(door)
        .map_err(|error| no_answer(&format!("cannot be reached: {error}")))?;
    stream
        .set_read_timeout(Some(DOOR_WAIT))
        .and_then(|()| stream.set_write_timeout(Some(DOOR_WAIT)))
        .map_err(|_| no_answer("could not be set up"))?;

    let mut all = BTreeMap::from([("command".to_owned(), Json::string(command))]);
    all.extend(
        members
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value)),
    );
    let mut line = Json::Object(all)
        .to_canonical()
        .map_err(|_| no_answer("was not asked: the command could not be written"))?;
    line.push('\n');
    // The gateway reads to the end of what is sent before it does anything.
    // Closing this side for sending is what says: that was all.
    let sent = stream
        .write_all(line.as_bytes())
        .and_then(|()| stream.shutdown(Shutdown::Write));
    let mut answer = Vec::new();
    let read = stream.read_to_end(&mut answer);
    // A whole line is the answer, however the sending and the reading
    // ended: a gateway that refuses a command unread answers and closes.
    if !answer.ends_with(b"\n") {
        return Err(no_answer(if sent.is_err() || read.is_err() {
            "did not answer; the command may or may not have been carried out"
        } else {
            "closed the connection without an answer; the command may or may not have been carried out"
        }));
    }
    let Ok(Json::Object(mut members)) = Json::parse(answer.trim_ascii_end()) else {
        return Err(not_an_answer(door));
    };
    match members.remove("ok") {
        Some(Json::Bool(true)) => Ok(members),
        _ => match members.get("error").and_then(Json::as_str) {
            Some(why) => Err(NotDone::Refused(in_plain_ascii(why))),
            None => Err(not_an_answer(door)),
        },
    }
}

/// The text with everything but plain printable ASCII replaced, so that
/// what is printed on the operator's terminal can do nothing there.
fn in_plain_ascii(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character == ' ' || character.is_ascii_graphic() {
                character
            } else {
                '?'
            }
        })
        .collect()
}
