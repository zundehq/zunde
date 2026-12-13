//! Checking the untrusted-content gate after the fact (invariant 17). The
//! gate has two halves, and the check looks for a breach of each:
//!
//! - **Was an answer that is untrusted content handed to a session that
//!   was not flagged first?** The record holds the end of every call and
//!   every flag, in the order they were written. The contracts say which
//!   tools' answers are untrusted content.
//! - **Does the ledger hold an intent that the gate should have stopped?**
//!   The store says which sessions were flagged and where the ledger stood
//!   then, and the policy file says what a flagged session may still do.
//!
//! The gate decides when a call is made (`tool_call.rs`). This check does
//! not ask what the gate decided, and it does not use the gate's own
//! rules for the first half: which ends of a call hand over an answer is
//! said here a second time, on purpose. What it finds is a violation: the
//! gate let something through, whatever the gate itself believed.
//!
//! What the check cannot see:
//!
//! - **A call whose end is not in the record.** If the gateway could not
//!   write the event of a call's end, the first half has nothing to look
//!   at for that call. The record counts the events it is missing.
//! - **Reads that should have been stopped.** A call of a tool that only
//!   reads leaves nothing in the ledger, so the second half does not find
//!   a read that was asked of an outside system when it should not have
//!   been.
//! - **Other files than the ones the session ran under.** The check judges
//!   by the policy file and the contracts it is given. If they were
//!   changed since, it judges by the new ones.
//! - **When an approval was given.** An intent that names an approval
//!   counts as approved.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

use platform_core::content_gate::{self, WhenFlagged};
use platform_core::json::Json;
use platform_core::ledger::EntryKind;
use platform_core::outcome::Outcome;
use platform_core::policy::Policies;
use platform_core::record::{Event, GatewayEvent, Said, StoredEvent};
use platform_core::tool_contract::{ToolContract, ToolName};
use platform_store_sqlite::Store;

/// What the check found.
pub struct Checked {
    /// How many sessions the store says were flagged.
    pub flagged_sessions: usize,
    /// How many intents were written for a flagged session after its flag.
    pub intents_after_a_flag: usize,
    /// How many calls the record says ended by handing a session an answer
    /// that is untrusted content.
    pub answers_handed_over: usize,
    /// What violates the gate, each as a line to print: first the answers
    /// handed to a session that was not flagged, then the intents.
    pub violations: Vec<Json>,
    /// How many of the violations are answers.
    pub answers_that_violate: usize,
    /// How many of them are intents.
    pub intents_that_violate: usize,
}

/// The calls in the record that handed a session untrusted content.
struct AnswersHandedOver {
    count: usize,
    /// Those of them whose session the record had not flagged before, each
    /// as a line to print.
    to_a_session_not_flagged: Vec<Json>,
    /// The sessions the record has flagged so far, as it is read.
    flagged_so_far: BTreeSet<String>,
}

/// Reads the record from its first event, and looks at the end of every
/// call in it.
fn answers_handed_over(
    store: &mut Store,
    tools: &BTreeMap<ToolName, ToolContract>,
) -> Result<AnswersHandedOver, String> {
    let mut found = AnswersHandedOver {
        count: 0,
        to_a_session_not_flagged: Vec::new(),
        flagged_so_far: BTreeSet::new(),
    };
    let mut failed = None;
    store
        .each_event(
            0,
            None,
            &mut |stored: StoredEvent| match found.look_at(&stored, tools) {
                Ok(()) => ControlFlow::Continue(()),
                Err(why) => {
                    failed = Some(why);
                    ControlFlow::Break(())
                }
            },
        )
        .map_err(|error| error.what)?;
    match failed {
        Some(why) => Err(why),
        None => Ok(found),
    }
}

