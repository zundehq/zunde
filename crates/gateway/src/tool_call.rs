//! One tool call, from "what is asked" to its outcome.
//!
//! The steps are those of `docs/invariants.md`, in that order. Step 1, who
//! is calling, has already happened at the agent door: this code is reached
//! only with a valid session.
//!
//! The line that matters most is the call to `ledger::record_intent`, which
//! makes this call's intent durable.
//!
//! - **Before it, the call has sent nothing,** and an error ends it as
//!   refused. One case ends differently: the ledger already holds an
//!   unresolved attempt of the operation, and the outside system cannot say
//!   what became of it. That call ends as unresolved, and it too has sent
//!   nothing.
//! - **It needs a consent,** and there are two ways to one: policy allows
//!   the call as it stands (step 4), or the operator approved this very
//!   operation (step 6). Without one the code that writes the intent does
//!   not compile.
//! - **It needs room,** and time: in the use of the store that writes the
//!   intent, the session must still be running with time left for one
//!   request to the outside system, and the caps its policy sets on the
//!   tool must have room for the call (invariant 16). The ledger looks for
//!   room itself as it writes the intent, so this code cannot write one
//!   without the look.
//! - **After it, the call cannot end as refused.** It ends as done or failed
//!   only on a definite answer from the outside system that is also durably
//!   recorded. Anything else leaves the operation unresolved.
//!
//! A call of a tool that only reads leaves this path after step 4
//! ([`read_afresh`]). It has no operation, so there is no ledger to search
//! and no intent to write. It still needs a consent, time and room, and it
//! is counted against the session's caps before it is asked for.
//!
//! A call of one of the gateway's own tools leaves it at the same place
//! ([`answer_myself`]). Nothing is asked of an outside system: the gateway
//! answers from its store. It needs the same consent and room, and is
//! counted the same way before it is answered.
//!
//! **The untrusted-content gate** (invariant 17) is in three places here.
//! Every call's end passes [`hand_over`], which flags the session before an
//! answer that is untrusted content is handed to it. Step 4 judges the
//! call of a flagged session by what its policy still grants such a
//! session. And step 7 looks once more: a call that was judged before its
//! session was flagged is not carried out after.

use std::time::Duration;

use platform_core::approval::Asked;
use platform_core::budget::{self, Caps, NoRoom};
use platform_core::content_gate::{self, BecauseFlagged, WhenFlagged};
use platform_core::json::Json;
use platform_core::ledger::{self, Effect, Found, LedgerError, Permit, SettledBy, Unresolved};
use platform_core::memory::{self, MOST_FRESH_NAMES_OF_A_TENANT, MemoName, Recalled, ToRemember};
use platform_core::operation::{OperationKey, Scope, ToolCall};
use platform_core::outcome::Outcome;
use platform_core::own_tools::{self, OwnTool, Status};
use platform_core::policy::{self, CALLS_WITHOUT_A_POLICY, Consent, Policy, Verdict};
use platform_core::read::{self, NoPermit, ReadPermit};
use platform_core::record::{GatewayEvent, Reason};
use platform_core::secret::Secret;
use platform_core::session::{self, Session};
use platform_core::storage::{CallCounted, StorageError};
use platform_core::time::Timestamp;
use platform_core::tool_contract::{Does, HttpConnector, ReadConnector, ToolName, VersionBinding};

use crate::approval_queue::Waited;
use crate::clock;
use crate::crash_point;
use crate::gateway::{Gateway, StoreForACall};
use crate::outside::{self, Heard, Verified};
use crate::record;

/// How one tool call ended.
pub struct Finished {
    pub outcome: Outcome,
    /// What the agent is told. For done and failed it is the outside
    /// system's answer; for the rest, the reason.
    pub told: String,
    reason: Reason,
    tool: Option<ToolName>,
    operation: Option<OperationKey>,
    /// The call was stopped because its session was handed untrusted
    /// content (see [`Ended::blocked`]).
    blocked: bool,
    /// The call ended as done or failed, and the outside system's answer
    /// was not handed over: `told` is a fixed note in its place (see
    /// `hand_over`).
    pub answer_not_handed_over: bool,
}

const COULD_NOT_CHECK: &str = "The gateway could not finish its checks, so nothing was sent. The same call can be made again.";
const SESSION_ENDED: &str = "The session has ended. Nothing was sent.";
const NOT_ENOUGH_TIME_LEFT: &str =
    "The session has too little of its time left for this call. Nothing was sent.";
const UNTRUSTED_CONTENT: &str = "This session was handed content from outside that the operator does not answer for, \
     and its policy does not allow this tool after that. Nothing was sent.";
const FLAGGED_MEANWHILE: &str = "While this call waited, the session was handed content from outside that the operator does \
     not answer for, so the call was not carried out. Nothing was sent. The same call can be made again, \
     and is then judged afresh.";
const ANSWER_NOT_HANDED_OVER: &str = "The call ended as its outcome says, but its answer could not be handed over: the gateway \
     could not finish what it must do first. Making the same call again gives the answer.";
