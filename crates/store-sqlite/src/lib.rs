//! Durable storage for the ledger, the record, the sessions and the memos:
//! one SQLite file.
//!
//! This package implements the storage interfaces that `core` defines.
//! It decides nothing. What it must get right is what `core` relies on:
//!
//! - **Durable means durable.** `append` returns only after SQLite has
//!   flushed the entry to disk (write-ahead log, `synchronous = FULL`).
//! - **Entries and events are only added.** The database itself refuses to
//!   change or delete a row of the ledger or of the record.
//! - **A ledger entry and the event that reports it are one transaction,**
//!   and so are a session and the event that says it was made or ended.
//!   The record therefore knows of every ledger entry (`docs/decisions/0024`).
//! - **One intent and one settlement per attempt.** A unique index refuses a
//!   second intent, or a second receipt or resolution, for the same
//!   operation and attempt, whoever tries.
//! - **A read that was counted stays counted.** The count of a session's
//!   reads of a tool is a row for each, and the database itself refuses to
//!   change or delete one.
//! - **A call that was counted stays counted.** The count of all of a
//!   session's tool calls only ever goes up by one, and the database itself
//!   refuses anything else. The call that reaches the session's cap and
//!   the event that says so are one transaction.
//! - **Memos are only added.** The database itself refuses to change or
//!   delete one, so the newest memo under a name is the last one written.
//! - **A model call reserves its room before it is sent on.** What a
//!   session's model calls have used is read, the room is looked for and
//!   the reservation is added in one transaction. What a call is counted
//!   as afterwards is a second row, added with the event that tells of
//!   the call's end, and the database itself refuses to change or delete
//!   either row, or to count a call that reserved nothing.
//! - **Each entry is chained to the one before** with the hash `core`
//!   computes, and each event to the event before it.
//! - **The layout is checked when the file is opened.** A file whose tables,
//!   indexes or triggers differ from the ones laid out here is refused.
//!
//! See `docs/decisions/0004`.

mod filesystem;

use std::fs;
use std::ops::ControlFlow;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use platform_core::approval::ApprovalId;
use platform_core::ledger::{
    Attempt, ChainedEntry, Effect, Entry, EntryHash, EntryKind, SettledBy, hash_entry,
};
use platform_core::memory::{Memo, MemoName};
use platform_core::model_call::{
    self, Counted, Ended, ModelCallAsked, ModelCallNumber, ModelCaps, ModelUse, NoRoom, Reservation,
};
use platform_core::operation::{OperationKey, Scope};
use platform_core::policy::PolicyName;
use platform_core::record::event::of_ledger_entry;
use platform_core::record::{
    Event, EventHash, GatewayEvent, NotTaken, Said, Source, StoredEvent, hash_event,
    may_be_handed_in,
};
use platform_core::session::{Session, SessionId, Tenant, TokenHash};
use platform_core::storage::{
    CallCounted, CallStorage, FlagStorage, LedgerStorage, MemoStorage, ModelCallStorage,
    ReadStorage, RecordStorage, SessionStorage, StorageError,
};
use platform_core::time::Timestamp;
use platform_core::tool_contract::ToolName;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

/// The layout of the tables below. Stored in the file, and checked when it is opened.
const LAYOUT_VERSION: i64 = 7;

const TABLES: &str = "
CREATE TABLE ledger (
    sequence      INTEGER PRIMARY KEY,  -- the entry's place: 1, 2, 3, ...
    previous_hash BLOB NOT NULL,        -- the hash of the entry before
    hash          BLOB NOT NULL,        -- the hash of this entry
    operation     BLOB NOT NULL,        -- the operation key
    attempt       INTEGER NOT NULL,
    at            INTEGER NOT NULL,     -- milliseconds since 1970
    kind          TEXT NOT NULL CHECK (kind IN ('intent', 'receipt', 'resolution')),
    tenant        TEXT,                 -- intents only, with the next five
    session       TEXT,
    tool          TEXT,
    arguments     TEXT,
    scope         TEXT,                 -- 'session' or 'tenant'
    approval      TEXT,                 -- the approval used, if policy asked for one
    effect        TEXT,                 -- receipts and resolutions only, with the next one
    answer        TEXT,
    settled_by    TEXT                  -- resolutions only: 'verifying' or 'operator'
) STRICT;

-- An attempt has one intent, and at most one entry that settles it.
CREATE UNIQUE INDEX one_intent_and_one_settlement_per_attempt
    ON ledger (operation, attempt, (kind = 'intent'));

-- The intents written for one session: where the search for what a session
-- has used up of its caps begins.
CREATE INDEX intents_of_a_session ON ledger (session) WHERE kind = 'intent';

-- Entries are only ever added.
CREATE TRIGGER ledger_entries_do_not_change BEFORE UPDATE ON ledger
    BEGIN SELECT RAISE(ABORT, 'a ledger entry cannot be changed'); END;
CREATE TRIGGER ledger_entries_are_not_deleted BEFORE DELETE ON ledger
    BEGIN SELECT RAISE(ABORT, 'a ledger entry cannot be deleted'); END;

-- One row for each read that was counted against a cap on a session's
-- calls of a tool that only reads, and for each call of one of the
-- gateway's own tools, which is counted as a read of that tool. The ledger
-- holds nothing of either.
CREATE TABLE reads (
    sequence INTEGER PRIMARY KEY,
    session  TEXT NOT NULL,
    tool     TEXT NOT NULL,
    at       INTEGER NOT NULL           -- when it was counted, which is before it was asked for
) STRICT;

CREATE INDEX reads_of_a_session ON reads (session, tool);

-- A read that was counted stays counted.
CREATE TRIGGER counted_reads_do_not_change BEFORE UPDATE ON reads
    BEGIN SELECT RAISE(ABORT, 'a counted read cannot be changed'); END;
CREATE TRIGGER counted_reads_are_not_deleted BEFORE DELETE ON reads
    BEGIN SELECT RAISE(ABORT, 'a counted read cannot be deleted'); END;

CREATE TABLE sessions (
    token_hash BLOB PRIMARY KEY,        -- SHA-256 of the session token; the token itself is never stored
    session    TEXT NOT NULL UNIQUE,
    tenant     TEXT NOT NULL,
    policy     TEXT NOT NULL,           -- the name of the policy the session is under
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    ended_at   INTEGER,                 -- when the operator ended it, if they did
    flagged_at INTEGER,                 -- when it was first handed untrusted content, if it was
    flagged_after INTEGER,              -- the ledger's last place at that moment; 0 if it was empty
    calls      INTEGER NOT NULL DEFAULT 0,  -- the tool calls it has made, whatever became of them
    CHECK ((flagged_at IS NULL) = (flagged_after IS NULL)),
    CHECK (calls >= 0)
) STRICT, WITHOUT ROWID;

-- A call that was counted stays counted: the count goes up by one, or not at all.
CREATE TRIGGER counted_calls_stay_counted BEFORE UPDATE OF calls ON sessions
    WHEN NEW.calls <> OLD.calls + 1
    BEGIN SELECT RAISE(ABORT, 'a count of calls only goes up by one'); END;

-- A session that was flagged stays flagged, and as of the same moment.
CREATE TRIGGER a_flag_is_not_lifted BEFORE UPDATE OF flagged_at, flagged_after ON sessions
    WHEN OLD.flagged_at IS NOT NULL
    BEGIN SELECT RAISE(ABORT, 'a session that was flagged stays flagged'); END;
-- A session's row is written once and is never deleted, so a flag cannot be
-- lifted by writing the row anew either. The second guard is there for
-- INSERT OR REPLACE, which takes a row away without a delete being seen.
CREATE TRIGGER sessions_are_not_deleted BEFORE DELETE ON sessions
    BEGIN SELECT RAISE(ABORT, 'a session cannot be deleted'); END;
CREATE TRIGGER a_session_is_written_once BEFORE INSERT ON sessions
    WHEN EXISTS (SELECT 1 FROM sessions WHERE session = NEW.session OR token_hash = NEW.token_hash)
    BEGIN SELECT RAISE(ABORT, 'a session is written once'); END;

-- What sessions asked the gateway to remember for their tenant. Writing
-- under a name that is taken adds a row: the newest under a name is the
-- one that counts, and no older one is ever served again.
CREATE TABLE memos (
    sequence    INTEGER PRIMARY KEY,
    tenant      TEXT NOT NULL,
    name        TEXT NOT NULL,
    text        TEXT NOT NULL,
    written_by  TEXT NOT NULL,          -- the session that asked
    written_at  INTEGER NOT NULL,
    fresh_until INTEGER NOT NULL        -- the first moment at which it is no longer served
) STRICT;

CREATE INDEX memos_of_a_tenant ON memos (tenant, name, sequence);

-- Memos are only ever added.
CREATE TRIGGER memos_do_not_change BEFORE UPDATE ON memos
    BEGIN SELECT RAISE(ABORT, 'a memo cannot be changed'); END;
CREATE TRIGGER memos_are_not_deleted BEFORE DELETE ON memos
    BEGIN SELECT RAISE(ABORT, 'a memo cannot be deleted'); END;

-- What sessions' model calls reserved, and what they were counted as
-- (invariant 20). A call adds a row when room is reserved for it, which is
-- before it is sent on, and one more when it is counted. A call with no
-- second row stands at its reservation: the most it can have used.
CREATE TABLE model_calls (
    sequence   INTEGER PRIMARY KEY,
    session    TEXT NOT NULL,
    call       INTEGER NOT NULL CHECK (call >= 1),  -- 1 for the session's first
    kind       TEXT NOT NULL CHECK (kind IN ('reserved', 'counted')),
    model      TEXT NOT NULL,
    tokens_out INTEGER NOT NULL CHECK (tokens_out >= 0),
    tokens_in  INTEGER NOT NULL CHECK (tokens_in >= 0),
    at         INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX one_reservation_and_one_count_for_a_model_call
    ON model_calls (session, call, kind);

-- What was reserved or counted stays so.
CREATE TRIGGER model_calls_do_not_change BEFORE UPDATE ON model_calls
    BEGIN SELECT RAISE(ABORT, 'a row of a model call cannot be changed'); END;
CREATE TRIGGER model_calls_are_not_deleted BEFORE DELETE ON model_calls
    BEGIN SELECT RAISE(ABORT, 'a row of a model call cannot be deleted'); END;
-- Only a call that reserved its room can be counted.
CREATE TRIGGER a_model_call_is_counted_after_it_reserved BEFORE INSERT ON model_calls
    WHEN NEW.kind = 'counted' AND NOT EXISTS (
        SELECT 1 FROM model_calls
        WHERE session = NEW.session AND call = NEW.call AND kind = 'reserved')
    BEGIN SELECT RAISE(ABORT, 'a model call that reserved nothing cannot be counted'); END;

CREATE TABLE events (
    sequence      INTEGER PRIMARY KEY,  -- the event's place: 1, 2, 3, ...
    previous_hash BLOB NOT NULL,        -- the hash of the event before
    hash          BLOB NOT NULL,        -- the hash of this event
    session       TEXT,                 -- the session the event is about, if it is about one
    source        TEXT NOT NULL,        -- who says it
    number        INTEGER,              -- the source's own count for the session; the gateway's events have none
    content       TEXT NOT NULL         -- the event itself, in canonical form
) STRICT;

-- A session's events, and how far each source has counted in them.
CREATE INDEX events_of_a_session ON events (session, source, number);

-- Events are only ever added.
CREATE TRIGGER events_do_not_change BEFORE UPDATE ON events
    BEGIN SELECT RAISE(ABORT, 'an event cannot be changed'); END;
CREATE TRIGGER events_are_not_deleted BEFORE DELETE ON events
    BEGIN SELECT RAISE(ABORT, 'an event cannot be deleted'); END;
";

/// What a store's file is laid out as: each table, index and trigger, with
/// the text that made it.
fn layout_of(connection: &Connection) -> rusqlite::Result<Vec<(String, String, Option<String>)>> {
    connection
        .prepare("SELECT type, name, sql FROM sqlite_schema ORDER BY type, name")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect()
}

const ENTRY_COLUMNS: &str = "operation, attempt, at, kind, tenant, session, tool, arguments, scope, approval, effect, answer, settled_by";

const SESSION_COLUMNS: &str = "session, tenant, policy, expires_at, ended_at, flagged_at";

/// One row of `sessions`, column by column as `SESSION_COLUMNS` names them.
type StoredSession = (String, String, String, i64, Option<i64>, Option<i64>);

/// A session that was flagged as handed untrusted content, as the store
/// holds it: what `check-gate` reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flagged {
    pub session: SessionId,
    /// The policy the session is under.
    pub policy: PolicyName,
    /// How many entries the ledger held when the session was flagged. An
    /// intent at a later place was written for a flagged session.
    pub ledger_entries_then: u64,
}

