//! How an event is written and read: one JSON object, in the format of
//! `contracts/events/`.
//!
//! Reading is strict. Every member must be one the event's kind has, of the
//! right type and within its limits, and the kind must be one its source may
//! say. So a value that reads as an event here could have been written
//! here, and the gateway can read what it is handed at the operator door
//! with the same code that reads its own events back.

use std::collections::BTreeMap;

use super::event::{
    Decision, Event, FORMAT_VERSION, GatewayEvent, HandedIn, HowItEnded, HowRead, LedgerEntryKind,
    LedgerPlace, MOST_LOG_TEXT_BYTES, MOST_NAME_BYTES, MOST_REPORT_BYTES, Moment, PolicyFound,
    Reason, Rejection, Said, Source, Standing,
};
use crate::approval::{Answer, ApprovalId};
use crate::hex;
use crate::json::Json;
use crate::ledger::{Attempt, Effect, SettledBy};
use crate::model_call::{CutOff, Heard, ModelCallNumber, is_a_models_name};
use crate::operation::{OperationKey, Scope};
use crate::outcome::Outcome;
use crate::policy::PolicyName;
use crate::session::{SessionId, Tenant};
use crate::time::Timestamp;
use crate::tool_contract::ToolName;

/// A value that is not an event of this format. The reason is for whoever
/// handed it in, or for the operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAnEvent {
    pub reason: String,
}

impl HandedIn {
    /// The event as its source hands it in at the operator door: its kind,
    /// the source's own count and time, and the members of its kind. The
    /// gateway adds the rest itself (`contracts/operator-door.md`).
    pub fn to_hand_in(&self, number: u64, seen_at: Timestamp) -> Json {
        let mut members = Writing::default();
        members.text("event", self.kind());
        members.number("number", number);
        members.time("seen_at", seen_at);
        self.write(&mut members);
        Json::Object(members.0)
    }
}

impl Event {
    /// The event in canonical form: the text that is stored, hashed and
    /// exported.
    pub fn to_content(&self) -> String {
        // An event holds whole numbers only, so this cannot fail.
        self.to_json().to_canonical().unwrap_or_default()
    }

    /// The event as a JSON object, in the format of `contracts/events/`.
    pub fn to_json(&self) -> Json {
        let source = self.source();
        let mut members = Writing::default();
        members.number("version", FORMAT_VERSION);
        members.time("at", self.at);
        members.text("source", source.name());
        members.text("standing", source.standing().name());
        match &self.said {
            Said::ByTheGateway {
                not_recorded_before,
                what,
            } => {
                members.text("event", what.kind());
                if *not_recorded_before > 0 {
                    members.number("not_recorded_before", *not_recorded_before);
                }
                what.write(&mut members);
            }
            Said::HandedIn {
                tenant,
                session,
                number,
                seen_at,
                what,
            } => {
                members.text("event", what.kind());
                members.text("tenant", tenant.as_str());
                members.text("session", session.as_str());
                members.number("number", *number);
                members.time("seen_at", *seen_at);
                what.write(&mut members);
            }
        }
        Json::Object(members.0)
    }

    /// Reads an event, strictly: every member must be one its kind has, of
    /// the right type and within its limits, and the kind must be one its
    /// source may say.
    pub fn from_json(value: &Json) -> Result<Event, NotAnEvent> {
        let mut members = Reading::of(value)?;
        if members.number("version")? != FORMAT_VERSION {
            return Err(not_an_event("`version` must be 1"));
        }
        let at = members.time("at")?;
        let source = members.word("source", Source::from_name)?;
        if members.word("standing", Standing::from_name)? != source.standing() {
            return Err(not_an_event(
                "`standing` is not the standing of the event's source",
            ));
        }
        let kind = members.text("event")?.to_owned();
        let said = match source {
            Source::Gateway => {
                let not_recorded_before = match members.optional_number("not_recorded_before")? {
                    None => 0,
                    Some(0) => {
                        return Err(not_an_event(
                            "`not_recorded_before` is left out when it is 0",
                        ));
                    }
                    Some(count) => count,
                };
                let what = GatewayEvent::read(&kind, &mut members)?;
                if not_recorded_before > 0 && !what.is_written_on_its_own() {
                    return Err(not_an_event(
                        "`not_recorded_before` is no member of an event that is stored together \
                         with a ledger entry or with a session",
                    ));
                }
                Said::ByTheGateway {
                    not_recorded_before,
                    what,
                }
            }
            Source::SessionRunner | Source::SandboxRuntime | Source::SandboxProgram => {
                let tenant = members.word("tenant", Tenant::new)?;
                let session = members.word("session", SessionId::new)?;
                let number = members.number("number")?;
                if number == 0 {
                    return Err(not_an_event("`number` counts from 1"));
                }
                let seen_at = members.time("seen_at")?;
                let what = HandedIn::read(&kind, &mut members)?;
                if what.source() != source {
                    return Err(not_an_event(&format!(
                        "an event of kind `{kind}` is not one the source `{}` says",
                        source.name()
                    )));
                }
                Said::HandedIn {
                    tenant,
                    session,
                    number,
                    seen_at,
                    what,
                }
            }
        };
        members.nothing_left()?;
        Ok(Event { at, said })
    }
}