const READ_NOT_ANSWERED: &str = "The outside system gave no answer that could be passed on. This tool only reads, so nothing was changed. The same call can be made again.";
const NOT_KNOWN: &str = "It is not known whether this happened: the outside system gave no definite answer. \
     Nothing more is sent for this operation until that is settled. Making the same call again is safe: \
     the gateway first asks the outside system what happened, and sends nothing unless the answer is that nothing did.";

/// Whether a tool call was counted, and so may be handled.
pub enum Counted {
    /// It was counted, and the session may make it.
    Yes,
    /// The session has made as many tool calls as it may in all. Nothing
    /// is done for this one.
    OutOfCalls,
    /// The count could not be read or written. Nothing is done for the
    /// call: a call that is not counted is not handled.
    CouldNotCount,
}

/// Counts one tool call against the most its session may make in all
/// (invariant 16). The agent door asks this before anything else is done
/// for a tool call, so every call counts: denied, held, refused, answered
/// from the ledger, read, sent.
///
/// The count is the store's, and is durable before this returns. A
/// session whose policy the operator's file does not hold is denied every
/// call, and is held to a fixed number of them.
pub fn count(gateway: &Gateway, session: &Session) -> Counted {
    let at_most = gateway
        .policies
        .named(&session.policy)
        .map_or(CALLS_WITHOUT_A_POLICY, Policy::calls_in_all);
    let counted = clock::now()
        .and_then(|now| gateway.with_store(|store| store.count_call(session, at_most, now)));
    match counted {
        Some(CallCounted::Counted | CallCounted::TheLastOne) => Counted::Yes,
        Some(CallCounted::OutOfCalls) => Counted::OutOfCalls,
        None => Counted::CouldNotCount,
    }
}

/// Handles one tool call from a valid session, and writes its event.
pub fn handle(gateway: &Gateway, session: &Session, tool_name: &str, arguments: &Json) -> Finished {
    let decided = decide(gateway, session, tool_name, arguments);
    let finished = hand_over(gateway, session, decided);
    write_event(gateway, session, finished)
}

/// Flags the session before it is handed untrusted content (invariant 17).
/// Every call's end passes here on its way to the agent, whichever path it
/// took: sent now, read now, found in the ledger, or settled by verifying.
///
/// Whether a call's end hands over untrusted content is decided by its
/// outcome and its tool's contract, not by the path
/// (`content_gate::hands_over_untrusted_content`). The flag is durable
/// before this returns. If it cannot be written, the answer is not handed
/// over: the call keeps its outcome, which the ledger may already hold,
/// the agent is told a fixed note in the answer's place, and the call's
/// event says so.
///
/// `session` is the session as it was when the request arrived. One that
/// was flagged then is flagged for good, and nothing is written for it.
fn hand_over(gateway: &Gateway, session: &Session, finished: Finished) -> Finished {
    let not_handed_over = |finished: Finished| Finished {
        told: ANSWER_NOT_HANDED_OVER.to_owned(),
        answer_not_handed_over: true,
        ..finished
    };
    let Some(tool) = finished
        .tool
        .as_ref()
        .and_then(|tool| gateway.tools.get(tool))
    else {
        // A call that ends as done or failed names a tool the gateway
        // offers: `decide` took the name from the same list. Were one ever
        // not to, no contract would say what its answer is, and the answer
        // is not handed over.
        return match finished.outcome {
            Outcome::Done | Outcome::Failed => not_handed_over(finished),
            Outcome::Denied | Outcome::Held | Outcome::Refused | Outcome::Unresolved => finished,
        };
    };
    if session.flagged || !content_gate::hands_over_untrusted_content(tool, finished.outcome) {
        return finished;
    }
    let flagged = clock::now()
        .and_then(|now| gateway.with_store(|store| store.flag_session(session, &tool.name, now)));
    if flagged.is_none() {
        eprintln!(
            "gateway: a session could not be flagged, so an answer of {} was not handed to it",
            tool.name.as_str()
        );
        return not_handed_over(finished);
    }
    finished
}

/// Ends a call that could not be counted among its session's calls
/// (invariant 16): refused, with nothing looked at and nothing done. The
/// store that did not take the count will hardly take the event of this
/// end either, and an event that cannot be written is counted in the next
/// one that can (invariant 15).
pub fn refuse_uncounted(gateway: &Gateway, session: &Session) -> Finished {
    let finished = Finished {
        outcome: Outcome::Refused,
        told: COULD_NOT_CHECK.to_owned(),
        reason: Reason::CouldNotCheck,
        tool: None,
        operation: None,
        blocked: false,
        answer_not_handed_over: false,
    };
    write_event(gateway, session, finished)
}

/// Ends a tool call whose HTTP headers name a different method or tool than
/// its body (invariant 8). Nothing is looked up and nothing is sent.
pub fn deny_for_disagreeing_header(gateway: &Gateway, session: &Session) -> Finished {
    let finished = Finished {
        outcome: Outcome::Denied,
        told: "The request's headers name a different method or tool than its body.".to_owned(),
        reason: Reason::HeaderDisagreesWithBody,
        tool: None,
        operation: None,
        blocked: false,
        answer_not_handed_over: false,
    };
    write_event(gateway, session, finished)
}