/// One open store. It is the only writer of its file inside this process.
pub struct Store {
    connection: Connection,
}

/// Where the store's file really is: an absolute path, with every link in
/// its folder followed. A path that is itself a link is refused. So one
/// store has one name however it is reached, and a lock taken beside that
/// name is the same lock for everyone. A second hard link to the file is
/// not detected.
pub fn real_location(path: &Path) -> Result<PathBuf, StorageError> {
    let name = path.file_name().ok_or_else(|| StorageError {
        what: format!("{} does not name a file", path.display()),
    })?;
    let folder = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let location = fs::canonicalize(folder)
        .map_err(|error| failed("finding the store's folder", &error))?
        .join(name);
    if fs::symlink_metadata(&location).is_ok_and(|found| found.file_type().is_symlink()) {
        return Err(StorageError {
            what: format!(
                "{} is a link; give the path of the store's own file",
                location.display()
            ),
        });
    }
    Ok(location)
}

impl Store {
    /// Opens the store at `path`, creating it if it is not there.
    ///
    /// `wait_for_lock` is how long one read or one write waits when another
    /// program holds the file, before it fails.
    ///
    /// Refused: a path that is a link; a folder on a filesystem that is not
    /// on the short list of those known to keep a durable write; a file that
    /// anyone but its owner can read or write; and a file laid out by a
    /// different version of this package.
    pub fn open(path: &Path, wait_for_lock: Duration) -> Result<Store, StorageError> {
        let path = &real_location(path)?;
        let folder = path.parent().unwrap_or(Path::new("/"));
        let mount_table = fs::read_to_string("/proc/self/mountinfo")
            .map_err(|error| failed("reading the mount table", &error))?;
        if let Some(why) = filesystem::why_refused(folder, &mount_table) {
            return Err(StorageError {
                what: format!("the store cannot live in {}: {why}", folder.display()),
            });
        }

        // The file is created readable by its owner alone. SQLite gives the
        // files it keeps beside it the same permissions.
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
            .map_err(|error| failed("creating the store's file", &error))?;
        // A file that was already there keeps the permissions it had, so
        // they are checked: the store holds every tool call's arguments, and
        // whoever can write to it can make a session.
        for beside in ["", "-wal", "-shm"] {
            let mut name = path.as_os_str().to_owned();
            name.push(beside);
            let file = PathBuf::from(name);
            let Ok(found) = fs::metadata(&file) else {
                continue;
            };
            if found.permissions().mode() & 0o077 != 0 {
                return Err(StorageError {
                    what: format!(
                        "{0} can be read or written by others on this machine; run: chmod 600 {0}",
                        file.display()
                    ),
                });
            }
        }

        // The path is absolute, so SQLite reads it as a file's name and
        // never as an address with options of its own.
        let mut connection =
            Connection::open(path).map_err(|error| failed("opening the store", &error))?;
        connection
            .busy_timeout(wait_for_lock)
            .map_err(|error| failed("setting the wait for a lock", &error))?;
        let mode: String = connection
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(|error| failed("switching on the write-ahead log", &error))?;
        if mode != "wal" {
            return Err(StorageError {
                what: format!(
                    "the write-ahead log could not be switched on (the mode is `{mode}`)"
                ),
            });
        }
        connection
            .execute_batch("PRAGMA synchronous = FULL; PRAGMA trusted_schema = OFF;")
            .map_err(|error| failed("setting up the store", &error))?;

        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|error| failed("reading the store's layout version", &error))?;
        let tables: i64 = connection
            .query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))
            .map_err(|error| failed("reading the store's tables", &error))?;
        match (version, tables) {
            (0, 0) => {
                let setup = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|error| failed("starting to lay out the store", &error))?;
                setup
                    .execute_batch(TABLES)
                    .and_then(|()| setup.pragma_update(None, "user_version", LAYOUT_VERSION))
                    .and_then(|()| setup.commit())
                    .map_err(|error| failed("laying out the store", &error))?;
            }
            (LAYOUT_VERSION, _) => {}
            _ => {
                return Err(StorageError {
                    what: format!(
                        "the file is not a store this version can use (layout version {version}, expected {LAYOUT_VERSION})"
                    ),
                });
            }
        }

        // The layout must be exactly the one above: the six tables, the
        // six indexes and the fifteen triggers, with nothing dropped, altered
        // or added. The guards against changing an entry are part of the
        // layout, and a trigger added by someone else could rewrite entries
        // as they are written. A file that differs is refused.
        let expected = Connection::open_in_memory()
            .and_then(|fresh| {
                fresh.execute_batch(TABLES)?;
                layout_of(&fresh)
            })
            .map_err(|error| failed("working out the store's layout", &error))?;
        let found =
            layout_of(&connection).map_err(|error| failed("reading the store's layout", &error))?;
        if found != expected {
            return Err(StorageError {
                what:
                    "the store's tables, indexes or triggers are not the ones this version lays out: \
                       something else has changed the file"
                        .to_owned(),
            });
        }
        Ok(Store { connection })
    }

    /// Adds a session, and the event that says it was made. Only the hash
    /// of its token is stored.
    pub fn add_session(
        &mut self,
        session: &Session,
        token_hash: &TokenHash,
        created_at: Timestamp,
    ) -> Result<(), StorageError> {
        let adding = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| failed("starting to store the session", &error))?;
        adding
            .execute(
                "INSERT INTO sessions (token_hash, session, tenant, policy, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    token_hash.as_bytes().as_slice(),
                    session.id.as_str(),
                    session.tenant.as_str(),
                    session.policy.as_str(),
                    created_at.millis(),
                    session.expires_at.millis()
                ],
            )
            .map_err(|error| failed("storing the session", &error))?;
        add_event(
            &adding,
            &by_the_gateway(
                created_at,
                GatewayEvent::SessionMade {
                    tenant: session.tenant.clone(),
                    session: session.id.clone(),
                    policy: session.policy.clone(),
                    expires_at: session.expires_at,
                },
            ),
        )?;
        adding
            .commit()
            .map_err(|error| failed("making the session durable", &error))
    }

    /// Marks a session as ended by the operator, and adds the event that
    /// says so. `Ok(false)` if there is no session of that name, or it was
    /// ended before: nothing is written then. A session that has been ended
    /// stays ended.
    pub fn end_session(
        &mut self,
        session: &SessionId,
        at: Timestamp,
    ) -> Result<bool, StorageError> {
        let ending = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| failed("starting to end the session", &error))?;
        let ended = ending
            .execute(
                "UPDATE sessions SET ended_at = ?1 WHERE session = ?2 AND ended_at IS NULL",
                params![at.millis(), session.as_str()],
            )
            .map_err(|error| failed("ending the session", &error))?
            == 1;
        if ended {
            let tenant: String = ending
                .query_row(
                    "SELECT tenant FROM sessions WHERE session = ?1",
                    params![session.as_str()],
                    |row| row.get(0),
                )
                .map_err(|error| failed("reading the session that was ended", &error))?;
            let tenant = Tenant::new(&tenant).ok_or_else(|| StorageError {
                what: "a stored session cannot be read".to_owned(),
            })?;
            add_event(
                &ending,
                &by_the_gateway(
                    at,
                    GatewayEvent::SessionEnded {
                        tenant,
                        session: session.clone(),
                    },
                ),
            )?;
        }
        ending
            .commit()
            .map(|()| ended)
            .map_err(|error| failed("making the session's end durable", &error))
    }

    fn one_session(
        &mut self,
        column: &str,
        value: &dyn rusqlite::ToSql,
    ) -> Result<Option<Session>, StorageError> {
        let stored: Option<StoredSession> = self
            .connection
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE {column} = ?1"),
                params![value],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| failed("looking up a session", &error))?;
        let Some((id, tenant, policy, expires_at, ended_at, flagged_at)) = stored else {
            return Ok(None);
        };
        match (
            SessionId::new(&id),
            Tenant::new(&tenant),
            PolicyName::new(&policy),
        ) {
            (Some(id), Some(tenant), Some(policy)) => Ok(Some(Session {
                id,
                tenant,
                policy,
                expires_at: Timestamp::from_millis(expires_at),
                ended: ended_at.is_some(),
                flagged: flagged_at.is_some(),
            })),
            _ => Err(StorageError {
                what: "a stored session cannot be read".to_owned(),
            }),
        }
    }

    /// Adds events that another source handed in for one session, all of
    /// them or none. `Ok(Err(..))` says why none was taken: the source's
    /// own count did not go up, or the record holds as many of that
    /// source's events as it takes for one session.
    pub fn record_handed_in(
        &mut self,
        session: &SessionId,
        source: Source,
        events: &[Event],
    ) -> Result<Result<(), NotTaken>, StorageError> {
        let numbers: Vec<u64> = events.iter().filter_map(Event::number).collect();
        let all_are_this_sessions = events
            .iter()
            .all(|event| event.source() == source && event.session() == Some(session));
        if numbers.len() != events.len() || !all_are_this_sessions {
            return Err(StorageError {
                what: "events handed in together must be one source's, for one session".to_owned(),
            });
        }
        let adding = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| failed("starting to add events", &error))?;
        let (already, last): (i64, Option<i64>) = adding
            .query_row(
                "SELECT count(*), max(number) FROM events WHERE session = ?1 AND source = ?2",
                params![session.as_str(), source.name()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|error| failed("reading how far a source has counted", &error))?;
        let already = u64::try_from(already).unwrap_or(u64::MAX);
        let last = last.map(|last| u64::try_from(last).unwrap_or(u64::MAX));
        if let Err(not_taken) = may_be_handed_in(source, already, last, &numbers) {
            return Ok(Err(not_taken));
        }
        for event in events {
            add_event(&adding, event)?;
        }
        adding
            .commit()
            .map(Ok)
            .map_err(|error| failed("making events durable", &error))
    }

    /// Hands the record's events to `each`, oldest first, each as it is
    /// stored, until `each` says to stop or there are no more.
    ///
    /// `after` leaves out every event up to and including that place.
    /// With `only`, the events are one session's, together with the events
    /// about no session that were recorded between its first and its last:
    /// that the gateway started, and the requests it rejected.
    pub fn each_event(
        &mut self,
        after: u64,
        only: Option<&SessionId>,
        each: &mut dyn FnMut(StoredEvent) -> ControlFlow<()>,
    ) -> Result<(), StorageError> {
        const COLUMNS: &str = "sequence, previous_hash, hash, session, source, number, content";
        let reading = |error: rusqlite::Error| failed("reading the record", &error);
        let after = i64::try_from(after).unwrap_or(i64::MAX);
        let mut query = match only {
            None => self.connection.prepare(&format!(
                "SELECT {COLUMNS} FROM events WHERE sequence > ?1 ORDER BY sequence"
            )),
            Some(_) => self.connection.prepare(&format!(
                "SELECT {COLUMNS} FROM events WHERE sequence > ?1 AND (session = ?2 OR (session IS NULL \
                 AND sequence > (SELECT min(sequence) FROM events WHERE session = ?2) \
                 AND sequence < (SELECT max(sequence) FROM events WHERE session = ?2))) ORDER BY sequence"
            )),
        }
        .map_err(reading)?;
        let mut rows = match only {
            None => query.query(params![after]),
            Some(session) => query.query(params![after, session.as_str()]),
        }
        .map_err(reading)?;
        while let Some(row) = rows.next().map_err(reading)? {
            let stored = (|| {
                let sequence: i64 = row.get("sequence").ok()?;
                let previous: [u8; 32] = row.get("previous_hash").ok()?;
                let hash: [u8; 32] = row.get("hash").ok()?;
                let number: Option<i64> = row.get("number").ok()?;
                Some(StoredEvent {
                    sequence: u64::try_from(sequence).ok()?,
                    previous: EventHash::from_bytes(previous),
                    hash: EventHash::from_bytes(hash),
                    session: row.get("session").ok()?,
                    source: row.get("source").ok()?,
                    number: match number {
                        None => None,
                        Some(number) => Some(u64::try_from(number).ok()?),
                    },
                    content: row.get("content").ok()?,
                })
            })();
            let stored = stored.ok_or_else(|| StorageError {
                what: "a stored event cannot be read".to_owned(),
            })?;
            if each(stored).is_break() {
                break;
            }
        }
        Ok(())
    }

    /// Runs `read` on the store as it is at one moment. A gateway that is
    /// serving from the same file may write meanwhile, and none of that is
    /// seen: what `read` reads of the ledger and of the record fits
    /// together. Without this, each reading sees the store as it is when
    /// that reading begins, and an entry written between two of them is in
    /// one and not in the other.
    ///
    /// The store keeps a write-ahead log, so this holds no writer up.
    pub fn as_at_one_moment<T>(
        &mut self,
        read: impl FnOnce(&mut Store) -> T,
    ) -> Result<T, StorageError> {
        self.connection
            .execute_batch("BEGIN")
            .map_err(|error| failed("beginning to read the store", &error))?;
        let read = read(self);
        self.connection
            .execute_batch("COMMIT")
            .map_err(|error| failed("ending the reading of the store", &error))?;
        Ok(read)
    }

    /// Every session that was flagged as handed untrusted content, with
    /// the place the ledger had reached then. For checking the gate after
    /// the fact (`check-gate`).
    pub fn flagged_sessions(&mut self) -> Result<Vec<Flagged>, StorageError> {
        let mut query = self
            .connection
            .prepare(
                "SELECT session, policy, flagged_after FROM sessions \
                 WHERE flagged_at IS NOT NULL ORDER BY session",
            )
            .map_err(|error| failed("reading the flagged sessions", &error))?;
        let mut rows = query
            .query([])
            .map_err(|error| failed("reading the flagged sessions", &error))?;
        let mut flagged = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|error| failed("reading the flagged sessions", &error))?
        {
            let stored = (|| {
                let session: String = row.get(0).ok()?;
                let policy: String = row.get(1).ok()?;
                let after: i64 = row.get(2).ok()?;
                Some(Flagged {
                    session: SessionId::new(&session)?,
                    policy: PolicyName::new(&policy)?,
                    ledger_entries_then: u64::try_from(after).ok()?,
                })
            })();
            flagged.push(stored.ok_or_else(|| StorageError {
                what: "a stored session cannot be read".to_owned(),
            })?);
        }
        Ok(flagged)
    }

    /// The whole ledger, oldest entry first, each entry with its place and
    /// its hashes as stored. For checking the chain and for showing the ledger.
    pub fn whole_ledger(&mut self) -> Result<Vec<ChainedEntry>, StorageError> {
        let mut query = self
            .connection
            .prepare(&format!(
                "SELECT sequence, previous_hash, hash, {ENTRY_COLUMNS} FROM ledger ORDER BY sequence"
            ))
            .map_err(|error| failed("reading the ledger", &error))?;
        let mut rows = query
            .query([])
            .map_err(|error| failed("reading the ledger", &error))?;
        let mut entries = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|error| failed("reading the ledger", &error))?
        {
            let stored = (|| {
                let sequence: i64 = row.get("sequence").ok()?;
                let previous: [u8; 32] = row.get("previous_hash").ok()?;
                let hash: [u8; 32] = row.get("hash").ok()?;
                Some(ChainedEntry {
                    sequence: u64::try_from(sequence).ok()?,
                    previous: EntryHash::from_bytes(previous),
                    hash: EntryHash::from_bytes(hash),
                    entry: entry_from(row)?,
                })
            })();
            entries.push(stored.ok_or_else(unreadable_entry)?);
        }
        Ok(entries)
    }
}