impl GatewayEvent {
    fn write(&self, members: &mut Writing) {
        match self {
            GatewayEvent::Started { ledger_entries } => {
                members.number("ledger_entries", *ledger_entries);
            }
            GatewayEvent::SessionMade {
                tenant,
                session,
                policy,
                expires_at,
            } => {
                members.text("tenant", tenant.as_str());
                members.text("session", session.as_str());
                members.text("policy", policy.as_str());
                members.time("expires_at", *expires_at);
            }
            GatewayEvent::SessionEnded { tenant, session } => {
                members.text("tenant", tenant.as_str());
                members.text("session", session.as_str());
            }
            GatewayEvent::SessionFlagged {
                tenant,
                session,
                tool,
                ledger_entries,
            } => {
                members.text("tenant", tenant.as_str());
                members.text("session", session.as_str());
                members.text("tool", tool.as_str());
                members.number("ledger_entries", *ledger_entries);
            }
            GatewayEvent::SessionOutOfCalls {
                tenant,
                session,
                calls,
            } => {
                members.text("tenant", tenant.as_str());
                members.text("session", session.as_str());
                members.number("calls", *calls);
            }
            GatewayEvent::ModelCallFinished {
                tenant,
                session,
                call,
                model,
                heard,
                cut_off,
                tokens_out,
                tokens_in,
                more_in_than_one_call_can_take,
            } => {
                members.text("tenant", tenant.as_str());
                members.text("session", session.as_str());
                members.number("call", call.0);
                members.text("model", model);
                members.text("heard", heard.name());
                if let Some(status) = heard.status() {
                    members.number("status", u64::from(status));
                }
                if let Some(cut_off) = cut_off {
                    members.text("cut_off", cut_off.name());
                }
                members.number("tokens_out", *tokens_out);
                members.number("tokens_in", *tokens_in);
                if *more_in_than_one_call_can_take {
                    members.yes("more_in_than_one_call_can_take");
                }
            }
            GatewayEvent::ToolCallFinished {
                tenant,
                session,
                outcome,
                reason,
                tool,
                operation,
                blocked,
                answer_not_handed_over,
            } => {
                members.text("tenant", tenant.as_str());
                members.text("session", session.as_str());
                members.text("outcome", outcome.name());
                members.text("reason", reason.name());
                if let Some(tool) = tool {
                    members.text("tool", tool.as_str());
                }
                if let Some(operation) = operation {
                    members.text("operation", &operation.to_hex());
                }
                // Written only when it is so: a call that was not blocked
                // has no such member.
                if *blocked {
                    members.yes("blocked");
                }
                if *answer_not_handed_over {
                    members.yes("answer_not_handed_over");
                }
            }
            GatewayEvent::RequestsRejected {
                reason,
                count,
                since,
            } => {
                members.text("reason", reason.name());
                members.number("count", *count);
                members.time("since", *since);
            }
            GatewayEvent::ApprovalAsked {
                tenant,
                session,
                tool,
                operation,
                approval,
                runs_out_in_ms,
            } => {
                members.text("tenant", tenant.as_str());
                members.text("session", session.as_str());
                members.text("tool", tool.as_str());
                members.text("operation", &operation.to_hex());
                members.text("approval", approval.as_str());
                members.number("runs_out_in_ms", *runs_out_in_ms);
            }
            GatewayEvent::ApprovalAnswered {
                tenant,
                session,
                tool,
                operation,
                approval,
                answer,
            } => {
                members.text("tenant", tenant.as_str());
                members.text("session", session.as_str());
                members.text("tool", tool.as_str());
                members.text("operation", &operation.to_hex());
                members.text("approval", approval.as_str());
                members.text("answer", answer_name(*answer));
            }
            GatewayEvent::LedgerEntry {
                tenant,
                session,
                tool,
                operation,
                attempt,
                place,
                entry,
            } => {
                members.text("tenant", tenant.as_str());
                members.text("session", session.as_str());
                members.text("tool", tool.as_str());
                members.text("operation", &operation.to_hex());
                members.number("attempt", u64::from(attempt.number()));
                members.number("ledger_sequence", place.sequence);
                members.text("ledger_hash", &place.hash);
                match entry {
                    LedgerEntryKind::Intent { scope, approval } => {
                        members.text("scope", scope.name());
                        if let Some(approval) = approval {
                            members.text("approval", approval.as_str());
                        }
                    }
                    LedgerEntryKind::Receipt { effect } => {
                        members.text("effect", effect.name());
                    }
                    LedgerEntryKind::Resolution { effect, settled_by } => {
                        members.text("effect", effect.name());
                        members.text("settled_by", settled_by.name());
                    }
                }
            }
        }
    }

