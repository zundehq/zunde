//! The operator door: the gateway's address for the operator (invariant 3).
//!
//! Everything the operator does to a running gateway comes through here and
//! nowhere else: making and ending sessions, answering requests for
//! approval, settling an unresolved operation by hand, handing in the
//! events of the other sources for the record. It is also where the
//! gateway says which address its agent door listens at. None of it can be
//! reached from the agent door, which is a different listener, of a
//! different kind, speaking a different protocol, in code that does not
//! know this file exists.
//!
//! **What keeps others out.** The door is a Unix socket, a name in the
//! host's file system, so nothing on a network can reach it, and a sandbox
//! reaches only what its policy opens. The socket is made in a folder that
//! only its owner can enter, and is itself usable by its owner alone.
//! Whoever can use it is the operator: there is no further log-in, and no
//! telling one operator from another.
//!
//! **What is spoken.** One command for each connection: one line of strict
//! JSON in, one line of JSON out (`contracts/operator-door.md`).
//!
//! **What the compiler keeps.** The gateway's functions that only the
//! operator may use each ask for an [`AtTheOperatorDoor`], and one can be
//! made in this file only.

use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use platform_core::approval::{Answer, ApprovalId, NotAnswered};
use platform_core::hex;
use platform_core::json::Json;
use platform_core::ledger::{self, Effect, Found, LedgerError, SettledBy};
use platform_core::operation::OperationKey;
use platform_core::policy::PolicyName;
use platform_core::record::{GatewayEvent, NotTaken, Source};
use platform_core::secret::Secret;
use platform_core::session::{Session, SessionId, Tenant, TokenHash};
use platform_core::storage::SessionStorage;
use platform_core::time::Timestamp;

use crate::clock;
use crate::gateway::Gateway;
use crate::lock_file::{self, NotLocked};
use crate::private_path;
use crate::random;
use crate::record;

/// The most connections handled at once. One more is refused unread.
const MOST_CONNECTIONS: usize = 16;
/// The longest command read, in bytes, its line feed included.
const LONGEST_COMMAND: usize = 65_536;
/// How long a command may take to arrive, and its answer to be taken.
const WAIT_FOR_THE_OPERATOR: Duration = Duration::from_secs(5);
/// How long `resolve` waits for a call that is handling the same operation.
const WAIT_FOR_A_CALL_TO_END: Duration = Duration::from_secs(5);
/// The longest answer the operator can record for an operation, in characters.
const LONGEST_ANSWER: usize = 16_384;

/// Proof that an action was asked for at the operator door.
///
/// The gateway's functions that only the operator may use take one:
/// answering a request for approval, listing the requests, removing a
/// session's requests, and using the store to make a session or end one.
/// Its one field is private, so it can be made in this file only, and
/// [`carry_out`] is where it is made. Code anywhere else, the agent door's
/// included, cannot call those functions: it has nothing to hand them.
pub struct AtTheOperatorDoor(());

impl AtTheOperatorDoor {
    /// For the unit tests of the functions that ask for one.
    #[cfg(test)]
    pub fn in_a_test() -> AtTheOperatorDoor {
        AtTheOperatorDoor(())
    }
}

/// The open door: its socket, and the lock that says no other gateway has
/// its door at the same place.
pub struct OperatorDoor {
    listener: UnixListener,
    _only_gateway_at_this_door: File,
}