impl Store {
    /// The ledger entries that `condition` picks out by one value, oldest
    /// first.
    fn entries_where(
        &mut self,
        condition: &str,
        value: &dyn rusqlite::ToSql,
    ) -> Result<Vec<Entry>, StorageError> {
        let mut query = self
            .connection
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM ledger WHERE {condition} ORDER BY sequence"
            ))
            .map_err(|error| failed("reading the ledger", &error))?;
        let mut rows = query
            .query(params![value])
            .map_err(|error| failed("reading the ledger", &error))?;
        let mut entries = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|error| failed("reading the ledger", &error))?
        {
            entries.push(entry_from(row).ok_or_else(unreadable_entry)?);
        }
        Ok(entries)
    }
}

impl LedgerStorage for Store {
    fn entries_of(&mut self, operation: &OperationKey) -> Result<Vec<Entry>, StorageError> {
        self.entries_where("operation = ?1", &operation.as_bytes().as_slice())
    }

    fn entries_of_session(&mut self, session: &SessionId) -> Result<Vec<Entry>, StorageError> {
        // Whole operations, not the session's own entries alone: a receipt
        // and a resolution do not name a session, and an operation shared
        // across a tenant may hold another session's attempts, which the
        // rules leave out themselves (`core/src/budget.rs`).
        self.entries_where(
            "operation IN (SELECT operation FROM ledger WHERE kind = 'intent' AND session = ?1)",
            &session.as_str(),
        )
    }

    fn append(&mut self, entry: &Entry) -> Result<(), StorageError> {
        // One transaction reads the last entry and adds the next, holding the
        // write lock throughout, so no other writer can slip between the two.
        let adding = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| failed("starting to add a ledger entry", &error))?;
        let last: Option<(i64, [u8; 32])> = adding
            .query_row(
                "SELECT sequence, hash FROM ledger ORDER BY sequence DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| failed("reading the last ledger entry", &error))?;
        let (sequence, previous) = match last {
            None => (1, EntryHash::BEFORE_FIRST),
            Some((sequence, hash)) => (
                sequence.checked_add(1).ok_or_else(|| StorageError {
                    what: "the ledger is full".to_owned(),
                })?,
                EntryHash::from_bytes(hash),
            ),
        };
        let place = u64::try_from(sequence).map_err(|_| StorageError {
            what: "the ledger's last entry has an impossible place".to_owned(),
        })?;
        let hash = hash_entry(&previous, place, entry);

        // The columns an entry of each kind fills. The others stay empty.
        #[derive(Default)]
        struct Columns<'a> {
            tenant: Option<&'a str>,
            session: Option<&'a str>,
            tool: Option<&'a str>,
            arguments: Option<&'a str>,
            scope: Option<&'a str>,
            approval: Option<&'a str>,
            effect: Option<&'a str>,
            answer: Option<&'a str>,
            settled_by: Option<&'a str>,
        }
        let columns = match &entry.kind {
            EntryKind::Intent {
                tenant,
                session,
                tool,
                arguments,
                scope,
                approval,
            } => Columns {
                tenant: Some(tenant.as_str()),
                session: Some(session.as_str()),
                tool: Some(tool.as_str()),
                arguments: Some(arguments.as_str()),
                scope: Some(scope.name()),
                approval: approval.as_ref().map(ApprovalId::as_str),
                ..Columns::default()
            },
            EntryKind::Receipt { effect, answer } => Columns {
                effect: Some(effect.name()),
                answer: Some(answer.as_str()),
                ..Columns::default()
            },
            EntryKind::Resolution {
                effect,
                answer,
                settled_by,
            } => Columns {
                effect: Some(effect.name()),
                answer: Some(answer.as_str()),
                settled_by: Some(settled_by.name()),
                ..Columns::default()
            },
        };
        adding
            .execute(
                &format!(
                    "INSERT INTO ledger (sequence, previous_hash, hash, {ENTRY_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)"
                ),
                params![
                    sequence,
                    previous.as_bytes().as_slice(),
                    hash.as_bytes().as_slice(),
                    entry.operation.as_bytes().as_slice(),
                    entry.attempt.number(),
                    entry.at.millis(),
                    entry.kind.name(),
                    columns.tenant,
                    columns.session,
                    columns.tool,
                    columns.arguments,
                    columns.scope,
                    columns.approval,
                    columns.effect,
                    columns.answer,
                    columns.settled_by
                ],
            )
            .map_err(|error| failed("adding a ledger entry", &error))?;

        // The event that reports the entry, in the same transaction. It
        // names the tenant, the session and the tool of the attempt's
        // intent, which a receipt and a resolution do not hold themselves.
        let stored = ChainedEntry {
            sequence: place,
            previous,
            hash,
            entry: entry.clone(),
        };
        let event = match &entry.kind {
            EntryKind::Intent {
                tenant,
                session,
                tool,
                ..
            } => of_ledger_entry(&stored, tenant, session, tool),
            EntryKind::Receipt { .. } | EntryKind::Resolution { .. } => {
                let intent: (String, String, String) = adding
                    .query_row(
                        "SELECT tenant, session, tool FROM ledger WHERE operation = ?1 AND attempt = ?2 AND kind = 'intent'",
                        params![entry.operation.as_bytes().as_slice(), entry.attempt.number()],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .map_err(|error| failed("reading the intent an entry settles", &error))?;
                match (
                    Tenant::new(&intent.0),
                    SessionId::new(&intent.1),
                    ToolName::new(&intent.2),
                ) {
                    (Some(tenant), Some(session), Some(tool)) => {
                        of_ledger_entry(&stored, &tenant, &session, &tool)
                    }
                    _ => return Err(unreadable_entry()),
                }
            }
        };
        add_event(&adding, &event)?;

        // The commit is where the entry and its event reach the disk.
        adding
            .commit()
            .map_err(|error| failed("making a ledger entry durable", &error))
    }
}

impl RecordStorage for Store {
    fn record(&mut self, event: &Event) -> Result<(), StorageError> {
        let adding = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| failed("starting to add an event", &error))?;
        add_event(&adding, event)?;
        adding
            .commit()
            .map_err(|error| failed("making an event durable", &error))
    }
}

/// An event of the gateway's own, as storage writes it with a session.
fn by_the_gateway(at: Timestamp, what: GatewayEvent) -> Event {
    Event {
        at,
        said: Said::ByTheGateway {
            not_recorded_before: 0,
            what,
        },
    }
}

/// Adds one event to the end of the record, inside a transaction that the
/// caller commits. The transaction holds the write lock, so no other
/// writer can slip between reading the last event and adding the next.
fn add_event(adding: &Transaction, event: &Event) -> Result<(), StorageError> {
    let last: Option<(i64, [u8; 32])> = adding
        .query_row(
            "SELECT sequence, hash FROM events ORDER BY sequence DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| failed("reading the last event", &error))?;
    let (sequence, previous) = match last {
        None => (1, EventHash::BEFORE_FIRST),
        Some((sequence, hash)) => (
            sequence.checked_add(1).ok_or_else(|| StorageError {
                what: "the record is full".to_owned(),
            })?,
            EventHash::from_bytes(hash),
        ),
    };
    let place = u64::try_from(sequence).map_err(|_| StorageError {
        what: "the record's last event has an impossible place".to_owned(),
    })?;
    let content = event.to_content();
    let hash = hash_event(&previous, place, &content);
    let number = event
        .number()
        .map(i64::try_from)
        .transpose()
        .map_err(|_| StorageError {
            what: "an event's own count is too large to store".to_owned(),
        })?;
    adding
        .execute(
            "INSERT INTO events (sequence, previous_hash, hash, session, source, number, content) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                sequence,
                previous.as_bytes().as_slice(),
                hash.as_bytes().as_slice(),
                event.session().map(SessionId::as_str),
                event.source().name(),
                number,
                content
            ],
        )
        .map(|_| ())
        .map_err(|error| failed("adding an event", &error))
}