impl AnswersHandedOver {
    /// Looks at one event. A flag is noted. The end of a call is judged:
    /// if it handed over an answer that is untrusted content, the record
    /// must hold the session's flag before it.
    fn look_at(
        &mut self,
        stored: &StoredEvent,
        tools: &BTreeMap<ToolName, ToolContract>,
    ) -> Result<(), String> {
        let event = Json::parse(stored.content.as_bytes())
            .ok()
            .and_then(|json| Event::from_json(&json).ok())
            .ok_or_else(|| format!("event {} of the record cannot be read", stored.sequence))?;
        let Said::ByTheGateway { what, .. } = event.said else {
            return Ok(());
        };
        if let GatewayEvent::SessionFlagged { session, .. } = &what {
            self.flagged_so_far.insert(session.as_str().to_owned());
        }
        // An event that says the answer was not handed over is no handing
        // over: the session was told a fixed note in the answer's place.
        let GatewayEvent::ToolCallFinished {
            session,
            outcome,
            tool: Some(tool),
            answer_not_handed_over: false,
            ..
        } = &what
        else {
            return Ok(());
        };
        // Done and failed tell the agent what an outside system answered.
        // Every other outcome tells it words of the gateway's own.
        let an_answer_from_outside = match outcome {
            Outcome::Done | Outcome::Failed => true,
            Outcome::Denied | Outcome::Held | Outcome::Refused | Outcome::Unresolved => false,
        };
        if !an_answer_from_outside {
            return Ok(());
        }
        let contract = tools.get(tool).ok_or_else(|| {
            format!(
                "event {} of the record is the end of a call of {}, and the contracts given hold no such \
                 tool: the check cannot tell whether its answers are untrusted content",
                stored.sequence,
                tool.as_str()
            )
        })?;
        if !contract.untrusted_content {
            return Ok(());
        }
        self.count = self.count.saturating_add(1);
        if !self.flagged_so_far.contains(session.as_str()) {
            self.to_a_session_not_flagged.push(Json::object([
                ("violated", Json::string("untrusted_content_gate")),
                (
                    "found",
                    Json::string("an_answer_handed_to_a_session_not_flagged"),
                ),
                ("session", Json::string(session.as_str())),
                ("tool", Json::string(tool.as_str())),
                ("outcome", Json::string(outcome.name())),
                (
                    "record_sequence",
                    Json::Integer(i64::try_from(stored.sequence).unwrap_or(i64::MAX)),
                ),
            ]));
        }
        Ok(())
    }
}

/// Looks through the whole record for answers handed to a session that was
/// not flagged, and through the whole ledger for intents that violate the
/// gate. The flagged sessions, the ledger and the record are read as they
/// are at one moment, so the check can run beside a gateway that is
/// writing.
pub fn check(
    store: &mut Store,
    policies: &Policies,
    tools: &BTreeMap<ToolName, ToolContract>,
) -> Result<Checked, String> {
    let (flagged, ledger, answers) = store
        .as_at_one_moment(|store| -> Result<_, String> {
            let flagged = store.flagged_sessions().map_err(|error| error.what)?;
            let ledger = store.whole_ledger().map_err(|error| error.what)?;
            let answers = answers_handed_over(store, tools)?;
            Ok((flagged, ledger, answers))
        })
        .map_err(|error| error.what)??;
    let flagged_by_name: BTreeMap<&str, _> = flagged
        .iter()
        .map(|flagged| (flagged.session.as_str(), flagged))
        .collect();

    let mut intents_after_a_flag: usize = 0;
    let answers_that_violate = answers.to_a_session_not_flagged.len();
    let mut violations = answers.to_a_session_not_flagged;
    for chained in &ledger {
        let EntryKind::Intent {
            session,
            tool,
            approval,
            ..
        } = &chained.entry.kind
        else {
            continue;
        };
        let Some(flagged) = flagged_by_name.get(session.as_str()) else {
            continue;
        };
        let written_after_the_flag = chained.sequence > flagged.ledger_entries_then;
        if written_after_the_flag {
            intents_after_a_flag = intents_after_a_flag.saturating_add(1);
        }
        let rule = policies
            .named(&flagged.policy)
            .and_then(|policy| policy.when_flagged(tool));
        if content_gate::violates(written_after_the_flag, approval.is_some(), rule) {
            violations.push(Json::object([
                ("violated", Json::string("untrusted_content_gate")),
                ("found", Json::string("an_intent_the_policy_does_not_grant")),
                ("session", Json::string(session.as_str())),
                ("tool", Json::string(tool.as_str())),
                ("operation", Json::String(chained.entry.operation.to_hex())),
                (
                    "ledger_sequence",
                    Json::Integer(i64::try_from(chained.sequence).unwrap_or(i64::MAX)),
                ),
                (
                    "flagged_after_ledger_sequence",
                    Json::Integer(i64::try_from(flagged.ledger_entries_then).unwrap_or(i64::MAX)),
                ),
                ("approved", Json::Bool(approval.is_some())),
                (
                    "rule_for_a_flagged_session",
                    Json::string(rule.map_or("no_rule_for_the_tool", WhenFlagged::name)),
                ),
            ]));
        }
    }
    Ok(Checked {
        flagged_sessions: flagged.len(),
        intents_after_a_flag,
        answers_handed_over: answers.count,
        intents_that_violate: violations.len().saturating_sub(answers_that_violate),
        answers_that_violate,
        violations,
    })
}
