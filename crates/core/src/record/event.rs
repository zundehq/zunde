//! One event: who says it, and what it says. The format is version 1, in
//! `contracts/events/`.
//!
//! Two things are decided here and nowhere else:
//!
//! - **Which source may say which kind of event.** A kind that belongs to
//!   the gateway cannot be read as another source's, so nothing handed in
//!   at the operator door can pass as the gateway's own.
//! - **What a program in a sandbox says is one kind, [`HandedIn::Report`],
//!   and its content is one string.** It is never opened here, and nothing
//!   in it can set another field of an event.
//!
//! An observed event holds no credential, no session token, no arguments of
//! a tool call and no answer of an outside system (invariant 10).
//!
//! How an event is written and read is in `format.rs`.

use crate::approval::{Answer, ApprovalId};
use crate::ledger::{Attempt, ChainedEntry, Effect, EntryKind, SettledBy};
use crate::model_call::{CutOff, Heard, ModelCallNumber};
use crate::operation::{OperationKey, Scope};
use crate::outcome::Outcome;
use crate::policy::PolicyName;
use crate::session::{SessionId, Tenant};
use crate::time::Timestamp;
use crate::tool_contract::ToolName;

/// The version of the event format written and read here.
pub const FORMAT_VERSION: u64 = 1;

/// The most bytes of one report that the record keeps.
pub const MOST_REPORT_BYTES: usize = 4096;
/// The most bytes of one piece of text taken from the sandbox runtime's log.
pub const MOST_LOG_TEXT_BYTES: usize = 512;
/// The most bytes of a name the session runner gives: a sandbox, an image.
pub const MOST_NAME_BYTES: usize = 256;

/// Who saw what an event says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// The gateway, about what it did itself.
    Gateway,
    /// The session runner, on the host, about the sealed session it runs.
    SessionRunner,
    /// The sandbox runtime, in its own log of a sandbox.
    SandboxRuntime,
    /// Whatever runs in a sandbox, in what it printed.
    SandboxProgram,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Gateway => "gateway",
            Source::SessionRunner => "session_runner",
            Source::SandboxRuntime => "sandbox_runtime",
            Source::SandboxProgram => "sandbox_program",
        }
    }

    pub fn from_name(name: &str) -> Option<Source> {
        match name {
            "gateway" => Some(Source::Gateway),
            "session_runner" => Some(Source::SessionRunner),
            "sandbox_runtime" => Some(Source::SandboxRuntime),
            "sandbox_program" => Some(Source::SandboxProgram),
            _ => None,
        }
    }

    /// Whether software on the host saw what the source says, or a program
    /// in a sandbox merely says it.
    pub fn standing(self) -> Standing {
        match self {
            Source::Gateway | Source::SessionRunner | Source::SandboxRuntime => Standing::Observed,
            Source::SandboxProgram => Standing::Claimed,
        }
    }

    /// The most events of this source that the record takes for one
    /// session. The gateway's own are not handed in and have no such limit.
    pub fn most_for_one_session(self) -> Option<u64> {
        match self {
            Source::Gateway => None,
            Source::SessionRunner => Some(200),
            Source::SandboxRuntime => Some(20_000),
            Source::SandboxProgram => Some(2_000),
        }
    }
}

/// How far an event is to be believed. Both words are in `docs/glossary.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Observed,
    Claimed,
}

impl Standing {
    pub fn name(self) -> &'static str {
        match self {
            Standing::Observed => "observed",
            Standing::Claimed => "claimed",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Standing> {
        match name {
            "observed" => Some(Standing::Observed),
            "claimed" => Some(Standing::Claimed),
            _ => None,
        }
    }
}

/// One event of the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// When the gateway recorded it.
    pub at: Timestamp,
    pub said: Said,
}

