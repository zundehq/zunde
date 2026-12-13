//! The interfaces this package reaches storage through.
//!
//! The rules in this package decide what to store and what a stored record
//! means. They cannot see a disk. A storage package implements these eight
//! interfaces, and the rules rely on what it reports. Whether storage tells
//! the truth, above all about an entry being durable, is what the crash tests
//! check.

use crate::ledger::Entry;
use crate::memory::{Memo, MemoName};
use crate::model_call::{
    Counted, Ended, ModelCallAsked, ModelCallNumber, ModelCaps, ModelUse, NoRoom, Reservation,
};
use crate::operation::OperationKey;
use crate::record::Event;
use crate::session::{Session, SessionId, Tenant, TokenHash};
use crate::time::Timestamp;
use crate::tool_contract::ToolName;

/// Storage could not do what was asked. The text is for the operator's log
/// and is never shown to an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageError {
    pub what: String,
}

/// Where the ledger's entries are kept.
pub trait LedgerStorage {
    /// Every entry recorded for one operation, oldest first.
    fn entries_of(&mut self, operation: &OperationKey) -> Result<Vec<Entry>, StorageError>;

    /// Every entry of every operation that has an intent written for this
    /// session, oldest first. It is what a session's caps are checked
    /// against (`budget.rs`).
    fn entries_of_session(&mut self, session: &SessionId) -> Result<Vec<Entry>, StorageError>;

    /// Adds one entry to the end of the ledger. Returns only when the entry
    /// is durable: on disk, and still there after a crash.
    ///
    /// Storage must refuse a second intent for the same operation and
    /// attempt, and a second receipt or resolution for it.
    ///
    /// Storage that also keeps the record adds, in the same step, the event
    /// that `record::event::of_ledger_entry` gives for the entry: both are
    /// durable, or neither is.
    fn append(&mut self, entry: &Entry) -> Result<(), StorageError>;
}

/// Where the record's events are kept.
pub trait RecordStorage {
    /// Adds one event to the end of the record. Returns only when the
    /// event is durable.
    fn record(&mut self, event: &Event) -> Result<(), StorageError>;
}

/// Where the count of a session's reads is kept. A read leaves nothing in
/// the ledger, so a cap on a session's reads of a tool needs a count of
/// its own. A call of one of the gateway's own tools is counted here too,
/// as a read of that tool: it leaves nothing in the ledger either
/// (`own_tools.rs`).
pub trait ReadStorage {
    /// How many reads of this tool were counted for this session.
    fn reads_of(&mut self, session: &SessionId, tool: &ToolName) -> Result<u64, StorageError>;

    /// Counts one more. Returns only when the count is durable.
    fn count_read(
        &mut self,
        session: &SessionId,
        tool: &ToolName,
        at: Timestamp,
    ) -> Result<(), StorageError>;
}

/// Where it is kept that a session was handed untrusted content
/// (`content_gate.rs`).
pub trait FlagStorage {
    /// Flags the session, if it is not flagged yet, and names the tool
    /// whose answer it is flagged for. Returns only when the flag is
    /// durable. A session that is flagged already stays as it is, and that
    /// is no error.
    ///
    /// Storage keeps, with the flag, how many entries the ledger held when
    /// it was set, and never lifts a flag. Storage that also keeps the
    /// record adds, in the same step, the event that says the session was
    /// flagged.
    fn flag_session(
        &mut self,
        session: &Session,
        tool: &ToolName,
        at: Timestamp,
    ) -> Result<(), StorageError>;
}

/// Where memos are kept (`memory.rs`).
pub trait MemoStorage {
    /// Adds one memo. Returns only when the memo is durable. Storage never
    /// changes a memo and never removes one: a newer memo under the same
    /// name takes its place by being newer.
    fn add_memo(&mut self, memo: &Memo) -> Result<(), StorageError>;

    /// The memo a tenant wrote last under this name, if it wrote one.
    fn newest_memo(
        &mut self,
        tenant: &Tenant,
        name: &MemoName,
    ) -> Result<Option<Memo>, StorageError>;

    /// Under how many names the memo a tenant wrote last is fresh at `now`.
    fn names_with_a_fresh_memo(
        &mut self,
        tenant: &Tenant,
        now: Timestamp,
    ) -> Result<u64, StorageError>;
}

/// Where a session's model calls are kept: what each reserved, and what it
/// was counted as (`model_call.rs`).
pub trait ModelCallStorage {
    /// Counts one more model call for the session and reserves the most it
    /// can use, unless a cap leaves no room for it. What the session has
    /// used is read, the room is looked for ([`crate::model_call::room_for`])
    /// and the reservation is written in one step, so of two calls that
    /// both want the last of the room, the second finds what the first
    /// reserved. Returns only when the reservation is durable.
    fn reserve_model_call(
        &mut self,
        session: &Session,
        caps: &ModelCaps,
        asked: &ModelCallAsked,
        at: Timestamp,
    ) -> Result<Result<(ModelCallNumber, Reservation), NoRoom>, StorageError>;

    /// Writes what a call that reserved its room is counted as. From then
    /// on that stands in the session's use in place of the reservation. A
    /// call is counted once, and only if it reserved. Returns only when
    /// the count is durable.
    ///
    /// Storage that also keeps the record adds, in the same step, the
    /// event that says how the call ended and what it was counted as.
    fn count_model_call(
        &mut self,
        session: &Session,
        call: ModelCallNumber,
        ended: &Ended,
        counted: Counted,
        at: Timestamp,
    ) -> Result<(), StorageError>;

    /// What a session's model calls have used: for each call what it was
    /// counted as, and for a call that was not counted, what it reserved.
    fn model_use_of(&mut self, session: &SessionId) -> Result<ModelUse, StorageError>;
}

/// What became of counting one call of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallCounted {
    /// Counted, and the session has calls left.
    Counted,
    /// Counted, and it was the last call the session may make.
    TheLastOne,
    /// Not counted: the session has made every call it may make.
    OutOfCalls,
}

/// Where the count of all of a session's calls is kept. The cap it is
/// held to is the policy's `calls_in_all` (`policy.rs`).
pub trait CallStorage {
    /// Counts one more call for the session, unless it has made `at_most`
    /// already. The look and the count are one step, so of two calls that
    /// both want the last one, one is told [`CallCounted::OutOfCalls`].
    /// Returns only when the count is durable.
    ///
    /// Storage that also keeps the record adds, in the same step as the
    /// count that reaches `at_most`, the event that says the session is out
    /// of calls.
    fn count_call(
        &mut self,
        session: &Session,
        at_most: u64,
        at: Timestamp,
    ) -> Result<CallCounted, StorageError>;

    /// How many calls were counted for the session.
    fn calls_of(&mut self, session: &SessionId) -> Result<u64, StorageError>;
}

/// Where sessions are kept.
pub trait SessionStorage {
    /// The session whose token has this hash, if there is one.
    fn session_with_token_hash(
        &mut self,
        hash: &TokenHash,
    ) -> Result<Option<Session>, StorageError>;

    /// The session with this name, if there is one.
    fn session_named(&mut self, id: &SessionId) -> Result<Option<Session>, StorageError>;
}