/// Writes the one event that says how a tool call ended.
fn write_event(gateway: &Gateway, session: &Session, finished: Finished) -> Finished {
    record::write(
        gateway,
        GatewayEvent::ToolCallFinished {
            tenant: session.tenant.clone(),
            session: session.id.clone(),
            outcome: finished.outcome,
            reason: finished.reason,
            tool: finished.tool.clone(),
            operation: finished.operation,
            blocked: finished.blocked,
            answer_not_handed_over: finished.answer_not_handed_over,
        },
    );
    finished
}

/// How long a call waits for its turn at an operation (see step 5). It
/// covers the longest that the call ahead can take: asking the outside
/// system about an earlier attempt, waiting for the operator, then sending,
/// with six uses of the store around them (the search, a resolution, the
/// search again, the session before a request is opened, the intent, the
/// receipt), and a second to spare.
pub fn wait_for_a_turn(gateway: &Gateway) -> Duration {
    gateway
        .outside_wait
        .saturating_mul(2)
        .saturating_add(gateway.approvals.wait())
        .saturating_add(gateway.store_wait.saturating_mul(6))
        .saturating_add(Duration::from_secs(1))
}

fn decide(gateway: &Gateway, session: &Session, tool_name: &str, arguments: &Json) -> Finished {
    // Step 2: what is asked. The tool must be listed and the arguments must fit.
    const NO_SUCH_TOOL: &str = "No tool with that name is offered.";
    let Some(contract) = ToolName::new(tool_name).and_then(|name| gateway.tools.get(&name)) else {
        return Finished {
            outcome: Outcome::Denied,
            told: NO_SUCH_TOOL.to_owned(),
            reason: Reason::UnlistedTool,
            tool: None,
            operation: None,
            blocked: false,
            answer_not_handed_over: false,
        };
    };
    // To a session, the tools on offer are the ones its policy has a rule
    // for. Any other tool is denied here, in the words used for a tool that
    // does not exist, before its arguments are looked at: a session learns
    // nothing about a tool it may not use, not even that there is one.
    let policy = gateway.policies.named(&session.policy);
    if !policy.is_some_and(|policy| policy.has_a_rule_for(&contract.name)) {
        return Finished {
            outcome: Outcome::Denied,
            told: NO_SUCH_TOOL.to_owned(),
            reason: Reason::ForbiddenByPolicy,
            tool: Some(contract.name.clone()),
            operation: None,
            blocked: false,
            answer_not_handed_over: false,
        };
    }
    let denied_for_arguments = |told: String| Finished {
        outcome: Outcome::Denied,
        told,
        reason: Reason::ArgumentsDoNotFit,
        tool: Some(contract.name.clone()),
        operation: None,
        blocked: false,
        answer_not_handed_over: false,
    };
    if let Err(misfit) = contract.check_arguments(arguments) {
        return denied_for_arguments(format!(
            "The arguments do not fit the tool: {} {}.",
            misfit.at, misfit.reason
        ));
    }

    // Step 3: which operation it is. The key comes from what was asked and
    // from nothing the caller chose to call it. From here on the call is
    // this one value: policy, the request for approval and the intent are
    // each given it, and each works the key out from it.
    let Ok(canonical_arguments) = arguments.to_canonical() else {
        return denied_for_arguments(
            "The arguments hold a number that is not a plain whole number.".to_owned(),
        );
    };
    let call = ToolCall {
        scope: match &contract.does {
            Does::Effect { scope, .. } => *scope,
            // A read is no operation, and neither is a call of one of the
            // gateway's own tools. Its key says what was asked, within the
            // session, for the approval queue and the record.
            Does::Read { .. } | Does::Own(_) => Scope::Session,
        },
        session,
        tool: &contract.name,
        canonical_arguments: &canonical_arguments,
    };
    let operation = call.operation();
    let finished = |outcome, reason, told: String| Finished {
        outcome,
        told,
        reason,
        tool: Some(contract.name.clone()),
        operation: Some(operation),
        blocked: false,
        answer_not_handed_over: false,
    };
    let ended_as = |ended: Ended| Finished {
        blocked: ended.blocked,
        ..finished(ended.outcome, ended.reason, ended.told)
    };
    let refused = || {
        finished(
            Outcome::Refused,
            Reason::CouldNotCheck,
            COULD_NOT_CHECK.to_owned(),
        )
    };
    let unresolved = |reason| finished(Outcome::Unresolved, reason, NOT_KNOWN.to_owned());

    // Step 4: whether it is allowed. Policy comes before the ledger is
    // searched, so a session that may not make a call learns nothing from
    // the ledger about it. What is forbidden ends here. What is allowed as
    // it stands has its consent. What needs a person waits until step 6.
    //
    // Policy judges the session as it was when the request arrived: flagged
    // as handed untrusted content, or not (invariant 17).
    let leave = match policy::decide(policy, &call) {
        Verdict::Forbidden => {
            return finished(
                Outcome::Denied,
                Reason::ForbiddenByPolicy,
                "The session's policy does not allow this call. Nothing was sent.".to_owned(),
            );
        }
        Verdict::ForbiddenWhenFlagged => {
            return Finished {
                blocked: true,
                ..finished(
                    Outcome::Denied,
                    Reason::UntrustedContent,
                    UNTRUSTED_CONTENT.to_owned(),
                )
            };
        }
        Verdict::Allowed(consent) => Leave::Given(consent),
        Verdict::NeedsApproval {
            why,
            because_flagged,
        } => Leave::NeedsAPerson {
            why,
            because_flagged,
        },
    };

    // What the session may use up of this tool, and what it may still do
    // with it once it is flagged. Its policy has a rule for the tool, or
    // the call was denied above, so both are there. Like the credential
    // below: a missing piece refuses the call.
    let Some(caps) = policy.and_then(|policy| policy.caps_on(&contract.name)) else {
        return refused();
    };
    let Some(when_flagged) = policy.and_then(|policy| policy.when_flagged(&contract.name)) else {
        return refused();
    };

    // One of the gateway's own tools goes its own way from here: the
    // gateway answers it itself, and no outside system is asked.
    if let Does::Own(own) = &contract.does {
        let Some(calls_at_most) = policy.map(Policy::calls_in_all) else {
            return refused();
        };
        let limits = Limits { caps, when_flagged };
        return match answer_myself(
            gateway,
            &call,
            arguments,
            leave,
            limits,
            *own,
            calls_at_most,
        ) {
            Ok(answered) => finished(answered.outcome, answered.reason, answered.told),
            Err(ended) => ended_as(ended),
        };
    }

    // The credential the connector needs. The gateway does not start unless
    // the vault holds one for every tool that has a connector (`serve.rs`),
    // so this is not expected to fail. If it ever does, a missing piece
    // refuses the call.
    let Some(credential) = contract
        .credential()
        .and_then(|name| gateway.vault.credential(name))
    else {
        eprintln!(
            "gateway: the vault has no credential for the tool {}",
            contract.name.as_str()
        );
        return refused();
    };

    // A tool that only reads goes its own, shorter way from here. A tool
    // with an effect may be bound to a version (invariant 18): the version
    // is among the arguments, and nothing more is done about it here than
    // to let the outside system's reply say that it refused an old one.
    let (connector, bound) = match &contract.does {
        Does::Effect {
            connector, version, ..
        } => (connector, version.as_ref()),
        // Answered above. Should this ever be reached, nothing is sent.
        Does::Own(_) => return refused(),
        Does::Read { connector } => {
            let limits = Limits { caps, when_flagged };
            return match read_afresh(gateway, &call, leave, limits, connector, credential) {
                Ok(answer) => finished(Outcome::Done, Reason::Read, answer),
                Err(ended) => ended_as(ended),
            };
        }
    };

    // Step 5: whether it was asked before. One call at a time for one
    // operation, so that a second caller finds the first one's record. If
    // the call ahead takes longer than `wait_for_a_turn` allows for, the
    // wait ends and this call is refused, which is safe: the same call can
    // be made again.
    let Some(_turn) = gateway
        .in_flight
        .wait_for_turn(&operation, wait_for_a_turn(gateway))
    else {
        return refused();
    };
    let Some(found) = gateway.with_store(|store| ledger::search(store, &operation)) else {
        return refused();
    };
    let clearance = match found {
        Found::Done { answer } => {
            return finished(Outcome::Done, Reason::AnsweredFromTheLedger, answer);
        }
        Found::Failed { answer } => {
            return finished(Outcome::Failed, Reason::AnsweredFromTheLedger, answer);
        }
        Found::Clear(clearance) => clearance,
        Found::Unresolved(open) => match settle(gateway, connector, bound, credential, open) {
            Settled::Happened { answer } => {
                return finished(Outcome::Done, Reason::SettledByVerifying, answer);
            }
            Settled::StillUnresolved => return unresolved(Reason::StillUnresolved),
            // The earlier attempt is now recorded as having had no effect,
            // so the ledger gives leave for one more.
            Settled::HadNoEffect => {
                match gateway.with_store(|store| ledger::search(store, &operation)) {
                    Some(Found::Clear(clearance)) => clearance,
                    Some(Found::Done { .. } | Found::Failed { .. } | Found::Unresolved(_))
                    | None => return refused(),
                }
            }
        },
    };

    // Step 6: whether a person must agree. It comes after the search, so a
    // call for something already done was answered above and never asks the
    // operator again. The call waits here, still holding its turn.
    let room_now = |store: &mut dyn StoreForACall| budget::room_for(store, caps, &call);
    let consent = match consent_for(gateway, &call, leave, room_now) {
        Ok(consent) => consent,
        Err(ended) => return ended_as(ended),
    };

    // Step 7: the intent. Until it is durable there is no permit, and
    // without a permit nothing can be sent.
    crash_point::reached("before_intent");
    // The session is looked at once more, in the same use of the store that
    // writes the intent, at a time read with the store in hand. The call
    // may have waited a long time for its turn or for the operator, and the
    // session may have run out or been ended meanwhile. Ending a session
    // uses the store too, so once the operator has been told a session is
    // ended, no intent is written for it.
    //
    // So may the session have been flagged meanwhile, by another call's
    // answer. A call that was judged before the flag is not carried out
    // after it, so that no intent follows a flag unless the call was judged
    // as a flagged session's.
    //
    // The caps are looked at in that same use of the store, by the ledger
    // as it writes the intent. The intent is what uses the room up, so of
    // two calls that both want the last of it, the second finds the first
    // one's intent and is denied.
    let written = gateway.with_store(|store| -> Result<Result<Permit, NotNow>, LedgerError> {
        let looked = time_to_ask(gateway, store, session, when_flagged);
        let now = match looked.map_err(LedgerError::Storage)? {
            Ok(now) => now,
            Err(not_now) => return Ok(Err(not_now)),
        };
        match ledger::record_intent(store, clearance, consent, caps, &call, now)? {
            Ok(permit) => Ok(Ok(permit)),
            Err(no_room) => cap_reached(no_room).map(Err).map_err(LedgerError::Storage),
        }
    });
    let permit = match written {
        Some(Ok(permit)) => permit,
        Some(Err(not_now)) => return ended_as(not_now.ended()),
        None => return refused(),
    };
    crash_point::reached("after_intent_durable");

    // Step 8: the send. It takes the permit, so there is no second send.
    // From the durable intent on, the call can no longer end as refused.
    let (spent, heard) = outside::send(
        permit,
        connector,
        bound,
        credential,
        &canonical_arguments,
        gateway.outside_wait,
    );
    crash_point::reached("after_send");

    // Step 9: the receipt. Only a definite answer that is also durably
    // recorded ends the call as done or failed. A refusal for the version
    // the call names is a definite answer too: the effect did not happen.
    let (effect, answer, reason) = match heard {
        Heard::Definite { effect, answer } => (effect, answer, Reason::Sent),
        Heard::RefusedAsStale { answer } => (Effect::DidNotHappen, answer, Reason::Stale),
        Heard::NothingDefinite { why } => {
            eprintln!("gateway: no receipt for {}: {why}", spent.reference());
            return unresolved(Reason::NoReceipt);
        }
    };
    let recorded = clock::now().and_then(|now| {
        gateway.with_store(|store| ledger::record_receipt(store, spent, effect, &answer, now))
    });
    if recorded.is_none() {
        return unresolved(Reason::NoReceipt);
    }
    crash_point::reached("after_receipt_durable");
    match effect {
        Effect::Happened => finished(Outcome::Done, reason, answer),
        Effect::DidNotHappen => finished(Outcome::Failed, reason, answer),
    }
}

