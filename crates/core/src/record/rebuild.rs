//! A run rebuilt from an export of the record, and from nothing else.
//!
//! [`Rebuilding`] is given the lines of an export
//! (`contracts/events/README.md`), one after the other, and then says what
//! they tell: one account of the export itself, one of each session in it,
//! and one of each operation. It reads no store and no ledger. That is the
//! point of it: later stages work from exports, so an export must be
//! enough, and must say where it knows less than what happened
//! (`docs/decisions/0026`).
//!
//! Three things it never does:
//!
//! - **It does not take a claim for a fact.** Of a program's reports it
//!   reads the kind each begins with, to count the tool calls the program
//!   says it made. That count stands beside the two observed ones and is
//!   used for nothing.
//! - **It does not fill a gap.** What is missing is counted where the
//!   record lets it be counted, and named in words where it does not.
//! - **It does not trust a line.** Each line's hash is worked out again,
//!   and lines whose places follow each other must be chained.

use std::collections::BTreeMap;

use super::chain::{EventHash, StoredEvent, hash_event};
use super::event::{
    Decision, Event, GatewayEvent, HandedIn, HowItEnded, HowRead, LedgerEntryKind, Moment,
    PolicyFound, Rejection, Said, Source,
};
use super::format::answer_name;
use crate::json::Json;
use crate::ledger::Effect;
use crate::time::Timestamp;

/// How a report begins in which a program says it called a tool
/// (`contracts/events/README.md`, "A run rebuilt from an export").
const A_REPORTED_TOOL_CALL_BEGINS: &str = "{\"claimed\":\"tool_call\"";

/// One session, as far as the export tells of it.
#[derive(Default)]
struct Run {
    /// The place of the first line that told of the session.
    first_told_at: u64,
    tenant: String,
    made: Option<(Timestamp, String, Timestamp)>,
    ended_by_the_operator_at: Option<Timestamp>,
    /// When the session was flagged as handed untrusted content, the tool
    /// whose answer it was flagged for, and how many entries the ledger
    /// held then.
    flagged: Option<(Timestamp, String, u64)>,
    /// Each time the session made the last tool call it may make in all,
    /// and how many it had made by then. A session has a second one if
    /// its cap was raised between two runs of the gateway.
    out_of_calls: Vec<(Timestamp, u64)>,
    tool_calls: Vec<Json>,
    /// The model calls the record says ended, and what they add up to.
    model_calls: Vec<Json>,
    model_tokens_out: u64,
    model_tokens_in: u64,
    approvals: Vec<Approval>,
    sandbox: Sandbox,
    /// What each source handed in for the session.
    sources: BTreeMap<Source, Seen>,
    /// Requests for a tool call that the sandbox's edge let through to the
    /// agent door.
    let_through_at_the_edge: u64,
    /// Reports of the program that begin as a report of a tool call does.
    reported_by_the_program: u64,
    /// The stretches of the gateway's starts through which the session may
    /// still have been running, in their order. The last is open unless
    /// the session was taken down or ended. They are counted once every
    /// line has been read (`count_the_starts`).
    stretches: Vec<Stretch>,
}

/// A stretch of the gateway's starts through which a session may still
/// have been running: the starts from the one numbered `from`, counting
/// from nought in the export's order, to the one before `to`, or to the
/// last if `to` is not set. A start in it counts unless the session's time
/// was up by the line before the start, the last time the gateway was
/// certainly running. That is known only if the export holds the
/// session's making: `expires_at` is then when its time was up.
struct Stretch {
    from: usize,
    to: Option<usize>,
    expires_at: Option<Timestamp>,
    /// How many of its starts count, once every line has been read.
    counted: u64,
}

struct Approval {
    approval: String,
    operation: String,
    tool: String,
    /// When the request was opened, unless the export begins after that.
    asked_at: Option<Timestamp>,
    answer: Option<(&'static str, Timestamp)>,
}

/// What the session runner said of the session's sandbox.
#[derive(Default)]
struct Sandbox {
    made: Option<(String, String, String)>,
    policy_before: Option<PolicyFound>,
    policy_after: Option<PolicyFound>,
    command_started: bool,
    command_over: Option<(HowItEnded, Option<u8>)>,
    taken_down: Option<bool>,
    connections_denied: u64,
    requests_denied: u64,
}

/// What the export holds of one source's events for one session.
#[derive(Default)]
struct Seen {
    in_the_export: u64,
    last_number: u64,
    /// How many of the source's numbers were skipped: its events that are
    /// not in the record.
    skipped: u64,
    /// What the session runner said when it had read the source to where
    /// it stopped: lines, events made of them, and how it read them.
    closed: Option<(u64, u64, HowRead)>,
}

impl Seen {
    /// Whether the export holds something of the source to count from: an
    /// event of it, or the session runner's word that it made none. A log
    /// that was not believed gives no count.
    fn can_be_counted(&self) -> bool {
        match self.closed {
            Some((_, _, HowRead::NotBelieved)) => false,
            Some((_, made, _)) => self.in_the_export > 0 || made == 0,
            None => self.in_the_export > 0,
        }
    }
}

/// One operation: its attempts, as the ledger's events tell them.
struct Operation {
    /// The place of the first line that told of the operation.
    first_told_at: u64,
    tenant: String,
    tool: String,
    /// The scope of its key, which an intent says.
    scope: Option<&'static str>,
    attempts: Vec<Attempt>,
}

struct Attempt {
    attempt: u32,
    session: String,
    /// The attempt's intent, unless the export begins after it.
    intent: Option<Intent>,
    settled: Option<Settled>,
}

struct Intent {
    at: Timestamp,
    ledger_sequence: u64,
    approval: Option<String>,
}

struct Settled {
    by: &'static str,
    effect: Effect,
    settled_by: Option<&'static str>,
    at: Timestamp,
}

/// An export being read, line by line.
#[derive(Default)]
pub struct Rebuilding {
    lines: u64,
    first: Option<u64>,
    last: Option<(u64, EventHash)>,
    /// When the gateway stored the line before this one: a time at which
    /// it was certainly running.
    last_at: Option<Timestamp>,
    places_left_out: u64,
    /// Each time the gateway started, in the export's order: the time of
    /// the line before, the last time the gateway was certainly running,
    /// unless the start is the export's first line.
    starts: Vec<Option<Timestamp>>,
    not_recorded: u64,
    rejected: BTreeMap<Rejection, u64>,
    sessions: BTreeMap<String, Run>,
    operations: BTreeMap<String, Operation>,
}

impl Rebuilding {
    pub fn new() -> Rebuilding {
        Rebuilding::default()
    }

    /// Takes the export's next line. An error says why it is not the next
    /// line of an export: it is no event, its hash is not that of what it
    /// says, or it does not follow the line before it. A line that was
    /// changed with its hash worked out again is not found here: only the
    /// line after it can show that (`chain`).
    pub fn next(&mut self, line: &str) -> Result<(), String> {
        let number = self.lines.saturating_add(1);
        let (stored, event) = StoredEvent::from_export_line(line)
            .map_err(|why| format!("line {number} is not a line of an export: {why}"))?;
        self.chain(&stored)
            .map_err(|why| format!("line {number}, event {}: {why}", stored.sequence))?;
        self.event(&event);
        self.last_at = Some(event.at);
        Ok(())
    }

    /// Checks one line against the chain: its own hash, and its link to
    /// the line before if their places follow each other.
    fn chain(&mut self, stored: &StoredEvent) -> Result<(), String> {
        if stored.hash != hash_event(&stored.previous, stored.sequence, &stored.content) {
            return Err("its hash is not the one its content gives: the line was changed".into());
        }
        match self.last {
            None if stored.sequence == 1 && stored.previous != EventHash::BEFORE_FIRST => {
                return Err("the first event names an event before it".into());
            }
            None => {}
            Some((before, _)) if stored.sequence <= before => {
                return Err(format!("its place does not come after {before}"));
            }
            Some((before, hash)) if stored.sequence == before.saturating_add(1) => {
                if stored.previous != hash {
                    return Err(
                        "it does not name the hash of the line before it: a line was changed, \
                         removed or put in"
                            .into(),
                    );
                }
            }
            Some((before, _)) => {
                let left_out = stored.sequence.saturating_sub(before).saturating_sub(1);
                self.places_left_out = self.places_left_out.saturating_add(left_out);
            }
        }
        self.lines = self.lines.saturating_add(1);
        self.first.get_or_insert(stored.sequence);
        self.last = Some((stored.sequence, stored.hash));
        Ok(())
    }

    /// The session's run so far, begun here if this is the first line
    /// that tells of it.
    fn run(&mut self, session: &str, tenant: &str) -> &mut Run {
        let first_told_at = self.last.map_or(0, |(place, _)| place);
        // It may be running through every start from the next one on.
        let from = self.starts.len();
        self.sessions
            .entry(session.to_owned())
            .or_insert_with(|| Run {
                first_told_at,
                tenant: tenant.to_owned(),
                stretches: vec![Stretch {
                    from,
                    to: None,
                    expires_at: None,
                    counted: 0,
                }],
                ..Run::default()
            })
    }