    fn read(kind: &str, members: &mut Reading) -> Result<GatewayEvent, NotAnEvent> {
        let event = match kind {
            "gateway_started" => GatewayEvent::Started {
                ledger_entries: members.number("ledger_entries")?,
            },
            "session_made" => GatewayEvent::SessionMade {
                tenant: members.word("tenant", Tenant::new)?,
                session: members.word("session", SessionId::new)?,
                policy: members.word("policy", PolicyName::new)?,
                expires_at: members.time("expires_at")?,
            },
            "session_ended" => GatewayEvent::SessionEnded {
                tenant: members.word("tenant", Tenant::new)?,
                session: members.word("session", SessionId::new)?,
            },
            "session_flagged" => GatewayEvent::SessionFlagged {
                tenant: members.word("tenant", Tenant::new)?,
                session: members.word("session", SessionId::new)?,
                tool: members.word("tool", ToolName::new)?,
                ledger_entries: members.number("ledger_entries")?,
            },
            "session_out_of_calls" => {
                let tenant = members.word("tenant", Tenant::new)?;
                let session = members.word("session", SessionId::new)?;
                // A session is out of calls once it has made the last one
                // its policy allows, and a policy allows one at least.
                let calls = members.number("calls")?;
                if calls == 0 {
                    return Err(not_an_event("`calls` must be 1 or more"));
                }
                GatewayEvent::SessionOutOfCalls {
                    tenant,
                    session,
                    calls,
                }
            }
            "model_call_finished" => {
                let tenant = members.word("tenant", Tenant::new)?;
                let session = members.word("session", SessionId::new)?;
                let call = members.number("call")?;
                if call == 0 {
                    return Err(not_an_event("`call` must be 1 or more"));
                }
                let model = members.word("model", |name| {
                    is_a_models_name(name).then(|| name.to_owned())
                })?;
                // A status is said with `reply` and with nothing else, so
                // that one end of a call is written in one way.
                let heard = members.text("heard")?;
                let status = members.optional_number("status")?;
                let heard = Heard::from_parts(heard, status).ok_or_else(|| {
                    not_an_event(
                        "`heard` must be never_sent, nothing or reply, and `status` is given with reply and only then",
                    )
                })?;
                GatewayEvent::ModelCallFinished {
                    tenant,
                    session,
                    call: ModelCallNumber(call),
                    model,
                    heard,
                    cut_off: members.optional_word("cut_off", CutOff::from_name)?,
                    tokens_out: members.number("tokens_out")?,
                    tokens_in: members.number("tokens_in")?,
                    more_in_than_one_call_can_take: members
                        .yes_if_there("more_in_than_one_call_can_take")?,
                }
            }
            "tool_call_finished" => GatewayEvent::ToolCallFinished {
                tenant: members.word("tenant", Tenant::new)?,
                session: members.word("session", SessionId::new)?,
                outcome: members.word("outcome", Outcome::from_name)?,
                reason: members.word("reason", Reason::from_name)?,
                tool: members.optional_word("tool", ToolName::new)?,
                operation: members.optional_word("operation", OperationKey::from_hex)?,
                blocked: members.yes_if_there("blocked")?,
                answer_not_handed_over: members.yes_if_there("answer_not_handed_over")?,
            },
            "requests_rejected" => {
                let rejected = GatewayEvent::RequestsRejected {
                    reason: members.word("reason", Rejection::from_name)?,
                    count: members.number("count")?,
                    since: members.time("since")?,
                };
                if matches!(rejected, GatewayEvent::RequestsRejected { count: 0, .. }) {
                    return Err(not_an_event("`count` is at least 1"));
                }
                rejected
            }
            "approval_asked" => GatewayEvent::ApprovalAsked {
                tenant: members.word("tenant", Tenant::new)?,
                session: members.word("session", SessionId::new)?,
                tool: members.word("tool", ToolName::new)?,
                operation: members.word("operation", OperationKey::from_hex)?,
                approval: members.word("approval", ApprovalId::new)?,
                runs_out_in_ms: members.number("runs_out_in_ms")?,
            },
            "approval_answered" => GatewayEvent::ApprovalAnswered {
                tenant: members.word("tenant", Tenant::new)?,
                session: members.word("session", SessionId::new)?,
                tool: members.word("tool", ToolName::new)?,
                operation: members.word("operation", OperationKey::from_hex)?,
                approval: members.word("approval", ApprovalId::new)?,
                answer: members.word("answer", answer_from_name)?,
            },
            "intent_recorded" | "receipt_recorded" | "resolution_recorded" => {
                let tenant = members.word("tenant", Tenant::new)?;
                let session = members.word("session", SessionId::new)?;
                let tool = members.word("tool", ToolName::new)?;
                let operation = members.word("operation", OperationKey::from_hex)?;
                let attempt = u32::try_from(members.number("attempt")?)
                    .ok()
                    .and_then(Attempt::new)
                    .ok_or_else(|| not_an_event("`attempt` is not an attempt's number"))?;
                let place = LedgerPlace {
                    sequence: members.number("ledger_sequence")?,
                    hash: members
                        .word("ledger_hash", |text| hex::decode_32(text).map(|_| text))?
                        .to_owned(),
                };
                let entry = match kind {
                    "intent_recorded" => LedgerEntryKind::Intent {
                        scope: members.word("scope", Scope::from_name)?,
                        approval: members.optional_word("approval", ApprovalId::new)?,
                    },
                    "receipt_recorded" => LedgerEntryKind::Receipt {
                        effect: members.word("effect", Effect::from_name)?,
                    },
                    _ => LedgerEntryKind::Resolution {
                        effect: members.word("effect", Effect::from_name)?,
                        settled_by: members.word("settled_by", SettledBy::from_name)?,
                    },
                };
                GatewayEvent::LedgerEntry {
                    tenant,
                    session,
                    tool,
                    operation,
                    attempt,
                    place,
                    entry,
                }
            }
            other => {
                return Err(not_an_event(&format!(
                    "the gateway says no event of kind `{other}`"
                )));
            }
        };
        Ok(event)
    }
}