impl ReadStorage for Store {
    fn reads_of(&mut self, session: &SessionId, tool: &ToolName) -> Result<u64, StorageError> {
        let counted: i64 = self
            .connection
            .query_row(
                "SELECT count(*) FROM reads WHERE session = ?1 AND tool = ?2",
                params![session.as_str(), tool.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| failed("counting a session's reads", &error))?;
        u64::try_from(counted).map_err(|_| StorageError {
            what: "the count of a session's reads is not a count".to_owned(),
        })
    }

    fn count_read(
        &mut self,
        session: &SessionId,
        tool: &ToolName,
        at: Timestamp,
    ) -> Result<(), StorageError> {
        // One statement is one transaction: it returns after the row has
        // reached the disk, as an entry does.
        self.connection
            .execute(
                "INSERT INTO reads (session, tool, at) VALUES (?1, ?2, ?3)",
                params![session.as_str(), tool.as_str(), at.millis()],
            )
            .map(|_| ())
            .map_err(|error| failed("counting a read", &error))
    }
}

impl FlagStorage for Store {
    fn flag_session(
        &mut self,
        session: &Session,
        tool: &ToolName,
        at: Timestamp,
    ) -> Result<(), StorageError> {
        // One transaction reads how far the ledger has got, sets the flag
        // and adds its event, holding the write lock throughout: no intent
        // can be written between the reading and the flag.
        let flagging = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| failed("starting to flag the session", &error))?;
        let ledger_entries: i64 = flagging
            .query_row("SELECT coalesce(max(sequence), 0) FROM ledger", [], |row| {
                row.get(0)
            })
            .map_err(|error| failed("reading how far the ledger has got", &error))?;
        let flagged_now = flagging
            .execute(
                "UPDATE sessions SET flagged_at = ?1, flagged_after = ?2 WHERE session = ?3 AND flagged_at IS NULL",
                params![at.millis(), ledger_entries, session.id.as_str()],
            )
            .map_err(|error| failed("flagging the session", &error))?
            == 1;
        if flagged_now {
            add_event(
                &flagging,
                &by_the_gateway(
                    at,
                    GatewayEvent::SessionFlagged {
                        tenant: session.tenant.clone(),
                        session: session.id.clone(),
                        tool: tool.clone(),
                        ledger_entries: u64::try_from(ledger_entries).map_err(|_| {
                            StorageError {
                                what: "the ledger's last entry has an impossible place".to_owned(),
                            }
                        })?,
                    },
                ),
            )?;
        } else {
            // Nothing was changed: the session was flagged before, which
            // is as it should be, or there is no such session, which is
            // not, and nothing may be handed over on the strength of it.
            let flagged_before: i64 = flagging
                .query_row(
                    "SELECT count(*) FROM sessions WHERE session = ?1 AND flagged_at IS NOT NULL",
                    params![session.id.as_str()],
                    |row| row.get(0),
                )
                .map_err(|error| failed("reading the session's flag", &error))?;
            if flagged_before != 1 {
                return Err(StorageError {
                    what: "there is no such session to flag".to_owned(),
                });
            }
        }
        flagging
            .commit()
            .map_err(|error| failed("making the session's flag durable", &error))
    }
}

impl CallStorage for Store {
    fn count_call(
        &mut self,
        session: &Session,
        at_most: u64,
        at: Timestamp,
    ) -> Result<CallCounted, StorageError> {
        // SQLite's whole numbers are signed. A cap above what one can hold
        // is as good as that many.
        let at_most = i64::try_from(at_most).unwrap_or(i64::MAX);
        // One transaction counts the call and, if it is the last one the
        // session may make, adds the event that says so, holding the write
        // lock throughout: two calls at once are counted one after the
        // other, and neither can read a count the other is about to change.
        let counting = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| failed("starting to count a call", &error))?;
        let counted = counting
            .execute(
                "UPDATE sessions SET calls = calls + 1 WHERE session = ?1 AND calls < ?2",
                params![session.id.as_str(), at_most],
            )
            .map_err(|error| failed("counting a call", &error))?
            == 1;
        let calls: Option<i64> = counting
            .query_row(
                "SELECT calls FROM sessions WHERE session = ?1",
                params![session.id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| failed("reading a session's count of calls", &error))?;
        // No such session: nothing was counted, and nothing may be done
        // for the call on the strength of it.
        let Some(calls) = calls else {
            return Err(StorageError {
                what: "there is no such session to count a call for".to_owned(),
            });
        };
        if !counted {
            return Ok(CallCounted::OutOfCalls);
        }
        let the_last_one = calls >= at_most;
        if the_last_one {
            add_event(
                &counting,
                &by_the_gateway(
                    at,
                    GatewayEvent::SessionOutOfCalls {
                        tenant: session.tenant.clone(),
                        session: session.id.clone(),
                        calls: u64::try_from(calls).map_err(|_| StorageError {
                            what: "the count of a session's calls is not a count".to_owned(),
                        })?,
                    },
                ),
            )?;
        }
        counting
            .commit()
            .map_err(|error| failed("making the count of a call durable", &error))?;
        Ok(if the_last_one {
            CallCounted::TheLastOne
        } else {
            CallCounted::Counted
        })
    }

    fn calls_of(&mut self, session: &SessionId) -> Result<u64, StorageError> {
        let calls: i64 = self
            .connection
            .query_row(
                "SELECT calls FROM sessions WHERE session = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| failed("reading a session's count of calls", &error))?;
        u64::try_from(calls).map_err(|_| StorageError {
            what: "the count of a session's calls is not a count".to_owned(),
        })
    }
}

const MEMO_COLUMNS: &str = "tenant, name, text, written_by, written_at, fresh_until";

/// One row of `memos`, column by column as `MEMO_COLUMNS` names them.
type StoredMemo = (String, String, String, String, i64, i64);

impl MemoStorage for Store {
    fn add_memo(&mut self, memo: &Memo) -> Result<(), StorageError> {
        // One statement is one transaction: it returns after the row has
        // reached the disk, as an entry does.
        self.connection
            .execute(
                &format!("INSERT INTO memos ({MEMO_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"),
                params![
                    memo.tenant.as_str(),
                    memo.name.as_str(),
                    memo.text,
                    memo.written_by.as_str(),
                    memo.written_at.millis(),
                    memo.fresh_until.millis()
                ],
            )
            .map(|_| ())
            .map_err(|error| failed("adding a memo", &error))
    }

    fn newest_memo(
        &mut self,
        tenant: &Tenant,
        name: &MemoName,
    ) -> Result<Option<Memo>, StorageError> {
        let stored: Option<StoredMemo> = self
            .connection
            .query_row(
                &format!(
                    "SELECT {MEMO_COLUMNS} FROM memos WHERE tenant = ?1 AND name = ?2 ORDER BY sequence DESC LIMIT 1"
                ),
                params![tenant.as_str(), name.as_str()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| failed("looking up a memo", &error))?;
        let Some((tenant, name, text, written_by, written_at, fresh_until)) = stored else {
            return Ok(None);
        };
        let unreadable = || StorageError {
            what: "a stored memo holds something a memo cannot".to_owned(),
        };
        Ok(Some(Memo {
            tenant: Tenant::new(&tenant).ok_or_else(unreadable)?,
            name: MemoName::new(&name).ok_or_else(unreadable)?,
            text,
            written_by: SessionId::new(&written_by).ok_or_else(unreadable)?,
            written_at: Timestamp::from_millis(written_at),
            fresh_until: Timestamp::from_millis(fresh_until),
        }))
    }

    fn names_with_a_fresh_memo(
        &mut self,
        tenant: &Tenant,
        now: Timestamp,
    ) -> Result<u64, StorageError> {
        // A name counts if the newest memo under it is fresh. An older
        // memo is never served, so it does not make its name count.
        let names: i64 = self
            .connection
            .query_row(
                "SELECT count(*) FROM memos AS newest \
                 WHERE tenant = ?1 AND written_at <= ?2 AND fresh_until > ?2 \
                   AND sequence = (SELECT max(sequence) FROM memos \
                                   WHERE tenant = newest.tenant AND name = newest.name)",
                params![tenant.as_str(), now.millis()],
                |row| row.get(0),
            )
            .map_err(|error| failed("counting a tenant's fresh memos", &error))?;
        u64::try_from(names).map_err(|_| StorageError {
            what: "the count of a tenant's fresh memos is not a count".to_owned(),
        })
    }
}

impl ModelCallStorage for Store {
    fn reserve_model_call(
        &mut self,
        session: &Session,
        caps: &ModelCaps,
        asked: &ModelCallAsked,
        at: Timestamp,
    ) -> Result<Result<(ModelCallNumber, Reservation), NoRoom>, StorageError> {
        // One transaction reads what the session has used, asks `core`
        // whether there is room, and adds the reservation, holding the
        // write lock throughout: of two calls that both want the last of
        // the room, the second reads what the first reserved.
        let reserving = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| failed("starting to reserve room for a model call", &error))?;
        let used = model_use_within(&reserving, &session.id)?;
        let reservation = match model_call::room_for(caps, used, asked) {
            Ok(reservation) => reservation,
            Err(no_room) => return Ok(Err(no_room)),
        };
        let call = used.calls.checked_add(1).ok_or_else(|| StorageError {
            what: "a session's model calls cannot be numbered further".to_owned(),
        })?;
        reserving
            .execute(
                "INSERT INTO model_calls (session, call, kind, model, tokens_out, tokens_in, at) \
                 VALUES (?1, ?2, 'reserved', ?3, ?4, ?5, ?6)",
                params![
                    session.id.as_str(),
                    as_stored(call),
                    asked.model,
                    as_stored(reservation.tokens_out),
                    as_stored(reservation.tokens_in),
                    at.millis()
                ],
            )
            .map_err(|error| failed("reserving room for a model call", &error))?;
        reserving
            .commit()
            .map_err(|error| failed("making a model call's reservation durable", &error))?;
        Ok(Ok((ModelCallNumber(call), reservation)))
    }

    fn count_model_call(
        &mut self,
        session: &Session,
        call: ModelCallNumber,
        ended: &Ended,
        counted: Counted,
        at: Timestamp,
    ) -> Result<(), StorageError> {
        // One transaction adds the count and the event that tells of the
        // call's end. The model is the reservation's: a count cannot name
        // another model than the one that was sent on.
        let counting = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| failed("starting to count a model call", &error))?;
        let model: Option<String> = counting
            .query_row(
                "SELECT model FROM model_calls WHERE session = ?1 AND call = ?2 AND kind = 'reserved'",
                params![session.id.as_str(), as_stored(call.0)],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| failed("reading a model call's reservation", &error))?;
        let Some(model) = model else {
            return Err(StorageError {
                what: "there is no reservation to count this model call against".to_owned(),
            });
        };
        // A second count for the same call is refused by the index.
        counting
            .execute(
                "INSERT INTO model_calls (session, call, kind, model, tokens_out, tokens_in, at) \
                 VALUES (?1, ?2, 'counted', ?3, ?4, ?5, ?6)",
                params![
                    session.id.as_str(),
                    as_stored(call.0),
                    model,
                    as_stored(counted.tokens_out),
                    as_stored(counted.tokens_in),
                    at.millis()
                ],
            )
            .map_err(|error| failed("counting a model call", &error))?;
        add_event(
            &counting,
            &by_the_gateway(
                at,
                GatewayEvent::ModelCallFinished {
                    tenant: session.tenant.clone(),
                    session: session.id.clone(),
                    call,
                    model,
                    heard: ended.heard,
                    cut_off: ended.cut_off,
                    tokens_out: counted.tokens_out,
                    tokens_in: counted.tokens_in,
                    more_in_than_one_call_can_take: counted.more_in_than_one_call_can_take,
                },
            ),
        )?;
        counting
            .commit()
            .map_err(|error| failed("making the count of a model call durable", &error))
    }