/// What an event says, and on whose word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// The gateway says it, about what it did itself.
    ByTheGateway {
        /// How many events of its own the gateway could not write since
        /// the last one it did write.
        not_recorded_before: u64,
        what: GatewayEvent,
    },
    /// Another source says it. The session runner handed it in at the
    /// operator door, for one session.
    HandedIn {
        tenant: Tenant,
        session: SessionId,
        /// The source's own count of its events for this session, from 1.
        /// A jump is the number of its events that are not in the record.
        number: u64,
        /// When the source saw it, by the source's own account.
        seen_at: Timestamp,
        what: HandedIn,
    },
}

/// Where a ledger entry is in the ledger's own chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerPlace {
    pub sequence: u64,
    /// The entry's hash, as 64 hexadecimal characters.
    pub hash: String,
}

/// What the gateway says of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayEvent {
    /// The gateway started on this store. Whatever was in flight before is
    /// over, and may have left no event.
    Started { ledger_entries: u64 },
    SessionMade {
        tenant: Tenant,
        session: SessionId,
        policy: PolicyName,
        expires_at: Timestamp,
    },
    /// The operator ended the session. A session whose time ran out writes
    /// no event: `SessionMade` says when that is.
    SessionEnded { tenant: Tenant, session: SessionId },
    /// The session was flagged: it is about to be handed untrusted content
    /// for the first time (invariant 17). It stays flagged.
    SessionFlagged {
        tenant: Tenant,
        session: SessionId,
        /// The tool whose answer it is flagged for.
        tool: ToolName,
        /// How many entries the ledger held then. An intent at a later
        /// place was written for a flagged session.
        ledger_entries: u64,
    },
    /// The session has made as many tool calls as its policy lets it make
    /// in all (invariant 16). It is written once, with the count of the
    /// call that reaches the cap. Every call after it is rejected and
    /// leaves no event of its own: such calls are counted
    /// (`RequestsRejected`, `Rejection::OutOfCalls`).
    SessionOutOfCalls {
        tenant: Tenant,
        session: SessionId,
        /// The calls the session has made, which is the most it may.
        calls: u64,
    },
    /// A model call that the model door had sent on, or had leave to send
    /// on, has ended and was counted (invariant 20). It is written in the
    /// same step as the count. A request the model door refused is no
    /// model call and leaves no event of its own: such requests are
    /// counted (`RequestsRejected`).
    ModelCallFinished {
        tenant: Tenant,
        session: SessionId,
        /// Which of the session's model calls it was: 1 for the first.
        call: ModelCallNumber,
        /// The model the call named, which its policy lists.
        model: String,
        /// What was heard of the model's provider.
        heard: Heard,
        /// Why the reply was not passed back to its end, if it was not.
        cut_off: Option<CutOff>,
        /// What the call counts as against the session's caps: what its
        /// reply said it used, and for what the reply did not say, the
        /// most it could have used.
        tokens_out: u64,
        tokens_in: u64,
        /// The reply said the call took in more than the policy says one
        /// call can. The cap on the tokens in may then have been passed.
        more_in_than_one_call_can_take: bool,
    },
    ToolCallFinished {
        tenant: Tenant,
        session: SessionId,
        outcome: Outcome,
        reason: Reason,
        /// The tool, if the name was one the gateway offers.
        tool: Option<ToolName>,
        /// The operation key, if the call got far enough to have one.
        operation: Option<OperationKey>,
        /// The call was stopped because its session was handed untrusted
        /// content: without that it would have been made as it stands, or
        /// could have been approved.
        blocked: bool,
        /// The call ended as done or failed, and the outside system's
        /// answer was not handed to the session: it is untrusted content,
        /// and the session could not be flagged first.
        answer_not_handed_over: bool,
    },
    /// Requests to the agent door that were no session's tool call, counted.
    RequestsRejected {
        reason: Rejection,
        count: u64,
        /// When the first of them came.
        since: Timestamp,
    },
    ApprovalAsked {
        tenant: Tenant,
        session: SessionId,
        tool: ToolName,
        operation: OperationKey,
        approval: ApprovalId,
        /// How long the request could be answered and used, from `at`.
        runs_out_in_ms: u64,
    },
    ApprovalAnswered {
        tenant: Tenant,
        session: SessionId,
        tool: ToolName,
        operation: OperationKey,
        approval: ApprovalId,
        answer: Answer,
    },
    /// A ledger entry was written. Storage writes this event in the same
    /// transaction as the entry, so the record knows of every entry.
    LedgerEntry {
        /// The tenant, the session and the tool of the attempt's intent.
        tenant: Tenant,
        session: SessionId,
        tool: ToolName,
        operation: OperationKey,
        attempt: Attempt,
        place: LedgerPlace,
        entry: LedgerEntryKind,
    },
}