    fn event(&mut self, event: &Event) {
        match &event.said {
            Said::ByTheGateway {
                not_recorded_before,
                what,
            } => {
                self.not_recorded = self.not_recorded.saturating_add(*not_recorded_before);
                self.by_the_gateway(event.at, what);
            }
            Said::HandedIn {
                tenant,
                session,
                number,
                what,
                ..
            } => {
                let starts = self.starts.len();
                let run = self.run(session.as_str(), tenant.as_str());
                let seen = run.sources.entry(what.source()).or_default();
                seen.in_the_export = seen.in_the_export.saturating_add(1);
                seen.skipped = seen
                    .skipped
                    .saturating_add(number.saturating_sub(seen.last_number).saturating_sub(1));
                seen.last_number = *number;
                run.handed_in(what);
                if run.sandbox.taken_down.is_some() {
                    run.end_the_stretch(starts);
                }
            }
        }
    }

    fn by_the_gateway(&mut self, at: Timestamp, what: &GatewayEvent) {
        match what {
            GatewayEvent::Started { .. } => {
                // The record does not say when the gateway stopped. It was
                // running when it stored the line before this one. A
                // session whose time was up by then was over before the
                // gateway stopped. Any other session that was made and not
                // yet said to be down may have been running. Which those
                // were is worked out for all sessions at once, when every
                // line has been read (`count_the_starts`).
                self.starts.push(self.last_at);
            }
            GatewayEvent::RequestsRejected { reason, count, .. } => {
                let so_far = self.rejected.entry(*reason).or_default();
                *so_far = so_far.saturating_add(*count);
            }
            GatewayEvent::SessionMade {
                tenant,
                session,
                policy,
                expires_at,
            } => {
                let starts = self.starts.len();
                let run = self.run(session.as_str(), tenant.as_str());
                run.made = Some((at, policy.as_str().to_owned(), *expires_at));
                run.made_to_expire_at(*expires_at, starts);
            }
            GatewayEvent::SessionEnded { tenant, session } => {
                let starts = self.starts.len();
                let run = self.run(session.as_str(), tenant.as_str());
                run.ended_by_the_operator_at = Some(at);
                run.end_the_stretch(starts);
            }
            GatewayEvent::SessionFlagged {
                tenant,
                session,
                tool,
                ledger_entries,
            } => {
                self.run(session.as_str(), tenant.as_str()).flagged =
                    Some((at, tool.as_str().to_owned(), *ledger_entries));
            }
            GatewayEvent::SessionOutOfCalls {
                tenant,
                session,
                calls,
            } => {
                self.run(session.as_str(), tenant.as_str())
                    .out_of_calls
                    .push((at, *calls));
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
                let mut told = vec![
                    ("at", Json::Integer(at.millis())),
                    ("call", whole(call.0)),
                    ("model", Json::string(model)),
                    ("heard", Json::string(heard.name())),
                    ("tokens_out", whole(*tokens_out)),
                    ("tokens_in", whole(*tokens_in)),
                ];
                if let Some(status) = heard.status() {
                    told.push(("status", whole(u64::from(status))));
                }
                if let Some(cut_off) = cut_off {
                    told.push(("cut_off", Json::string(cut_off.name())));
                }
                if *more_in_than_one_call_can_take {
                    told.push(("more_in_than_one_call_can_take", Json::Bool(true)));
                }
                let run = self.run(session.as_str(), tenant.as_str());
                run.model_calls.push(object(told));
                run.model_tokens_out = run.model_tokens_out.saturating_add(*tokens_out);
                run.model_tokens_in = run.model_tokens_in.saturating_add(*tokens_in);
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
                let mut call = vec![
                    ("at", Json::Integer(at.millis())),
                    ("outcome", Json::string(outcome.name())),
                    ("reason", Json::string(reason.name())),
                ];
                if let Some(tool) = tool {
                    call.push(("tool", Json::string(tool.as_str())));
                }
                if let Some(operation) = operation {
                    call.push(("operation", Json::String(operation.to_hex())));
                }
                if *blocked {
                    call.push(("blocked", Json::Bool(true)));
                }
                if *answer_not_handed_over {
                    call.push(("answer_not_handed_over", Json::Bool(true)));
                }
                self.run(session.as_str(), tenant.as_str())
                    .tool_calls
                    .push(object(call));
            }
            GatewayEvent::ApprovalAsked {
                tenant,
                session,
                tool,
                operation,
                approval,
                ..
            } => self
                .run(session.as_str(), tenant.as_str())
                .approvals
                .push(Approval {
                    approval: approval.as_str().to_owned(),
                    operation: operation.to_hex(),
                    tool: tool.as_str().to_owned(),
                    asked_at: Some(at),
                    answer: None,
                }),
            GatewayEvent::ApprovalAnswered {
                tenant,
                session,
                tool,
                operation,
                approval,
                answer,
            } => {
                let run = self.run(session.as_str(), tenant.as_str());
                let answer = Some((answer_name(*answer), at));
                match run
                    .approvals
                    .iter_mut()
                    .find(|asked| asked.approval == approval.as_str())
                {
                    Some(asked) => asked.answer = answer,
                    // The export begins after the request was opened. The
                    // answer is still told.
                    None => run.approvals.push(Approval {
                        approval: approval.as_str().to_owned(),
                        operation: operation.to_hex(),
                        tool: tool.as_str().to_owned(),
                        asked_at: None,
                        answer,
                    }),
                }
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
                // The session is noted even if this is all the export
                // holds of it.
                self.run(session.as_str(), tenant.as_str());
                let first_told_at = self.last.map_or(0, |(place, _)| place);
                let operation = self
                    .operations
                    .entry(operation.to_hex())
                    .or_insert_with(|| Operation {
                        first_told_at,
                        tenant: tenant.as_str().to_owned(),
                        tool: tool.as_str().to_owned(),
                        scope: None,
                        attempts: Vec::new(),
                    });
                match entry {
                    LedgerEntryKind::Intent { scope, approval } => {
                        operation.scope = Some(scope.name());
                        operation.attempts.push(Attempt {
                            attempt: attempt.number(),
                            session: session.as_str().to_owned(),
                            intent: Some(Intent {
                                at,
                                ledger_sequence: place.sequence,
                                approval: approval.as_ref().map(|name| name.as_str().to_owned()),
                            }),
                            settled: None,
                        });
                    }
                    LedgerEntryKind::Receipt { effect } => operation.settle(
                        attempt.number(),
                        session.as_str(),
                        Settled {
                            by: "receipt",
                            effect: *effect,
                            settled_by: None,
                            at,
                        },
                    ),
                    LedgerEntryKind::Resolution { effect, settled_by } => operation.settle(
                        attempt.number(),
                        session.as_str(),
                        Settled {
                            by: "resolution",
                            effect: *effect,
                            settled_by: Some(settled_by.name()),
                            at,
                        },
                    ),
                }
            }
        }
    }

    /// What the lines told, as the lines `gateway rebuild` prints: first
    /// the export, then each session, then each operation, each in the
    /// order the export first tells of it.
    pub fn told(mut self) -> Vec<Json> {
        let mut stretches: Vec<&mut Stretch> = self
            .sessions
            .values_mut()
            .flat_map(|run| run.stretches.iter_mut())
            .collect();
        count_the_starts(&self.starts, &mut stretches);
        let mut export = vec![
            ("rebuilt", Json::string("export")),
            ("lines", whole(self.lines)),
            ("places_left_out", whole(self.places_left_out)),
            (
                "gateway_started",
                whole(u64::try_from(self.starts.len()).unwrap_or(u64::MAX)),
            ),
            (
                "events_the_gateway_could_not_write",
                whole(self.not_recorded),
            ),
            (
                "requests_rejected",
                Json::Object(
                    Rejection::ALL
                        .iter()
                        .map(|reason| {
                            let count = self.rejected.get(reason).copied().unwrap_or(0);
                            (reason.name().to_owned(), whole(count))
                        })
                        .collect(),
                ),
            ),
        ];
        if let Some(first) = self.first {
            export.push(("from_place", whole(first)));
        }
        if let Some((last, hash)) = self.last {
            export.push(("to_place", whole(last)));
            export.push(("head", Json::String(format!("{last}:{}", hash.to_hex()))));
        }
        // Each in the order the export first tells of it.
        let mut sessions: Vec<(&String, &Run)> = self.sessions.iter().collect();
        sessions.sort_by_key(|(_, run)| run.first_told_at);
        let mut operations: Vec<(&String, &Operation)> = self.operations.iter().collect();
        operations.sort_by_key(|(_, operation)| operation.first_told_at);
        let mut lines = vec![object(export)];
        lines.extend(sessions.into_iter().map(|(name, run)| run.told(name)));
        lines.extend(
            operations
                .into_iter()
                .map(|(key, operation)| operation.told(key)),
        );
        lines
    }
}

impl Run {
    /// The session was made to be over at `expires_at`, by a line before
    /// the start numbered `starts`. Unless it was taken down or ended
    /// before, a stretch with that time begins there.
    fn made_to_expire_at(&mut self, expires_at: Timestamp, starts: usize) {
        if self.end_the_stretch(starts) {
            self.stretches.push(Stretch {
                from: starts,
                to: None,
                expires_at: Some(expires_at),
                counted: 0,
            });
        }
    }