/// Opens the door at `path`.
///
/// Refused: a folder that anyone but its owner can enter, or that someone
/// else could put another folder in place of; a place where another gateway
/// has its door; a place taken by anything that is not a socket; and a
/// socket that something still answers at. A socket left behind by a
/// gateway that has stopped is replaced.
pub fn open(path: &Path) -> Result<OperatorDoor, String> {
    let name = path
        .file_name()
        .ok_or_else(|| format!("--operator-door {} does not name a socket", path.display()))?;
    let folder = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let folder = fs::canonicalize(folder).map_err(|error| {
        format!(
            "the operator door's folder {} cannot be found: {error}",
            folder.display()
        )
    })?;
    let mode = fs::metadata(&folder)
        .map_err(|error| {
            format!(
                "the operator door's folder {} cannot be read: {error}",
                folder.display()
            )
        })?
        .permissions()
        .mode();
    if mode & 0o077 != 0 {
        return Err(format!(
            "the operator door's folder {0} can be entered by others on this machine; run: chmod 700 {0}",
            folder.display()
        ));
    }
    let door = folder.join(name);
    let place = door.display();
    private_path::only_this_account_can_change(&door)?;

    let mut lock_path = door.clone().into_os_string();
    lock_path.push(".lock");
    let only_gateway_at_this_door = match lock_file::take(&PathBuf::from(lock_path)) {
        Ok(lock) => lock,
        Err(NotLocked::HeldByAnother) => {
            return Err(format!(
                "another gateway already has its operator door at {place}"
            ));
        }
        Err(NotLocked::Unusable(why)) => return Err(why),
    };
    // With the lock held, a socket at this place belongs to no running
    // gateway. It is removed only if nothing answers at it: then it was
    // left by a program that has stopped. A socket that some other program
    // is listening at is not ours to remove, and nothing else is either.
    match fs::symlink_metadata(&door) {
        Ok(found) if found.file_type().is_socket() => {
            match UnixStream::connect(&door) {
                Err(error) if error.kind() == ErrorKind::ConnectionRefused => {}
                Ok(_) => {
                    return Err(format!(
                        "another program is listening at {place}; the operator door will not take its place"
                    ));
                }
                Err(error) => {
                    return Err(format!(
                        "it cannot be told whether the socket at {place} is still in use: {error}"
                    ));
                }
            }
            fs::remove_file(&door)
                .map_err(|error| format!("the old socket at {place} cannot be removed: {error}"))?;
        }
        Ok(_) => {
            return Err(format!(
                "{place} is there already and is not a socket; the operator door will not replace it"
            ));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("{place} cannot be read: {error}")),
    }
    let listener = UnixListener::bind(&door).map_err(|error| {
        format!(
            "the operator door cannot be opened at {place}: {error}. \
             A socket's path can be at most 107 bytes long; this one is {} bytes",
            door.as_os_str().len()
        )
    })?;
    fs::set_permissions(&door, fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("the operator door at {place} cannot be made private: {error}"))?;
    Ok(OperatorDoor {
        listener,
        _only_gateway_at_this_door: only_gateway_at_this_door,
    })
}

/// Answers the operator's connections until the process ends. Each
/// connection carries one command and is then closed.
pub fn accept_connections(gateway: Arc<Gateway>, door: OperatorDoor) {
    let open_connections = Arc::new(AtomicUsize::new(0));
    for stream in door.listener.incoming() {
        let Ok(mut stream) = stream else {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        if open_connections.fetch_add(1, Ordering::SeqCst) >= MOST_CONNECTIONS {
            open_connections.fetch_sub(1, Ordering::SeqCst);
            // Refused without being read, and told so. The line is short
            // and the connection new, so writing it does not hold this
            // loop up.
            answer(
                &mut stream,
                Err(format!(
                    "the operator door is busy with {MOST_CONNECTIONS} commands, as many as it takes at once; \
                     this one was not read and nothing was done; try again"
                )),
            );
            continue;
        }
        let counted = OneConnection(Arc::clone(&open_connections));
        let gateway = Arc::clone(&gateway);
        let started = std::thread::Builder::new().spawn(move || {
            let _counted = counted;
            handle_connection(&gateway, &mut stream);
        });
        if started.is_err() {
            eprintln!(
                "gateway: an operator's command was dropped: no thread could be started for it"
            );
        }
    }
}

/// Counts one connection for as long as it is being handled.
struct OneConnection(Arc<AtomicUsize>);

impl Drop for OneConnection {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn handle_connection(gateway: &Gateway, stream: &mut UnixStream) {
    let done = read_command(stream).and_then(|command| carry_out(gateway, &command));
    answer(stream, done);
}

/// Writes the one line that answers a command: what it gave, or why it was
/// not carried out.
fn answer(stream: &mut UnixStream, done: Result<Answered, String>) {
    let reply = match done {
        Ok(mut members) => {
            members.push(("ok", Json::Bool(true)));
            members
        }
        Err(why) => vec![("ok", Json::Bool(false)), ("error", Json::String(why))],
    };
    let reply = Json::Object(
        reply
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    );
    let Ok(mut line) = reply.to_canonical() else {
        return;
    };
    line.push('\n');
    let _ = stream.set_write_timeout(Some(WAIT_FOR_THE_OPERATOR));
    let _ = stream.write_all(line.as_bytes());
}

/// Reads one command: one line of strict JSON, and then the end of the
/// input.
///
/// Everything the operator sends is read before anything is done. So
/// nothing can come after the command and be dropped unread, with whoever
/// sent it none the wiser: a second line refuses the first. The sender says
/// it has finished by closing its side of the connection for sending.
fn read_command(stream: &mut UnixStream) -> Result<Json, String> {
    const NOT_IN_TIME: &str =
        "the command did not arrive in time: send one line, then close the connection for sending";
    let give_up_at = Instant::now()
        .checked_add(WAIT_FOR_THE_OPERATOR)
        .ok_or("the clock cannot be read")?;
    let mut received = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let left = give_up_at
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(NOT_IN_TIME)?;
        stream
            .set_read_timeout(Some(left))
            .map_err(|_| "the connection could not be set up")?;
        let read = match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            // An interrupted read says nothing about the connection.
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return Err(NOT_IN_TIME.to_owned()),
        };
        received.extend_from_slice(chunk.get(..read).unwrap_or_default());
        if received.len() > LONGEST_COMMAND {
            return Err("the command is too long".to_owned());
        }
    }
    let line = received.strip_suffix(b"\n").unwrap_or(&received);
    if line.contains(&b'\n') {
        return Err(
            "one command for each connection: something came after the command's line".to_owned(),
        );
    }
    Json::parse(line)
        .map_err(|not_json| format!("the command is not strict JSON: {}", not_json.reason))
}