/// Which kind of ledger entry an event reports, with what an observed
/// event may say of it: never the arguments, never the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerEntryKind {
    Intent {
        scope: Scope,
        approval: Option<ApprovalId>,
    },
    Receipt {
        effect: Effect,
    },
    Resolution {
        effect: Effect,
        settled_by: SettledBy,
    },
}

/// Why a request was rejected before it could be a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rejection {
    /// No session token, a wrong one, or an expired one.
    NoValidSessionToken,
    /// The request could not be read as the HTTP and JSON the agent door accepts.
    NotReadable,
    /// The gateway could not check the request: storage or the clock failed.
    CouldNotCheck,
    /// A tool call from a session that has made as many as it may in all.
    OutOfCalls,
    /// At the model door: a request that could not be read as HTTP, or
    /// that is not the one request a model call is.
    ModelCallNotReadable,
    /// At the model door: no session token, a wrong one, or an expired one.
    ModelCallWithoutSession,
    /// At the model door: a call that asks for what its session's policy
    /// does not grant of a model, or in a form the gateway does not send on.
    ModelCallDoesNotFit,
    /// At the model door: a call for which a cap of its session left no
    /// room.
    ModelCallNoRoom,
}

impl Rejection {
    pub const ALL: [Rejection; 8] = [
        Rejection::NoValidSessionToken,
        Rejection::NotReadable,
        Rejection::CouldNotCheck,
        Rejection::OutOfCalls,
        Rejection::ModelCallNotReadable,
        Rejection::ModelCallWithoutSession,
        Rejection::ModelCallDoesNotFit,
        Rejection::ModelCallNoRoom,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Rejection::NoValidSessionToken => "no_valid_session_token",
            Rejection::NotReadable => "not_readable",
            Rejection::CouldNotCheck => "could_not_check",
            Rejection::OutOfCalls => "out_of_calls",
            Rejection::ModelCallNotReadable => "model_call_not_readable",
            Rejection::ModelCallWithoutSession => "model_call_without_session",
            Rejection::ModelCallDoesNotFit => "model_call_does_not_fit",
            Rejection::ModelCallNoRoom => "model_call_no_room",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Rejection> {
        Rejection::ALL
            .into_iter()
            .find(|rejection| rejection.name() == name)
    }
}

/// Why a tool call ended as it did, as a short fixed word. The sentence
/// given to the agent is not written to events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    UnlistedTool,
    ArgumentsDoNotFit,
    HeaderDisagreesWithBody,
    /// Denied: the session's policy has no rule for the tool, or the call
    /// is above a limit the policy forbids.
    ForbiddenByPolicy,
    /// Denied: the operator said no to this call.
    DeniedByOperator,
    /// Denied: the session ended, or was ended, before the call's intent
    /// was written.
    SessionEnded,
    /// Denied: the session has used up what its policy lets it use of the
    /// tool, or this call would take it past that.
    CapReached,
    /// Denied: the session has less time left than the gateway waits for
    /// an outside system's answer.
    NotEnoughTimeLeft,
    /// Denied: the session was handed untrusted content, and its policy
    /// denies this tool to such a session.
    UntrustedContent,
    /// Held: an approval is needed and the operator has not answered yet.
    /// The request is still open.
    StillWaitingForApproval,
    /// Held: the request for approval ran out of time.
    NoApprovalInTime,
    /// Held: the session has as many requests for approval waiting as it may.
    TooManyWaiting,
    /// Refused: the gateway could not finish its checks.
    CouldNotCheck,
    /// Refused: the session was flagged after this call was judged. Made
    /// again, the call is judged as a flagged session's.
    FlaggedMeanwhile,
    /// Unresolved: sent, and no definite answer came back or could be recorded.
    NoReceipt,
    /// Unresolved: an earlier attempt has no receipt, and asking the outside
    /// system did not settle it.
    StillUnresolved,
    /// Done or failed: nothing was sent, the ledger already held the answer.
    AnsweredFromTheLedger,
    /// Done: nothing was sent, the outside system confirmed an earlier attempt.
    SettledByVerifying,
    /// Done or failed: sent now, and the receipt is recorded.
    Sent,
    /// Failed: sent now, and the outside system refused the call because
    /// the thing it acts on is not at the version the call names. The
    /// receipt is recorded.
    Stale,
    /// Done: a tool that only reads was asked now, and answered.
    Read,
    /// Refused: a tool that only reads was asked now, and gave no answer
    /// that could be passed on.
    ReadNotAnswered,
    /// Done: the gateway keeps the text for the session's tenant (`remember`).
    Remembered,
    /// Done: the tenant's newest memo under the name is fresh, and the
    /// answer is its text (`recall`).
    Recalled,
    /// Failed: the tenant's newest memo under the name is past its time.
    /// Nothing was served (`recall`).
    MemoTooOld,
    /// Failed: the tenant has no memo under the name (`recall`).
    NothingRemembered,
    /// Done: the session was told how it stands (`session_status`).
    StatusGiven,
}