impl HandedIn {
    fn write(&self, members: &mut Writing) {
        match self {
            HandedIn::SandboxMade {
                sandbox,
                image,
                agent_door,
            } => {
                members.text("sandbox", sandbox);
                members.text("image", image);
                members.text("agent_door", agent_door);
            }
            HandedIn::SandboxPolicyChecked { moment, found } => {
                members.text("moment", moment.name());
                members.text("found", found.name());
            }
            HandedIn::CommandStarted => {}
            HandedIn::CommandOver { how, exit_code } => {
                members.text("how", how.name());
                if let Some(exit_code) = exit_code {
                    members.number("exit_code", u64::from(*exit_code));
                }
            }
            HandedIn::SourceClosed {
                of,
                lines,
                made,
                read,
            } => {
                members.text("of", of.name());
                members.number("lines", *lines);
                members.number("made", *made);
                members.text("read", read.name());
            }
            HandedIn::SessionTakenDown { nothing_left } => {
                members
                    .0
                    .insert("nothing_left".to_owned(), Json::Bool(*nothing_left));
            }
            HandedIn::Connection {
                decision,
                program,
                to,
                rule,
            } => {
                members.text("decision", decision.name());
                members.text("program", program);
                members.text("to", to);
                if let Some(rule) = rule {
                    members.text("rule", rule);
                }
            }
            HandedIn::Request {
                decision,
                method,
                url,
                rule,
                mcp_method,
                tool,
            } => {
                members.text("decision", decision.name());
                members.text("method", method);
                if let Some(url) = url {
                    members.text("url", url);
                }
                if let Some(rule) = rule {
                    members.text("rule", rule);
                }
                if let Some(mcp_method) = mcp_method {
                    members.text("mcp_method", mcp_method);
                }
                if let Some(tool) = tool {
                    members.text("tool", tool);
                }
            }
            HandedIn::PolicyLoaded {
                policy_version,
                policy_hash,
            } => {
                members.number("policy_version", *policy_version);
                members.text("policy_hash", policy_hash);
            }
            HandedIn::Report { text } => members.text("text", text),
        }
    }

    fn read(kind: &str, members: &mut Reading) -> Result<HandedIn, NotAnEvent> {
        fn name(members: &mut Reading, key: &str) -> Result<String, NotAnEvent> {
            members.short_text(key, MOST_NAME_BYTES)
        }
        fn from_the_log(members: &mut Reading, key: &str) -> Result<String, NotAnEvent> {
            members.short_text(key, MOST_LOG_TEXT_BYTES)
        }
        fn maybe_from_the_log(
            members: &mut Reading,
            key: &str,
        ) -> Result<Option<String>, NotAnEvent> {
            members.optional_short_text(key, MOST_LOG_TEXT_BYTES)
        }
        let event = match kind {
            "sandbox_made" => HandedIn::SandboxMade {
                sandbox: name(members, "sandbox")?,
                image: name(members, "image")?,
                agent_door: name(members, "agent_door")?,
            },
            "sandbox_policy_checked" => HandedIn::SandboxPolicyChecked {
                moment: members.word("moment", Moment::from_name)?,
                found: members.word("found", PolicyFound::from_name)?,
            },
            "command_started" => HandedIn::CommandStarted,
            "command_over" => HandedIn::CommandOver {
                how: members.word("how", HowItEnded::from_name)?,
                exit_code: match members.optional_number("exit_code")? {
                    None => None,
                    Some(code) => Some(
                        u8::try_from(code)
                            .map_err(|_| not_an_event("`exit_code` is at most 255"))?,
                    ),
                },
            },
            "source_closed" => {
                let of = members.word("of", Source::from_name)?;
                if !matches!(of, Source::SandboxRuntime | Source::SandboxProgram) {
                    return Err(not_an_event(
                        "`of` names a source the session runner does not read",
                    ));
                }
                HandedIn::SourceClosed {
                    of,
                    lines: members.number("lines")?,
                    made: members.number("made")?,
                    read: members.word("read", HowRead::from_name)?,
                }
            }
            "session_taken_down" => HandedIn::SessionTakenDown {
                nothing_left: members.yes_or_no("nothing_left")?,
            },
            "connection" => HandedIn::Connection {
                decision: members.word("decision", Decision::from_name)?,
                program: from_the_log(members, "program")?,
                to: from_the_log(members, "to")?,
                rule: maybe_from_the_log(members, "rule")?,
            },
            "request" => HandedIn::Request {
                decision: members.word("decision", Decision::from_name)?,
                method: from_the_log(members, "method")?,
                url: maybe_from_the_log(members, "url")?,
                rule: maybe_from_the_log(members, "rule")?,
                mcp_method: maybe_from_the_log(members, "mcp_method")?,
                tool: maybe_from_the_log(members, "tool")?,
            },
            "policy_loaded" => HandedIn::PolicyLoaded {
                policy_version: members.number("policy_version")?,
                policy_hash: from_the_log(members, "policy_hash")?,
            },
            "report" => HandedIn::Report {
                text: members.short_text("text", MOST_REPORT_BYTES)?,
            },
            other => {
                return Err(not_an_event(&format!(
                    "no source hands in an event of kind `{other}`"
                )));
            }
        };
        Ok(event)
    }
}