/// What step 4 leaves for step 6.
enum Leave {
    /// Policy allows the call as it stands.
    Given(Consent),
    /// Policy allows it only if the operator agrees.
    NeedsAPerson {
        why: String,
        /// Whether one reason, or the only one, is that the session is
        /// flagged.
        because_flagged: BecauseFlagged,
    },
}

/// What a session's policy holds one tool to, looked at where a read is
/// counted: the caps, and what a flagged session may still do.
#[derive(Clone, Copy)]
struct Limits<'a> {
    caps: &'a Caps,
    when_flagged: WhenFlagged,
}

/// Why nothing is asked of an outside system for a call that got as far as
/// step 7. It is found with the store in hand.
enum NotNow {
    /// The session ran out or was ended.
    SessionEnded,
    /// The session has less time left than one request to an outside
    /// system may take.
    NotEnoughTimeLeft,
    /// A cap its policy sets on the tool leaves no room. With what the
    /// agent is told.
    CapReached(String),
    /// The session was flagged as handed untrusted content after the call
    /// was judged.
    FlaggedMeanwhile,
    /// The clock could not be read.
    CouldNotCheck,
}

impl NotNow {
    fn ended(self) -> Ended {
        let (outcome, reason, told) = match self {
            NotNow::SessionEnded => (
                Outcome::Denied,
                Reason::SessionEnded,
                SESSION_ENDED.to_owned(),
            ),
            NotNow::NotEnoughTimeLeft => (
                Outcome::Denied,
                Reason::NotEnoughTimeLeft,
                NOT_ENOUGH_TIME_LEFT.to_owned(),
            ),
            NotNow::CapReached(told) => (Outcome::Denied, Reason::CapReached, told),
            NotNow::FlaggedMeanwhile => (
                Outcome::Refused,
                Reason::FlaggedMeanwhile,
                FLAGGED_MEANWHILE.to_owned(),
            ),
            NotNow::CouldNotCheck => (
                Outcome::Refused,
                Reason::CouldNotCheck,
                COULD_NOT_CHECK.to_owned(),
            ),
        };
        Ended {
            outcome,
            reason,
            told,
            blocked: false,
        }
    }
}