impl Reason {
    pub const ALL: [Reason; 27] = [
        Reason::UnlistedTool,
        Reason::ArgumentsDoNotFit,
        Reason::HeaderDisagreesWithBody,
        Reason::ForbiddenByPolicy,
        Reason::DeniedByOperator,
        Reason::SessionEnded,
        Reason::CapReached,
        Reason::NotEnoughTimeLeft,
        Reason::UntrustedContent,
        Reason::StillWaitingForApproval,
        Reason::NoApprovalInTime,
        Reason::TooManyWaiting,
        Reason::CouldNotCheck,
        Reason::FlaggedMeanwhile,
        Reason::NoReceipt,
        Reason::StillUnresolved,
        Reason::AnsweredFromTheLedger,
        Reason::SettledByVerifying,
        Reason::Sent,
        Reason::Stale,
        Reason::Read,
        Reason::ReadNotAnswered,
        Reason::Remembered,
        Reason::Recalled,
        Reason::MemoTooOld,
        Reason::NothingRemembered,
        Reason::StatusGiven,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Reason::UnlistedTool => "unlisted_tool",
            Reason::ArgumentsDoNotFit => "arguments_do_not_fit",
            Reason::HeaderDisagreesWithBody => "header_disagrees_with_body",
            Reason::ForbiddenByPolicy => "forbidden_by_policy",
            Reason::DeniedByOperator => "denied_by_operator",
            Reason::SessionEnded => "session_ended",
            Reason::CapReached => "cap_reached",
            Reason::NotEnoughTimeLeft => "not_enough_time_left",
            Reason::UntrustedContent => "untrusted_content",
            Reason::StillWaitingForApproval => "still_waiting_for_approval",
            Reason::NoApprovalInTime => "no_approval_in_time",
            Reason::TooManyWaiting => "too_many_waiting",
            Reason::CouldNotCheck => "could_not_check",
            Reason::FlaggedMeanwhile => "flagged_meanwhile",
            Reason::NoReceipt => "no_receipt",
            Reason::StillUnresolved => "still_unresolved",
            Reason::AnsweredFromTheLedger => "answered_from_the_ledger",
            Reason::SettledByVerifying => "settled_by_verifying",
            Reason::Sent => "sent",
            Reason::Stale => "stale",
            Reason::Read => "read",
            Reason::ReadNotAnswered => "read_not_answered",
            Reason::Remembered => "remembered",
            Reason::Recalled => "recalled",
            Reason::MemoTooOld => "memo_too_old",
            Reason::NothingRemembered => "nothing_remembered",
            Reason::StatusGiven => "status_given",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Reason> {
        Reason::ALL.into_iter().find(|reason| reason.name() == name)
    }
}

/// What a source other than the gateway says. Each kind belongs to one
/// source, which [`HandedIn::source`] names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandedIn {
    // The session runner's own account of a sealed session.
    /// The sandbox exists. Nothing of the caller's runs in it yet.
    SandboxMade {
        sandbox: String,
        image: String,
        /// The agent door as the sandbox reaches it: a name and a port.
        agent_door: String,
    },
    /// What the sandbox runtime said it enforces was compared with the
    /// reviewed policy.
    SandboxPolicyChecked {
        moment: Moment,
        found: PolicyFound,
    },
    CommandStarted,
    CommandOver {
        how: HowItEnded,
        /// The command's exit code, if it ran to its end.
        exit_code: Option<u8>,
    },
    /// The runner has finished reading one of the two sources it reads.
    SourceClosed {
        of: Source,
        /// How many lines of that source the runner read.
        lines: u64,
        /// How many events it made of them, whether or not the gateway
        /// took them all.
        made: u64,
        read: HowRead,
    },
    SessionTakenDown {
        /// Whether the sandbox, the stored token and the session at the
        /// gateway are all gone, as far as the runner could tell.
        nothing_left: bool,
    },