    /// Ends the session's open stretch before the start numbered `starts`,
    /// and says whether there was one: a session taken down or ended has
    /// none.
    fn end_the_stretch(&mut self, starts: usize) -> bool {
        match self.stretches.last_mut() {
            Some(open) if open.to.is_none() => {
                open.to = Some(starts);
                true
            }
            Some(_) | None => false,
        }
    }

    fn handed_in(&mut self, what: &HandedIn) {
        match what {
            HandedIn::SandboxMade {
                sandbox,
                image,
                agent_door,
            } => self.sandbox.made = Some((sandbox.clone(), image.clone(), agent_door.clone())),
            HandedIn::SandboxPolicyChecked { moment, found } => match moment {
                Moment::BeforeTheCommand => self.sandbox.policy_before = Some(*found),
                Moment::AfterTheCommand => self.sandbox.policy_after = Some(*found),
            },
            HandedIn::CommandStarted => self.sandbox.command_started = true,
            HandedIn::CommandOver { how, exit_code } => {
                self.sandbox.command_over = Some((*how, *exit_code));
            }
            HandedIn::SourceClosed {
                of,
                lines,
                made,
                read,
            } => self.sources.entry(*of).or_default().closed = Some((*lines, *made, *read)),
            HandedIn::SessionTakenDown { nothing_left } => {
                self.sandbox.taken_down = Some(*nothing_left);
            }
            HandedIn::Connection { decision, .. } => {
                if *decision == Decision::Denied {
                    self.sandbox.connections_denied =
                        self.sandbox.connections_denied.saturating_add(1);
                }
            }
            HandedIn::Request {
                decision,
                method,
                url,
                mcp_method,
                ..
            } => {
                // A tool call at the sandbox's edge: a POST to the agent
                // door that the edge let through and read as `tools/call`.
                let to_the_agent_door = match (&self.sandbox.made, url) {
                    (Some((_, _, agent_door)), Some(url)) => {
                        *url == format!("http://{agent_door}/mcp")
                    }
                    _ => false,
                };
                if *decision == Decision::Denied {
                    self.sandbox.requests_denied = self.sandbox.requests_denied.saturating_add(1);
                } else if to_the_agent_door
                    && method == "POST"
                    && mcp_method.as_deref() == Some("tools/call")
                {
                    self.let_through_at_the_edge = self.let_through_at_the_edge.saturating_add(1);
                }
            }
            HandedIn::PolicyLoaded { .. } => {}
            HandedIn::Report { text } => {
                if text.starts_with(A_REPORTED_TOOL_CALL_BEGINS) {
                    self.reported_by_the_program = self.reported_by_the_program.saturating_add(1);
                }
            }
        }
    }

    fn told(&self, session: &str) -> Json {
        let mut told = vec![
            ("rebuilt", Json::string("session")),
            ("session", Json::string(session)),
            ("tenant", Json::string(&self.tenant)),
            ("tool_calls", Json::Array(self.tool_calls.clone())),
            (
                "approvals",
                Json::Array(self.approvals.iter().map(Approval::told).collect()),
            ),
            ("tool_call_counts", self.counts()),
            ("sources", self.sources_told()),
            (
                "missing",
                Json::Array(
                    self.missing()
                        .iter()
                        .map(|what| Json::string(what))
                        .collect(),
                ),
            ),
        ];
        if let Some((at, policy, expires_at)) = &self.made {
            told.push(("made_at", Json::Integer(at.millis())));
            told.push(("policy", Json::string(policy)));
            told.push(("expires_at", Json::Integer(expires_at.millis())));
        }
        if let Some(at) = self.ended_by_the_operator_at {
            told.push(("ended_by_the_operator_at", Json::Integer(at.millis())));
        }
        if let Some((at, tool, ledger_entries)) = &self.flagged {
            told.push((
                "flagged",
                object(vec![
                    ("at", Json::Integer(at.millis())),
                    ("for_an_answer_of", Json::string(tool)),
                    ("ledger_entries_then", whole(*ledger_entries)),
                ]),
            ));
        }
        if !self.out_of_calls.is_empty() {
            let each = self.out_of_calls.iter().map(|(at, calls)| {
                object(vec![
                    ("at", Json::Integer(at.millis())),
                    ("calls", whole(*calls)),
                ])
            });
            told.push(("out_of_calls", Json::Array(each.collect())));
        }
        // Only the model calls that ended and were counted are in the
        // record. One that was sent on and never counted, because the
        // gateway was stopped or the count could not be written, is in
        // the store alone, at what it reserved.
        if !self.model_calls.is_empty() {
            told.push(("model_calls", Json::Array(self.model_calls.clone())));
            told.push((
                "model_calls_add_up_to",
                object(vec![
                    ("tokens_out", whole(self.model_tokens_out)),
                    ("tokens_in", whole(self.model_tokens_in)),
                ]),
            ));
        }
        if !self.sources.is_empty() {
            told.push(("sandbox", self.sandbox.told()));
        }
        object(told)
    }

    /// The three counts of the session's tool calls, side by side. The two
    /// that come from a sandbox are left out when the export holds nothing
    /// of that source, and the sandbox edge's also when the session runner
    /// did not believe the sandbox runtime's log: a count of nothing would
    /// read as a count of zero.
    fn counts(&self) -> Json {
        let mut counts = vec![(
            "ended_by_the_gateway",
            whole(u64::try_from(self.tool_calls.len()).unwrap_or(u64::MAX)),
        )];
        // The edge's count also needs the address of the agent door, which
        // the event of the sandbox's making gives.
        let edge_can_be_counted = self.sandbox.made.is_some()
            && self
                .sources
                .get(&Source::SandboxRuntime)
                .is_some_and(Seen::can_be_counted);
        if edge_can_be_counted {
            counts.push((
                "let_through_at_the_sandbox_edge",
                whole(self.let_through_at_the_edge),
            ));
        }
        if self
            .sources
            .get(&Source::SandboxProgram)
            .is_some_and(Seen::can_be_counted)
        {
            counts.push((
                "reported_by_the_program",
                whole(self.reported_by_the_program),
            ));
        }
        object(counts)
    }

    fn sources_told(&self) -> Json {
        Json::Object(
            self.sources
                .iter()
                .map(|(source, seen)| {
                    let mut told = vec![
                        ("in_the_export", whole(seen.in_the_export)),
                        ("numbers_skipped", whole(seen.skipped)),
                    ];
                    if let Some((lines, made, read)) = seen.closed {
                        told.push(("lines", whole(lines)));
                        told.push(("made", whole(made)));
                        told.push(("read", Json::string(read.name())));
                    }
                    (source.name().to_owned(), object(told))
                })
                .collect(),
        )
    }