/// How a call ends when it does not end with the outside system's answer
/// to what it sent.
struct Ended {
    outcome: Outcome,
    reason: Reason,
    told: String,
    /// The call was stopped because its session was handed untrusted
    /// content: it needed the operator's yes for that reason alone, and
    /// did not get one. (A call that its rule denies to a flagged session
    /// is blocked too, and ends at step 4.)
    blocked: bool,
}

/// Reads the clock and looks at the session, with the store in hand
/// (step 7). Gives the time, for the intent.
///
/// A session that has ended is asked nothing for. Nor is one with less
/// time left than one request to an outside system may take: a call is not
/// begun that its session could not see the end of (invariant 16).
///
/// Nor is anything asked for a call that was judged before its session was
/// flagged, once it is, unless the tool's rule allows the tool to a flagged
/// session all the same (invariant 17). `session` is the session as it was
/// when the call was judged.
fn time_to_ask(
    gateway: &Gateway,
    store: &mut dyn StoreForACall,
    session: &Session,
    when_flagged: WhenFlagged,
) -> Result<Result<Timestamp, NotNow>, StorageError> {
    let Some(now) = clock::now() else {
        return Ok(Err(NotNow::CouldNotCheck));
    };
    let Some(left) = session::time_left(store, &session.id, now)? else {
        return Ok(Err(NotNow::SessionEnded));
    };
    if Duration::from_millis(left) < gateway.outside_wait {
        return Ok(Err(NotNow::NotEnoughTimeLeft));
    }
    if content_gate::flagged_since_judged(store, session, when_flagged)? {
        return Ok(Err(NotNow::FlaggedMeanwhile));
    }
    Ok(Ok(now))
}