    // What the sandbox runtime's log says passed the sandbox's edge.
    Connection {
        decision: Decision,
        /// The program that asked, as the log names it.
        program: String,
        /// The address and port asked for.
        to: String,
        /// The rule the log names, if it names one.
        rule: Option<String>,
    },
    Request {
        decision: Decision,
        method: String,
        /// The address asked for. The log leaves it out of some lines.
        url: Option<String>,
        rule: Option<String>,
        /// The MCP method, where the log gives one: `tools/call`, for one.
        mcp_method: Option<String>,
        /// The tool a `tools/call` named, where the log gives it.
        tool: Option<String>,
    },
    PolicyLoaded {
        policy_version: u64,
        policy_hash: String,
    },

    // What a program in a sandbox printed.
    /// One line of a program's output, as text. It is a claim.
    Report {
        text: String,
    },
}

/// When a sandbox's policy was compared with the reviewed one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    BeforeTheCommand,
    AfterTheCommand,
}

impl Moment {
    pub fn name(self) -> &'static str {
        match self {
            Moment::BeforeTheCommand => "before_the_command",
            Moment::AfterTheCommand => "after_the_command",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Moment> {
        match name {
            "before_the_command" => Some(Moment::BeforeTheCommand),
            "after_the_command" => Some(Moment::AfterTheCommand),
            _ => None,
        }
    }
}

/// What the comparison of a sandbox's policy found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyFound {
    AsReviewed,
    NotAsReviewed,
    /// The sandbox runtime did not say what it enforces.
    NotRead,
}

impl PolicyFound {
    pub fn name(self) -> &'static str {
        match self {
            PolicyFound::AsReviewed => "as_reviewed",
            PolicyFound::NotAsReviewed => "not_as_reviewed",
            PolicyFound::NotRead => "not_read",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<PolicyFound> {
        match name {
            "as_reviewed" => Some(PolicyFound::AsReviewed),
            "not_as_reviewed" => Some(PolicyFound::NotAsReviewed),
            "not_read" => Some(PolicyFound::NotRead),
            _ => None,
        }
    }
}

/// How the session runner read a source it reads for the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HowRead {
    /// All of it, as far as the runner can tell.
    Whole,
    /// A part: the runner knows there was more than it read.
    InPart,
    /// All it could, and it found that the lines cannot all be the
    /// source's own. It made no events of them.
    NotBelieved,
}