    fn model_use_of(&mut self, session: &SessionId) -> Result<ModelUse, StorageError> {
        model_use_within(&self.connection, session)
    }
}

/// What a session's model calls have used: for each call what it was
/// counted as, or else what it reserved.
///
/// SQLite's `sum` of whole numbers is an error when it overflows, and the
/// error refuses the call that asked: a use that cannot be worked out
/// leaves no room.
fn model_use_within(
    connection: &Connection,
    session: &SessionId,
) -> Result<ModelUse, StorageError> {
    let (calls, tokens_out, tokens_in): (i64, i64, i64) = connection
        .query_row(
            "SELECT count(*), \
                    coalesce(sum(coalesce(counted.tokens_out, reserved.tokens_out)), 0), \
                    coalesce(sum(coalesce(counted.tokens_in, reserved.tokens_in)), 0) \
             FROM model_calls AS reserved \
             LEFT JOIN model_calls AS counted \
                    ON counted.session = reserved.session AND counted.call = reserved.call \
                   AND counted.kind = 'counted' \
             WHERE reserved.session = ?1 AND reserved.kind = 'reserved'",
            params![session.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|error| failed("reading what a session's model calls have used", &error))?;
    let count = |number: i64| {
        u64::try_from(number).map_err(|_| StorageError {
            what: "what a session's model calls have used is not a count".to_owned(),
        })
    };
    Ok(ModelUse {
        calls: count(calls)?,
        tokens_out: count(tokens_out)?,
        tokens_in: count(tokens_in)?,
    })
}

/// A count as the store holds it: SQLite's whole numbers are signed, and
/// one above what they hold is stored as the largest they hold.
fn as_stored(count: u64) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

impl SessionStorage for Store {
    fn session_with_token_hash(
        &mut self,
        hash: &TokenHash,
    ) -> Result<Option<Session>, StorageError> {
        self.one_session("token_hash", &hash.as_bytes().as_slice())
    }

    fn session_named(&mut self, id: &SessionId) -> Result<Option<Session>, StorageError> {
        self.one_session("session", &id.as_str())
    }
}

/// Builds an entry from a row that has the entry columns, read by name.
/// `None` if any column holds something an entry cannot.
fn entry_from(row: &Row) -> Option<Entry> {
    let operation: [u8; 32] = row.get("operation").ok()?;
    let attempt: u32 = row.get("attempt").ok()?;
    let at: i64 = row.get("at").ok()?;
    let kind: String = row.get("kind").ok()?;
    let text = |column: &str| -> Option<String> { row.get(column).ok() };
    let kind = match kind.as_str() {
        "intent" => EntryKind::Intent {
            tenant: Tenant::new(&text("tenant")?)?,
            session: SessionId::new(&text("session")?)?,
            tool: ToolName::new(&text("tool")?)?,
            arguments: text("arguments")?,
            scope: Scope::from_name(&text("scope")?)?,
            // An empty column is no approval. One that holds something
            // must hold an approval's name.
            approval: match row.get::<_, Option<String>>("approval").ok()? {
                None => None,
                Some(approval) => Some(ApprovalId::new(&approval)?),
            },
        },
        "receipt" => EntryKind::Receipt {
            effect: Effect::from_name(&text("effect")?)?,
            answer: text("answer")?,
        },
        "resolution" => EntryKind::Resolution {
            effect: Effect::from_name(&text("effect")?)?,
            answer: text("answer")?,
            settled_by: SettledBy::from_name(&text("settled_by")?)?,
        },
        _ => return None,
    };
    Some(Entry {
        operation: OperationKey::from_bytes(operation),
        attempt: Attempt::new(attempt)?,
        at: Timestamp::from_millis(at),
        kind,
    })
}

fn unreadable_entry() -> StorageError {
    StorageError {
        what: "a stored ledger entry cannot be read".to_owned(),
    }
}

/// An error for the operator's log: what was being done, and what went wrong.
fn failed(doing: &str, error: &dyn std::fmt::Display) -> StorageError {
    StorageError {
        what: format!("{doing} failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::json::Json;
    use platform_core::ledger::check_chain;
    use platform_core::model_call::{Heard, Usage};
    use platform_core::record::{HandedIn, Head, RecordCheck};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A folder for one test's files, removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Result<Scratch, std::io::Error> {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!(
                "platform-store-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            // Under the build folder, which is on a real disk: the system's
            // temporary folder is often kept in memory, where a store is
            // refused.
            let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/test-stores")
                .join(name);
            fs::create_dir_all(&folder)?;
            Ok(Scratch(folder))
        }

        fn store(&self) -> Result<Store, String> {
            Store::open(&self.0.join("store.sqlite3"), Duration::from_millis(200))
                .map_err(|error| error.what)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn key(byte: u8) -> OperationKey {
        OperationKey::from_bytes([byte; 32])
    }

    fn entry(
        operation: OperationKey,
        attempt: u32,
        kind: EntryKind,
    ) -> Result<Entry, &'static str> {
        Ok(Entry {
            operation,
            attempt: Attempt::new(attempt).ok_or("bad attempt number")?,
            at: Timestamp::from_millis(1_700_000_000_000),
            kind,
        })
    }

    fn intent() -> Result<EntryKind, &'static str> {
        Ok(EntryKind::Intent {
            tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
            session: SessionId::new(&"1".repeat(32)).ok_or("bad session id")?,
            tool: ToolName::new("pay_order").ok_or("bad tool name")?,
            arguments: r#"{"order_id":"A-1"}"#.to_owned(),
            scope: Scope::Session,
            approval: None,
        })
    }

    fn approved_intent_shared_across_the_tenant() -> Result<EntryKind, &'static str> {
        Ok(EntryKind::Intent {
            tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
            session: SessionId::new(&"2".repeat(32)).ok_or("bad session id")?,
            tool: ToolName::new("pay_invoice").ok_or("bad tool name")?,
            arguments: r#"{"order_id":"A-2"}"#.to_owned(),
            scope: Scope::Tenant,
            approval: Some(ApprovalId::new(&"c".repeat(32)).ok_or("bad approval id")?),
        })
    }

    fn a_session(id_character: &str) -> Result<Session, &'static str> {
        Ok(Session {
            id: SessionId::new(&id_character.repeat(32)).ok_or("bad session id")?,
            tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
            policy: PolicyName::new("clerk").ok_or("bad policy name")?,
            expires_at: Timestamp::from_millis(2_000),
            ended: false,
            flagged: false,
        })
    }

    fn receipt(effect: Effect) -> EntryKind {
        EntryKind::Receipt {
            effect,
            answer: "paid".to_owned(),
        }
    }

    fn resolution(effect: Effect) -> EntryKind {
        EntryKind::Resolution {
            effect,
            answer: String::new(),
            settled_by: SettledBy::Verifying,
        }
    }

    #[test]
    fn entries_come_back_as_they_were_stored_and_in_order() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let written = [
            entry(key(1), 1, intent()?)?,
            entry(key(2), 1, intent()?)?,
            entry(key(1), 1, resolution(Effect::DidNotHappen))?,
            entry(key(1), 2, intent()?)?,
            entry(key(1), 2, receipt(Effect::Happened))?,
            entry(key(4), 1, approved_intent_shared_across_the_tenant()?)?,
            entry(
                key(4),
                1,
                EntryKind::Resolution {
                    effect: Effect::Happened,
                    answer: "seen in the bank's own records".to_owned(),
                    settled_by: SettledBy::Operator,
                },
            )?,
        ];
        for entry in &written {
            store.append(entry).map_err(|error| error.what)?;
        }
        // Every field comes back, for every kind of entry.
        let everything: Vec<Entry> = store
            .whole_ledger()
            .map_err(|error| error.what)?
            .into_iter()
            .map(|stored| stored.entry)
            .collect();
        assert_eq!(everything, written);
        let of_one = store.entries_of(&key(1)).map_err(|error| error.what)?;
        assert_eq!(of_one.len(), 4);
        assert_eq!(of_one.first(), written.first());
        assert_eq!(of_one.last(), written.get(4));
        assert_eq!(
            store.entries_of(&key(2)).map_err(|error| error.what)?.len(),
            1
        );
        assert!(
            store
                .entries_of(&key(3))
                .map_err(|error| error.what)?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn the_stored_ledger_is_a_valid_chain_and_survives_reopening() -> TestResult {
        let scratch = Scratch::new()?;
        {
            let mut store = scratch.store()?;
            store
                .append(&entry(key(1), 1, intent()?)?)
                .map_err(|error| error.what)?;
            store
                .append(&entry(key(1), 1, receipt(Effect::Happened))?)
                .map_err(|error| error.what)?;
        }
        let mut store = scratch.store()?;
        store
            .append(&entry(key(2), 1, intent()?)?)
            .map_err(|error| error.what)?;
        let ledger = store.whole_ledger().map_err(|error| error.what)?;
        assert_eq!(check_chain(&ledger), Ok(3));
        assert_eq!(
            ledger
                .iter()
                .map(|stored| stored.sequence)
                .collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        Ok(())
    }

    #[test]
    fn a_second_intent_or_a_second_settlement_for_an_attempt_is_refused() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        store
            .append(&entry(key(1), 1, intent()?)?)
            .map_err(|error| error.what)?;
        assert!(store.append(&entry(key(1), 1, intent()?)?).is_err());

        store
            .append(&entry(key(1), 1, receipt(Effect::Happened))?)
            .map_err(|error| error.what)?;
        assert!(
            store
                .append(&entry(key(1), 1, receipt(Effect::Happened))?)
                .is_err()
        );
        assert!(
            store
                .append(&entry(key(1), 1, receipt(Effect::DidNotHappen))?)
                .is_err()
        );
        assert!(
            store
                .append(&entry(key(1), 1, resolution(Effect::DidNotHappen))?)
                .is_err()
        );

        // A refused entry leaves no trace and no gap.
        assert_eq!(
            check_chain(&store.whole_ledger().map_err(|error| error.what)?),
            Ok(2)
        );
        Ok(())
    }

    #[test]
    fn the_entries_of_a_session_are_those_of_every_operation_it_wrote_an_intent_for() -> TestResult
    {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let (first, second) = (a_session("1")?.id, a_session("2")?.id);
        let written = [
            // Session 1 alone: an attempt settled as not having happened,
            // and a second one.
            entry(key(1), 1, intent()?)?,
            entry(key(1), 1, resolution(Effect::DidNotHappen))?,
            entry(key(1), 2, intent()?)?,
            // Session 2 alone.
            entry(key(4), 1, approved_intent_shared_across_the_tenant()?)?,
            entry(key(4), 1, receipt(Effect::Happened))?,
            // An operation both wrote an intent for.
            entry(key(7), 1, intent()?)?,
            entry(key(7), 1, resolution(Effect::DidNotHappen))?,
            entry(key(7), 2, approved_intent_shared_across_the_tenant()?)?,
        ];
        for entry in &written {
            store.append(entry).map_err(|error| error.what)?;
        }
        let places = |entries: Vec<Entry>| -> Vec<usize> {
            entries
                .iter()
                .filter_map(|entry| written.iter().position(|one| one == entry))
                .collect()
        };
        let of_first = store
            .entries_of_session(&first)
            .map_err(|error| error.what)?;
        assert_eq!(places(of_first), [0, 1, 2, 5, 6, 7]);
        let of_second = store
            .entries_of_session(&second)
            .map_err(|error| error.what)?;
        assert_eq!(places(of_second), [3, 4, 5, 6, 7]);
        let of_neither = store
            .entries_of_session(&a_session("3")?.id)
            .map_err(|error| error.what)?;
        assert!(of_neither.is_empty());
        Ok(())
    }

    #[test]
    fn a_read_that_was_counted_stays_counted() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let (first, second) = (a_session("1")?.id, a_session("2")?.id);
        let look_up = ToolName::new("look_up_order").ok_or("bad tool name")?;
        let other_tool = ToolName::new("look_up_invoice").ok_or("bad tool name")?;
        let at = Timestamp::from_millis(1_700_000_000_000);
        let counted = |store: &mut Store, session: &SessionId, tool: &ToolName| {
            store.reads_of(session, tool).map_err(|error| error.what)
        };

        assert_eq!(counted(&mut store, &first, &look_up)?, 0);
        for _ in 0..3 {
            store
                .count_read(&first, &look_up, at)
                .map_err(|error| error.what)?;
        }
        store
            .count_read(&second, &look_up, at)
            .map_err(|error| error.what)?;
        // Each session's reads of each tool are counted apart.
        assert_eq!(counted(&mut store, &first, &look_up)?, 3);
        assert_eq!(counted(&mut store, &second, &look_up)?, 1);
        assert_eq!(counted(&mut store, &first, &other_tool)?, 0);

        // The database itself refuses to lower a count.
        assert!(store.connection.execute("DELETE FROM reads", []).is_err());
        assert!(
            store
                .connection
                .execute("UPDATE reads SET session = 'x'", [])
                .is_err()
        );
        // And the count outlasts the program that made it.
        drop(store);
        let mut store = scratch.store()?;
        assert_eq!(counted(&mut store, &first, &look_up)?, 3);
        Ok(())
    }

    #[test]
    fn the_database_itself_refuses_to_change_or_delete_an_entry() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        store
            .append(&entry(key(1), 1, intent()?)?)
            .map_err(|error| error.what)?;
        assert!(
            store
                .connection
                .execute("UPDATE ledger SET attempt = 9", [])
                .is_err()
        );
        assert!(store.connection.execute("DELETE FROM ledger", []).is_err());
        assert_eq!(
            check_chain(&store.whole_ledger().map_err(|error| error.what)?),
            Ok(1)
        );
        Ok(())
    }

    #[test]
    fn a_session_is_found_by_its_token_hash_only() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let session = a_session("a")?;
        let hash = TokenHash::from_bytes([7; 32]);
        store
            .add_session(&session, &hash, Timestamp::from_millis(1_000))
            .map_err(|error| error.what)?;
        assert_eq!(
            store.session_with_token_hash(&hash),
            Ok(Some(session.clone()))
        );
        assert_eq!(
            store.session_with_token_hash(&TokenHash::from_bytes([8; 32])),
            Ok(None)
        );
        // The same token hash, or the same session name, cannot be stored twice.
        assert!(
            store
                .add_session(&session, &hash, Timestamp::from_millis(1_000))
                .is_err()
        );
        assert!(
            store
                .add_session(
                    &session,
                    &TokenHash::from_bytes([9; 32]),
                    Timestamp::from_millis(1_000)
                )
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn a_session_the_operator_ends_stays_ended() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let session = a_session("a")?;
        let other = a_session("b")?;
        let hash = TokenHash::from_bytes([7; 32]);
        let start = Timestamp::from_millis(1_000);
        store
            .add_session(&session, &hash, start)
            .map_err(|error| error.what)?;
        store
            .add_session(&other, &TokenHash::from_bytes([8; 32]), start)
            .map_err(|error| error.what)?;
        assert_eq!(store.session_named(&session.id), Ok(Some(session.clone())));

        assert_eq!(store.end_session(&session.id, start), Ok(true));
        let ended = Session {
            ended: true,
            ..session.clone()
        };
        assert_eq!(store.session_named(&session.id), Ok(Some(ended.clone())));
        assert_eq!(store.session_with_token_hash(&hash), Ok(Some(ended)));
        // Ending it again, or ending one that does not exist, changes nothing.
        assert_eq!(store.end_session(&session.id, start), Ok(false));
        let unknown = SessionId::new(&"f".repeat(32)).ok_or("bad session id")?;
        assert_eq!(store.end_session(&unknown, start), Ok(false));
        assert_eq!(store.session_named(&unknown), Ok(None));
        // The other session is untouched.
        assert_eq!(store.session_named(&other.id), Ok(Some(other)));
        Ok(())
    }

    #[test]
    fn a_call_that_was_counted_stays_counted_and_the_last_one_is_told_once() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let (session, other) = (a_session("a")?, a_session("b")?);
        let start = Timestamp::from_millis(1_000);
        store
            .add_session(&session, &TokenHash::from_bytes([7; 32]), start)
            .map_err(|error| error.what)?;
        store
            .add_session(&other, &TokenHash::from_bytes([8; 32]), start)
            .map_err(|error| error.what)?;
        let count = |store: &mut Store, session: &Session| {
            store
                .count_call(session, 3, Timestamp::from_millis(1_500))
                .map_err(|error| error.what)
        };
        let calls = |store: &mut Store, session: &Session| {
            store.calls_of(&session.id).map_err(|error| error.what)
        };

        assert_eq!(calls(&mut store, &session)?, 0);
        assert_eq!(count(&mut store, &session)?, CallCounted::Counted);
        assert_eq!(count(&mut store, &session)?, CallCounted::Counted);
        // The third is the last the session may make. It is counted, and
        // the event that says so is stored with it.
        assert_eq!(count(&mut store, &session)?, CallCounted::TheLastOne);
        assert_eq!(calls(&mut store, &session)?, 3);
        let out_of_calls = |store: &mut Store| -> Result<usize, String> {
            Ok(kinds(&whole_record(store)?)
                .iter()
                .filter(|kind| *kind == "session_out_of_calls")
                .count())
        };
        assert_eq!(out_of_calls(&mut store)?, 1);
        // Past the cap nothing is counted and nothing is written.
        let events_before = whole_record(&mut store)?.len();
        for _ in 0..5 {
            assert_eq!(count(&mut store, &session)?, CallCounted::OutOfCalls);
        }
        assert_eq!(calls(&mut store, &session)?, 3);
        assert_eq!(whole_record(&mut store)?.len(), events_before);
        // Each session is counted apart.
        assert_eq!(calls(&mut store, &other)?, 0);
        assert_eq!(count(&mut store, &other)?, CallCounted::Counted);
        assert_eq!(calls(&mut store, &session)?, 3);
        // A session the store does not hold is counted nothing for.
        assert!(count(&mut store, &a_session("c")?).is_err());
        assert!(store.calls_of(&a_session("c")?.id).is_err());

        // The database itself refuses to lower a count, to leave a number
        // out, or to set one.
        for change in [
            "UPDATE sessions SET calls = 0",
            "UPDATE sessions SET calls = calls - 1",
            "UPDATE sessions SET calls = calls + 2",
            "UPDATE sessions SET calls = calls",
        ] {
            assert!(store.connection.execute(change, []).is_err(), "{change}");
        }
        // And the count outlasts the program that made it.
        drop(store);
        let mut store = scratch.store()?;
        assert_eq!(calls(&mut store, &session)?, 3);
        assert_eq!(count(&mut store, &session)?, CallCounted::OutOfCalls);
        assert_eq!(out_of_calls(&mut store)?, 1);
        Ok(())
    }

    const MODEL_CAPS: ModelCaps = ModelCaps {
        calls: 3,
        most_tokens_a_reply: 1_000,
        tokens_out_in_all: 2_500,
        most_tokens_in_a_call: 10_000,
        tokens_in_in_all: 25_000,
    };

    fn a_model_call(max_tokens: u64) -> ModelCallAsked {
        ModelCallAsked {
            model: "model-a".to_owned(),
            max_tokens,
            streamed: false,
        }
    }

    /// A reply that was passed back whole and said this much of its use.
    fn answered(tokens_in: u64, tokens_out: u64) -> Ended {
        Ended {
            heard: Heard::Status(200),
            usage: Usage {
                tokens_in: Some(tokens_in),
                tokens_out: Some(tokens_out),
            },
            cut_off: None,
        }
    }

    #[test]
    fn a_model_call_reserves_its_room_and_is_counted_as_what_it_used() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let (session, other) = (a_session("a")?, a_session("b")?);
        let at = Timestamp::from_millis(1_500);
        let reserve = |store: &mut Store, session: &Session, max_tokens: u64| {
            store
                .reserve_model_call(session, &MODEL_CAPS, &a_model_call(max_tokens), at)
                .map_err(|error| error.what)
        };
        let used = |store: &mut Store, session: &Session| {
            store.model_use_of(&session.id).map_err(|error| error.what)
        };
        let whole = Reservation {
            tokens_out: 1_000,
            tokens_in: 10_000,
        };

        assert_eq!(used(&mut store, &session)?, ModelUse::default());
        // The first call reserves the most it can use, and stands at that
        // until it is counted.
        assert_eq!(
            reserve(&mut store, &session, 1_000)?,
            Ok((ModelCallNumber(1), whole))
        );
        assert_eq!(
            used(&mut store, &session)?,
            ModelUse {
                calls: 1,
                tokens_out: 1_000,
                tokens_in: 10_000
            }
        );
        // Counted, it stands at what its reply said, and the event that
        // tells of its end is stored with the count.
        let ended = answered(1_200, 40);
        let counted = model_call::counted_as(whole, model_call::reply_of(&ended));
        store
            .count_model_call(&session, ModelCallNumber(1), &ended, counted, at)
            .map_err(|error| error.what)?;
        assert_eq!(
            used(&mut store, &session)?,
            ModelUse {
                calls: 1,
                tokens_out: 40,
                tokens_in: 1_200
            }
        );
        let finished = |store: &mut Store| -> Result<usize, String> {
            Ok(kinds(&whole_record(store)?)
                .iter()
                .filter(|kind| *kind == "model_call_finished")
                .count())
        };
        assert_eq!(finished(&mut store)?, 1);
        // A call is counted once.
        assert!(
            store
                .count_model_call(&session, ModelCallNumber(1), &ended, counted, at)
                .is_err()
        );
        // A call that reserved nothing is not counted, and leaves no event.
        assert!(
            store
                .count_model_call(&session, ModelCallNumber(2), &ended, counted, at)
                .is_err()
        );
        assert!(
            store
                .count_model_call(&other, ModelCallNumber(1), &ended, counted, at)
                .is_err()
        );
        assert_eq!(finished(&mut store)?, 1);

        // A second call that is never counted adds its whole reservation.
        assert_eq!(
            reserve(&mut store, &session, 1_000)?,
            Ok((ModelCallNumber(2), whole))
        );
        assert_eq!(
            used(&mut store, &session)?,
            ModelUse {
                calls: 2,
                tokens_out: 1_040,
                tokens_in: 11_200
            }
        );
        // Each session is counted apart.
        assert_eq!(used(&mut store, &other)?, ModelUse::default());
        assert_eq!(
            reserve(&mut store, &other, 7)?,
            Ok((
                ModelCallNumber(1),
                Reservation {
                    tokens_out: 7,
                    tokens_in: 10_000
                }
            ))
        );

        // The database itself refuses to change or delete a row, and to
        // count a call that reserved nothing.
        for change in [
            "UPDATE model_calls SET tokens_out = 0",
            "UPDATE model_calls SET kind = 'counted' WHERE kind = 'reserved'",
            "DELETE FROM model_calls",
            "INSERT INTO model_calls (session, call, kind, model, tokens_out, tokens_in, at) \
             VALUES ('nobody', 1, 'counted', 'model-a', 0, 0, 1)",
            "INSERT INTO model_calls (session, call, kind, model, tokens_out, tokens_in, at) \
             VALUES ('nobody', 0, 'reserved', 'model-a', 0, 0, 1)",
            "INSERT INTO model_calls (session, call, kind, model, tokens_out, tokens_in, at) \
             VALUES ('nobody', 1, 'reserved', 'model-a', -1, 0, 1)",
        ] {
            assert!(store.connection.execute(change, []).is_err(), "{change}");
        }
        // And what was reserved and counted outlasts the program.
        drop(store);
        let mut store = scratch.store()?;
        assert_eq!(
            used(&mut store, &session)?,
            ModelUse {
                calls: 2,
                tokens_out: 1_040,
                tokens_in: 11_200
            }
        );
        Ok(())
    }

    #[test]
    fn a_model_call_that_a_cap_leaves_no_room_for_adds_nothing() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let at = Timestamp::from_millis(1_500);
        // Room enough for the tokens in, so that the other two caps are
        // the ones that are reached.
        let wide = ModelCaps {
            tokens_in_in_all: 100_000,
            ..MODEL_CAPS
        };
        let reserve = |store: &mut Store, session: &Session, max_tokens: u64| {
            store
                .reserve_model_call(session, &wide, &a_model_call(max_tokens), at)
                .map_err(|error| error.what)
        };
        let rows = |store: &Store| -> rusqlite::Result<i64> {
            store
                .connection
                .query_row("SELECT count(*) FROM model_calls", [], |row| row.get(0))
        };

        // The tokens out: 1,000 and 1,000 are reserved of 2,500, and a
        // third call that may hold 501 has no room. One of 500 has.
        let tokens_out = a_session("a")?;
        assert!(reserve(&mut store, &tokens_out, 1_000)?.is_ok());
        assert!(reserve(&mut store, &tokens_out, 1_000)?.is_ok());
        assert_eq!(
            reserve(&mut store, &tokens_out, 501)?,
            Err(NoRoom::TokensOut { at_most: 2_500 })
        );
        assert_eq!(rows(&store)?, 2);
        assert!(reserve(&mut store, &tokens_out, 500)?.is_ok());
        // The calls: that was the third, and there is no fourth.
        assert_eq!(
            reserve(&mut store, &tokens_out, 0)?,
            Err(NoRoom::Calls { at_most: 3 })
        );
        assert_eq!(rows(&store)?, 3);

        // The tokens in: each call reserves 10,000 of 25,000, so a third
        // has no room, though no call was counted as taking in a token.
        let tokens_in = a_session("b")?;
        let narrow = ModelCaps {
            calls: 9,
            ..MODEL_CAPS
        };
        let reserve_under = |store: &mut Store| {
            store
                .reserve_model_call(&tokens_in, &narrow, &a_model_call(1), at)
                .map_err(|error| error.what)
        };
        assert!(reserve_under(&mut store)?.is_ok());
        assert!(reserve_under(&mut store)?.is_ok());
        assert_eq!(
            reserve_under(&mut store)?,
            Err(NoRoom::TokensIn { at_most: 25_000 })
        );
        // Once a call is counted as what it took in, the rest of its
        // reservation is free again.
        let ended = answered(100, 1);
        let reserved = Reservation {
            tokens_out: 1,
            tokens_in: 10_000,
        };
        let counted = model_call::counted_as(reserved, model_call::reply_of(&ended));
        store
            .count_model_call(&tokens_in, ModelCallNumber(1), &ended, counted, at)
            .map_err(|error| error.what)?;
        assert!(reserve_under(&mut store)?.is_ok());
        Ok(())
    }

    fn a_memo(
        tenant: &str,
        name: &str,
        text: &str,
        written_at: i64,
        fresh_until: i64,
    ) -> Result<Memo, &'static str> {
        Ok(Memo {
            tenant: Tenant::new(tenant).ok_or("bad tenant")?,
            name: MemoName::new(name).ok_or("bad memo name")?,
            text: text.to_owned(),
            written_by: a_session("a")?.id,
            written_at: Timestamp::from_millis(written_at),
            fresh_until: Timestamp::from_millis(fresh_until),
        })
    }

    #[test]
    fn memos_are_only_added_and_the_newest_under_a_name_is_the_one_found() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let ours = Tenant::new("tenant-a").ok_or("bad tenant")?;
        let theirs = Tenant::new("tenant-b").ok_or("bad tenant")?;
        let plan = MemoName::new("plan").ok_or("bad memo name")?;
        let newest = |store: &mut Store, tenant: &Tenant, name: &MemoName| {
            store
                .newest_memo(tenant, name)
                .map(|memo| memo.map(|memo| memo.text))
                .map_err(|error| error.what)
        };
        let fresh_names = |store: &mut Store, tenant: &Tenant, now: i64| {
            store
                .names_with_a_fresh_memo(tenant, Timestamp::from_millis(now))
                .map_err(|error| error.what)
        };
        assert_eq!(newest(&mut store, &ours, &plan)?, None);
        assert_eq!(fresh_names(&mut store, &ours, 150)?, 0);

        // Three memos under one name. The first would by its own time be
        // fresh the longest; the last one written is the newest all the same.
        let first = a_memo("tenant-a", "plan", "first", 100, 900)?;
        store.add_memo(&first).map_err(|error| error.what)?;
        assert_eq!(store.newest_memo(&ours, &plan), Ok(Some(first)));
        for memo in [
            a_memo("tenant-a", "plan", "second", 110, 200)?,
            a_memo("tenant-a", "plan", "third", 120, 300)?,
            a_memo("tenant-a", "other.note", "another name", 100, 400)?,
            a_memo("tenant-b", "plan", "another tenant's", 130, 900)?,
        ] {
            store.add_memo(&memo).map_err(|error| error.what)?;
        }
        assert_eq!(newest(&mut store, &ours, &plan)?.as_deref(), Some("third"));
        assert_eq!(
            newest(&mut store, &theirs, &plan)?.as_deref(),
            Some("another tenant's")
        );

        // A name counts while its newest memo is fresh, and only then:
        // `plan` until 300, though an older memo under it runs to 900.
        assert_eq!(fresh_names(&mut store, &ours, 150)?, 2);
        assert_eq!(fresh_names(&mut store, &ours, 299)?, 2);
        assert_eq!(fresh_names(&mut store, &ours, 300)?, 1);
        assert_eq!(fresh_names(&mut store, &ours, 400)?, 0);
        assert_eq!(fresh_names(&mut store, &ours, 119)?, 1);
        assert_eq!(fresh_names(&mut store, &theirs, 150)?, 1);

        // The database itself refuses to change or delete a memo.
        assert!(store.connection.execute("DELETE FROM memos", []).is_err());
        assert!(
            store
                .connection
                .execute("UPDATE memos SET fresh_until = 9999", [])
                .is_err()
        );
        // And memos outlast the program that wrote them.
        drop(store);
        let mut store = scratch.store()?;
        assert_eq!(newest(&mut store, &ours, &plan)?.as_deref(), Some("third"));
        Ok(())
    }

    #[test]
    fn a_session_that_was_flagged_stays_flagged_as_of_the_same_moment() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let session = a_session("a")?;
        let other = a_session("b")?;
        let start = Timestamp::from_millis(1_000);
        let tool = ToolName::new("read_order_note").ok_or("bad tool name")?;
        store
            .add_session(&session, &TokenHash::from_bytes([7; 32]), start)
            .map_err(|error| error.what)?;
        store
            .add_session(&other, &TokenHash::from_bytes([8; 32]), start)
            .map_err(|error| error.what)?;
        assert_eq!(store.flagged_sessions(), Ok(Vec::new()));

        // One entry is in the ledger when the session is flagged.
        store
            .append(&entry(key(1), 1, intent()?)?)
            .map_err(|error| error.what)?;
        assert_eq!(
            store.flag_session(&session, &tool, Timestamp::from_millis(1_500)),
            Ok(())
        );
        let flagged = Session {
            flagged: true,
            ..session.clone()
        };
        assert_eq!(store.session_named(&session.id), Ok(Some(flagged)));
        let as_flagged = vec![Flagged {
            session: session.id.clone(),
            policy: session.policy.clone(),
            ledger_entries_then: 1,
        }];
        assert_eq!(store.flagged_sessions(), Ok(as_flagged.clone()));

        // Flagging it again is no error and changes nothing, however far
        // the ledger has got since, and writes no second event.
        store
            .append(&entry(key(2), 1, intent()?)?)
            .map_err(|error| error.what)?;
        assert_eq!(
            store.flag_session(&session, &tool, Timestamp::from_millis(1_900)),
            Ok(())
        );
        assert_eq!(store.flagged_sessions(), Ok(as_flagged.clone()));
        let record = whole_record(&mut store)?;
        assert_eq!(
            kinds(&record)
                .iter()
                .filter(|kind| *kind == "session_flagged")
                .count(),
            1
        );
        check_record(&mut store)?;

        // The database itself refuses to lift a flag, or to move it, and to
        // have the flagged session's row deleted or written anew.
        for (change, refused_as) in [
            (
                "UPDATE sessions SET flagged_at = NULL, flagged_after = NULL",
                "stays flagged",
            ),
            (
                "UPDATE sessions SET flagged_after = 99 WHERE flagged_at IS NOT NULL",
                "stays flagged",
            ),
            (
                "UPDATE sessions SET flagged_at = 1 WHERE flagged_at IS NOT NULL",
                "stays flagged",
            ),
            (
                "DELETE FROM sessions WHERE flagged_at IS NOT NULL",
                "cannot be deleted",
            ),
            (
                "INSERT OR REPLACE INTO sessions (token_hash, session, tenant, policy, created_at, expires_at) \
                 SELECT token_hash, session, tenant, policy, created_at, expires_at FROM sessions \
                 WHERE flagged_at IS NOT NULL",
                "written once",
            ),
        ] {
            let refused = store
                .connection
                .execute(change, [])
                .err()
                .ok_or_else(|| format!("done: {change}"))?;
            assert!(
                refused.to_string().contains(refused_as),
                "{change}: {refused}"
            );
        }
        // Ending the session leaves its flag as it is.
        assert_eq!(store.end_session(&session.id, start), Ok(true));
        assert_eq!(store.flagged_sessions(), Ok(as_flagged));
        // The other session is untouched, and a session that does not
        // exist cannot be flagged.
        assert_eq!(store.session_named(&other.id), Ok(Some(other)));
        let unknown = Session {
            id: SessionId::new(&"f".repeat(32)).ok_or("bad session id")?,
            ..session
        };
        assert!(
            store
                .flag_session(&unknown, &tool, Timestamp::from_millis(1_950))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn a_file_whose_layout_was_changed_is_refused() -> TestResult {
        for change in [
            // A guard removed.
            "DROP TRIGGER ledger_entries_do_not_change",
            "DROP TRIGGER ledger_entries_are_not_deleted",
            "DROP TRIGGER counted_reads_are_not_deleted",
            "DROP TRIGGER a_flag_is_not_lifted",
            "DROP TRIGGER sessions_are_not_deleted",
            "DROP TRIGGER a_session_is_written_once",
            "DROP INDEX one_intent_and_one_settlement_per_attempt",
            // A guard replaced by one that does nothing.
            "DROP TRIGGER ledger_entries_are_not_deleted;
             CREATE TRIGGER ledger_entries_are_not_deleted BEFORE DELETE ON ledger BEGIN SELECT 1; END",
            // Something added that would act on every new entry.
            "CREATE TRIGGER extra AFTER INSERT ON ledger BEGIN DELETE FROM sessions; END",
            "CREATE TABLE extra (x)",
            // A table renamed, and renamed back: the file is no longer as it was laid out.
            "ALTER TABLE sessions RENAME TO other; ALTER TABLE other RENAME TO sessions",
        ] {
            let scratch = Scratch::new()?;
            drop(scratch.store()?);
            let other = Connection::open(scratch.0.join("store.sqlite3"))?;
            other.execute_batch(change)?;
            drop(other);
            assert!(scratch.store().is_err(), "opened after: {change}");
        }
        Ok(())
    }

    #[test]
    fn a_file_laid_out_by_another_version_is_refused() -> TestResult {
        let scratch = Scratch::new()?;
        drop(scratch.store()?);
        let other = Connection::open(scratch.0.join("store.sqlite3"))?;
        other.pragma_update(None, "user_version", 99)?;
        drop(other);
        assert!(scratch.store().is_err());

        // An earlier layout. There is no conversion: see
        // `docs/decisions/0024`, `0028`, `0029`, `0030` and `0033`.
        let scratch = Scratch::new()?;
        drop(scratch.store()?);
        let other = Connection::open(scratch.0.join("store.sqlite3"))?;
        other.pragma_update(None, "user_version", 2)?;
        drop(other);
        let refused = scratch.store().err().unwrap_or_default();
        assert!(
            refused.contains("layout version 2, expected 7"),
            "{refused}"
        );
        Ok(())
    }

    /// Every stored event, oldest first.
    fn whole_record(store: &mut Store) -> Result<Vec<StoredEvent>, String> {
        let mut events = Vec::new();
        store
            .each_event(0, None, &mut |stored| {
                events.push(stored);
                ControlFlow::Continue(())
            })
            .map_err(|error| error.what)?;
        Ok(events)
    }

    /// The kinds of the stored events, in order.
    fn kinds(events: &[StoredEvent]) -> Vec<String> {
        events
            .iter()
            .map(|stored| {
                let event = Json::parse(stored.content.as_bytes()).ok();
                event
                    .as_ref()
                    .and_then(Json::as_object)
                    .and_then(|members| members.get("event"))
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    }

    /// Fails unless the record's chain holds and it agrees with the ledger.
    fn check_record(store: &mut Store) -> Result<Option<Head>, String> {
        let ledger = store.whole_ledger().map_err(|error| error.what)?;
        let mut check = RecordCheck::new(&ledger, None);
        for stored in whole_record(store)? {
            check.next(&stored).map_err(|broken| broken.why)?;
        }
        check.holds().map_err(|broken| broken.why)
    }

    #[test]
    fn every_ledger_entry_is_stored_with_the_event_that_reports_it() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        for stored in [
            entry(key(1), 1, intent()?)?,
            entry(key(2), 1, approved_intent_shared_across_the_tenant()?)?,
            entry(key(1), 1, receipt(Effect::Happened))?,
            entry(key(2), 1, resolution(Effect::DidNotHappen))?,
        ] {
            store.append(&stored).map_err(|error| error.what)?;
        }
        let record = whole_record(&mut store)?;
        assert_eq!(
            kinds(&record),
            [
                "intent_recorded",
                "intent_recorded",
                "receipt_recorded",
                "resolution_recorded"
            ]
        );
        // A receipt's event names the session of its attempt's intent,
        // which the receipt itself does not hold.
        assert_eq!(
            record
                .iter()
                .map(|stored| stored.session.as_deref())
                .collect::<Vec<_>>(),
            [
                Some("1".repeat(32).as_str()),
                Some("2".repeat(32).as_str()),
                Some("1".repeat(32).as_str()),
                Some("2".repeat(32).as_str())
            ]
        );
        let head = check_record(&mut store)?.ok_or("the record is empty")?;
        assert_eq!(head.sequence, 4);

        // The record survives reopening, and nothing of a refused entry is in it.
        drop(store);
        let mut store = scratch.store()?;
        assert!(store.append(&entry(key(1), 1, intent()?)?).is_err());
        assert_eq!(whole_record(&mut store)?, record);
        check_record(&mut store)?;
        Ok(())
    }

    #[test]
    fn the_database_itself_refuses_to_change_or_delete_an_event() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        store
            .append(&entry(key(1), 1, intent()?)?)
            .map_err(|error| error.what)?;
        assert!(
            store
                .connection
                .execute("UPDATE events SET content = '{}'", [])
                .is_err()
        );
        assert!(store.connection.execute("DELETE FROM events", []).is_err());
        assert_eq!(check_record(&mut store)?.map(|head| head.sequence), Some(1));
        Ok(())
    }

    #[test]
    fn a_session_made_or_ended_is_stored_with_its_event() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let session = a_session("a")?;
        let start = Timestamp::from_millis(1_000);
        store
            .add_session(&session, &TokenHash::from_bytes([7; 32]), start)
            .map_err(|error| error.what)?;
        // A second session with the same token is refused, and leaves no event.
        assert!(
            store
                .add_session(&a_session("b")?, &TokenHash::from_bytes([7; 32]), start)
                .is_err()
        );
        assert_eq!(store.end_session(&session.id, start), Ok(true));
        // Ending it again changes nothing and writes nothing.
        assert_eq!(store.end_session(&session.id, start), Ok(false));
        let record = whole_record(&mut store)?;
        assert_eq!(kinds(&record), ["session_made", "session_ended"]);
        check_record(&mut store)?;
        Ok(())
    }

    /// An event that the session runner might hand in for a session.
    fn handed_in(session: &Session, number: u64, what: HandedIn) -> Event {
        Event {
            at: Timestamp::from_millis(5_000),
            said: Said::HandedIn {
                tenant: session.tenant.clone(),
                session: session.id.clone(),
                number,
                seen_at: Timestamp::from_millis(4_000),
                what,
            },
        }
    }

    fn report(session: &Session, number: u64) -> Event {
        handed_in(
            session,
            number,
            HandedIn::Report {
                text: format!("{{\"claimed\":\"said\",\"text\":\"{number}\"}}"),
            },
        )
    }

    #[test]
    fn handed_in_events_are_taken_all_or_none() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let session = a_session("a")?;
        let source = Source::SandboxProgram;
        let mut hand_in = |events: &[Event]| {
            store
                .record_handed_in(&session.id, source, events)
                .map_err(|error| error.what)
        };
        assert_eq!(
            hand_in(&[report(&session, 1), report(&session, 2)])?,
            Ok(())
        );
        // A count may jump: three events are then known to be missing.
        assert_eq!(hand_in(&[report(&session, 6)])?, Ok(()));
        // A count that stands still or goes back is refused, with the
        // events beside it that would have been taken.
        assert_eq!(
            hand_in(&[report(&session, 7), report(&session, 7)])?,
            Err(NotTaken::CountDoesNotGoUp { last: 7 })
        );
        assert_eq!(
            hand_in(&[report(&session, 6)])?,
            Err(NotTaken::CountDoesNotGoUp { last: 6 })
        );
        // Another source's event, or another session's, is not this batch's.
        let other = a_session("b")?;
        assert!(hand_in(&[report(&other, 8)]).is_err());
        assert!(hand_in(&[handed_in(&session, 8, HandedIn::CommandStarted)]).is_err());

        let record = whole_record(&mut store)?;
        assert_eq!(
            record
                .iter()
                .map(|stored| stored.number)
                .collect::<Vec<_>>(),
            [Some(1), Some(2), Some(6)]
        );
        check_record(&mut store)?;
        Ok(())
    }

    #[test]
    fn the_record_takes_only_so_many_events_of_a_source_for_one_session() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let session = a_session("a")?;
        let source = Source::SessionRunner;
        let most = source.most_for_one_session().ok_or("no limit")?;
        let all: Vec<Event> = (1..=most)
            .map(|number| handed_in(&session, number, HandedIn::CommandStarted))
            .collect();
        assert_eq!(
            store.record_handed_in(&session.id, source, &all),
            Ok(Ok(()))
        );
        let one_more = [handed_in(&session, most + 1, HandedIn::CommandStarted)];
        assert_eq!(
            store.record_handed_in(&session.id, source, &one_more),
            Ok(Err(NotTaken::Full { most }))
        );
        // Another session's count is its own.
        let other = a_session("b")?;
        let first = [handed_in(&other, 1, HandedIn::CommandStarted)];
        assert_eq!(
            store.record_handed_in(&other.id, source, &first),
            Ok(Ok(()))
        );
        Ok(())
    }

    #[test]
    fn one_sessions_events_come_with_what_was_recorded_between_them() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let (ours, theirs) = (a_session("a")?, a_session("b")?);
        let started = |ledger_entries| {
            by_the_gateway(
                Timestamp::from_millis(3_000),
                GatewayEvent::Started { ledger_entries },
            )
        };
        let start = Timestamp::from_millis(1_000);
        store.record(&started(0)).map_err(|error| error.what)?;
        store
            .add_session(&ours, &TokenHash::from_bytes([1; 32]), start)
            .map_err(|error| error.what)?;
        store
            .add_session(&theirs, &TokenHash::from_bytes([2; 32]), start)
            .map_err(|error| error.what)?;
        store.record(&started(0)).map_err(|error| error.what)?;
        assert_eq!(store.end_session(&ours.id, start), Ok(true));
        store.record(&started(0)).map_err(|error| error.what)?;

        let mut places = Vec::new();
        store
            .each_event(0, Some(&ours.id), &mut |stored| {
                places.push(stored.sequence);
                ControlFlow::Continue(())
            })
            .map_err(|error| error.what)?;
        // Its own two events, and the gateway's start between them. Not
        // the other session's event, and not the starts before and after.
        assert_eq!(places, [2, 4, 5]);

        // What comes after a place, and stopping when told to.
        let mut places = Vec::new();
        store
            .each_event(3, None, &mut |stored| {
                places.push(stored.sequence);
                if stored.sequence == 5 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
            .map_err(|error| error.what)?;
        assert_eq!(places, [4, 5]);
        Ok(())
    }

    #[test]
    fn a_store_that_others_could_read_or_write_is_refused() -> TestResult {
        let scratch = Scratch::new()?;
        drop(scratch.store()?);
        let file = scratch.0.join("store.sqlite3");
        for mode in [0o644, 0o640, 0o606, 0o660] {
            fs::set_permissions(&file, fs::Permissions::from_mode(mode))?;
            assert!(scratch.store().is_err(), "accepted mode {mode:o}");
        }
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
        assert!(scratch.store().is_ok());
        Ok(())
    }

    #[test]
    fn a_store_has_one_name_however_it_is_reached() -> TestResult {
        let scratch = Scratch::new()?;
        drop(scratch.store()?);
        let file = scratch.0.join("store.sqlite3");

        // Through a link to the file: refused.
        let link = scratch.0.join("alias.sqlite3");
        std::os::unix::fs::symlink(&file, &link)?;
        assert!(real_location(&link).is_err());
        assert!(Store::open(&link, Duration::from_millis(200)).is_err());

        // Through a link to its folder: the same name as the plain path.
        let folder_link = scratch.0.with_extension("alias");
        std::os::unix::fs::symlink(&scratch.0, &folder_link)?;
        let through_the_link = real_location(&folder_link.join("store.sqlite3"));
        fs::remove_file(&folder_link)?;
        assert_eq!(
            through_the_link.map_err(|error| error.what)?,
            real_location(&file).map_err(|error| error.what)?
        );

        // A name SQLite could read as an address is made an ordinary path.
        let located = real_location(Path::new("file:store.sqlite3?mode=memory"))
            .map_err(|error| error.what)?;
        assert!(located.is_absolute());
        assert!(located.ends_with("file:store.sqlite3?mode=memory"));
        Ok(())
    }

    #[test]
    fn the_store_is_readable_by_its_owner_alone() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        store
            .append(&entry(key(1), 1, intent()?)?)
            .map_err(|error| error.what)?;
        for file in fs::read_dir(&scratch.0)? {
            let file = file?;
            let mode = file.metadata()?.permissions().mode();
            assert_eq!(mode & 0o077, 0, "{:?} has mode {mode:o}", file.file_name());
        }
        Ok(())
    }

    #[test]
    fn a_write_fails_instead_of_waiting_forever_when_the_file_is_held() -> TestResult {
        let scratch = Scratch::new()?;
        let mut store = scratch.store()?;
        let holder = Connection::open(scratch.0.join("store.sqlite3"))?;
        holder.execute_batch("BEGIN IMMEDIATE")?;
        assert!(store.append(&entry(key(1), 1, intent()?)?).is_err());
        holder.execute_batch("ROLLBACK")?;
        assert!(store.append(&entry(key(1), 1, intent()?)?).is_ok());
        Ok(())
    }
}