pub(super) fn answer_name(answer: Answer) -> &'static str {
    match answer {
        Answer::Yes => "yes",
        Answer::No => "no",
    }
}

fn answer_from_name(name: &str) -> Option<Answer> {
    match name {
        "yes" => Some(Answer::Yes),
        "no" => Some(Answer::No),
        _ => None,
    }
}

fn not_an_event(reason: &str) -> NotAnEvent {
    NotAnEvent {
        reason: reason.to_owned(),
    }
}

/// The members of an event being written.
#[derive(Default)]
struct Writing(BTreeMap<String, Json>);

impl Writing {
    fn text(&mut self, key: &str, text: &str) {
        self.0.insert(key.to_owned(), Json::string(text));
    }

    fn number(&mut self, key: &str, number: u64) {
        // A number too large for the format is written as the largest
        // there is. Nothing the platform counts comes near it.
        let number =
            i64::try_from(number).map_or(MOST_WHOLE_NUMBER, |number| number.min(MOST_WHOLE_NUMBER));
        self.0.insert(key.to_owned(), Json::Integer(number));
    }

    fn time(&mut self, key: &str, time: Timestamp) {
        // A time outside what the format holds is written as the nearest
        // it does hold, so that whatever is written can be read again.
        let millis = time.millis().clamp(0, MOST_WHOLE_NUMBER);
        self.0.insert(key.to_owned(), Json::Integer(millis));
    }

    /// A member that is there only to say yes.
    fn yes(&mut self, key: &str) {
        self.0.insert(key.to_owned(), Json::Bool(true));
    }
}

/// The largest whole number an event holds, a time among them: the largest
/// that every reader of JSON takes exactly. The schemas in
/// `contracts/events/` give the same limit.
const MOST_WHOLE_NUMBER: i64 = 9_007_199_254_740_991;

/// The members of an event being read. Each is taken once, and what is
/// left at the end is something the format does not have.
struct Reading<'a> {
    left: BTreeMap<&'a str, &'a Json>,
}

impl<'a> Reading<'a> {
    fn of(value: &'a Json) -> Result<Reading<'a>, NotAnEvent> {
        let members = value
            .as_object()
            .ok_or_else(|| not_an_event("an event is a JSON object"))?;
        Ok(Reading {
            left: members
                .iter()
                .map(|(key, value)| (key.as_str(), value))
                .collect(),
        })
    }

    fn take(&mut self, key: &str) -> Result<&'a Json, NotAnEvent> {
        self.left
            .remove(key)
            .ok_or_else(|| not_an_event(&format!("the member `{key}` is missing")))
    }