impl HowRead {
    pub fn name(self) -> &'static str {
        match self {
            HowRead::Whole => "whole",
            HowRead::InPart => "in_part",
            HowRead::NotBelieved => "not_believed",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<HowRead> {
        match name {
            "whole" => Some(HowRead::Whole),
            "in_part" => Some(HowRead::InPart),
            "not_believed" => Some(HowRead::NotBelieved),
            _ => None,
        }
    }
}

/// How the command in a sandbox came to be over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HowItEnded {
    RanToItsEnd,
    TimeWasUp,
    GatewayWasGone,
    StoppedFromOutside,
}

impl HowItEnded {
    pub fn name(self) -> &'static str {
        match self {
            HowItEnded::RanToItsEnd => "ran_to_its_end",
            HowItEnded::TimeWasUp => "time_was_up",
            HowItEnded::GatewayWasGone => "gateway_was_gone",
            HowItEnded::StoppedFromOutside => "stopped_from_outside",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<HowItEnded> {
        match name {
            "ran_to_its_end" => Some(HowItEnded::RanToItsEnd),
            "time_was_up" => Some(HowItEnded::TimeWasUp),
            "gateway_was_gone" => Some(HowItEnded::GatewayWasGone),
            "stopped_from_outside" => Some(HowItEnded::StoppedFromOutside),
            _ => None,
        }
    }
}

/// What the sandbox's edge did with a connection or a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allowed,
    Denied,
}

impl Decision {
    pub fn name(self) -> &'static str {
        match self {
            Decision::Allowed => "allowed",
            Decision::Denied => "denied",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Decision> {
        match name {
            "allowed" => Some(Decision::Allowed),
            "denied" => Some(Decision::Denied),
            _ => None,
        }
    }
}

impl HandedIn {
    /// The one source that may say this kind of event.
    pub fn source(&self) -> Source {
        match self {
            HandedIn::SandboxMade { .. }
            | HandedIn::SandboxPolicyChecked { .. }
            | HandedIn::CommandStarted
            | HandedIn::CommandOver { .. }
            | HandedIn::SourceClosed { .. }
            | HandedIn::SessionTakenDown { .. } => Source::SessionRunner,
            HandedIn::Connection { .. }
            | HandedIn::Request { .. }
            | HandedIn::PolicyLoaded { .. } => Source::SandboxRuntime,
            HandedIn::Report { .. } => Source::SandboxProgram,
        }
    }

    pub(super) fn kind(&self) -> &'static str {
        match self {
            HandedIn::SandboxMade { .. } => "sandbox_made",
            HandedIn::SandboxPolicyChecked { .. } => "sandbox_policy_checked",
            HandedIn::CommandStarted => "command_started",
            HandedIn::CommandOver { .. } => "command_over",
            HandedIn::SourceClosed { .. } => "source_closed",
            HandedIn::SessionTakenDown { .. } => "session_taken_down",
            HandedIn::Connection { .. } => "connection",
            HandedIn::Request { .. } => "request",
            HandedIn::PolicyLoaded { .. } => "policy_loaded",
            HandedIn::Report { .. } => "report",
        }
    }
}

impl GatewayEvent {
    /// Whether the gateway writes this event in a step of its own. The
    /// others are stored together with a ledger entry, with the making,
    /// ending or flagging of a session, with the count of its last tool
    /// call, or with the count of a model call, and never carry the count
    /// of events that could not be written.
    pub(super) fn is_written_on_its_own(&self) -> bool {
        match self {
            GatewayEvent::SessionMade { .. }
            | GatewayEvent::SessionEnded { .. }
            | GatewayEvent::SessionFlagged { .. }
            | GatewayEvent::SessionOutOfCalls { .. }
            | GatewayEvent::ModelCallFinished { .. }
            | GatewayEvent::LedgerEntry { .. } => false,
            GatewayEvent::Started { .. }
            | GatewayEvent::ToolCallFinished { .. }
            | GatewayEvent::RequestsRejected { .. }
            | GatewayEvent::ApprovalAsked { .. }
            | GatewayEvent::ApprovalAnswered { .. } => true,
        }
    }