/// What a command answers with, beyond "ok".
type Answered = Vec<(&'static str, Json)>;

const QUEUE_UNUSABLE: &str =
    "the approval queue cannot be used after an earlier fault in the gateway; restart the gateway";

/// Carries out one command. This is the only place the operator's actions
/// are called from, and the only place an [`AtTheOperatorDoor`] is made.
fn carry_out(gateway: &Gateway, command: &Json) -> Result<Answered, String> {
    let operator = AtTheOperatorDoor(());
    let members = command
        .as_object()
        .ok_or("a command must be a JSON object")?;
    let name = members
        .get("command")
        .and_then(Json::as_str)
        .ok_or("a command must name itself in \"command\"")?;
    // The members a command must have, and those it may have. Any other
    // member refuses the command: a misspelt option must not be dropped
    // silently.
    let (required, optional): (&[&str], &[&str]) = match name {
        "new_session" => (&["tenant", "policy", "lifetime_seconds"], &[]),
        "end_session" => (&["session"], &[]),
        "approvals" | "agent_door" | "model_door" => (&[], &[]),
        "approve" | "deny" => (&["approval"], &[]),
        "resolve" => (&["operation", "effect"], &["answer"]),
        "record_events" => (&["session", "source", "events"], &[]),
        _ => return Err("there is no such command".to_owned()),
    };
    if let Some(unknown) = members.keys().find(|key| {
        *key != "command" && !required.contains(&key.as_str()) && !optional.contains(&key.as_str())
    }) {
        return Err(format!("`{unknown}` is not part of the command {name}"));
    }
    if let Some(missing) = required.iter().find(|key| !members.contains_key(**key)) {
        return Err(format!("the command {name} needs `{missing}`"));
    }
    let text = |key: &str| -> Result<&str, String> {
        members
            .get(key)
            .and_then(Json::as_str)
            .ok_or_else(|| format!("`{key}` must be a string"))
    };

    match name {
        "new_session" => {
            let Some(Json::Integer(lifetime_seconds)) = members.get("lifetime_seconds") else {
                return Err("`lifetime_seconds` must be a whole number".to_owned());
            };
            new_session(
                gateway,
                &operator,
                text("tenant")?,
                text("policy")?,
                *lifetime_seconds,
            )
        }
        "end_session" => end_session(gateway, &operator, text("session")?),
        "approvals" => gateway
            .approvals
            .shown_to_the_operator(&operator)
            .map(|requests| vec![("requests", Json::Array(requests))])
            .ok_or_else(|| QUEUE_UNUSABLE.to_owned()),
        // Whoever starts a sandbox asks here where the agent door is, and
        // points the sandbox at that address. The answer comes from the
        // gateway that holds the door, over a socket nobody else can stand
        // behind.
        "agent_door" => Ok(vec![(
            "address",
            Json::string(&gateway.agent_door.to_string()),
        )]),
        // And where the model door is, for the same reason. A gateway that
        // was started without one says so, and a sandbox is then given no
        // way to a model.
        "model_door" => gateway
            .model_door
            .as_ref()
            .map(|door| vec![("address", Json::string(&door.address.to_string()))])
            .ok_or_else(|| "this gateway has no model door".to_owned()),
        "approve" => answer_request(gateway, &operator, text("approval")?, Answer::Yes),
        "deny" => answer_request(gateway, &operator, text("approval")?, Answer::No),
        "resolve" => {
            let answer = match members.get("answer") {
                None => "",
                Some(_) => text("answer")?,
            };
            resolve(gateway, text("operation")?, text("effect")?, answer)
        }
        "record_events" => {
            let Some(Json::Array(events)) = members.get("events") else {
                return Err("`events` must be an array".to_owned());
            };
            record_events(
                gateway,
                &operator,
                text("session")?,
                text("source")?,
                events,
            )
        }
        _ => Err("there is no such command".to_owned()),
    }
}

/// Makes a session under one of the operator's policies. Its token is in
/// the answer, this once. Only the token's hash is stored. Whoever starts
/// the sandbox hands the token to the sandbox runtime, which attaches it at
/// the sandbox's edge; the agent never holds it (`docs/decisions/0003`).
fn new_session(
    gateway: &Gateway,
    operator: &AtTheOperatorDoor,
    tenant: &str,
    policy: &str,
    lifetime_seconds: i64,
) -> Result<Answered, String> {
    let tenant = Tenant::new(tenant).ok_or(
        "the tenant must be a lowercase letter or digit followed by lowercase letters, digits, _ or -",
    )?;
    // A session under a policy that does not exist could do nothing at
    // all. Refusing it here tells the operator at once.
    let policy = PolicyName::new(policy)
        .filter(|policy| gateway.policies.named(policy).is_some())
        .ok_or("the policy file holds no policy of that name")?;
    if !(1..=604_800).contains(&lifetime_seconds) {
        return Err("the lifetime must be from 1 to 604800 seconds, which is one week".to_owned());
    }
    let now = clock::now().ok_or("the clock cannot be read")?;
    let expires_at = lifetime_seconds
        .checked_mul(1000)
        .and_then(|lifetime| now.millis().checked_add(lifetime))
        .map(Timestamp::from_millis)
        .ok_or("the session's end cannot be worked out")?;

    let name = random::bytes::<16>().map_err(|_| "no random bytes for the session's name")?;
    let token = random::bytes::<32>().map_err(|_| "no random bytes for the session token")?;
    let token = Secret::new(hex::encode(&token));
    let session = Session {
        id: SessionId::new(&hex::encode(&name)).ok_or("the session's name could not be made")?,
        tenant,
        policy,
        expires_at,
        ended: false,
        flagged: false,
    };
    let token_hash = TokenHash::of(&token).ok_or("the session token could not be made")?;
    gateway
        .with_store_as_operator(operator, |store| {
            store.add_session(&session, &token_hash, now)
        })
        .ok_or("the session could not be stored; the gateway's log says why")?;
    Ok(vec![
        ("session", Json::string(session.id.as_str())),
        ("token", Json::string(token.expose())),
    ])
}

/// Ends a session before its time. From the moment this answers, the
/// session's token is not valid and no intent is written for the session.
/// A call whose intent was written before is carried through. The session's
/// requests for approval are removed.
fn end_session(
    gateway: &Gateway,
    operator: &AtTheOperatorDoor,
    session: &str,
) -> Result<Answered, String> {
    let session = SessionId::new(session)
        .ok_or("the session must be given by its name: 32 hexadecimal characters")?;
    let now = clock::now().ok_or("the clock cannot be read")?;
    // The store first, the queue second. A call that is about to open a
    // request looks at the session in the store with the queue in hand
    // (`approval_queue.rs`), so no request of an ended session outlasts
    // this function.
    let ended = gateway
        .with_store_as_operator(operator, |store| store.end_session(&session, now))
        .ok_or("the session could not be ended; the gateway's log says why")?;
    if !ended {
        return Err(
            "no session of that name is there to end: there is none, or it was ended before"
                .to_owned(),
        );
    }
    gateway
        .approvals
        .drop_those_of(operator, &session)
        .ok_or("the session is ended, but its requests for approval could not be removed: the approval queue cannot be used")?;
    Ok(Vec::new())
}

/// Records the operator's yes or no to one request for approval.
fn answer_request(
    gateway: &Gateway,
    operator: &AtTheOperatorDoor,
    approval: &str,
    answer: Answer,
) -> Result<Answered, String> {
    let approval = ApprovalId::new(approval)
        .ok_or("the request must be given by its name: 32 hexadecimal characters")?;
    let answered = gateway
        .approvals
        .answer(operator, &approval, answer, |answered| {
            record::write(
                gateway,
                GatewayEvent::ApprovalAnswered {
                    tenant: answered.tenant.clone(),
                    session: answered.session.clone(),
                    tool: answered.tool.clone(),
                    operation: answered.operation,
                    approval: approval.clone(),
                    answer,
                },
            );
        })
        .ok_or(QUEUE_UNUSABLE)?;
    match answered {
        Ok(()) => Ok(Vec::new()),
        // The queue drops a request when its time runs out, so the two
        // look the same from here.
        Err(NotAnswered::NoSuchRequest | NotAnswered::TimeRanOut) => Err(
            "no request of that name is waiting: it was used, its time ran out, or there never was one"
                .to_owned(),
        ),
        Err(NotAnswered::AlreadyAnswered) => {
            Err("that request was answered before, and an answer cannot be changed".to_owned())
        }
    }
}

/// Takes in events that another source hands in for one session: the
/// session runner's own, the sandbox runtime's, and what a program in the
/// sandbox said (`docs/decisions/0025`).
///
/// Whoever is at this door says which of the three sources the events are
/// from. The gateway says the rest itself: the time, the tenant, the
/// session, and the standing that source has. It takes only the kinds of
/// event that source may say, and it takes the events all or none. An
/// ended session's events are taken too: its sandbox is taken down, and
/// its log read, after the session is ended.
fn record_events(
    gateway: &Gateway,
    operator: &AtTheOperatorDoor,
    session: &str,
    source: &str,
    events: &[Json],
) -> Result<Answered, String> {
    let session = SessionId::new(session)
        .ok_or("the session must be given by its name: 32 hexadecimal characters")?;
    let source = Source::from_name(source)
        .filter(|source| *source != Source::Gateway)
        .ok_or(
            "the source must be \"session_runner\", \"sandbox_runtime\" or \"sandbox_program\"",
        )?;
    if events.is_empty() {
        return Err("`events` holds no event".to_owned());
    }
    let now = clock::now().ok_or("the clock cannot be read")?;
    let session = gateway
        .with_store_as_operator(operator, |store| store.session_named(&session))
        .ok_or("the session could not be looked up; the gateway's log says why")?
        .ok_or("there is no session of that name")?;
    let mut stamped = Vec::with_capacity(events.len());
    for (position, event) in events.iter().enumerate() {
        let event = record::stamped(event, &session, source, now).map_err(|why| {
            format!(
                "event {} of {} is not taken: {why}",
                position.saturating_add(1),
                events.len()
            )
        })?;
        stamped.push(event);
    }
    let taken = gateway
        .with_store_as_operator(operator, |store| {
            store.record_handed_in(&session.id, source, &stamped)
        })
        .ok_or("the events could not be stored; the gateway's log says why")?;
    match taken {
        Ok(()) => Ok(vec![(
            "recorded",
            Json::Integer(i64::try_from(stamped.len()).unwrap_or(i64::MAX)),
        )]),
        Err(NotTaken::CountDoesNotGoUp { last }) => Err(format!(
            "the numbers of a source's events must go up, and the last one recorded for this session is {last}"
        )),
        Err(NotTaken::Full { most }) => Err(format!(
            "the record takes {most} events of this source for one session, and these would be more"
        )),
    }
}

/// Settles an unresolved operation on the operator's word.
///
/// "It happened" makes the operation done, and `answer` is what the same
/// call is told from then on. "It did not happen" gives leave for one more
/// attempt: it is the operator's own promise that the earlier attempt had
/// no effect and never will, which the gateway cannot check.
fn resolve(
    gateway: &Gateway,
    operation: &str,
    effect: &str,
    answer: &str,
) -> Result<Answered, String> {
    let operation = OperationKey::from_hex(operation)
        .ok_or("the operation must be given by its key: 64 hexadecimal characters")?;
    let effect =
        Effect::from_name(effect).ok_or("the effect must be \"happened\" or \"did_not_happen\"")?;
    if answer.chars().count() > LONGEST_ANSWER {
        return Err("the answer is too long".to_owned());
    }
    // No call may be handling the operation while it is settled.
    let _turn = gateway
        .in_flight
        .wait_for_turn(&operation, WAIT_FOR_A_CALL_TO_END)
        .ok_or("a call for that operation is being handled; try again when it has ended")?;
    let now = clock::now().ok_or("the clock cannot be read")?;
    let settled = gateway
        .with_store(|store| -> Result<Result<(), &'static str>, LedgerError> {
            match ledger::search(store, &operation)? {
                Found::Unresolved(open) => {
                    ledger::record_resolution(store, open, effect, answer, SettledBy::Operator, now)
                        .map(Ok)
                }
                Found::Done { .. } | Found::Failed { .. } => {
                    Ok(Err("that operation is settled already"))
                }
                Found::Clear(_) => Ok(Err(
                    "the ledger holds no attempt of that operation that is waiting to be settled",
                )),
            }
        })
        .ok_or("the ledger could not be used; the gateway's log says why")?;
    settled?;
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A private folder for one test's door, removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Result<Scratch, std::io::Error> {
            let folder =
                std::env::temp_dir().join(format!("platform-door-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir(&folder)?;
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))?;
            Ok(Scratch(folder))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn refusal(opened: Result<OperatorDoor, String>) -> String {
        opened.err().unwrap_or_default()
    }

    #[test]
    fn the_door_is_a_socket_that_only_its_owner_can_use() -> TestResult {
        let scratch = Scratch::new("private")?;
        let path = scratch.0.join("operator.sock");
        let _door = open(&path)?;
        let found = fs::symlink_metadata(&path)?;
        assert!(found.file_type().is_socket());
        assert_eq!(found.permissions().mode() & 0o777, 0o600);
        Ok(())
    }

    #[test]
    fn a_folder_that_others_can_enter_is_refused() -> TestResult {
        let scratch = Scratch::new("open-folder")?;
        let path = scratch.0.join("operator.sock");
        for mode in [0o755, 0o750, 0o701, 0o770] {
            fs::set_permissions(&scratch.0, fs::Permissions::from_mode(mode))?;
            let why = refusal(open(&path));
            assert!(why.contains("chmod 700"), "mode {mode:o}: {why}");
            assert!(!path.exists(), "a socket was made with mode {mode:o}");
        }
        Ok(())
    }

    #[test]
    fn one_gateway_at_one_door_and_a_leftover_socket_is_replaced() -> TestResult {
        let scratch = Scratch::new("one-gateway")?;
        let path = scratch.0.join("operator.sock");
        let first = open(&path)?;
        assert!(refusal(open(&path)).contains("another gateway"));
        // The first is still reachable: the second did not remove its socket.
        assert!(UnixStream::connect(&path).is_ok());

        // A gateway that stops leaves its socket behind. The next one
        // replaces it.
        drop(first);
        assert!(path.exists());
        assert!(UnixStream::connect(&path).is_err());
        let _second = open(&path)?;
        assert!(UnixStream::connect(&path).is_ok());
        Ok(())
    }

    #[test]
    fn something_else_at_the_doors_place_is_not_replaced() -> TestResult {
        let scratch = Scratch::new("not-a-socket")?;
        let path = scratch.0.join("operator.sock");
        fs::write(&path, "the operator's notes")?;
        assert!(refusal(open(&path)).contains("is not a socket"));
        assert_eq!(fs::read_to_string(&path)?, "the operator's notes");

        // A link is not followed to whatever it points at.
        let target = scratch.0.join("elsewhere.sock");
        let _elsewhere = UnixListener::bind(&target)?;
        let link = scratch.0.join("link.sock");
        std::os::unix::fs::symlink(&target, &link)?;
        assert!(refusal(open(&link)).contains("is a link"));
        assert!(target.exists());
        Ok(())
    }

    #[test]
    fn a_socket_that_another_program_listens_at_is_not_replaced() -> TestResult {
        let scratch = Scratch::new("in-use")?;
        let path = scratch.0.join("operator.sock");
        let theirs = UnixListener::bind(&path)?;
        assert!(refusal(open(&path)).contains("another program is listening"));
        // It is still theirs: a connection made now arrives at their listener.
        theirs.set_nonblocking(true)?;
        while theirs.accept().is_ok() {}
        let _connection = UnixStream::connect(&path)?;
        assert!(theirs.accept().is_ok());
        Ok(())
    }

    #[test]
    fn a_door_whose_folder_could_be_swapped_by_others_is_refused() -> TestResult {
        // The door's own folder is private, and the folder above it is
        // open to all: someone else could put another folder in its place.
        let scratch = Scratch::new("swappable")?;
        let inner = scratch.0.join("door");
        fs::create_dir(&inner)?;
        fs::set_permissions(&inner, fs::Permissions::from_mode(0o700))?;
        fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o777))?;
        let why = refusal(open(&inner.join("operator.sock")));
        fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o700))?;
        assert!(why.contains("can be changed by others"), "{why}");
        Ok(())
    }

    #[test]
    fn a_command_is_one_line_of_strict_json_and_not_too_long() -> TestResult {
        let read = |sent: &[u8]| -> Result<Json, String> {
            let (mut here, mut there) = UnixStream::pair().map_err(|error| error.to_string())?;
            here.write_all(sent).map_err(|error| error.to_string())?;
            drop(here);
            read_command(&mut there)
        };
        assert!(read(b"{\"command\":\"approvals\"}\n").is_ok());
        // The end of the connection ends the line as well.
        assert!(read(b"{\"command\":\"approvals\"}").is_ok());
        for not_a_command in [
            &b""[..],
            b"\n",
            // A second line would be dropped unread, so it refuses the first.
            b"{\"command\":\"approvals\"}\n{\"command\":\"deny\"}\n",
            b"{\"command\":\"approvals\"}\n\n",
            b"approvals\n",
            b"{\"command\":\"approvals\",\"command\":\"deny\"}\n",
            b"{\"command\":\"approvals\"} extra\n",
        ] {
            assert!(
                read(not_a_command).is_err(),
                "read: {}",
                String::from_utf8_lossy(not_a_command)
            );
        }
        // The longest command there may be, to the byte, and one byte more.
        let padded = |length: usize| {
            let mut command = b"{\"command\":\"approvals\"".to_vec();
            command.resize(length.saturating_sub(2), b' ');
            command.extend_from_slice(b"}\n");
            command
        };
        assert!(read(&padded(LONGEST_COMMAND)).is_ok());
        assert_eq!(
            read(&padded(LONGEST_COMMAND.saturating_add(1))),
            Err("the command is too long".to_owned())
        );
        Ok(())
    }

    #[test]
    fn a_second_line_that_arrives_later_still_refuses_the_first() -> TestResult {
        let (mut here, mut there) = UnixStream::pair()?;
        let sender = std::thread::spawn(move || {
            let _ = here.write_all(b"{\"command\":\"approvals\"}\n");
            std::thread::sleep(Duration::from_millis(200));
            let _ = here.write_all(b"{\"command\":\"deny\"}\n");
        });
        let read = read_command(&mut there);
        sender.join().map_err(|_| "the sender's thread failed")?;
        assert!(
            read.is_err_and(|why| why.contains("something came after")),
            "the first line was taken as the command"
        );
        Ok(())
    }
}