/// What a cap that leaves no room ends a call as. An error if what the
/// session has used up could not be worked out: that refuses the call.
fn cap_reached(no_room: NoRoom) -> Result<NotNow, StorageError> {
    match no_room {
        NoRoom::Calls { at_most } => Ok(NotNow::CapReached(format!(
            "This session may make {at_most} calls of this tool, and has used them up. Nothing was sent."
        ))),
        NoRoom::Total { argument, at_most } => Ok(NotNow::CapReached(format!(
            "With this call, `{argument}` would add up to more than {at_most} over this session's calls \
             of this tool, which is the most its policy allows. Nothing was sent."
        ))),
        NoRoom::NotKnown(error) => Err(error),
    }
}

/// Step 6: whether a person must agree. Gives the call's consent: the one
/// policy gave at step 4, or the one the operator's yes gives.
///
/// Nobody is asked to approve what the session's caps have no room for, so
/// `room_now` looks at them first. That look decides nothing for good. The
/// one that counts is at step 7, where the ledger writes the intent or the
/// read is counted.
fn consent_for(
    gateway: &Gateway,
    call: &ToolCall,
    leave: Leave,
    room_now: impl FnOnce(&mut dyn StoreForACall) -> Result<(), NoRoom>,
) -> Result<Consent, Ended> {
    let (why, because_flagged) = match leave {
        Leave::Given(consent) => return Ok(consent),
        Leave::NeedsAPerson {
            why,
            because_flagged,
        } => (why, because_flagged),
    };
    let only_since_flagged = because_flagged == BecauseFlagged::Only;
    let looked = gateway.with_store(|store| match room_now(store) {
        Ok(()) => Ok(None),
        Err(no_room) => cap_reached(no_room).map(Some),
    });
    // The request tells the operator of the flag when the flag is a reason.
    // A request that does not is no request for this call then
    // (`core/src/approval.rs`).
    let asked = Asked::about(call, &why, because_flagged);
    match looked {
        // A call that only the flag sent to the operator, and that the
        // operator did not approve, was blocked: without the flag it would
        // have been made as it stands.
        Some(None) => ask_the_operator(gateway, call, &asked).map_err(|ended| Ended {
            blocked: only_since_flagged
                && matches!(
                    ended.reason,
                    Reason::DeniedByOperator
                        | Reason::StillWaitingForApproval
                        | Reason::NoApprovalInTime
                        | Reason::TooManyWaiting
                ),
            ..ended
        }),
        Some(Some(not_now)) => Err(not_now.ended()),
        None => Err(NotNow::CouldNotCheck.ended()),
    }
}

/// A call of a tool that only reads, from step 6 on (`core/src/read.rs`).
/// Gives the outside system's answer.
///
/// A read has no effect, so it is no operation: the ledger is not searched,
/// no intent is written, and no call waits for another's turn. Every read
/// is asked of the outside system afresh. What it shares with a call that
/// has an effect is everything that keeps a session within what it may do:
/// the consent, the session and its time, and the caps, with the read
/// counted before it is asked for.
fn read_afresh(
    gateway: &Gateway,
    call: &ToolCall,
    leave: Leave,
    limits: Limits,
    connector: &ReadConnector,
    credential: &Secret,
) -> Result<String, Ended> {
    let Limits { caps, when_flagged } = limits;
    let room_now = |store: &mut dyn StoreForACall| {
        budget::room_for_a_read(store, caps, &call.session.id, call.tool)
    };
    let consent = consent_for(gateway, call, leave, room_now)?;

    let counted = gateway.with_store(
        |store| -> Result<Result<ReadPermit, NotNow>, StorageError> {
            let now = match time_to_ask(gateway, store, call.session, when_flagged)? {
                Ok(now) => now,
                Err(not_now) => return Ok(Err(not_now)),
            };
            match read::permit(store, consent, caps, call, now) {
                Ok(permit) => Ok(Ok(permit)),
                Err(NoPermit::NoRoom(no_room)) => cap_reached(no_room).map(Err),
                Err(NoPermit::ConsentForAnotherCall) => {
                    eprintln!("gateway: a consent was offered for a read it was not given for");
                    Ok(Err(NotNow::CouldNotCheck))
                }
            }
        },
    );
    let permit = match counted {
        Some(Ok(permit)) => permit,
        Some(Err(not_now)) => return Err(not_now.ended()),
        None => return Err(NotNow::CouldNotCheck.ended()),
    };

    outside::read(
        permit,
        connector,
        credential,
        call.canonical_arguments,
        gateway.outside_wait,
    )
    .map_err(|why| {
        eprintln!(
            "gateway: a read of {} got no answer: {why}",
            call.tool.as_str()
        );
        Ended {
            outcome: Outcome::Refused,
            reason: Reason::ReadNotAnswered,
            told: READ_NOT_ANSWERED.to_owned(),
            blocked: false,
        }
    })
}