    fn text(&mut self, key: &str) -> Result<&'a str, NotAnEvent> {
        self.take(key)?
            .as_str()
            .ok_or_else(|| not_an_event(&format!("`{key}` must be a string")))
    }

    /// A string of 1 to `most` bytes.
    fn short_text(&mut self, key: &str, most: usize) -> Result<String, NotAnEvent> {
        let text = self.text(key)?;
        if text.is_empty() || text.len() > most {
            return Err(not_an_event(&format!(
                "`{key}` must be a string of 1 to {most} bytes"
            )));
        }
        Ok(text.to_owned())
    }

    fn optional_short_text(
        &mut self,
        key: &str,
        most: usize,
    ) -> Result<Option<String>, NotAnEvent> {
        if self.left.contains_key(key) {
            self.short_text(key, most).map(Some)
        } else {
            Ok(None)
        }
    }

    /// A string that `read` accepts: a name, or one of a fixed set of words.
    fn word<T>(
        &mut self,
        key: &str,
        read: impl FnOnce(&'a str) -> Option<T>,
    ) -> Result<T, NotAnEvent> {
        let text = self.text(key)?;
        read(text)
            .ok_or_else(|| not_an_event(&format!("`{key}` has a value the format does not have")))
    }

    fn optional_word<T>(
        &mut self,
        key: &str,
        read: impl FnOnce(&'a str) -> Option<T>,
    ) -> Result<Option<T>, NotAnEvent> {
        if self.left.contains_key(key) {
            self.word(key, read).map(Some)
        } else {
            Ok(None)
        }
    }

    /// A whole number that is not negative and not above the format's
    /// largest.
    fn number(&mut self, key: &str) -> Result<u64, NotAnEvent> {
        self.take(key)?
            .as_whole_number()
            .filter(|number| *number <= MOST_WHOLE_NUMBER)
            .and_then(|number| u64::try_from(number).ok())
            .ok_or_else(|| {
                not_an_event(&format!(
                    "`{key}` must be a whole number from 0 to {MOST_WHOLE_NUMBER}"
                ))
            })
    }

    fn optional_number(&mut self, key: &str) -> Result<Option<u64>, NotAnEvent> {
        if self.left.contains_key(key) {
            self.number(key).map(Some)
        } else {
            Ok(None)
        }
    }

    fn time(&mut self, key: &str) -> Result<Timestamp, NotAnEvent> {
        self.take(key)?
            .as_whole_number()
            .filter(|millis| (0..=MOST_WHOLE_NUMBER).contains(millis))
            .map(Timestamp::from_millis)
            .ok_or_else(|| {
                not_an_event(&format!(
                    "`{key}` must be a time in milliseconds since 1970, from 0 to {MOST_WHOLE_NUMBER}"
                ))
            })
    }

    fn yes_or_no(&mut self, key: &str) -> Result<bool, NotAnEvent> {
        self.take(key)?
            .as_bool()
            .ok_or_else(|| not_an_event(&format!("`{key}` must be true or false")))
    }

    /// A member that is there only to say yes: `true`, or left out. A
    /// `false` is refused, so that one event is written in one way.
    fn yes_if_there(&mut self, key: &str) -> Result<bool, NotAnEvent> {
        match self.left.remove(key) {
            None => Ok(false),
            Some(Json::Bool(true)) => Ok(true),
            Some(_) => Err(not_an_event(&format!(
                "`{key}` must be true, or be left out"
            ))),
        }
    }

    fn nothing_left(self) -> Result<(), NotAnEvent> {
        match self.left.keys().next() {
            None => Ok(()),
            Some(unknown) => Err(not_an_event(&format!(
                "the event has a member its kind does not have: `{unknown}`"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Schema;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Every kind of event: its name, its schema and its examples, as they
    /// are in `contracts/events/`.
    const KINDS: [(&str, &str, &str); 23] = [
        (
            "gateway_started",
            include_str!("../../../../contracts/events/gateway_started.schema.json"),
            include_str!("../../../../contracts/events/examples/gateway_started.jsonl"),
        ),
        (
            "session_made",
            include_str!("../../../../contracts/events/session_made.schema.json"),
            include_str!("../../../../contracts/events/examples/session_made.jsonl"),
        ),
        (
            "session_ended",
            include_str!("../../../../contracts/events/session_ended.schema.json"),
            include_str!("../../../../contracts/events/examples/session_ended.jsonl"),
        ),
        (
            "session_flagged",
            include_str!("../../../../contracts/events/session_flagged.schema.json"),
            include_str!("../../../../contracts/events/examples/session_flagged.jsonl"),
        ),
        (
            "session_out_of_calls",
            include_str!("../../../../contracts/events/session_out_of_calls.schema.json"),
            include_str!("../../../../contracts/events/examples/session_out_of_calls.jsonl"),
        ),
        (
            "model_call_finished",
            include_str!("../../../../contracts/events/model_call_finished.schema.json"),
            include_str!("../../../../contracts/events/examples/model_call_finished.jsonl"),
        ),
        (
            "tool_call_finished",
            include_str!("../../../../contracts/events/tool_call_finished.schema.json"),
            include_str!("../../../../contracts/events/examples/tool_call_finished.jsonl"),
        ),
        (
            "requests_rejected",
            include_str!("../../../../contracts/events/requests_rejected.schema.json"),
            include_str!("../../../../contracts/events/examples/requests_rejected.jsonl"),
        ),
        (
            "approval_asked",
            include_str!("../../../../contracts/events/approval_asked.schema.json"),
            include_str!("../../../../contracts/events/examples/approval_asked.jsonl"),
        ),
        (
            "approval_answered",
            include_str!("../../../../contracts/events/approval_answered.schema.json"),
            include_str!("../../../../contracts/events/examples/approval_answered.jsonl"),
        ),
        (
            "intent_recorded",
            include_str!("../../../../contracts/events/intent_recorded.schema.json"),
            include_str!("../../../../contracts/events/examples/intent_recorded.jsonl"),
        ),
        (
            "receipt_recorded",
            include_str!("../../../../contracts/events/receipt_recorded.schema.json"),
            include_str!("../../../../contracts/events/examples/receipt_recorded.jsonl"),
        ),
        (
            "resolution_recorded",
            include_str!("../../../../contracts/events/resolution_recorded.schema.json"),
            include_str!("../../../../contracts/events/examples/resolution_recorded.jsonl"),
        ),
        (
            "sandbox_made",
            include_str!("../../../../contracts/events/sandbox_made.schema.json"),
            include_str!("../../../../contracts/events/examples/sandbox_made.jsonl"),
        ),
        (
            "sandbox_policy_checked",
            include_str!("../../../../contracts/events/sandbox_policy_checked.schema.json"),
            include_str!("../../../../contracts/events/examples/sandbox_policy_checked.jsonl"),
        ),
        (
            "command_started",
            include_str!("../../../../contracts/events/command_started.schema.json"),
            include_str!("../../../../contracts/events/examples/command_started.jsonl"),
        ),
        (
            "command_over",
            include_str!("../../../../contracts/events/command_over.schema.json"),
            include_str!("../../../../contracts/events/examples/command_over.jsonl"),
        ),
        (
            "source_closed",
            include_str!("../../../../contracts/events/source_closed.schema.json"),
            include_str!("../../../../contracts/events/examples/source_closed.jsonl"),
        ),
        (
            "session_taken_down",
            include_str!("../../../../contracts/events/session_taken_down.schema.json"),
            include_str!("../../../../contracts/events/examples/session_taken_down.jsonl"),
        ),
        (
            "connection",
            include_str!("../../../../contracts/events/connection.schema.json"),
            include_str!("../../../../contracts/events/examples/connection.jsonl"),
        ),
        (
            "request",
            include_str!("../../../../contracts/events/request.schema.json"),
            include_str!("../../../../contracts/events/examples/request.jsonl"),
        ),
        (
            "policy_loaded",
            include_str!("../../../../contracts/events/policy_loaded.schema.json"),
            include_str!("../../../../contracts/events/examples/policy_loaded.jsonl"),
        ),
        (
            "report",
            include_str!("../../../../contracts/events/report.schema.json"),
            include_str!("../../../../contracts/events/examples/report.jsonl"),
        ),
    ];

    fn parsed(text: &str) -> Result<Json, String> {
        Json::parse(text.as_bytes()).map_err(|error| error.reason)
    }

    /// The first example of a kind, as a JSON object's members.
    fn example(kind: &str) -> Result<BTreeMap<String, Json>, String> {
        let (_, _, examples) = KINDS
            .iter()
            .find(|(name, _, _)| *name == kind)
            .ok_or("no such kind")?;
        let Json::Object(members) = parsed(examples.lines().next().ok_or("no example")?)? else {
            return Err("the example is not an object".to_owned());
        };
        Ok(members)
    }

    /// Why an example with one member set to something else is not an event.
    fn refused_with(kind: &str, key: &str, value: Json) -> Result<String, String> {
        let mut members = example(kind)?;
        members.insert(key.to_owned(), value);
        match Event::from_json(&Json::Object(members)) {
            Ok(_) => Err(format!(
                "a {kind} with another `{key}` was read as an event"
            )),
            Err(not_an_event) => Ok(not_an_event.reason),
        }
    }

    #[test]
    fn every_example_fits_its_schema_and_is_written_back_as_it_was_read() -> TestResult {
        let mut examples = 0;
        for (kind, schema, lines) in KINDS {
            let schema = Schema::from_json(&parsed(schema)?, "event")
                .map_err(|error| format!("{kind}: {} {}", error.at, error.reason))?;
            for line in lines.lines() {
                let json = parsed(line)?;
                schema
                    .check(&json, "event")
                    .map_err(|misfit| format!("{kind}: {} {}: {line}", misfit.at, misfit.reason))?;
                let event = Event::from_json(&json)
                    .map_err(|not_an_event| format!("{kind}: {}: {line}", not_an_event.reason))?;
                assert_eq!(event.to_content(), line, "{kind}");
                assert_eq!(
                    event
                        .to_json()
                        .as_object()
                        .and_then(|members| members.get("event")),
                    Some(&Json::string(kind))
                );
                examples += 1;
            }
        }
        assert_eq!(examples, 61);
        Ok(())
    }

    #[test]
    fn what_a_source_hands_in_is_its_event_without_what_the_gateway_adds() -> TestResult {
        let the_gateways = ["version", "at", "source", "standing", "tenant", "session"];
        let mut handed_in = 0;
        for (kind, _, lines) in KINDS {
            for line in lines.lines() {
                let Json::Object(mut members) = parsed(line)? else {
                    return Err("an example is not an object".into());
                };
                let event = Event::from_json(&Json::Object(members.clone()))
                    .map_err(|not_an_event| not_an_event.reason)?;
                let Said::HandedIn {
                    number,
                    seen_at,
                    what,
                    ..
                } = &event.said
                else {
                    continue;
                };
                for key in the_gateways {
                    members.remove(key);
                }
                assert_eq!(
                    what.to_hand_in(*number, *seen_at),
                    Json::Object(members),
                    "{kind}"
                );
                handed_in += 1;
            }
        }
        assert_eq!(handed_in, 19);
        Ok(())
    }

    #[test]
    fn an_event_is_read_strictly() -> TestResult {
        // A member the kind does not have, a member that is missing, and a
        // member of the wrong type.
        assert!(refused_with("session_made", "note", Json::string("x"))?.contains("`note`"));
        let mut members = example("session_made")?;
        members.remove("policy");
        assert!(Event::from_json(&Json::Object(members)).is_err());
        refused_with("session_made", "expires_at", Json::string("soon"))?;
        refused_with("session_made", "session", Json::string("not-a-session"))?;
        refused_with("session_taken_down", "nothing_left", Json::Integer(1))?;

        // Another version, and a value that is no object.
        refused_with("session_made", "version", Json::Integer(0))?;
        refused_with("session_made", "version", Json::Integer(2))?;
        assert!(Event::from_json(&Json::string("an event")).is_err());

        // Limits: a count that starts at 0, a report that is too long, an
        // exit code no command can have, a source the runner does not read.
        refused_with("report", "number", Json::Integer(0))?;
        refused_with(
            "report",
            "text",
            Json::String("x".repeat(MOST_REPORT_BYTES + 1)),
        )?;
        refused_with("report", "text", Json::String(String::new()))?;
        refused_with("requests_rejected", "count", Json::Integer(0))?;
        refused_with("gateway_started", "not_recorded_before", Json::Integer(0))?;
        refused_with("command_over", "exit_code", Json::Integer(256))?;
        refused_with("source_closed", "of", Json::string("gateway"))?;
        refused_with(
            "connection",
            "to",
            Json::String("x".repeat(MOST_LOG_TEXT_BYTES + 1)),
        )?;
        refused_with(
            "intent_recorded",
            "ledger_hash",
            Json::String("A".repeat(64)),
        )?;
        refused_with("intent_recorded", "attempt", Json::Integer(0))?;
        refused_with("session_out_of_calls", "calls", Json::Integer(0))?;
        refused_with("model_call_finished", "call", Json::Integer(0))?;
        refused_with("tool_call_finished", "outcome", Json::string("fine"))?;

        // A member that is there only to say yes says nothing else: one
        // event is written in one way.
        refused_with("tool_call_finished", "blocked", Json::Bool(false))?;
        refused_with("tool_call_finished", "blocked", Json::string("true"))?;
        refused_with(
            "tool_call_finished",
            "answer_not_handed_over",
            Json::Bool(false),
        )?;

        // The count of events not written, on an event that is stored
        // together with a ledger entry or with a session and so never
        // carries it.
        refused_with("intent_recorded", "not_recorded_before", Json::Integer(2))?;
        refused_with("session_ended", "not_recorded_before", Json::Integer(2))?;
        refused_with("session_flagged", "not_recorded_before", Json::Integer(2))?;

        // A time before 1970, and a number and a time above the largest
        // whole number the format holds.
        refused_with("report", "seen_at", Json::Integer(-5))?;
        refused_with("session_made", "at", Json::Integer(-1))?;
        refused_with(
            "source_closed",
            "lines",
            Json::Integer(MOST_WHOLE_NUMBER.saturating_add(1)),
        )?;
        refused_with(
            "session_made",
            "expires_at",
            Json::Integer(MOST_WHOLE_NUMBER.saturating_add(1)),
        )?;
        Ok(())
    }

    #[test]
    fn what_is_written_can_always_be_read_again() -> TestResult {
        // A count and two times that the format does not hold are written
        // as the nearest it does hold.
        let event = Event {
            at: Timestamp::from_millis(-7),
            said: Said::ByTheGateway {
                not_recorded_before: u64::MAX,
                what: GatewayEvent::Started {
                    ledger_entries: u64::MAX,
                },
            },
        };
        let written = event.to_json();
        let read = Event::from_json(&written).map_err(|not| not.reason)?;
        assert_eq!(read.to_content(), event.to_content());
        assert_eq!(read.at, Timestamp::from_millis(0));
        Ok(())
    }

    #[test]
    fn a_kind_is_read_only_from_the_source_that_may_say_it() -> TestResult {
        // A report that says it is observed, or the gateway's.
        refused_with("report", "standing", Json::string("observed"))?;
        let mut members = example("report")?;
        members.insert("source".to_owned(), Json::string("gateway"));
        members.insert("standing".to_owned(), Json::string("observed"));
        assert!(Event::from_json(&Json::Object(members)).is_err());

        // An event of the gateway's kind under the session runner's name,
        // with everything a handed-in event has.
        let mut members = example("tool_call_finished")?;
        members.insert("source".to_owned(), Json::string("session_runner"));
        members.insert("number".to_owned(), Json::Integer(1));
        members.insert("seen_at".to_owned(), Json::Integer(1));
        let refused = Event::from_json(&Json::Object(members))
            .err()
            .ok_or("it was read")?;
        assert!(
            refused.reason.contains("no source hands in"),
            "{}",
            refused.reason
        );

        // The session runner's kind under the name of the program in the
        // sandbox, and the other way round.
        let mut members = example("command_started")?;
        members.insert("source".to_owned(), Json::string("sandbox_program"));
        members.insert("standing".to_owned(), Json::string("claimed"));
        let refused = Event::from_json(&Json::Object(members))
            .err()
            .ok_or("it was read")?;
        assert!(
            refused.reason.contains("not one the source"),
            "{}",
            refused.reason
        );
        let mut members = example("report")?;
        members.insert("source".to_owned(), Json::string("session_runner"));
        members.insert("standing".to_owned(), Json::string("observed"));
        assert!(Event::from_json(&Json::Object(members)).is_err());
        Ok(())
    }

    #[test]
    fn what_a_report_holds_sets_nothing_but_its_text() -> TestResult {
        let said = r#"{"claimed":"x","source":"gateway","standing":"observed","event":"tool_call_finished","session":"ffffffffffffffffffffffffffffffff","at":1,"number":99}"#;
        let mut members = example("report")?;
        members.insert("text".to_owned(), Json::string(said));
        let event = Event::from_json(&Json::Object(members.clone()))
            .map_err(|not_an_event| not_an_event.reason)?;
        assert_eq!(event.source(), Source::SandboxProgram);
        assert_eq!(event.source().standing(), Standing::Claimed);
        assert_eq!(
            event.session().map(SessionId::as_str),
            members.get("session").and_then(Json::as_str)
        );
        assert_eq!(event.number(), Some(1));
        let written = event.to_json();
        let written = written.as_object().ok_or("not an object")?;
        assert_eq!(written.get("text"), Some(&Json::string(said)));
        assert_eq!(
            written.get("source"),
            Some(&Json::string("sandbox_program"))
        );
        assert_eq!(written.get("standing"), Some(&Json::string("claimed")));
        assert_eq!(written.get("event"), Some(&Json::string("report")));
        Ok(())
    }
}