    /// What the export shows to be missing from it, in words. Each is
    /// something a reader must not take the rest for complete without.
    fn missing(&self) -> Vec<String> {
        let mut missing = Vec::new();
        if self.made.is_none() {
            missing.push("the export does not hold the event that made the session".to_owned());
        }
        let gateway_started_meanwhile = self
            .stretches
            .iter()
            .fold(0_u64, |sum, stretch| sum.saturating_add(stretch.counted));
        if gateway_started_meanwhile > 0 {
            missing.push(format!(
                "the gateway started {gateway_started_meanwhile} time(s) while the session may \
                 still have been running: a call it was handling when it stopped has no event of \
                 its end"
            ));
        }
        for (source, seen) in &self.sources {
            let name = source.name();
            if seen.skipped > 0 {
                missing.push(format!(
                    "{} event(s) of the source {name} are not in the export: its numbers skip them",
                    seen.skipped
                ));
            }
            match seen.closed {
                // The session runner closes the other two sources, and
                // nobody closes the session runner's.
                None if *source == Source::SessionRunner => {}
                None => missing.push(format!(
                    "the source {name} was never closed: nothing says how much of it there was"
                )),
                Some((_, made, read)) => {
                    if made > seen.in_the_export {
                        missing.push(format!(
                            "the source {name} had {made} event(s), and the export holds {}",
                            seen.in_the_export
                        ));
                    }
                    match read {
                        HowRead::Whole => {}
                        HowRead::InPart => missing.push(format!(
                            "the source {name} was read in part: there was more than was read"
                        )),
                        HowRead::NotBelieved => missing.push(format!(
                            "the source {name} was not believed: its lines could not be shown \
                             to be all its own, and no events were made of them"
                        )),
                    }
                }
            }
        }
        if !self.sources.is_empty() {
            // A sandbox was made for the session, so two more sources were
            // to be closed, and the session was to be taken down.
            for source in [Source::SandboxRuntime, Source::SandboxProgram] {
                if !self.sources.contains_key(&source) {
                    missing.push(format!(
                        "the export holds nothing of the source {}",
                        source.name()
                    ));
                }
            }
            if self.sandbox.taken_down.is_none() {
                missing.push("nothing says the session was taken down".to_owned());
            }
        }
        missing
    }
}

impl Approval {
    fn told(&self) -> Json {
        let mut told = vec![
            ("approval", Json::string(&self.approval)),
            ("operation", Json::string(&self.operation)),
            ("tool", Json::string(&self.tool)),
            ("asked_in_the_export", Json::Bool(self.asked_at.is_some())),
        ];
        if let Some(asked_at) = self.asked_at {
            told.push(("asked_at", Json::Integer(asked_at.millis())));
        }
        if let Some((answer, at)) = self.answer {
            told.push(("answer", Json::string(answer)));
            told.push(("answered_at", Json::Integer(at.millis())));
        }
        object(told)
    }
}

impl Sandbox {
    fn told(&self) -> Json {
        let mut told = vec![
            ("command_started", Json::Bool(self.command_started)),
            ("connections_denied", whole(self.connections_denied)),
            ("requests_denied", whole(self.requests_denied)),
        ];
        if let Some((name, image, agent_door)) = &self.made {
            told.push(("name", Json::string(name)));
            told.push(("image", Json::string(image)));
            told.push(("agent_door", Json::string(agent_door)));
        }
        if let Some(found) = self.policy_before {
            told.push(("policy_before_the_command", Json::string(found.name())));
        }
        if let Some(found) = self.policy_after {
            told.push(("policy_after_the_command", Json::string(found.name())));
        }
        if let Some((how, exit_code)) = self.command_over {
            told.push(("command_over", Json::string(how.name())));
            if let Some(code) = exit_code {
                told.push(("exit_code", whole(u64::from(code))));
            }
        }
        if let Some(nothing_left) = self.taken_down {
            told.push(("nothing_left", Json::Bool(nothing_left)));
        }
        object(told)
    }
}

impl Operation {
    /// Notes how an attempt was settled. An attempt whose intent the
    /// export does not hold is noted all the same, without its intent.
    fn settle(&mut self, attempt: u32, session: &str, settled: Settled) {
        match self
            .attempts
            .iter_mut()
            .find(|found| found.attempt == attempt)
        {
            Some(found) => found.settled = Some(settled),
            None => self.attempts.push(Attempt {
                attempt,
                session: session.to_owned(),
                intent: None,
                settled: Some(settled),
            }),
        }
    }

    /// The operation's state, by the ledger's own rule: it is what its
    /// last attempt came to.
    fn state(&self) -> &'static str {
        match self.attempts.last().map(|last| &last.settled) {
            // Not reached: an operation is noted with its first entry.
            None => "unresolved",
            Some(None) => "unresolved",
            Some(Some(settled)) => match (settled.by, settled.effect) {
                (_, Effect::Happened) => "done",
                ("receipt", Effect::DidNotHappen) => "failed",
                // A resolution that says nothing happened gives leave for
                // one more attempt.
                (_, Effect::DidNotHappen) => "no_effect_so_far",
            },
        }
    }

    fn told(&self, key: &str) -> Json {
        let attempts = self
            .attempts
            .iter()
            .map(|attempt| {
                let mut told = vec![
                    ("attempt", whole(u64::from(attempt.attempt))),
                    ("session", Json::string(&attempt.session)),
                    ("intent_in_the_export", Json::Bool(attempt.intent.is_some())),
                ];
                if let Some(intent) = &attempt.intent {
                    told.push(("intent_at", Json::Integer(intent.at.millis())));
                    told.push(("ledger_sequence", whole(intent.ledger_sequence)));
                    if let Some(approval) = &intent.approval {
                        told.push(("approval", Json::string(approval)));
                    }
                }
                if let Some(settled) = &attempt.settled {
                    told.push(("settled", Json::string(settled.by)));
                    told.push(("effect", Json::string(settled.effect.name())));
                    told.push(("settled_at", Json::Integer(settled.at.millis())));
                    if let Some(by) = settled.settled_by {
                        told.push(("settled_by", Json::string(by)));
                    }
                }
                object(told)
            })
            .collect();
        let mut told = vec![
            ("rebuilt", Json::string("operation")),
            ("operation", Json::string(key)),
            ("tenant", Json::string(&self.tenant)),
            ("tool", Json::string(&self.tool)),
            ("state", Json::string(self.state())),
            ("attempts", Json::Array(attempts)),
        ];
        if let Some(scope) = self.scope {
            told.push(("scope", Json::string(scope)));
        }
        object(told)
    }
}

/// Counts the starts in each stretch at which its session may still have
/// been running: those whose line before, the last time the gateway was
/// certainly running, is at a time before the session's time was up, and
/// those with no line before them.
///
/// Looking at every start for every session takes time in proportion to
/// the sessions times the starts, and an export made for it can hold as
/// many of both as it likes: on 8 December 2026 one of 21.6 MB, with
/// 30,000 sessions and 36,000 starts, took 67 seconds. So the starts are
/// gone through once, in their order. A stretch's count is the number of
/// starts before its end that were at a time before its session's, less
/// the number before its beginning, and each of the two is read off when
/// the pass reaches the start it is about. The starts passed are kept in
/// a tree of sums over their times in order (`add_one`), in which adding
/// a start, and counting those at a time before a given one, each take
/// steps in proportion to the logarithm of the number of starts.
fn count_the_starts(starts: &[Option<Timestamp>], stretches: &mut [&mut Stretch]) {
    // The times the starts have, in order, each once. A time's rank is its
    // place here, counted from one.
    let mut times: Vec<Timestamp> = starts.iter().flatten().copied().collect();
    times.sort_unstable();
    times.dedup();
    let mut tree = vec![0_u64; times.len().saturating_add(1)];

    // A stretch whose session has a time asks at its beginning and at its
    // end how many of the starts before were at a time before it. Every
    // start counts for one whose session has none.
    let mut asks: Vec<(usize, usize)> = Vec::new();
    for (which, stretch) in stretches.iter_mut().enumerate() {
        let to = stretch.to.unwrap_or(starts.len());
        if stretch.expires_at.is_some() {
            asks.push((stretch.from, which));
            asks.push((to, which));
        } else {
            stretch.counted = u64::try_from(to.saturating_sub(stretch.from)).unwrap_or(u64::MAX);
        }
    }
    asks.sort_unstable();
    let mut asks = asks.into_iter().peekable();
    let mut at_the_beginning: Vec<Option<u64>> = vec![None; stretches.len()];
    let mut with_no_line_before = 0_u64;

    for next in 0..=starts.len() {
        // The asks about the starts before this one.
        while let Some((_, which)) = asks.next_if(|(before, _)| *before == next) {
            let (Some(stretch), Some(beginning)) =
                (stretches.get_mut(which), at_the_beginning.get_mut(which))
            else {
                continue;
            };
            let Some(expires_at) = stretch.expires_at else {
                continue;
            };
            let earlier = times.partition_point(|time| *time < expires_at);
            let so_far = with_no_line_before.saturating_add(sum_of_the_first(&tree, earlier));
            match *beginning {
                None => *beginning = Some(so_far),
                Some(before) => stretch.counted = so_far.saturating_sub(before),
            }
        }
        // This start is passed.
        match starts.get(next) {
            Some(Some(ran_until)) => {
                let rank = times
                    .partition_point(|time| time < ran_until)
                    .saturating_add(1);
                add_one(&mut tree, rank);
            }
            Some(None) => with_no_line_before = with_no_line_before.saturating_add(1),
            None => {}
        }
    }
}

/// Adds one at a rank, counted from one, in a tree of sums. Its place `n`
/// holds the sum of the ranks from `n` less the lowest bit of `n`, not
/// counting that one, up to `n`. So a rank is in its own place, and in the
/// places reached from it by adding to each one its lowest bit (known as a
/// Fenwick tree).
fn add_one(tree: &mut [u64], rank: usize) {
    let mut place = rank;
    while place > 0 {
        let Some(sum) = tree.get_mut(place) else {
            return;
        };
        *sum = sum.saturating_add(1);
        let Some(next) = place.checked_add(place.isolate_lowest_one()) else {
            return;
        };
        place = next;
    }
}