/// What one of the gateway's own tools is asked, read from the call's
/// arguments.
enum AskedOfTheGateway {
    ToRemember(ToRemember),
    ToRecall(MemoName),
    HowTheSessionStands,
}

/// How a call of one of the gateway's own tools ends when it is answered.
struct Answered {
    outcome: Outcome,
    reason: Reason,
    told: String,
}

/// A call of one of the gateway's own tools, from step 6 on
/// (`core/src/own_tools.rs`).
///
/// The gateway answers it from its store. Nothing is asked of an outside
/// system, so it is no operation: the ledger is not searched and no intent
/// is written. What it shares with every other call is what keeps a
/// session within what it may do: the consent, the session and its flag,
/// and the caps, with the call counted before it is answered.
///
/// The session needs no more time than to be still running: there is no
/// answer to wait for.
fn answer_myself(
    gateway: &Gateway,
    call: &ToolCall,
    arguments: &Json,
    leave: Leave,
    limits: Limits,
    own: OwnTool,
    calls_at_most: u64,
) -> Result<Answered, Ended> {
    let Limits { caps, when_flagged } = limits;
    // The arguments fit the tool's schema, which says what these readers
    // take. Should one of them disagree, nothing is done.
    let asked = match own {
        OwnTool::Remember => {
            ToRemember::from_arguments(arguments).map(AskedOfTheGateway::ToRemember)
        }
        OwnTool::Recall => memory::name_to_recall(arguments).map(AskedOfTheGateway::ToRecall),
        OwnTool::SessionStatus => Some(AskedOfTheGateway::HowTheSessionStands),
    };
    let Some(asked) = asked else {
        eprintln!(
            "gateway: arguments that fit the schema of {} could not be read",
            call.tool.as_str()
        );
        return Err(NotNow::CouldNotCheck.ended());
    };
    let room_now = |store: &mut dyn StoreForACall| {
        budget::room_for_a_read(store, caps, &call.session.id, call.tool)
    };
    let consent = consent_for(gateway, call, leave, room_now)?;

    let answered = gateway.with_store(
        |store| -> Result<Result<Answered, NotNow>, StorageError> {
            let Some(now) = clock::now() else {
                return Ok(Err(NotNow::CouldNotCheck));
            };
            let Some(left) = session::time_left(store, &call.session.id, now)? else {
                return Ok(Err(NotNow::SessionEnded));
            };
            if content_gate::flagged_since_judged(store, call.session, when_flagged)? {
                return Ok(Err(NotNow::FlaggedMeanwhile));
            }
            let permit = match own_tools::permit(store, consent, caps, call, now) {
                Ok(permit) => permit,
                Err(NoPermit::NoRoom(no_room)) => return cap_reached(no_room).map(Err),
                Err(NoPermit::ConsentForAnotherCall) => {
                    eprintln!("gateway: a consent was offered for a call it was not given for");
                    return Ok(Err(NotNow::CouldNotCheck));
                }
            };
            let done = |reason, told| Answered {
                outcome: Outcome::Done,
                reason,
                told,
            };
            let nothing_served = |reason, told: &str| Answered {
                outcome: Outcome::Failed,
                reason,
                told: told.to_owned(),
            };
            Ok(Ok(match asked {
                AskedOfTheGateway::ToRemember(to_remember) => {
                    let told = format!(
                        "Remembered under `{}` for {} seconds.",
                        to_remember.name.as_str(),
                        to_remember.fresh_for_seconds
                    );
                    match memory::remember(store, permit, call.session, to_remember, now)? {
                        Ok(_fresh_until) => done(Reason::Remembered, told),
                        Err(memory::Full) => {
                            return Ok(Err(NotNow::CapReached(format!(
                                "This session's tenant has {MOST_FRESH_NAMES_OF_A_TENANT} names with a memo \
                                 that is still fresh, which is the most it may have. Nothing was remembered. \
                                 A name that has a fresh memo can be written again."
                            ))));
                        }
                    }
                }
                AskedOfTheGateway::ToRecall(name) => {
                    match memory::recall(store, permit, call.session, &name, now)? {
                        Recalled::Fresh(text) => done(Reason::Recalled, text),
                        Recalled::TooOld => nothing_served(
                            Reason::MemoTooOld,
                            "What was remembered under that name is past its time. It is not served.",
                        ),
                        Recalled::Nothing => nothing_served(
                            Reason::NothingRemembered,
                            "Nothing is remembered under that name.",
                        ),
                    }
                }
                AskedOfTheGateway::HowTheSessionStands => {
                    // A session that is not in the store is not told that
                    // it is not flagged: it is told nothing.
                    let Some(as_stored) = store.session_named(&call.session.id)? else {
                        return Ok(Err(NotNow::SessionEnded));
                    };
                    let status = Status {
                        time_left_seconds: Duration::from_millis(left).as_secs(),
                        flagged: as_stored.flagged,
                        calls_made: store.calls_of(&call.session.id)?,
                        calls_at_most,
                    };
                    done(Reason::StatusGiven, status.told(permit))
                }
            }))
        },
    );
    match answered {
        Some(Ok(answered)) => Ok(answered),
        Some(Err(not_now)) => Err(not_now.ended()),
        None => Err(NotNow::CouldNotCheck.ended()),
    }
}