    pub(super) fn kind(&self) -> &'static str {
        match self {
            GatewayEvent::Started { .. } => "gateway_started",
            GatewayEvent::SessionMade { .. } => "session_made",
            GatewayEvent::SessionEnded { .. } => "session_ended",
            GatewayEvent::SessionFlagged { .. } => "session_flagged",
            GatewayEvent::SessionOutOfCalls { .. } => "session_out_of_calls",
            GatewayEvent::ModelCallFinished { .. } => "model_call_finished",
            GatewayEvent::ToolCallFinished { .. } => "tool_call_finished",
            GatewayEvent::RequestsRejected { .. } => "requests_rejected",
            GatewayEvent::ApprovalAsked { .. } => "approval_asked",
            GatewayEvent::ApprovalAnswered { .. } => "approval_answered",
            GatewayEvent::LedgerEntry { entry, .. } => match entry {
                LedgerEntryKind::Intent { .. } => "intent_recorded",
                LedgerEntryKind::Receipt { .. } => "receipt_recorded",
                LedgerEntryKind::Resolution { .. } => "resolution_recorded",
            },
        }
    }

    /// The session the event is about, if it is about one.
    fn session(&self) -> Option<&SessionId> {
        match self {
            GatewayEvent::Started { .. } | GatewayEvent::RequestsRejected { .. } => None,
            GatewayEvent::SessionMade { session, .. }
            | GatewayEvent::SessionEnded { session, .. }
            | GatewayEvent::SessionFlagged { session, .. }
            | GatewayEvent::SessionOutOfCalls { session, .. }
            | GatewayEvent::ModelCallFinished { session, .. }
            | GatewayEvent::ToolCallFinished { session, .. }
            | GatewayEvent::ApprovalAsked { session, .. }
            | GatewayEvent::ApprovalAnswered { session, .. }
            | GatewayEvent::LedgerEntry { session, .. } => Some(session),
        }
    }
}

/// The event that reports one ledger entry. `tenant`, `session` and `tool`
/// are those of the attempt's intent: a receipt and a resolution do not
/// hold them, so storage looks the intent up.
pub fn of_ledger_entry(
    stored: &ChainedEntry,
    tenant: &Tenant,
    session: &SessionId,
    tool: &ToolName,
) -> Event {
    let entry = match &stored.entry.kind {
        EntryKind::Intent {
            scope, approval, ..
        } => LedgerEntryKind::Intent {
            scope: *scope,
            approval: approval.clone(),
        },
        EntryKind::Receipt { effect, .. } => LedgerEntryKind::Receipt { effect: *effect },
        EntryKind::Resolution {
            effect, settled_by, ..
        } => LedgerEntryKind::Resolution {
            effect: *effect,
            settled_by: *settled_by,
        },
    };
    Event {
        at: stored.entry.at,
        said: Said::ByTheGateway {
            not_recorded_before: 0,
            what: GatewayEvent::LedgerEntry {
                tenant: tenant.clone(),
                session: session.clone(),
                tool: tool.clone(),
                operation: stored.entry.operation,
                attempt: stored.entry.attempt,
                place: LedgerPlace {
                    sequence: stored.sequence,
                    hash: stored.hash.to_hex(),
                },
                entry,
            },
        },
    }
}

impl Event {
    pub fn source(&self) -> Source {
        match &self.said {
            Said::ByTheGateway { .. } => Source::Gateway,
            Said::HandedIn { what, .. } => what.source(),
        }
    }

    /// The session the event is about, if it is about one.
    pub fn session(&self) -> Option<&SessionId> {
        match &self.said {
            Said::ByTheGateway { what, .. } => what.session(),
            Said::HandedIn { session, .. } => Some(session),
        }
    }

    /// The source's own count for its session. The gateway's events have none.
    pub fn number(&self) -> Option<u64> {
        match &self.said {
            Said::ByTheGateway { .. } => None,
            Said::HandedIn { number, .. } => Some(*number),
        }
    }
}