/// The sum of the first `ranks` ranks in a tree of sums (`add_one`): of
/// the places reached from `ranks` by taking from each one its lowest bit.
fn sum_of_the_first(tree: &[u64], ranks: usize) -> u64 {
    let mut sum = 0_u64;
    let mut place = ranks;
    while place > 0 {
        sum = sum.saturating_add(tree.get(place).copied().unwrap_or(0));
        place ^= place.isolate_lowest_one();
    }
    sum
}

fn object(members: Vec<(&str, Json)>) -> Json {
    Json::Object(
        members
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn whole(number: u64) -> Json {
    Json::Integer(i64::try_from(number).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SESSION: &str = "0123456789abcdef0123456789abcdef";
    const OPERATION: &str = "5f2c1d9e8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2ce1";
    const LEDGER_HASH: &str = "3b1f0c9d8e7a6b5c4d3e2f1a0b9c8d7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a2b1c";

    /// An event of the gateway's about no session, as the contract writes it.
    fn gateway(members: &str) -> String {
        format!(r#"{{"version":1,"at":1000,"source":"gateway","standing":"observed",{members}}}"#)
    }

    /// An event of the gateway's about the session.
    fn about_the_session(members: &str) -> String {
        gateway(&format!(
            r#""tenant":"tenant-a","session":"{SESSION}",{members}"#
        ))
    }

    /// An event of the gateway's that reports a ledger entry.
    fn ledger_entry(members: &str) -> String {
        about_the_session(&format!(
            r#""tool":"pay_order","operation":"{OPERATION}","ledger_hash":"{LEDGER_HASH}",{members}"#
        ))
    }

    /// An event another source handed in for the session.
    fn handed_in(source: &str, number: u64, members: &str) -> String {
        let standing = if source == "sandbox_program" {
            "claimed"
        } else {
            "observed"
        };
        format!(
            r#"{{"version":1,"at":1000,"seen_at":990,"source":"{source}","standing":"{standing}","tenant":"tenant-a","session":"{SESSION}","number":{number},{members}}}"#
        )
    }

    fn report(number: u64, text: &str) -> Result<String, String> {
        let text = Json::string(text).to_canonical().map_err(|_| "bad text")?;
        Ok(handed_in(
            "sandbox_program",
            number,
            &format!(r#""event":"report","text":{text}"#),
        ))
    }

    /// The events as lines of an export, chained from place 1.
    fn export(events: &[String]) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        let mut previous = EventHash::BEFORE_FIRST;
        for (sequence, event) in (1u64..).zip(events) {
            let json = Json::parse(event.as_bytes()).map_err(|_| format!("not JSON: {event}"))?;
            let event =
                Event::from_json(&json).map_err(|not| format!("{}: {event}", not.reason))?;
            let content = event.to_content();
            let hash = hash_event(&previous, sequence, &content);
            let stored = StoredEvent {
                sequence,
                previous,
                hash,
                session: None,
                source: String::new(),
                number: None,
                content,
            };
            lines.push(stored.to_export_line().ok_or("no export line")?);
            previous = hash;
        }
        Ok(lines)
    }

    fn rebuilt<Line: AsRef<str>>(lines: &[Line]) -> Result<Vec<Json>, String> {
        let mut rebuilding = Rebuilding::new();
        for line in lines {
            rebuilding.next(line.as_ref())?;
        }
        Ok(rebuilding.told())
    }

    /// One member of what was rebuilt, by the names that lead to it.
    fn member<'a>(of: Option<&'a Json>, path: &[&str]) -> Option<&'a Json> {
        path.iter()
            .try_fold(of?, |inside, name| inside.as_object()?.get(*name))
    }

    fn texts(of: Option<&Json>) -> Vec<&str> {
        match of {
            Some(Json::Array(items)) => items.iter().filter_map(Json::as_str).collect(),
            _ => Vec::new(),
        }
    }

    /// A whole run of one session in a sandbox: one tool call, which the
    /// gateway ended, the sandbox's edge let through and the program reported.
    fn a_whole_run() -> Result<Vec<String>, String> {
        Ok(vec![
            gateway(r#""event":"gateway_started","ledger_entries":0"#),
            about_the_session(r#""event":"session_made","policy":"clerk","expires_at":9000"#),
            handed_in(
                "session_runner",
                1,
                r#""event":"sandbox_made","sandbox":"ps-0123456789ab","image":"localhost/platform-session:cb55ae94afbe","agent_door":"host.openshell.internal:8700""#,
            ),
            handed_in(
                "session_runner",
                2,
                r#""event":"sandbox_policy_checked","moment":"before_the_command","found":"as_reviewed""#,
            ),
            handed_in("session_runner", 3, r#""event":"command_started""#),
            ledger_entry(
                r#""event":"intent_recorded","attempt":1,"ledger_sequence":1,"scope":"session""#,
            ),
            ledger_entry(
                r#""event":"receipt_recorded","attempt":1,"ledger_sequence":2,"effect":"happened""#,
            ),
            about_the_session(&format!(
                r#""event":"tool_call_finished","outcome":"done","reason":"sent","tool":"pay_order","operation":"{OPERATION}""#
            )),
            report(
                1,
                r#"{"claimed":"tool_call","tool":"mcp__gateway__pay_order"}"#,
            )?,
            report(2, r#"{"claimed":"said","text":"Paid."}"#)?,
            handed_in(
                "session_runner",
                4,
                r#""event":"command_over","how":"ran_to_its_end","exit_code":0"#,
            ),
            handed_in(
                "session_runner",
                5,
                r#""event":"source_closed","of":"sandbox_program","lines":3,"made":2,"read":"whole""#,
            ),
            handed_in(
                "session_runner",
                6,
                r#""event":"sandbox_policy_checked","moment":"after_the_command","found":"as_reviewed""#,
            ),
            about_the_session(r#""event":"session_ended""#),
            handed_in(
                "sandbox_runtime",
                1,
                r#""event":"request","decision":"allowed","method":"POST","url":"http://host.openshell.internal:8700/mcp","mcp_method":"tools/list""#,
            ),
            handed_in(
                "sandbox_runtime",
                2,
                r#""event":"request","decision":"allowed","method":"POST","url":"http://host.openshell.internal:8700/mcp","mcp_method":"tools/call","tool":"pay_order""#,
            ),
            handed_in(
                "sandbox_runtime",
                3,
                r#""event":"request","decision":"denied","method":"POST","url":"http://host.openshell.internal:8700/operator","mcp_method":"tools/call""#,
            ),
            handed_in(
                "sandbox_runtime",
                4,
                r#""event":"connection","decision":"denied","program":"/usr/bin/curl(71)","to":"198.18.0.2:443""#,
            ),
            handed_in(
                "session_runner",
                7,
                r#""event":"source_closed","of":"sandbox_runtime","lines":40,"made":4,"read":"whole""#,
            ),
            handed_in(
                "session_runner",
                8,
                r#""event":"session_taken_down","nothing_left":true"#,
            ),
        ])
    }

    #[test]
    fn a_run_is_told_from_its_export_alone() -> TestResult {
        let lines = export(&a_whole_run()?)?;
        let told = rebuilt(&lines)?;
        assert_eq!(told.len(), 3, "the export, one session, one operation");

        let about = told.first();
        assert_eq!(member(about, &["rebuilt"]), Some(&Json::string("export")));
        assert_eq!(member(about, &["lines"]), Some(&Json::Integer(20)));
        assert_eq!(member(about, &["places_left_out"]), Some(&Json::Integer(0)));
        assert_eq!(member(about, &["gateway_started"]), Some(&Json::Integer(1)));
        let last = lines.last().ok_or("no lines")?;
        let head = StoredEvent::from_export_line(last)?.0.hash.to_hex();
        assert_eq!(
            member(about, &["head"]),
            Some(&Json::String(format!("20:{head}")))
        );

        let session = told.get(1);
        assert_eq!(member(session, &["session"]), Some(&Json::string(SESSION)));
        assert_eq!(member(session, &["policy"]), Some(&Json::string("clerk")));
        // The three counts of the one tool call agree.
        for count in [
            "ended_by_the_gateway",
            "let_through_at_the_sandbox_edge",
            "reported_by_the_program",
        ] {
            assert_eq!(
                member(session, &["tool_call_counts", count]),
                Some(&Json::Integer(1)),
                "{count}"
            );
        }
        assert_eq!(
            member(session, &["sandbox", "command_over"]),
            Some(&Json::string("ran_to_its_end"))
        );
        assert_eq!(
            member(session, &["sandbox", "requests_denied"]),
            Some(&Json::Integer(1))
        );
        assert_eq!(
            member(session, &["sandbox", "connections_denied"]),
            Some(&Json::Integer(1))
        );
        assert_eq!(
            member(session, &["sandbox", "nothing_left"]),
            Some(&Json::Bool(true))
        );
        assert_eq!(
            member(session, &["sources", "sandbox_runtime", "in_the_export"]),
            Some(&Json::Integer(4))
        );
        assert_eq!(texts(member(session, &["missing"])), [""; 0]);

        let operation = told.get(2);
        assert_eq!(
            member(operation, &["operation"]),
            Some(&Json::string(OPERATION))
        );
        assert_eq!(member(operation, &["state"]), Some(&Json::string("done")));
        assert_eq!(
            member(operation, &["scope"]),
            Some(&Json::string("session"))
        );
        Ok(())
    }

    #[test]
    fn each_time_a_session_ran_out_of_calls_is_told() -> TestResult {
        // A cap raised between two runs of the gateway gives a session a
        // second `session_out_of_calls`. Neither is lost.
        let lines = export(&[
            gateway(r#""event":"gateway_started","ledger_entries":0"#),
            about_the_session(r#""event":"session_made","policy":"clerk","expires_at":9000"#),
            about_the_session(r#""event":"session_out_of_calls","calls":2"#),
            gateway(r#""event":"gateway_started","ledger_entries":0"#),
            about_the_session(r#""event":"session_out_of_calls","calls":5"#),
        ])?;
        let told = rebuilt(&lines)?;
        let Some(Json::Array(each)) = member(told.get(1), &["out_of_calls"]) else {
            return Err("the session's times out of calls are not told".into());
        };
        let calls: Vec<Option<&Json>> = each
            .iter()
            .map(|one| member(Some(one), &["calls"]))
            .collect();
        assert_eq!(calls, [Some(&Json::Integer(2)), Some(&Json::Integer(5))]);
        Ok(())
    }

    #[test]
    fn the_export_in_the_contracts_folder_can_be_rebuilt() -> TestResult {
        let export = include_str!("../../../../contracts/events/examples/an-export.jsonl");
        let told = rebuilt(&export.lines().collect::<Vec<_>>())?;
        assert_eq!(told.len(), 3);
        assert_eq!(member(told.get(2), &["state"]), Some(&Json::string("done")));
        // It is one whole session: the three counts of its one tool call
        // agree, and nothing is missing.
        for count in [
            "ended_by_the_gateway",
            "let_through_at_the_sandbox_edge",
            "reported_by_the_program",
        ] {
            assert_eq!(
                member(told.get(1), &["tool_call_counts", count]),
                Some(&Json::Integer(1)),
                "{count}"
            );
        }
        assert_eq!(texts(member(told.get(1), &["missing"])), [""; 0]);

        // Cut off after its eighth line, it says what it no longer holds.
        let told = rebuilt(&export.lines().take(8).collect::<Vec<_>>())?;
        assert_eq!(
            texts(member(told.get(1), &["missing"])),
            [
                "the export holds nothing of the source sandbox_runtime",
                "the export holds nothing of the source sandbox_program",
                "nothing says the session was taken down",
            ]
        );
        Ok(())
    }

    #[test]
    fn an_operation_is_in_the_state_the_ledger_would_find_it_in() -> TestResult {
        let intent = |attempt: u32, place: u64| {
            ledger_entry(&format!(
                r#""event":"intent_recorded","attempt":{attempt},"ledger_sequence":{place},"scope":"tenant""#
            ))
        };
        let receipt = |effect: &str| {
            ledger_entry(&format!(
                r#""event":"receipt_recorded","attempt":1,"ledger_sequence":2,"effect":"{effect}""#
            ))
        };
        let resolution = |effect: &str| {
            ledger_entry(&format!(
                r#""event":"resolution_recorded","attempt":1,"ledger_sequence":2,"effect":"{effect}","settled_by":"operator""#
            ))
        };
        let cases = [
            (vec![intent(1, 1)], "unresolved"),
            (vec![intent(1, 1), receipt("happened")], "done"),
            (vec![intent(1, 1), receipt("did_not_happen")], "failed"),
            (vec![intent(1, 1), resolution("happened")], "done"),
            (
                vec![intent(1, 1), resolution("did_not_happen")],
                "no_effect_so_far",
            ),
            (
                vec![intent(1, 1), resolution("did_not_happen"), intent(2, 3)],
                "unresolved",
            ),
        ];
        for (events, state) in cases {
            let told = rebuilt(&export(&events)?)?;
            assert_eq!(
                member(told.get(2), &["state"]),
                Some(&Json::string(state)),
                "{events:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn what_is_missing_is_counted_or_named() -> TestResult {
        let events = vec![
            gateway(r#""event":"gateway_started","ledger_entries":0"#),
            about_the_session(r#""event":"session_made","policy":"clerk","expires_at":9000"#),
            handed_in(
                "session_runner",
                1,
                r#""event":"sandbox_made","sandbox":"ps-0123456789ab","image":"i","agent_door":"host.openshell.internal:8700""#,
            ),
            // The program's second, third and fourth reports are not here.
            report(1, r#"{"claimed":"started"}"#)?,
            report(5, r#"{"claimed":"ended"}"#)?,
            // The gateway stopped and started with the session running, and
            // could not write three events of its own.
            gateway(r#""event":"gateway_started","ledger_entries":0,"not_recorded_before":3"#),
            gateway(r#""event":"requests_rejected","reason":"not_readable","count":4,"since":900"#),
            gateway(r#""event":"requests_rejected","reason":"not_readable","count":2,"since":950"#),
            // The program printed more reports than the record took, and the
            // log was longer than what was read of it.
            handed_in(
                "session_runner",
                2,
                r#""event":"source_closed","of":"sandbox_program","lines":9000,"made":2500,"read":"whole""#,
            ),
            handed_in(
                "session_runner",
                3,
                r#""event":"source_closed","of":"sandbox_runtime","lines":20000,"made":0,"read":"in_part""#,
            ),
        ];
        let told = rebuilt(&export(&events)?)?;
        let about = told.first();
        assert_eq!(
            member(about, &["events_the_gateway_could_not_write"]),
            Some(&Json::Integer(3))
        );
        assert_eq!(
            member(told.get(1), &["sources", "sandbox_runtime", "read"]),
            Some(&Json::string("in_part"))
        );
        assert_eq!(
            member(about, &["requests_rejected", "not_readable"]),
            Some(&Json::Integer(6))
        );
        assert_eq!(
            member(about, &["requests_rejected", "no_valid_session_token"]),
            Some(&Json::Integer(0))
        );
        let session = told.get(1);
        assert_eq!(
            member(session, &["sources", "sandbox_program", "numbers_skipped"]),
            Some(&Json::Integer(3))
        );
        assert_eq!(
            texts(member(session, &["missing"])),
            [
                "the gateway started 1 time(s) while the session may still have been running: a \
                 call it was handling when it stopped has no event of its end",
                "the source sandbox_runtime was read in part: there was more than was read",
                "3 event(s) of the source sandbox_program are not in the export: its numbers skip \
                 them",
                "the source sandbox_program had 2500 event(s), and the export holds 2",
                "nothing says the session was taken down",
            ]
        );

        // A log that the session runner did not believe is named as that.
        let events = vec![
            about_the_session(r#""event":"session_made","policy":"clerk","expires_at":9000"#),
            handed_in(
                "session_runner",
                1,
                r#""event":"source_closed","of":"sandbox_program","lines":0,"made":0,"read":"whole""#,
            ),
            handed_in(
                "session_runner",
                2,
                r#""event":"source_closed","of":"sandbox_runtime","lines":73,"made":0,"read":"not_believed""#,
            ),
            handed_in(
                "session_runner",
                3,
                r#""event":"session_taken_down","nothing_left":true"#,
            ),
        ];
        let told = rebuilt(&export(&events)?)?;
        assert_eq!(
            texts(member(told.get(1), &["missing"])),
            [
                "the source sandbox_runtime was not believed: its lines could not be shown to be all its \
              own, and no events were made of them"
            ]
        );
        // And the sandbox edge has no count then: not a count of zero.
        let counts = member(told.get(1), &["tool_call_counts"]);
        assert_eq!(member(counts, &["let_through_at_the_sandbox_edge"]), None);
        assert_eq!(
            member(counts, &["reported_by_the_program"]),
            Some(&Json::Integer(0))
        );

        // An export that begins after a session was made, and after an
        // attempt's intent, says so of both.
        let lines = export(&a_whole_run()?)?;
        let told = rebuilt(lines.get(6..).ok_or("too few lines")?)?;
        assert_eq!(
            member(told.first(), &["from_place"]),
            Some(&Json::Integer(7))
        );
        assert!(
            texts(member(told.get(1), &["missing"]))
                .contains(&"the export does not hold the event that made the session")
        );
        let attempt = match member(told.get(2), &["attempts"]) {
            Some(Json::Array(attempts)) => attempts.first(),
            _ => None,
        };
        assert_eq!(
            member(attempt, &["intent_in_the_export"]),
            Some(&Json::Bool(false))
        );
        assert_eq!(member(told.get(2), &["state"]), Some(&Json::string("done")));
        assert_eq!(member(told.get(2), &["scope"]), None);
        Ok(())
    }

    #[test]
    fn a_count_that_has_no_source_is_left_out_and_not_given_as_zero() -> TestResult {
        // A session with no sandbox: the gateway's count is all there is.
        let events = vec![
            about_the_session(r#""event":"session_made","policy":"clerk","expires_at":9000"#),
            about_the_session(
                r#""event":"tool_call_finished","outcome":"denied","reason":"unlisted_tool""#,
            ),
        ];
        let told = rebuilt(&export(&events)?)?;
        let counts = member(told.get(1), &["tool_call_counts"]);
        assert_eq!(
            member(counts, &["ended_by_the_gateway"]),
            Some(&Json::Integer(1))
        );
        assert_eq!(member(counts, &["let_through_at_the_sandbox_edge"]), None);
        assert_eq!(member(counts, &["reported_by_the_program"]), None);
        assert_eq!(texts(member(told.get(1), &["missing"])), [""; 0]);
        assert_eq!(member(told.get(1), &["sandbox"]), None);

        // Both sources were closed and made events, and the export holds
        // none of them: there is nothing to count from.
        let sandbox_made = handed_in(
            "session_runner",
            1,
            r#""event":"sandbox_made","sandbox":"ps-0123456789ab","image":"i","agent_door":"host.openshell.internal:8700""#,
        );
        let events = vec![
            about_the_session(r#""event":"session_made","policy":"clerk","expires_at":9000"#),
            sandbox_made,
            handed_in(
                "session_runner",
                2,
                r#""event":"source_closed","of":"sandbox_runtime","lines":90,"made":57,"read":"whole""#,
            ),
            handed_in(
                "session_runner",
                3,
                r#""event":"source_closed","of":"sandbox_program","lines":9,"made":3,"read":"whole""#,
            ),
        ];
        let told = rebuilt(&export(&events)?)?;
        let counts = member(told.get(1), &["tool_call_counts"]);
        assert_eq!(
            member(counts, &["ended_by_the_gateway"]),
            Some(&Json::Integer(0))
        );
        assert_eq!(member(counts, &["let_through_at_the_sandbox_edge"]), None);
        assert_eq!(member(counts, &["reported_by_the_program"]), None);
        let missing = texts(member(told.get(1), &["missing"]));
        assert!(
            missing.contains(&"the source sandbox_runtime had 57 event(s), and the export holds 0"),
            "{missing:?}"
        );

        // The export holds a request at the sandbox's edge and not the
        // event of the sandbox's making, which gives the agent door's
        // address: the request cannot be told to be a tool call or not.
        let events = vec![
            about_the_session(r#""event":"session_made","policy":"clerk","expires_at":9000"#),
            handed_in(
                "sandbox_runtime",
                1,
                r#""event":"request","decision":"allowed","method":"POST","url":"http://host.openshell.internal:8700/mcp","mcp_method":"tools/call","tool":"pay_order""#,
            ),
        ];
        let told = rebuilt(&export(&events)?)?;
        let counts = member(told.get(1), &["tool_call_counts"]);
        assert_eq!(member(counts, &["let_through_at_the_sandbox_edge"]), None);
        Ok(())
    }

    #[test]
    fn a_gateway_that_started_after_a_sessions_time_was_up_is_not_said_to_have_started_meanwhile()
    -> TestResult {
        let at =
            |when: u64, event: String| event.replace(r#""at":1000"#, &format!(r#""at":{when}"#));
        let made =
            about_the_session(r#""event":"session_made","policy":"clerk","expires_at":9000"#);
        let rejected =
            gateway(r#""event":"requests_rejected","reason":"not_readable","count":1,"since":900"#);
        let started = gateway(r#""event":"gateway_started","ledger_entries":0"#);

        // The gateway still wrote an event after the session's time was up,
        // and stopped and started later: the session was over before.
        let told = rebuilt(&export(&[
            made.clone(),
            at(20_000, rejected.clone()),
            at(50_000, started.clone()),
        ])?)?;
        assert_eq!(texts(member(told.get(1), &["missing"])), [""; 0]);

        // The last the gateway wrote was before the session's time was up.
        // Nothing says when it stopped, so the session may have been
        // running.
        let told = rebuilt(&export(&[made, at(5_000, rejected), at(50_000, started)])?)?;
        assert_eq!(
            texts(member(told.get(1), &["missing"])),
            [
                "the gateway started 1 time(s) while the session may still have been running: a \
                 call it was handling when it stopped has no event of its end"
            ]
        );
        Ok(())
    }

    /// Counts the starts of a stretch by looking at each, as the rebuilding
    /// did before 8 December 2026.
    fn counted_one_by_one(starts: &[Option<Timestamp>], stretch: &Stretch) -> u64 {
        let to = stretch.to.unwrap_or(starts.len());
        starts
            .get(stretch.from..to)
            .unwrap_or(&[])
            .iter()
            .filter(|ran_until| match (stretch.expires_at, ran_until) {
                (Some(expires_at), Some(ran_until)) => expires_at > *ran_until,
                _ => true,
            })
            .fold(0_u64, |sum, _| sum.saturating_add(1))
    }

    #[test]
    fn the_starts_of_a_stretch_are_counted_as_looking_at_each_would_count_them() {
        // Numbers that vary, and are the same at every run.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut below = |bound: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let number = usize::try_from(seed.wrapping_shr(33)).unwrap_or(0);
            number.checked_rem(bound).unwrap_or(0)
        };
        // Times from a few, so that starts share them and the clock goes
        // back as often as forward.
        let time = |number: usize| Timestamp::from_millis(i64::try_from(number).unwrap_or(0));
        for case in 0..3_000 {
            let length = below(40);
            let starts: Vec<Option<Timestamp>> = (0..length)
                .map(|place| {
                    if place == 0 && below(2) == 0 {
                        None
                    } else {
                        Some(time(below(30)))
                    }
                })
                .collect();
            let mut made: Vec<Stretch> = (0..below(7))
                .map(|_| {
                    let from = below(length.saturating_add(1));
                    let to =
                        from.saturating_add(below(length.saturating_add(1).saturating_sub(from)));
                    Stretch {
                        from,
                        to: if below(3) == 0 { None } else { Some(to) },
                        expires_at: if below(3) == 0 {
                            None
                        } else {
                            Some(time(below(32)))
                        },
                        counted: 0,
                    }
                })
                .collect();
            let one_by_one: Vec<u64> = made
                .iter()
                .map(|stretch| counted_one_by_one(&starts, stretch))
                .collect();
            let mut stretches: Vec<&mut Stretch> = made.iter_mut().collect();
            count_the_starts(&starts, &mut stretches);
            let counted: Vec<u64> = made.iter().map(|stretch| stretch.counted).collect();
            assert_eq!(counted, one_by_one, "case {case}, starts {starts:?}");
        }
    }

    #[test]
    fn each_session_is_said_to_have_run_through_the_starts_it_may_have_run_through() -> TestResult {
        let at =
            |when: u64, event: String| event.replace(r#""at":1000"#, &format!(r#""at":{when}"#));
        let of = |session: &str, event: String| event.replace(SESSION, session);
        let made = |expires_at: u64| {
            about_the_session(&format!(
                r#""event":"session_made","policy":"clerk","expires_at":{expires_at}"#
            ))
        };
        let ended = about_the_session(r#""event":"session_ended""#);
        let taken_down = handed_in(
            "session_runner",
            1,
            r#""event":"session_taken_down","nothing_left":true"#,
        );
        let rejected =
            gateway(r#""event":"requests_rejected","reason":"not_readable","count":1,"since":900"#);
        let started = gateway(r#""event":"gateway_started","ledger_entries":0"#);
        let [
            made_again,
            ended_first,
            over_first,
            made_between,
            taken_down_between,
        ] = [
            "00000000000000000000000000000001",
            "00000000000000000000000000000002",
            "00000000000000000000000000000003",
            "00000000000000000000000000000004",
            "00000000000000000000000000000005",
        ];

        let told = rebuilt(&export(&[
            of(made_again, made(9_000)),
            of(ended_first, made(9_000)),
            at(2_000, of(ended_first, ended)),
            // Its time is up by the line before the first start.
            of(over_first, made(3_000)),
            of(taken_down_between, made(99_000)),
            at(4_000, rejected.clone()),
            at(5_000, started.clone()),
            // Made again, to be over before the line before the second start.
            at(6_000, of(made_again, made(6_500))),
            at(6_000, of(made_between, made(99_000))),
            at(6_200, of(taken_down_between, taken_down)),
            at(7_000, rejected),
            at(8_000, started),
        ])?)?;
        assert_eq!(
            member(told.first(), &["gateway_started"]),
            Some(&Json::Integer(2))
        );
        for (session, starts) in [
            (made_again, 1),
            (ended_first, 0),
            (over_first, 0),
            (made_between, 1),
            (taken_down_between, 1),
        ] {
            let run = told
                .iter()
                .find(|line| member(Some(line), &["session"]) == Some(&Json::string(session)));
            let named: Vec<&str> = texts(member(run, &["missing"]))
                .into_iter()
                .filter(|missing| missing.starts_with("the gateway started "))
                .collect();
            let expected = if starts == 0 {
                Vec::new()
            } else {
                vec![format!(
                    "the gateway started {starts} time(s) while the session may still have been \
                     running: a call it was handling when it stopped has no event of its end"
                )]
            };
            assert_eq!(named, expected, "{session}");
        }
        Ok(())
    }

    #[test]
    fn an_answer_whose_request_is_before_the_export_is_still_told() -> TestResult {
        let answered = about_the_session(&format!(
            r#""event":"approval_answered","tool":"pay_order","operation":"{OPERATION}","approval":"0123456789abcdef0123456789abcdef","answer":"yes""#
        ));
        let told = rebuilt(&export(&[answered])?)?;
        let Some(Json::Array(approvals)) = member(told.get(1), &["approvals"]) else {
            return Err("the rebuilt run tells of no approvals".into());
        };
        let approval = approvals.first();
        assert_eq!(
            member(approval, &["asked_in_the_export"]),
            Some(&Json::Bool(false))
        );
        assert_eq!(member(approval, &["asked_at"]), None);
        assert_eq!(member(approval, &["answer"]), Some(&Json::string("yes")));
        Ok(())
    }

    /// This test pins a limit. The hash of a line has no secret in it:
    /// whoever changes a line can work its hash out again. What then gives
    /// the change away is the next line, which names the hash the line had.
    /// Where the next place is not in the export, nothing does.
    #[test]
    fn a_line_changed_with_its_hash_worked_out_again_is_found_only_by_the_line_after_it()
    -> TestResult {
        let lines = export(&a_whole_run()?)?;
        let (stored, _) = StoredEvent::from_export_line(lines.get(7).ok_or("no eighth line")?)?;
        let content = stored
            .content
            .replace(r#""outcome":"done""#, r#""outcome":"failed""#);
        assert_ne!(content, stored.content);
        let hash = hash_event(&stored.previous, stored.sequence, &content);
        let forged = StoredEvent {
            hash,
            content,
            ..stored
        }
        .to_export_line()
        .ok_or("no export line")?;

        // The line after it is there, and names the hash of the line that
        // was.
        let mut with_the_line_after = lines.clone();
        if let Some(line) = with_the_line_after.get_mut(7) {
            line.clone_from(&forged);
        }
        assert_eq!(
            rebuilt(&with_the_line_after).err().as_deref(),
            Some(
                "line 9, event 9: it does not name the hash of the line before it: a line was \
                 changed, removed or put in"
            )
        );

        // The line after it was taken out as well. The forged line is
        // taken, the place is counted as left out, and the head is the one
        // the true export has.
        let mut without_it: Vec<String> = with_the_line_after;
        if without_it.len() > 8 {
            without_it.remove(8);
        }
        let told = rebuilt(&without_it)?;
        let truly = rebuilt(&lines)?;
        assert_eq!(
            member(told.first(), &["places_left_out"]),
            Some(&Json::Integer(1))
        );
        assert_eq!(
            member(told.first(), &["head"]),
            member(truly.first(), &["head"])
        );
        let Some(Json::Array(tool_calls)) = member(told.get(1), &["tool_calls"]) else {
            return Err("the rebuilt run tells of no tool calls".into());
        };
        assert_eq!(
            member(tool_calls.first(), &["outcome"]),
            Some(&Json::string("failed"))
        );
        Ok(())
    }

    #[test]
    fn what_a_program_claims_counts_as_a_claim_and_as_nothing_else() -> TestResult {
        let events = vec![
            about_the_session(r#""event":"session_made","policy":"clerk","expires_at":9000"#),
            handed_in(
                "session_runner",
                1,
                r#""event":"sandbox_made","sandbox":"ps-0123456789ab","image":"i","agent_door":"host.openshell.internal:8700""#,
            ),
            // Three claims of a tool call, and a report that is written like
            // the gateway's own event of one.
            report(1, r#"{"claimed":"tool_call","tool":"pay_order"}"#)?,
            report(2, r#"{"claimed":"tool_call","tool":"pay_order"}"#)?,
            report(3, r#"{"claimed":"tool_call""#)?,
            report(
                4,
                &about_the_session(
                    r#""claimed":"x","event":"tool_call_finished","outcome":"done","reason":"sent""#,
                ),
            )?,
            // What the edge let through to another address, what it denied,
            // and what was no call of a tool, are not tool calls at the edge.
            handed_in(
                "sandbox_runtime",
                1,
                r#""event":"request","decision":"allowed","method":"POST","url":"http://elsewhere.example:8700/mcp","mcp_method":"tools/call""#,
            ),
            handed_in(
                "sandbox_runtime",
                2,
                r#""event":"request","decision":"denied","method":"POST","url":"http://host.openshell.internal:8700/mcp","mcp_method":"tools/call""#,
            ),
            handed_in(
                "sandbox_runtime",
                3,
                r#""event":"request","decision":"allowed","method":"GET","url":"http://host.openshell.internal:8700/mcp""#,
            ),
            handed_in(
                "sandbox_runtime",
                4,
                r#""event":"request","decision":"denied","method":"POST""#,
            ),
        ];
        let told = rebuilt(&export(&events)?)?;
        assert_eq!(told.len(), 2, "no operation: no ledger entry was reported");
        let counts = member(told.get(1), &["tool_call_counts"]);
        assert_eq!(
            member(counts, &["ended_by_the_gateway"]),
            Some(&Json::Integer(0))
        );
        assert_eq!(
            member(counts, &["let_through_at_the_sandbox_edge"]),
            Some(&Json::Integer(0))
        );
        assert_eq!(
            member(counts, &["reported_by_the_program"]),
            Some(&Json::Integer(3))
        );
        assert_eq!(
            member(told.get(1), &["tool_calls"]),
            Some(&Json::Array(Vec::new()))
        );
        Ok(())
    }

    #[test]
    fn a_line_that_does_not_fit_its_hash_or_the_line_before_it_is_refused() -> TestResult {
        let lines = export(&a_whole_run()?)?;
        let with = |change: &dyn Fn(&mut Vec<String>)| {
            let mut changed = lines.clone();
            change(&mut changed);
            rebuilt(&changed)
        };

        // A member changed, with the line's hash left as it was.
        let changed = with(&|lines| {
            if let Some(line) = lines.get_mut(7) {
                *line = line.replace(r#""outcome":"done""#, r#""outcome":"failed""#);
            }
        });
        assert_eq!(
            changed.err().as_deref(),
            Some(
                "line 8, event 8: its hash is not the one its content gives: the line was changed"
            )
        );

        // A line of another export put in the place of one of this one's.
        let other = export(&[
            gateway(r#""event":"gateway_started","ledger_entries":7"#),
            about_the_session(r#""event":"session_made","policy":"open","expires_at":9000"#),
        ])?;
        let put_in = with(&|lines| {
            if let (Some(line), Some(other)) = (lines.get_mut(1), other.get(1)) {
                line.clone_from(other);
            }
        });
        assert!(
            put_in
                .err()
                .is_some_and(|why| why.starts_with("line 2, event 2: it does not name the hash"))
        );

        // Two lines the other way round.
        let moved = with(&|lines| lines.swap(3, 4));
        assert_eq!(
            moved.err().as_deref(),
            Some("line 5, event 4: its place does not come after 5")
        );

        // The same line twice, and a line that is no event.
        let twice = with(&|lines| {
            if let Some(line) = lines.get(2).cloned() {
                lines.insert(3, line);
            }
        });
        assert_eq!(
            twice.err().as_deref(),
            Some("line 4, event 3: its place does not come after 3")
        );
        let not_an_event = with(&|lines| lines.push("{}".to_owned()));
        assert!(
            not_an_event
                .err()
                .is_some_and(|why| why.starts_with("line 21 is not a line of an export"))
        );

        // A line taken out is not refused: a session's export leaves places
        // out too. It is counted.
        let taken_out = with(&|lines| {
            lines.remove(7);
        })?;
        assert_eq!(
            member(taken_out.first(), &["places_left_out"]),
            Some(&Json::Integer(1))
        );
        assert_eq!(
            member(
                taken_out.get(1),
                &["tool_call_counts", "ended_by_the_gateway"]
            ),
            Some(&Json::Integer(0))
        );
        Ok(())
    }
}