/// Step 6 for a call that needs a person. Finds or opens the call's request
/// for approval and waits for the operator.
///
/// Silence is no. Only the operator's yes, to this very call and in time,
/// gives a consent, and giving it uses the approval up. If the intent then
/// cannot be written, nothing is sent and the approval is not given back:
/// the call has to be approved again.
fn ask_the_operator(gateway: &Gateway, call: &ToolCall, asked: &Asked) -> Result<Consent, Ended> {
    let operation = call.operation();
    let still_running = || {
        let now = clock::now()?;
        gateway.with_store(|store| session::still_running(store, &call.session.id, now))
    };
    let waited = gateway
        .approvals
        .wait_for_consent(asked, still_running, |approval| {
            record::write(
                gateway,
                GatewayEvent::ApprovalAsked {
                    tenant: call.session.tenant.clone(),
                    session: call.session.id.clone(),
                    tool: call.tool.clone(),
                    operation,
                    approval: approval.clone(),
                    runs_out_in_ms: gateway.approvals.lifetime_ms(),
                },
            );
        });
    let ended = |outcome, reason, told: &str| Ended {
        outcome,
        reason,
        told: told.to_owned(),
        blocked: false,
    };
    Err(match waited {
        Waited::Agreed(consent) => return Ok(consent),
        Waited::DeniedByOperator => ended(
            Outcome::Denied,
            Reason::DeniedByOperator,
            "The operator did not approve this call. Nothing was sent.",
        ),
        Waited::SessionEnded => ended(Outcome::Denied, Reason::SessionEnded, SESSION_ENDED),
        Waited::StillWaiting => ended(
            Outcome::Held,
            Reason::StillWaitingForApproval,
            "This call needs the operator's approval, which has not been given yet. Nothing was sent. \
             The request stays open for a while: making the same call again later picks up the answer.",
        ),
        Waited::NoApprovalInTime => ended(
            Outcome::Held,
            Reason::NoApprovalInTime,
            "This call needed the operator's approval, and none was given in time. Nothing was sent. \
             Making the same call again asks afresh.",
        ),
        Waited::TooManyWaiting => ended(
            Outcome::Held,
            Reason::TooManyWaiting,
            "This call needs the operator's approval, and this session already has as many requests \
             waiting as one session may. Nothing was sent.",
        ),
        Waited::CouldNotCheck => ended(Outcome::Refused, Reason::CouldNotCheck, COULD_NOT_CHECK),
    })
}

/// What asking the outside system about an unresolved attempt led to.
enum Settled {
    /// A resolution now records that the effect happened.
    Happened { answer: String },
    /// A resolution now records that the attempt had no effect.
    HadNoEffect,
    /// No definite answer, or it could not be recorded. Nothing has changed.
    StillUnresolved,
}

/// Asks the outside system what became of an unresolved attempt and, if it
/// says definitely, records the resolution. This sends nothing that could
/// cause an effect.
fn settle(
    gateway: &Gateway,
    connector: &HttpConnector,
    bound: Option<&VersionBinding>,
    credential: &Secret,
    open: Unresolved,
) -> Settled {
    let verified = outside::verify(&open, connector, bound, credential, gateway.outside_wait);
    crash_point::reached("after_verify");
    let (effect, answer) = match verified {
        Verified::Settled { effect, answer } => (effect, answer),
        Verified::Unknown { why } => {
            eprintln!("gateway: {} stays unresolved: {why}", open.reference());
            return Settled::StillUnresolved;
        }
    };
    let recorded = clock::now().and_then(|now| {
        gateway.with_store(|store| {
            ledger::record_resolution(store, open, effect, &answer, SettledBy::Verifying, now)
        })
    });
    if recorded.is_none() {
        return Settled::StillUnresolved;
    }
    crash_point::reached("after_resolution_durable");
    match effect {
        Effect::Happened => Settled::Happened { answer },
        Effect::DidNotHappen => Settled::HadNoEffect,
    }
}
