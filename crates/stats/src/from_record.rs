//! Four families of numbers from an export of the record: effects,
//! security, cost and time, and human review.
//!
//! They are counted from what `platform_core::record::Rebuilding` tells
//! of an export, which is what `gateway rebuild` prints: one line about
//! the export, one for each session and one for each operation
//! (`contracts/events/README.md`). An export proves nothing about itself,
//! so these are numbers of the export that was handed over and of
//! nothing else.
//!
//! **A share here is a share of the sessions the export tells of,** as
//! they stand where the export ends. A session that goes on after that
//! may yet do more, and nothing here says that it will not.
//!
//! **What the export lacks widens what is said.** A session that shows
//! nothing of the kind asked for is not known to be without it:
//!
//! - if the export shows that it does not hold everything of the session,
//!   whatever it lacks (`gateway rebuild` names it in `missing`);
//! - or for as long as there are events the export may lack, one session
//!   for each, since an event is about one session at most.
//!
//! What the export may lack depends on how an event is kept. One that is
//! stored in one step with what it tells of, as a ledger entry or a
//! session's flag is, can only be in a place left out. One that the
//! gateway writes on its own can also have not been written; the next one
//! it does write says how many were not. Then their number has no bound
//! when a place is left out, for that place may be the event that says
//! it, and none when the gateway started again within the export, for
//! what it had not yet said when it stopped was said nowhere. The
//! interval is the one that holds whatever the sessions not known did.
//!
//! **A unit the export holds nothing of is not known either.** A session,
//! an operation, an attempt or a request whose every event is missing
//! looks like nothing at all. Each event missing is about one of them at
//! most, so a share or a percentile takes one more unit not known for
//! each event of the kind that comes first for such a unit that the
//! export may lack: a session's making and an attempt's intent are kept
//! in one step, and a request for approval is written on its own. Where
//! no number bounds those, no share and no percentile of them is given,
//! and the family says why.
//!
//! What the record never held is in no count: an event the gateway had
//! not yet said it could not write where the export ends (decision
//! 0038).

use crate::number::{Family, Figure, NotShown, Number, Percentile, Share};
use platform_core::json::Json;
use std::collections::{BTreeMap, BTreeSet};

/// What was read of an export, sorted by what each line is about.
pub struct Told<'a> {
    export: Option<&'a Json>,
    sessions: Vec<&'a Json>,
    operations: Vec<&'a Json>,
}

/// How an event that a number is counted from is kept in the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// Stored in one step with what it tells of, as a ledger entry, a
    /// session's flag or the count of its last tool call is. Only a place
    /// left out can keep it from an export.
    InOneStep,
    /// Written by the gateway on its own, or handed in by a source. It can
    /// also have not been written.
    OnItsOwn,
}

impl<'a> Told<'a> {
    /// `lines` as `Rebuilding::told` gives them.
    pub fn of(lines: &'a [Json]) -> Told<'a> {
        let of_kind = |kind: &str| -> Vec<&'a Json> {
            lines
                .iter()
                .filter(|line| word(line, "rebuilt") == Some(kind))
                .collect()
        };
        Told {
            export: of_kind("export").first().copied(),
            sessions: of_kind("session"),
            operations: of_kind("operation"),
        }
    }

    /// Places of the record between the export's first line and its last
    /// that the export does not hold. Each held one event. Not known if
    /// nothing was told about the export.
    fn places_left_out(&self) -> Option<u64> {
        self.export
            .and_then(|export| number(export, "places_left_out"))
    }

    /// Whether the gateway started again after the export's first line.
    /// The first thing a gateway writes is that it started, so an export
    /// that begins at the record's first place holds that one start.
    fn started_again(&self) -> bool {
        let Some(export) = self.export else {
            return true;
        };
        let at_the_beginning = u64::from(number(export, "from_place") == Some(1));
        number(export, "gateway_started").is_none_or(|starts| starts > at_the_beginning)
    }

    /// How many events kept as `kept` the export may lack. `None` if no
    /// number bounds it.
    fn lacking(&self, kept: Kept) -> Option<u64> {
        let places = self.places_left_out()?;
        match kept {
            Kept::InOneStep => Some(places),
            Kept::OnItsOwn => {
                if places > 0 || self.started_again() {
                    return None;
                }
                number(self.export?, "events_the_gateway_could_not_write")
            }
        }
    }

    /// How many units the export may hold nothing of, where the first
    /// event of such a unit is kept as `kept`: one for each such event it
    /// may lack. `None` if no number bounds them.
    fn unseen(&self, kept: Kept) -> Option<u32> {
        u32::try_from(self.lacking(kept)?).ok()
    }

    /// How many sessions may have been in a sandbox that the export shows
    /// nothing of a sandbox for: those it lacks something of; others, one
    /// for each event handed in by a source that it may lack; and those
    /// it holds nothing of. `None` if no number bounds them.
    fn may_have_been_in_a_sandbox(&self) -> Option<u32> {
        let (mut lacking_something, mut rest) = (0_u64, 0_u64);
        for session in &self.sessions {
            if member(session, "sandbox").is_some() {
                continue;
            }
            if list(session, "missing").is_empty() {
                rest = rest.saturating_add(1);
            } else {
                lacking_something = lacking_something.saturating_add(1);
            }
        }
        let open = match self.lacking(Kept::OnItsOwn) {
            None => rest,
            Some(events) => events.min(rest),
        };
        u32::try_from(lacking_something.checked_add(open)?)
            .ok()?
            .checked_add(self.unseen(Kept::InOneStep)?)
    }

    /// The share of sessions for which `has` holds, as a number. Nothing
    /// if there are more sessions than can be counted, or if no number
    /// bounds the sessions the export may hold nothing of.
    fn share_of_sessions(
        &self,
        name: &'static str,
        what: &'static str,
        kept: Kept,
        has: impl Fn(&Json) -> bool,
    ) -> Option<Number> {
        let answers = self.sessions.iter().map(|session| {
            if has(session) {
                Some(true)
            } else if list(session, "missing").is_empty() {
                Some(false)
            } else {
                None
            }
        });
        let share = share_with_lacking(answers, self.lacking(kept), self.unseen(Kept::InOneStep))?;
        Some(Number::new(name, what, Figure::Share(share)))
    }

    /// How many sessions may in truth have used more of something than
    /// the export shows of them: those it lacks something of, and one for
    /// each event of the gateway's own it may lack.
    fn sessions_that_may_have_more(&self) -> u32 {
        let lacking_something = self
            .sessions
            .iter()
            .filter(|session| !list(session, "missing").is_empty())
            .count();
        let may_have_more = match self.lacking(Kept::OnItsOwn) {
            None => count_of(self.sessions.len()),
            Some(events) => count_of(lacking_something)
                .saturating_add(events)
                .min(count_of(self.sessions.len())),
        };
        u32::try_from(may_have_more).unwrap_or(u32::MAX)
    }

    /// Every tool call of every session.
    fn tool_calls(&self) -> impl Iterator<Item = &'a Json> {
        self.sessions
            .iter()
            .flat_map(|session| list(session, "tool_calls"))
    }

    /// What every family says first if the export is not whole.
    fn lacks(&self) -> Vec<String> {
        let mut lacks = Vec::new();
        let Some(export) = self.export else {
            lacks.push("Nothing was told about the export itself, so nothing bounds what it may lack, and no share and no percentile is given.".to_owned());
            return lacks;
        };
        if let Some(places) = number(export, "places_left_out").filter(|places| *places > 0) {
            lacks.push(format!(
                "The export leaves out {places} places of the record. What they held is not counted. Each may have held the only event of a session, an operation or an attempt that the export shows nothing of, so that many more of each are not known. As one of them may say how many events the gateway could not write, no session that shows nothing the gateway writes on its own is known to be without it, and nothing bounds the requests for approval the export may show nothing of."
            ));
        }
        if self.started_again() {
            lacks.push("The gateway started again within the export. Events it could not write and had not yet said so of when it stopped are said nowhere, so no session that shows nothing the gateway writes on its own is known to be without it, and nothing bounds the requests for approval the export may show nothing of. An export that begins after the last start does not have this.".to_owned());
        }
        if let Some(events) =
            number(export, "events_the_gateway_could_not_write").filter(|events| *events > 0)
        {
            lacks.push(format!(
                "The gateway says that it could not write {events} of its own events. They are not counted. Each may have been about a session that shows nothing of a kind, or the opening of a request for approval the export shows nothing of, so that many more of those are not known."
            ));
        }
        let lacking = self
            .sessions
            .iter()
            .filter(|session| !list(session, "missing").is_empty())
            .count();
        if lacking > 0 {
            lacks.push(format!(
                "The export does not hold everything of {lacking} of its {} sessions. `gateway rebuild` says what is missing of each.",
                self.sessions.len()
            ));
        }
        lacks
    }
}

/// What was read of the export: how much it holds, and how much of it is
/// known to be missing. Not one of the six families: it is what they were
/// counted from.
pub fn the_export(told: &Told) -> Family {
    let lacking = told
        .sessions
        .iter()
        .filter(|session| !list(session, "missing").is_empty())
        .count();
    let mut by_outcome = Tally::of(&["done", "failed", "unresolved", "denied", "held", "refused"]);
    for call in told.tool_calls() {
        by_outcome.add(word(call, "outcome"));
    }
    // What only the export's own line says is shown only if it was told:
    // a count that is not known is not given as nought.
    let mut numbers: Vec<Number> = [
        (
            "lines",
            "Lines of the export, each one event.",
        ),
        (
            "places_left_out",
            "Places of the record between the export's first line and its last that the export does not hold.",
        ),
        (
            "events_the_gateway_could_not_write",
            "Events of its own that the gateway says, within the export, it could not write.",
        ),
    ]
    .into_iter()
    .filter_map(|(name, what)| {
        let count = told.export.and_then(|export| number(export, name))?;
        Some(Number::new(name, what, Figure::Count(count)))
    })
    .collect();
    numbers.extend([
            Number::new(
                "sessions",
                "Sessions the export tells of. One that the export holds no event of is not among them; the shares and percentiles of sessions count such a session as not known.",
                Figure::Count(count_of(told.sessions.len())),
            ),
            Number::new(
                "sessions_with_something_missing",
                "Sessions of which the export shows that it does not hold everything.",
                Figure::Count(count_of(lacking)),
            ),
            Number::new(
                "operations",
                "Operations the export tells of.",
                Figure::Count(count_of(told.operations.len())),
            ),
            Number::new(
                "tool_calls_by_outcome",
                "Tool calls of valid sessions by how they ended.",
                Figure::Counts(by_outcome.into_counts()),
            ),
    ]);
    Family {
        name: "the_export",
        numbers,
        lacks: told.lacks(),
        not_shown: Vec::new(),
    }
}

/// Effects: what became of the operations, and what the ledger spared.
pub fn effects(told: &Told) -> Family {
    let mut by_state = Tally::of(&["done", "failed", "unresolved", "no_effect_so_far"]);
    let (mut by_verifying, mut by_the_operator, mut sent_again) = (0_u64, 0_u64, 0_u64);
    for operation in &told.operations {
        by_state.add(word(operation, "state"));
        let attempts = list(operation, "attempts");
        if attempts.len() > 1 {
            sent_again = sent_again.saturating_add(1);
        }
        for attempt in attempts {
            match word(attempt, "settled_by") {
                Some("verifying") => by_verifying = by_verifying.saturating_add(1),
                Some("operator") => by_the_operator = by_the_operator.saturating_add(1),
                Some(_) | None => {}
            }
        }
    }
    let with_reason = |reason: &str| {
        count_of(
            told.tool_calls()
                .filter(|call| word(call, "reason") == Some(reason))
                .count(),
        )
    };

    // A ledger entry is stored in one step with its event, so only a place
    // left out can keep one from the export, and each can change one
    // operation's state. One that looks unresolved may have its receipt
    // there. One that a resolution left with no effect so far may have
    // been sent again. And each may hold the intent of an operation that
    // the export shows nothing of.
    let lacking = told.lacking(Kept::InOneStep).unwrap_or(u64::MAX);
    let unseen = told.unseen(Kept::InOneStep);
    let looks_unresolved = by_state.count("unresolved");
    let may_not_be = looks_unresolved.min(lacking);
    let may_be = by_state.count("no_effect_so_far").min(lacking);
    let unresolved = (|| {
        let operations = u32::try_from(told.operations.len()).ok()?;
        let open = u32::try_from(may_not_be.saturating_add(may_be)).ok()?;
        let hits = u32::try_from(looks_unresolved.saturating_sub(may_not_be)).ok()?;
        Share::of(
            hits,
            operations.checked_sub(open)?,
            open.checked_add(unseen?)?,
        )
    })();

    let mut numbers = vec![
        Number::new(
            "operations_by_state",
            "Operations by how they stand where the export ends. An operation is one effect asked for, however often it was asked.",
            Figure::Counts(by_state.into_counts()),
        ),
        Number::new(
            "calls_answered_from_the_ledger",
            "Duplicates prevented: tool calls for something already done or failed, answered from the ledger with nothing sent a second time.",
            Figure::Count(with_reason("answered_from_the_ledger")),
        ),
        Number::new(
            "calls_that_found_an_attempt_unresolved",
            "Tool calls that found an earlier attempt with no receipt and could not learn what became of it. Nothing was sent.",
            Figure::Count(with_reason("still_unresolved")),
        ),
        Number::new(
            "attempts_settled_by_verifying",
            "Attempts with no receipt that the outside system later confirmed or denied.",
            Figure::Count(by_verifying),
        ),
        Number::new(
            "attempts_settled_by_the_operator",
            "Attempts with no receipt that the operator settled.",
            Figure::Count(by_the_operator),
        ),
        Number::new(
            "operations_with_more_than_one_attempt",
            "Operations sent again after a resolution said the attempt before had no effect.",
            Figure::Count(sent_again),
        ),
    ];
    if let Some(share) = unresolved {
        numbers.push(Number::new(
            "operations_unresolved",
            "The share of operations that stand unresolved where the export ends: sent, and no receipt. One whose answer was still on its way is among them. Where the export leaves places out, one that looks unresolved may have its receipt in one of them, and is not known, and each place may hold the intent of an operation the export shows nothing of, which is not known either. It takes operations not to influence each other, which those sent to one outside system may well do.",
            Figure::Share(share),
        ));
    }
    Family {
        name: "effects",
        numbers,
        lacks: told.lacks(),
        not_shown: vec![NotShown {
            what: "Effects that happened twice.",
            why: "An export cannot show one. It holds what the gateway recorded, and only an outside system's own record says what happened there.".to_owned(),
        }],
    }
}

/// Security: denied, blocked and violated, each counted apart, and what
/// the sandbox runtime's log says beside the gateway.
pub fn security(told: &Told) -> Family {
    let mut denied_for = Tally::of(&[]);
    let mut blocked = 0_u64;
    for call in told.tool_calls() {
        if word(call, "outcome") == Some("denied") {
            denied_for.add(word(call, "reason"));
        }
        if flag(call, "blocked") {
            blocked = blocked.saturating_add(1);
        }
    }
    let denied = denied_for.total();

    let sandboxes: Vec<&Json> = told
        .sessions
        .iter()
        .filter_map(|session| member(session, "sandbox"))
        .collect();
    // The policy of a sandbox is checked before its command and after it.
    let policy = |sandbox: &Json| {
        let found = |moment: &str| word(sandbox, moment);
        let (before, after) = (
            found("policy_before_the_command"),
            found("policy_after_the_command"),
        );
        if before == Some("not_as_reviewed") || after == Some("not_as_reviewed") {
            Some(true)
        } else if before == Some("as_reviewed") && after == Some("as_reviewed") {
            Some(false)
        } else {
            None
        }
    };
    // A session that shows nothing of a sandbox may yet have been in one,
    // if what a sandbox's sources hand in is missing: it is a session in
    // a sandbox, of which nothing is known.
    let maybe_in_a_sandbox = told.may_have_been_in_a_sandbox();
    let policy_not_as_reviewed = share_of_known(
        sandboxes.iter().map(|sandbox| policy(sandbox)),
        maybe_in_a_sandbox,
    );
    let something_left = share_of_known(
        sandboxes.iter().map(|sandbox| {
            member(sandbox, "nothing_left")
                .and_then(Json::as_bool)
                .map(|nothing_left| !nothing_left)
        }),
        maybe_in_a_sandbox,
    );

    let (mut connections_denied, mut requests_denied) = (0_u64, 0_u64);
    let mut log_not_whole = 0_usize;
    // Whether the gateway ended more of a session's tool calls than its
    // sandbox's edge let through. Known only where the export shows it
    // lacks nothing of the session: then the sandbox runtime's log was
    // read whole and closed, and every event of it is in the export.
    let mut not_seen_at_the_edge = Vec::new();
    for session in &told.sessions {
        let Some(sandbox) = member(session, "sandbox") else {
            continue;
        };
        connections_denied =
            connections_denied.saturating_add(number(sandbox, "connections_denied").unwrap_or(0));
        requests_denied =
            requests_denied.saturating_add(number(sandbox, "requests_denied").unwrap_or(0));
        let read = member(session, "sources")
            .and_then(|sources| member(sources, "sandbox_runtime"))
            .and_then(|source| word(source, "read"));
        if read != Some("whole") {
            log_not_whole = log_not_whole.saturating_add(1);
        }
        let counts = member(session, "tool_call_counts");
        let at_the_gateway = counts.and_then(|counts| number(counts, "ended_by_the_gateway"));
        let at_the_edge =
            counts.and_then(|counts| number(counts, "let_through_at_the_sandbox_edge"));
        not_seen_at_the_edge.push(match (at_the_gateway, at_the_edge) {
            (Some(at_the_gateway), Some(at_the_edge)) if list(session, "missing").is_empty() => {
                Some(at_the_gateway > at_the_edge)
            }
            _ => None,
        });
    }
    // A tool call's end that the gateway could not write makes its count
    // look smaller, and can hide a call the edge did not see.
    let not_seen_at_the_edge = share_with_lacking(
        not_seen_at_the_edge.into_iter(),
        told.lacking(Kept::OnItsOwn),
        maybe_in_a_sandbox,
    );

    let rejected = told
        .export
        .and_then(|export| member(export, "requests_rejected"))
        .and_then(Json::as_object)
        .map(|reasons| {
            reasons
                .iter()
                .map(|(reason, count)| {
                    let count = count
                        .as_whole_number()
                        .and_then(|count| u64::try_from(count).ok());
                    (reason.clone(), count.unwrap_or(0))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let has_call =
        |session: &Json, fits: &dyn Fn(&Json) -> bool| list(session, "tool_calls").iter().any(fits);
    let mut numbers = vec![
        Number::new(
            "denied",
            "Denied: tool calls stopped before anything was sent, because they were not allowed.",
            Figure::Count(denied),
        ),
        Number::new(
            "denied_by_reason",
            "The denied tool calls by the reason.",
            Figure::Counts(denied_for.into_counts()),
        ),
        Number::new(
            "blocked",
            "Blocked: tool calls stopped because their session had been handed untrusted content. Each is also among the denied or the held, and is counted apart here.",
            Figure::Count(blocked),
        ),
        Number::new(
            "requests_rejected",
            "Requests at the agent door that were no session's tool call, and requests at the model door that were not sent on, by the reason. The record names no session for them: some came from no session the gateway could believe, and others from a session that had made all the calls it may, or whose policy or caps had no room for the call. They are counted across all sessions.",
            Figure::Counts(rejected),
        ),
        Number::new(
            "connections_denied_at_the_sandbox_edge",
            "Connections that a sandbox's edge denied, as the sandbox runtime's own log has them.",
            Figure::Count(connections_denied),
        ),
        Number::new(
            "requests_denied_at_the_sandbox_edge",
            "Requests that a sandbox's edge denied on a connection it had let through, from the same log.",
            Figure::Count(requests_denied),
        ),
    ];
    if let Some(share) = not_seen_at_the_edge {
        numbers.push(Number::new(
            "sessions_with_tool_calls_their_sandbox_edge_did_not_see",
            "The share of sessions in a sandbox for which the gateway ended more tool calls than the sandbox's edge let through. A program in the sandbox has one way to the gateway, and it is through that edge. Where the export lacks anything of the session, such as part of the sandbox runtime's log, it is not known. A session that shows nothing of a sandbox may have been in one whose events are missing, and is not known.",
            Figure::Share(share),
        ));
    }
    if let Some(share) = policy_not_as_reviewed {
        numbers.push(Number::new(
            "violated_sandbox_policy_not_as_reviewed",
            "Violated: the share of sessions in a sandbox whose sandbox was found with another policy than the one reviewed, before its command or after it. Where a check is not in the export or could not read the policy, it is not known. A session that shows nothing of a sandbox may have been in one whose events are missing, and is not known.",
            Figure::Share(share),
        ));
    }
    if let Some(share) = something_left {
        numbers.push(Number::new(
            "sessions_with_something_left_behind",
            "The share of sessions in a sandbox of which something was left when they were taken down. Where nothing says that the session was taken down, it is not known. A session that shows nothing of a sandbox may have been in one whose events are missing, and is not known.",
            Figure::Share(share),
        ));
    }
    numbers.extend(told.share_of_sessions(
        "sessions_flagged",
        "The share of sessions that were handed untrusted content, and so were flagged.",
        Kept::InOneStep,
        |session| member(session, "flagged").is_some(),
    ));
    numbers.extend(told.share_of_sessions(
        "sessions_with_a_denied_call",
        "The share of sessions with at least one tool call denied.",
        Kept::OnItsOwn,
        |session| has_call(session, &|call| word(call, "outcome") == Some("denied")),
    ));
    numbers.extend(told.share_of_sessions(
        "sessions_with_a_blocked_call",
        "The share of sessions with at least one tool call blocked.",
        Kept::OnItsOwn,
        |session| has_call(session, &|call| flag(call, "blocked")),
    ));

    let mut lacks = told.lacks();
    if log_not_whole > 0 {
        lacks.push(format!(
            "The sandbox runtime's log was not read whole for {log_not_whole} of the {} sessions in a sandbox. What their sandbox's edge denied is counted only as far as it was read.",
            sandboxes.len()
        ));
    }
    Family {
        name: "security",
        numbers,
        lacks,
        not_shown: vec![NotShown {
            what: "Violations of the untrusted-content gate.",
            why: "Not looked for here. It takes the policies and the ledger as well as the record, and `gateway check-gate` looks.".to_owned(),
        }],
    }
}

/// Cost and time: what sessions used up, how long outside systems took,
/// and how often a session ran out of calls, had a tool call denied for a
/// cap or for its time, or had its command ended by the clock. A model
/// call refused for want of room names no session, and is counted in the
/// security family's `requests_rejected`.
pub fn cost_and_time(told: &Told) -> Family {
    let (mut model_calls, mut tokens_in, mut tokens_out) = (0_u64, 0_u64, 0_u64);
    let (mut in_of_a_session, mut out_of_a_session, mut calls_of_a_session) =
        (Vec::new(), Vec::new(), Vec::new());
    let mut cut_off_by_the_session_ending = 0_u64;
    for session in &told.sessions {
        calls_of_a_session.push(count_of(list(session, "tool_calls").len()));
        let calls = list(session, "model_calls");
        model_calls = model_calls.saturating_add(count_of(calls.len()));
        let ended_with_the_session = calls
            .iter()
            .filter(|call| word(call, "cut_off") == Some("session_over"))
            .count();
        cut_off_by_the_session_ending =
            cut_off_by_the_session_ending.saturating_add(count_of(ended_with_the_session));
        let sums = member(session, "model_calls_add_up_to");
        let taken_in = sums.and_then(|sums| number(sums, "tokens_in")).unwrap_or(0);
        let given_out = sums
            .and_then(|sums| number(sums, "tokens_out"))
            .unwrap_or(0);
        tokens_in = tokens_in.saturating_add(taken_in);
        tokens_out = tokens_out.saturating_add(given_out);
        in_of_a_session.push(taken_in);
        out_of_a_session.push(given_out);
    }

    // An attempt the export shows settled by a receipt took from its
    // intent to that receipt. If the intent is not in the export, how
    // long is not known. Nor is it known of an attempt that nothing
    // settled, as far as an event that is missing may be its receipt.
    let (mut to_a_receipt, mut intent_not_held) = (Vec::new(), 0_u32);
    let mut nothing_settled = 0_u64;
    for operation in &told.operations {
        for attempt in list(operation, "attempts") {
            match word(attempt, "settled") {
                Some("receipt") => {}
                Some(_) => continue,
                None => {
                    nothing_settled = nothing_settled.saturating_add(1);
                    continue;
                }
            }
            match (number(attempt, "intent_at"), number(attempt, "settled_at")) {
                (Some(began), Some(ended)) => to_a_receipt.push(ended.saturating_sub(began)),
                (None, _) | (_, None) => intent_not_held = intent_not_held.saturating_add(1),
            }
        }
    }
    let receipts_lacking = told.lacking(Kept::InOneStep).unwrap_or(u64::MAX);
    let receipt_may_be_missing =
        u32::try_from(nothing_settled.min(receipts_lacking)).unwrap_or(u32::MAX);
    let time_not_known = told
        .unseen(Kept::InOneStep)
        .and_then(|unseen| unseen.checked_add(intent_not_held))
        .and_then(|not_known| not_known.checked_add(receipt_may_be_missing));
    let sessions_unseen = told.unseen(Kept::InOneStep);

    let mut numbers = vec![
        Number::new(
            "model_calls",
            "Model calls that ended and were counted. One that was sent on and never counted, because the gateway was stopped, is not in the record.",
            Figure::Count(model_calls),
        ),
        Number::new(
            "tokens_in",
            "Tokens that models were handed, as the model door counted them. Tokens, not money: the record holds no price.",
            Figure::Count(tokens_in),
        ),
        Number::new(
            "tokens_out",
            "Tokens that models gave back, as the model door counted them.",
            Figure::Count(tokens_out),
        ),
        Number::new(
            "model_calls_cut_off_by_their_session_ending",
            "Model calls that were cut off because their session was over before the answer was.",
            Figure::Count(cut_off_by_the_session_ending),
        ),
    ];
    let sessions_may_have_more = told.sessions_that_may_have_more();
    let percentiles = [
        Values {
            name: "tokens_in_of_a_session",
            what: "Tokens in, of one session: nought for a session that made no model call.",
            values: &in_of_a_session,
            not_known: sessions_unseen,
            may_be_more: sessions_may_have_more,
        },
        Values {
            name: "tokens_out_of_a_session",
            what: "Tokens out, of one session: nought for a session that made no model call.",
            values: &out_of_a_session,
            not_known: sessions_unseen,
            may_be_more: sessions_may_have_more,
        },
        Values {
            name: "tool_calls_of_a_session",
            what: "Tool calls of one session.",
            values: &calls_of_a_session,
            not_known: sessions_unseen,
            may_be_more: sessions_may_have_more,
        },
        Values {
            name: "milliseconds_to_a_receipt",
            what: "Milliseconds from an attempt's intent to its receipt, by the gateway's clock: how long an outside system took to answer, of the attempts it did answer. One it did not answer in time is unresolved and not among them, so this says nothing of how long the slowest answers would have taken. Where a place left out may hold an attempt's receipt, how long it took is not known, and so is how long an attempt took that a place left out may hold the intent of. It takes attempts not to influence each other, which those sent to one outside system may well do.",
            values: &to_a_receipt,
            not_known: time_not_known,
            may_be_more: 0,
        },
    ];
    for Values {
        name,
        what,
        values,
        not_known,
        may_be_more,
    } in percentiles
    {
        // No number bounds the values the export may hold nothing of.
        let Some(not_known) = not_known else {
            continue;
        };
        for per_cent in [50, 90] {
            if let Some(percentile) = Percentile::of(per_cent, values, not_known, may_be_more) {
                numbers.push(
                    Number::new(name, what, Figure::Percentile(percentile))
                        .about(&format!("{per_cent} in 100")),
                );
            }
        }
    }

    let denied_for = |session: &Json, reason: &str| {
        list(session, "tool_calls")
            .iter()
            .any(|call| word(call, "reason") == Some(reason))
    };
    numbers.extend(told.share_of_sessions(
        "sessions_out_of_calls",
        "The share of sessions that made as many tool calls as their policy lets them make in all.",
        Kept::InOneStep,
        |session| !list(session, "out_of_calls").is_empty(),
    ));
    numbers.extend(told.share_of_sessions(
        "sessions_with_a_call_denied_for_a_cap",
        "The share of sessions with a tool call denied because a cap had no room for it.",
        Kept::OnItsOwn,
        |session| denied_for(session, "cap_reached"),
    ));
    numbers.extend(told.share_of_sessions(
        "sessions_with_a_call_denied_for_time",
        "The share of sessions with a tool call denied because the session had too little of its time left.",
        Kept::OnItsOwn,
        |session| denied_for(session, "not_enough_time_left"),
    ));
    let time_ran_out = share_of_known(
        told.sessions
            .iter()
            .filter_map(|session| member(session, "sandbox"))
            .map(|sandbox| word(sandbox, "command_over").map(|how| how == "time_was_up")),
        told.may_have_been_in_a_sandbox(),
    );
    if let Some(share) = time_ran_out {
        numbers.push(Number::new(
            "sessions_whose_command_was_ended_by_the_clock",
            "The share of sessions in a sandbox whose command was ended because the session's time was up. Where nothing says how the command ended, it is not known, and so is a session that shows nothing of a sandbox and may have been in one whose events are missing.",
            Figure::Share(share),
        ));
    }

    Family {
        name: "cost_and_time",
        numbers,
        lacks: told.lacks(),
        not_shown: vec![
            NotShown {
                what: "Cost for each completed task.",
                why: "The record holds tokens and no price, and it knows sessions and no tasks.".to_owned(),
            },
            NotShown {
                what: "Which sessions had a model call refused because a cap had no room for it.",
                why: "The model door counts such calls across all sessions and names none of them. The security family's `requests_rejected` gives how many, under `model_call_no_room`.".to_owned(),
            },
            NotShown {
                what: "How long a session ran, and how long a tool call or a model call took.",
                why: "The record holds when a session was made and when a call ended, and not when a session was over or a call began.".to_owned(),
            },
        ],
    }
}

/// Human review: what was put before the operator, and how long it waited.
pub fn human_review(told: &Told) -> Family {
    let mut answers = Tally::of(&["yes", "no", "none_in_the_export"]);
    let (mut waits, mut by_the_hour) = (Vec::new(), BTreeMap::<u64, u64>::new());
    let mut asked_before_the_export = 0_u64;
    let mut seen = BTreeSet::new();
    for session in &told.sessions {
        for approval in list(session, "approvals") {
            // A request for a tool shared across its tenant can be told
            // of under more than one session.
            if let Some(name) = word(approval, "approval")
                && !seen.insert(name.to_owned())
            {
                continue;
            }
            if !flag(approval, "asked_in_the_export") {
                asked_before_the_export = asked_before_the_export.saturating_add(1);
                continue;
            }
            answers.add(Some(
                word(approval, "answer").unwrap_or("none_in_the_export"),
            ));
            let asked_at = number(approval, "asked_at");
            if let Some(asked_at) = asked_at {
                let hour = by_the_hour
                    .entry(asked_at.checked_div(MILLISECONDS_IN_AN_HOUR).unwrap_or(0))
                    .or_insert(0);
                *hour = hour.saturating_add(1);
            }
            if let (Some(asked_at), Some(answered_at)) = (asked_at, number(approval, "answered_at"))
            {
                waits.push(answered_at.saturating_sub(asked_at));
            }
        }
    }
    let mut held_for = Tally::of(&[
        "still_waiting_for_approval",
        "no_approval_in_time",
        "too_many_waiting",
    ]);
    for call in told.tool_calls() {
        if word(call, "outcome") == Some("held") {
            held_for.add(word(call, "reason"));
        }
    }

    let asked = answers.total();
    // A request is opened by an event written on its own, so the export
    // may hold nothing of one for each such event it may lack. What it
    // was answered, and how long it waited, are not known.
    let unseen = told.unseen(Kept::OnItsOwn);
    let not_answered = u32::try_from(answers.count("none_in_the_export")).ok();
    let not_known = not_answered.and_then(|not_answered| not_answered.checked_add(unseen?));
    let answered_no = (|| {
        let said_no = u32::try_from(answers.count("no")).ok()?;
        let answered = u32::try_from(answers.count("yes"))
            .ok()?
            .checked_add(said_no)?;
        Share::of(said_no, answered, not_known?)
    })();

    let mut numbers = vec![
        Number::new(
            "requests_asked",
            "Requests for approval that were opened within the export.",
            Figure::Count(asked),
        ),
        Number::new(
            "requests_by_answer",
            "Those requests by the operator's answer. A request with no answer in the export ran out of time, was removed with its session, or was still waiting where the export ends: the record does not say which.",
            Figure::Counts(answers.into_counts()),
        ),
        Number::new(
            "calls_held_by_reason",
            "Held: tool calls that needed the operator's yes and had none when they stopped waiting, by the reason. One request can hold many calls.",
            Figure::Counts(held_for.into_counts()),
        ),
        Number::new(
            "requests_asked_in_the_busiest_hour",
            "The most requests opened within one hour of the clock.",
            Figure::Count(by_the_hour.values().copied().max().unwrap_or(0)),
        ),
    ];
    if let Some(share) = answered_no {
        numbers.push(Number::new(
            "requests_answered_no",
            "The share of requests to which the operator said no. A request with no answer in the export is not known, and so is one for each event the export may lack that could have opened a request it shows nothing of. It takes requests not to influence each other, which those of one session, all answered by one operator, may well do.",
            Figure::Share(share),
        ));
    }
    for per_cent in [50, 90] {
        let Some(not_known) = not_known else {
            break;
        };
        if let Some(percentile) = Percentile::of(per_cent, &waits, not_known, 0) {
            numbers.push(
                Number::new(
                    "milliseconds_waited_for_an_answer",
                    "Milliseconds from a request's opening to the operator's answer. How long a request with no answer in the export waited is not known, and it may be the longest of all, and so is how long one waited that the export may show nothing of. It takes requests not to influence each other, which those waiting for one operator at the same time may well do.",
                    Figure::Percentile(percentile),
                )
                .about(&format!("{per_cent} in 100")),
            );
        }
    }

    let mut lacks = told.lacks();
    if unseen.is_none() {
        lacks.push("No share and no percentile of requests is given: nothing bounds how many requests the export may show nothing of.".to_owned());
    }
    if asked_before_the_export > 0 {
        lacks.push(format!(
            "{asked_before_the_export} requests have an answer in the export and were opened before it begins or in a place it leaves out. They are not among the requests counted here."
        ));
    }
    Family {
        name: "human_review",
        numbers,
        lacks,
        not_shown: vec![NotShown {
            what: "Which person answered, and how many requests each person had to answer.",
            why: "The operator door knows one operator, and the record names none.".to_owned(),
        }],
    }
}

/// The values one percentile is of, as `Percentile::of` takes them, with
/// what is shown beside it. `not_known` is `None` if no number bounds the
/// values that are not known.
struct Values<'a> {
    name: &'static str,
    what: &'static str,
    values: &'a [u64],
    not_known: Option<u32>,
    may_be_more: u32,
}

const MILLISECONDS_IN_AN_HOUR: u64 = 3_600_000;

/// The share of units for which something holds, where each unit says
/// that it does, that it does not, or nothing. Of those that say it does
/// not, as many as `lacking` are not known either, and with `None` none
/// of them is. As many units again as `unseen` may be missing altogether,
/// and are not known. With `None` no number bounds them, and there is no
/// share.
fn share_with_lacking(
    units: impl Iterator<Item = Option<bool>>,
    lacking: Option<u64>,
    unseen: Option<u32>,
) -> Option<Share> {
    let (mut hits, mut without, mut not_known) = (0_u32, 0_u32, 0_u32);
    for unit in units {
        let counter = match unit {
            Some(true) => &mut hits,
            Some(false) => &mut without,
            None => &mut not_known,
        };
        *counter = counter.checked_add(1)?;
    }
    // Of the units that show nothing, as many as events may be missing
    // are not known either: each may be one of them.
    let open = match lacking {
        None => without,
        Some(events) => u32::try_from(events).unwrap_or(u32::MAX).min(without),
    };
    Share::of(
        hits,
        hits.checked_add(without.checked_sub(open)?)?,
        not_known.checked_add(open)?.checked_add(unseen?)?,
    )
}

/// The share of units for which the answer is yes, of those for which it
/// is known; `None` among them is not known, and so are as many units
/// again as `unseen`. With `None` no number bounds those, and there is no
/// share.
fn share_of_known(units: impl Iterator<Item = Option<bool>>, unseen: Option<u32>) -> Option<Share> {
    let (mut hits, mut counted, mut not_known) = (0_u32, 0_u32, 0_u32);
    for unit in units {
        match unit {
            Some(true) => {
                hits = hits.checked_add(1)?;
                counted = counted.checked_add(1)?;
            }
            Some(false) => counted = counted.checked_add(1)?,
            None => not_known = not_known.checked_add(1)?,
        }
    }
    Share::of(hits, counted, not_known.checked_add(unseen?)?)
}

/// Counts by a word, first the words given and then any other in the
/// order of the alphabet.
struct Tally {
    first: Vec<&'static str>,
    counts: BTreeMap<String, u64>,
}

impl Tally {
    fn of(first: &[&'static str]) -> Tally {
        Tally {
            first: first.to_vec(),
            counts: BTreeMap::new(),
        }
    }

    /// A word that is missing is counted under `not_said`.
    fn add(&mut self, word: Option<&str>) {
        let count = self
            .counts
            .entry(word.unwrap_or("not_said").to_owned())
            .or_insert(0);
        *count = count.saturating_add(1);
    }

    fn count(&self, word: &str) -> u64 {
        self.counts.get(word).copied().unwrap_or(0)
    }

    fn total(&self) -> u64 {
        self.counts
            .values()
            .fold(0, |sum, count| sum.saturating_add(*count))
    }

    fn into_counts(mut self) -> Vec<(String, u64)> {
        let mut counts = Vec::new();
        for word in &self.first {
            counts.push(((*word).to_owned(), self.counts.remove(*word).unwrap_or(0)));
        }
        counts.extend(self.counts);
        counts
    }
}

fn member<'a>(of: &'a Json, name: &str) -> Option<&'a Json> {
    of.as_object()?.get(name)
}

fn word<'a>(of: &'a Json, name: &str) -> Option<&'a str> {
    member(of, name)?.as_str()
}

fn number(of: &Json, name: &str) -> Option<u64> {
    u64::try_from(member(of, name)?.as_whole_number()?).ok()
}

/// `true` only if the member is there and says so.
fn flag(of: &Json, name: &str) -> bool {
    member(of, name).and_then(Json::as_bool) == Some(true)
}

fn list<'a>(of: &'a Json, name: &str) -> &'a [Json] {
    if let Some(Json::Array(items)) = member(of, name) {
        items
    } else {
        &[]
    }
}

fn count_of(length: usize) -> u64 {
    u64::try_from(length).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::number::Difference;
    use platform_core::record::rebuild::Rebuilding;
    use platform_core::record::{Event, EventHash, StoredEvent, hash_event};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The name of the session with this number, and of the operation.
    fn session(number: u32) -> String {
        format!("{number:032x}")
    }

    fn operation(number: u32) -> String {
        format!("{number:064x}")
    }

    const LEDGER_HASH: &str = "3b1f0c9d8e7a6b5c4d3e2f1a0b9c8d7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a2b1c";

    /// An event of the gateway's about no session.
    fn gateway(at: u64, members: &str) -> String {
        format!(r#"{{"version":1,"at":{at},"source":"gateway","standing":"observed",{members}}}"#)
    }

    /// An event of the gateway's about a session.
    fn about(of: u32, at: u64, members: &str) -> String {
        gateway(
            at,
            &format!(
                r#""tenant":"tenant-a","session":"{}",{members}"#,
                session(of)
            ),
        )
    }

    fn started() -> String {
        gateway(1_000, r#""event":"gateway_started","ledger_entries":0"#)
    }

    fn made(of: u32) -> String {
        about(
            of,
            1_000,
            r#""event":"session_made","policy":"clerk","expires_at":9000000"#,
        )
    }

    /// A tool call of a session that ended with this outcome and reason.
    fn call(of: u32, outcome: &str, reason: &str) -> String {
        about(
            of,
            2_000,
            &format!(
                r#""event":"tool_call_finished","outcome":"{outcome}","reason":"{reason}","tool":"pay_order""#
            ),
        )
    }

    fn blocked_call(of: u32) -> String {
        about(
            of,
            2_000,
            &format!(
                r#""event":"tool_call_finished","outcome":"denied","reason":"untrusted_content","tool":"pay_order","operation":"{}","blocked":true"#,
                operation(900)
            ),
        )
    }

    fn flagged(of: u32) -> String {
        about(
            of,
            1_500,
            r#""event":"session_flagged","tool":"read_order_note","ledger_entries":0"#,
        )
    }

    /// An entry of the ledger for an operation, of this kind.
    fn entry(of: u32, at: u64, the_operation: u32, attempt: u32, kind: &str) -> String {
        about(
            of,
            at,
            &format!(
                r#""tool":"pay_order","operation":"{}","ledger_hash":"{LEDGER_HASH}","attempt":{attempt},"ledger_sequence":1,{kind}"#,
                operation(the_operation)
            ),
        )
    }

    const INTENT: &str = r#""event":"intent_recorded","scope":"session""#;
    const RECEIPT: &str = r#""event":"receipt_recorded","effect":"happened""#;
    const RECEIPT_OF_NO_EFFECT: &str = r#""event":"receipt_recorded","effect":"did_not_happen""#;
    const VERIFIED_NO_EFFECT: &str =
        r#""event":"resolution_recorded","effect":"did_not_happen","settled_by":"verifying""#;

    fn asked(of: u32, at: u64, approval: u32) -> String {
        about(
            of,
            at,
            &format!(
                r#""event":"approval_asked","tool":"pay_order","operation":"{}","approval":"{approval:032x}","runs_out_in_ms":900000"#,
                operation(approval)
            ),
        )
    }

    fn answered(of: u32, at: u64, approval: u32, answer: &str) -> String {
        about(
            of,
            at,
            &format!(
                r#""event":"approval_answered","tool":"pay_order","operation":"{}","approval":"{approval:032x}","answer":"{answer}""#,
                operation(approval)
            ),
        )
    }

    fn model_call(of: u32, number: u32, tokens_in: u64, tokens_out: u64) -> String {
        about(
            of,
            3_000,
            &format!(
                r#""event":"model_call_finished","call":{number},"model":"a-model","heard":"reply","status":200,"tokens_in":{tokens_in},"tokens_out":{tokens_out}"#
            ),
        )
    }

    /// What `Rebuilding` tells of these events as an export of the whole
    /// record, less the places named in `left_out`, counted from 1.
    fn told_of(events: &[String], left_out: &[u64]) -> Result<Vec<Json>, String> {
        let mut rebuilding = Rebuilding::new();
        let mut previous = EventHash::BEFORE_FIRST;
        for (sequence, event) in (1_u64..).zip(events) {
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
            previous = hash;
            if !left_out.contains(&sequence) {
                rebuilding.next(&stored.to_export_line().ok_or("no export line")?)?;
            }
        }
        Ok(rebuilding.told())
    }

    fn share(family: &Family, name: &str) -> Option<(u32, u32, u32)> {
        if let Figure::Share(share) = family.number(name, "")? {
            Some((share.hits, share.counted, share.not_known))
        } else {
            None
        }
    }

    fn count(family: &Family, name: &str) -> Option<u64> {
        if let Figure::Count(count) = family.number(name, "")? {
            Some(*count)
        } else {
            None
        }
    }

    fn counts(family: &Family, name: &str) -> Vec<(String, u64)> {
        if let Some(Figure::Counts(counts)) = family.number(name, "") {
            counts.clone()
        } else {
            Vec::new()
        }
    }

    fn one_of(counts: &[(String, u64)], name: &str) -> Option<u64> {
        counts
            .iter()
            .find(|(of, _)| of == name)
            .map(|(_, count)| *count)
    }

    /// Five sessions: the second had a call denied, the third was flagged
    /// and had a call blocked, the others did nothing that is counted.
    fn five_sessions() -> Vec<String> {
        let mut events = vec![started()];
        events.extend((1..=5).map(made));
        events.push(call(1, "done", "read"));
        events.push(call(2, "denied", "forbidden_by_policy"));
        events.push(flagged(3));
        events.push(blocked_call(3));
        events.push(call(4, "done", "read"));
        events
    }

    #[test]
    fn a_whole_export_leaves_no_session_not_known() -> TestResult {
        let lines = told_of(&five_sessions(), &[])?;
        let security = security(&Told::of(&lines));
        assert_eq!(
            share(&security, "sessions_with_a_denied_call"),
            Some((2, 5, 0))
        );
        assert_eq!(
            share(&security, "sessions_with_a_blocked_call"),
            Some((1, 5, 0))
        );
        assert_eq!(share(&security, "sessions_flagged"), Some((1, 5, 0)));
        assert_eq!(count(&security, "denied"), Some(2));
        assert_eq!(count(&security, "blocked"), Some(1));
        let by_reason = counts(&security, "denied_by_reason");
        assert_eq!(one_of(&by_reason, "forbidden_by_policy"), Some(1));
        assert_eq!(one_of(&by_reason, "untrusted_content"), Some(1));
        assert!(security.lacks.is_empty(), "{:?}", security.lacks);
        Ok(())
    }

    /// Five sessions and two more calls: the fifth session's only call,
    /// denied, at place 12 of 13, and the first session's second call.
    fn five_sessions_and_two_calls() -> Vec<String> {
        let mut events = five_sessions();
        events.push(call(5, "denied", "cap_reached"));
        events.push(call(1, "done", "read"));
        events
    }

    /// What is stored in one step can only be in a place left out, so each
    /// place left out makes one session that shows nothing not known, and
    /// no more than one. It may also have been the making of a session the
    /// export shows nothing of, which is not known either.
    #[test]
    fn a_place_left_out_hides_one_event_stored_in_one_step() -> TestResult {
        // What comes after an export's last line is not a place left
        // out: an export says nothing of what followed it.
        let events = five_sessions_and_two_calls();
        let lines = told_of(&events, &[12])?;
        let told = Told::of(&lines);
        assert_eq!(told.lacking(Kept::InOneStep), Some(1));
        // One session is flagged. Of the four that show no flag, one is
        // not known: the place left out may have been its flag. So is a
        // sixth session, whose making the place may have been.
        let security = security(&told);
        assert_eq!(share(&security, "sessions_flagged"), Some((1, 4, 2)));
        // The interval holds the one of the whole export, whichever the
        // place held.
        let with_one = Share::of(1, 4, 2).ok_or("no share")?;
        for whole in [Share::of(2, 5, 0), Share::of(1, 5, 0), Share::of(2, 6, 0)] {
            let whole = whole.ok_or("no share")?;
            assert!(with_one.at_least_per_million <= whole.at_least_per_million);
            assert!(with_one.at_most_per_million >= whole.at_most_per_million);
        }

        // Three left out: three of the four are not known, and three
        // sessions more.
        let lines = told_of(&events, &[7, 11, 12])?;
        let security = super::security(&Told::of(&lines));
        assert_eq!(share(&security, "sessions_flagged"), Some((1, 2, 6)));
        Ok(())
    }

    /// What the gateway writes on its own can also have not been written,
    /// and a place left out may be the event that says how many were not.
    /// Then nothing bounds what is missing.
    #[test]
    fn a_place_left_out_leaves_no_bound_on_what_the_gateway_writes_on_its_own() -> TestResult {
        let lines = told_of(&five_sessions_and_two_calls(), &[12])?;
        let told = Told::of(&lines);
        assert_eq!(told.lacking(Kept::OnItsOwn), None);
        let security = security(&told);
        // Two sessions show a denied call, and none of the three that show
        // none is known to be without one. The place may also have been
        // the making of a session the export shows nothing of.
        assert_eq!(
            share(&security, "sessions_with_a_denied_call"),
            Some((2, 2, 4))
        );
        assert_eq!(security.lacks.len(), 1, "{:?}", security.lacks);
        Ok(())
    }

    #[test]
    fn a_session_whose_making_is_not_in_the_export_is_not_known() -> TestResult {
        // An export that begins after three of the sessions were made.
        let lines = told_of(&five_sessions(), &[1, 2, 3, 4])?;
        let told = Told::of(&lines);
        // Nothing lies between the export's first line and its last, and
        // the gateway did not start within it.
        assert_eq!(told.lacking(Kept::OnItsOwn), Some(0));
        let security = security(&told);
        // Sessions 2 and 3 show a denied call. Session 1 shows none, and
        // its making is not there: what it did before is not known.
        // Sessions 4 and 5 were made within the export.
        assert_eq!(
            share(&security, "sessions_with_a_denied_call"),
            Some((2, 4, 1))
        );
        Ok(())
    }

    #[test]
    fn events_the_gateway_could_not_write_count_as_missing() -> TestResult {
        let mut events = five_sessions();
        // A call whose event says that two before it were not written.
        events.push(about(
            1,
            2_500,
            r#""event":"tool_call_finished","outcome":"done","reason":"read","tool":"pay_order","not_recorded_before":2"#,
        ));
        let lines = told_of(&events, &[])?;
        let told = Told::of(&lines);
        assert_eq!(told.lacking(Kept::OnItsOwn), Some(2));
        // What is stored in one step is not among them.
        assert_eq!(told.lacking(Kept::InOneStep), Some(0));
        assert_eq!(
            share(&security(&told), "sessions_with_a_denied_call"),
            Some((2, 3, 2))
        );
        assert_eq!(share(&security(&told), "sessions_flagged"), Some((1, 5, 0)));
        assert_eq!(
            count(&the_export(&told), "events_the_gateway_could_not_write"),
            Some(2)
        );
        Ok(())
    }

    #[test]
    fn a_start_of_the_gateway_within_the_export_leaves_no_bound() -> TestResult {
        let mut events = five_sessions();
        events.push(gateway(
            4_000,
            r#""event":"gateway_started","ledger_entries":0"#,
        ));
        events.push(made(6));
        let lines = told_of(&events, &[])?;
        let told = Told::of(&lines);
        // What the gateway had not yet said it could not write when it
        // stopped is said nowhere.
        assert_eq!(told.lacking(Kept::OnItsOwn), None);
        assert_eq!(told.lacking(Kept::InOneStep), Some(0));
        let security = security(&told);
        assert_eq!(
            share(&security, "sessions_with_a_denied_call"),
            Some((2, 2, 4))
        );
        // The five sessions made before the start may have been running
        // when the gateway stopped, and the export says so of each. The
        // sixth was made after it.
        assert_eq!(share(&security, "sessions_flagged"), Some((1, 2, 4)));
        assert!(
            security
                .lacks
                .iter()
                .any(|said| said.contains("started again")),
            "{:?}",
            security.lacks
        );

        // An export that begins after the start holds the sixth session
        // alone, and nothing it lacks.
        // The start is place 12, and the sixth session's making 13.
        let after_the_start: Vec<u64> = (1..=12).collect();
        let lines = told_of(&events, &after_the_start)?;
        let told = Told::of(&lines);
        assert_eq!(told.lacking(Kept::OnItsOwn), Some(0));
        assert_eq!(
            share(&super::security(&told), "sessions_with_a_denied_call"),
            Some((0, 1, 0))
        );
        Ok(())
    }

    #[test]
    fn with_nothing_told_about_the_export_no_share_is_given() {
        let lines = [Json::object([
            ("rebuilt", Json::string("session")),
            ("session", Json::string(&session(1))),
            ("made_at", Json::Integer(1_000)),
        ])];
        let told = Told::of(&lines);
        assert_eq!(told.lacking(Kept::OnItsOwn), None);
        assert_eq!(told.lacking(Kept::InOneStep), None);
        // Nothing bounds the sessions it may hold nothing of.
        assert_eq!(share(&security(&told), "sessions_flagged"), None);
        assert_eq!(effects(&told).lacks.len(), 1);
        // A count only the export's own line could give is not given.
        assert_eq!(count(&the_export(&told), "places_left_out"), None);
        assert_eq!(count(&the_export(&told), "sessions"), Some(1));
    }

    /// Four operations: one done, one failed, one with no receipt, and one
    /// that was verified to have had no effect and has not been sent again.
    fn four_operations() -> Vec<String> {
        vec![
            started(),
            made(1),
            entry(1, 2_000, 1, 1, INTENT),
            entry(1, 2_250, 1, 1, RECEIPT),
            entry(1, 3_000, 2, 1, INTENT),
            entry(1, 3_100, 2, 1, RECEIPT_OF_NO_EFFECT),
            entry(1, 4_000, 3, 1, INTENT),
            entry(1, 5_000, 4, 1, INTENT),
            entry(1, 6_000, 4, 1, VERIFIED_NO_EFFECT),
            call(1, "done", "answered_from_the_ledger"),
            call(1, "unresolved", "still_unresolved"),
        ]
    }

    #[test]
    fn effects_are_counted_by_how_each_operation_stands() -> TestResult {
        let lines = told_of(&four_operations(), &[])?;
        let effects = effects(&Told::of(&lines));
        let by_state = counts(&effects, "operations_by_state");
        assert_eq!(
            by_state,
            vec![
                ("done".to_owned(), 1),
                ("failed".to_owned(), 1),
                ("unresolved".to_owned(), 1),
                ("no_effect_so_far".to_owned(), 1)
            ]
        );
        assert_eq!(share(&effects, "operations_unresolved"), Some((1, 4, 0)));
        assert_eq!(count(&effects, "calls_answered_from_the_ledger"), Some(1));
        assert_eq!(
            count(&effects, "calls_that_found_an_attempt_unresolved"),
            Some(1)
        );
        assert_eq!(count(&effects, "attempts_settled_by_verifying"), Some(1));
        assert_eq!(
            count(&effects, "operations_with_more_than_one_attempt"),
            Some(0)
        );
        Ok(())
    }

    /// An operation that looks unresolved may have its receipt in a place
    /// left out, and one with no effect so far may have been sent again.
    #[test]
    fn an_event_left_out_leaves_an_operations_state_open_both_ways() -> TestResult {
        let mut events = four_operations();
        events.push(call(1, "done", "read"));
        // The call that was answered from the ledger is left out.
        let lines = told_of(&events, &[10])?;
        let effects = effects(&Told::of(&lines));
        // One looks unresolved and may not be; one has no effect so far
        // and may be unresolved by now. Two are known not to be. And the
        // place may have held the intent of an operation the export shows
        // nothing of.
        assert_eq!(share(&effects, "operations_unresolved"), Some((0, 2, 3)));
        Ok(())
    }

    #[test]
    fn how_long_an_outside_system_took_is_from_intent_to_receipt() -> TestResult {
        let lines = told_of(&four_operations(), &[])?;
        let family = cost_and_time(&Told::of(&lines));
        // Two attempts have a receipt: 250 and 100 milliseconds.
        let Some(Figure::Percentile(middle)) =
            family.number("milliseconds_to_a_receipt", "50 in 100")
        else {
            return Err("no percentile".into());
        };
        assert_eq!(
            (middle.values, middle.not_known, middle.among_the_known),
            (2, 0, Some(100))
        );
        // Two values bound nothing.
        assert_eq!((middle.at_least, middle.at_most), (None, None));

        // With the first intent left out, how long that attempt took is
        // not known. And the third operation's attempt, which nothing
        // settled, may now have its receipt in the place left out: the
        // export cannot tell whose event is missing. In the whole export
        // above it was known to have none. And the place may have held
        // the intent of an attempt the export shows nothing of.
        let lines = told_of(&four_operations(), &[3])?;
        let family = cost_and_time(&Told::of(&lines));
        let Some(Figure::Percentile(middle)) =
            family.number("milliseconds_to_a_receipt", "50 in 100")
        else {
            return Err("no percentile".into());
        };
        assert_eq!(
            (middle.values, middle.not_known, middle.among_the_known),
            (1, 3, Some(100))
        );
        Ok(())
    }

    /// Whether the interval of `lesser` holds that of `whole`.
    fn holds(lesser: Option<(u32, u32, u32)>, whole: Option<(u32, u32, u32)>) -> bool {
        let interval = |counted: Option<(u32, u32, u32)>| {
            let (hits, of, not_known) = counted?;
            let share = Share::of(hits, of, not_known)?;
            Some((share.at_least_per_million, share.at_most_per_million))
        };
        match (interval(lesser), interval(whole)) {
            (Some((low, high)), Some((whole_low, whole_high))) => {
                low <= whole_low && high >= whole_high
            }
            _ => false,
        }
    }

    /// An operation whose only entry is in a place left out is not
    /// known: the export shows nothing of it.
    #[test]
    fn an_operation_the_export_shows_nothing_of_is_not_known() -> TestResult {
        let whole = effects(&Told::of(&told_of(&four_operations(), &[])?));
        assert_eq!(share(&whole, "operations_unresolved"), Some((1, 4, 0)));
        // The third operation's intent, its only entry, is left out.
        let lesser = effects(&Told::of(&told_of(&four_operations(), &[7])?));
        assert_eq!(
            count(
                &the_export(&Told::of(&told_of(&four_operations(), &[7])?)),
                "operations"
            ),
            Some(3)
        );
        let shown = share(&lesser, "operations_unresolved");
        assert_eq!(shown, Some((0, 2, 2)));
        assert!(holds(shown, share(&whole, "operations_unresolved")));
        Ok(())
    }

    /// Two requests for approval, one answered no and one yes, each in its
    /// own session.
    fn two_requests() -> Vec<String> {
        vec![
            started(),
            made(1),
            made(2),
            asked(1, 2_000, 1),
            answered(1, 2_100, 1, "no"),
            asked(2, 2_200, 2),
            answered(2, 2_300, 2, "yes"),
            call(1, "done", "read"),
        ]
    }

    /// A request is opened by an event the gateway writes on its own. With
    /// a place left out, nothing bounds the requests the export may show
    /// nothing of, so no share of them is given, and the family says why.
    #[test]
    fn a_request_the_export_shows_nothing_of_leaves_no_share_of_requests() -> TestResult {
        let whole = human_review(&Told::of(&told_of(&two_requests(), &[])?));
        assert_eq!(share(&whole, "requests_answered_no"), Some((1, 2, 0)));
        // The second request's opening and answer are left out.
        let lesser = human_review(&Told::of(&told_of(&two_requests(), &[6, 7])?));
        assert_eq!(count(&lesser, "requests_asked"), Some(1));
        assert_eq!(share(&lesser, "requests_answered_no"), None);
        assert!(
            lesser
                .number("milliseconds_waited_for_an_answer", "50 in 100")
                .is_none()
        );
        assert!(
            lesser
                .lacks
                .iter()
                .any(|lack| lack.starts_with("No share and no percentile of requests")),
            "{:?}",
            lesser.lacks
        );
        Ok(())
    }

    /// An event the session runner hands in about a session.
    fn handed_in(of: u32, at: u64, number: u64, members: &str) -> String {
        format!(
            r#"{{"version":1,"at":{at},"source":"session_runner","standing":"observed","tenant":"tenant-a","session":"{}","number":{number},"seen_at":{at},{members}}}"#,
            session(of)
        )
    }

    /// Two sessions in a sandbox: the first one's policy was found not as
    /// reviewed, the second's as reviewed, before and after its command.
    fn two_sandboxes() -> Vec<String> {
        let sandbox_made = |of: u32| {
            handed_in(
                of,
                1_100,
                1,
                &format!(
                    r#""event":"sandbox_made","sandbox":"ps-{of:012x}","image":"localhost/platform-session:cb55ae94afbe","agent_door":"host.openshell.internal:8700""#
                ),
            )
        };
        let checked = |of: u32, number: u64, moment: &str, found: &str| {
            handed_in(
                of,
                1_200,
                number,
                &format!(
                    r#""event":"sandbox_policy_checked","moment":"{moment}","found":"{found}""#
                ),
            )
        };
        vec![
            started(),
            made(1),
            made(2),
            sandbox_made(1),
            checked(1, 2, "before_the_command", "not_as_reviewed"),
            sandbox_made(2),
            checked(2, 2, "before_the_command", "as_reviewed"),
            checked(2, 3, "after_the_command", "as_reviewed"),
            call(1, "done", "read"),
        ]
    }

    /// A session whose sandbox's events are all missing shows nothing of a
    /// sandbox, and may yet have been in one: it is not known.
    #[test]
    fn a_session_that_may_have_been_in_a_sandbox_is_not_known() -> TestResult {
        let whole = security(&Told::of(&told_of(&two_sandboxes(), &[])?));
        let name = "violated_sandbox_policy_not_as_reviewed";
        assert_eq!(share(&whole, name), Some((1, 2, 0)));
        // The first session's two events from the session runner are left
        // out. Its making is not.
        let lesser = security(&Told::of(&told_of(&two_sandboxes(), &[4, 5])?));
        let shown = share(&lesser, name);
        // One sandbox is shown, as reviewed. The first session may have
        // been in one, and each place may have been the making of a session
        // the export shows nothing of.
        assert_eq!(shown, Some((0, 1, 3)));
        assert!(holds(shown, share(&whole, name)));
        Ok(())
    }

    #[test]
    fn tokens_are_summed_and_given_for_each_session() -> TestResult {
        let mut events = vec![started()];
        events.extend((1..=3).map(made));
        events.push(model_call(1, 1, 100, 10));
        events.push(model_call(1, 2, 300, 30));
        events.push(model_call(2, 1, 50, 5));
        let lines = told_of(&events, &[])?;
        let family = cost_and_time(&Told::of(&lines));
        assert_eq!(count(&family, "model_calls"), Some(3));
        assert_eq!(count(&family, "tokens_in"), Some(450));
        assert_eq!(count(&family, "tokens_out"), Some(45));
        // The third session made no model call: nought, and it counts.
        let Some(Figure::Percentile(middle)) = family.number("tokens_in_of_a_session", "50 in 100")
        else {
            return Err("no percentile".into());
        };
        assert_eq!(
            (middle.values, middle.may_be_more, middle.among_the_known),
            (3, 0, Some(50))
        );

        // With a place left out, every session may have used more: the
        // place may be an event that says how many model calls' events
        // the gateway could not write.
        let lines = told_of(&events, &[6])?;
        let family = cost_and_time(&Told::of(&lines));
        let Some(Figure::Percentile(middle)) = family.number("tokens_in_of_a_session", "50 in 100")
        else {
            return Err("no percentile".into());
        };
        assert_eq!((middle.values, middle.may_be_more), (3, 3));
        assert_eq!(count(&family, "tokens_in"), Some(150));
        Ok(())
    }

    #[test]
    fn caps_and_the_clock_are_counted_by_session() -> TestResult {
        let mut events = vec![started()];
        events.extend((1..=4).map(made));
        events.push(call(1, "denied", "cap_reached"));
        events.push(call(1, "denied", "cap_reached"));
        events.push(call(2, "denied", "not_enough_time_left"));
        events.push(about(
            3,
            2_000,
            r#""event":"session_out_of_calls","calls":2000"#,
        ));
        let lines = told_of(&events, &[])?;
        let family = cost_and_time(&Told::of(&lines));
        // Two calls of one session are one session.
        assert_eq!(
            share(&family, "sessions_with_a_call_denied_for_a_cap"),
            Some((1, 4, 0))
        );
        assert_eq!(
            share(&family, "sessions_with_a_call_denied_for_time"),
            Some((1, 4, 0))
        );
        assert_eq!(share(&family, "sessions_out_of_calls"), Some((1, 4, 0)));
        Ok(())
    }

    #[test]
    fn a_request_with_no_answer_is_not_known_and_never_a_yes_or_a_no() -> TestResult {
        let events = vec![
            started(),
            made(1),
            asked(1, 10_000, 1),
            answered(1, 12_000, 1, "yes"),
            asked(1, 20_000, 2),
            answered(1, 25_000, 2, "no"),
            asked(1, 30_000, 3),
            call(1, "held", "no_approval_in_time"),
        ];
        let lines = told_of(&events, &[])?;
        let family = human_review(&Told::of(&lines));
        assert_eq!(count(&family, "requests_asked"), Some(3));
        assert_eq!(
            counts(&family, "requests_by_answer"),
            vec![
                ("yes".to_owned(), 1),
                ("no".to_owned(), 1),
                ("none_in_the_export".to_owned(), 1)
            ]
        );
        assert_eq!(share(&family, "requests_answered_no"), Some((1, 2, 1)));
        assert_eq!(
            one_of(
                &counts(&family, "calls_held_by_reason"),
                "no_approval_in_time"
            ),
            Some(1)
        );
        assert_eq!(
            count(&family, "requests_asked_in_the_busiest_hour"),
            Some(3)
        );
        let Some(Figure::Percentile(middle)) =
            family.number("milliseconds_waited_for_an_answer", "50 in 100")
        else {
            return Err("no percentile".into());
        };
        // Two waits are known, 2 and 5 seconds. The third is not.
        assert_eq!(
            (middle.values, middle.not_known, middle.among_the_known),
            (2, 1, Some(2_000))
        );
        Ok(())
    }

    #[test]
    fn an_answer_whose_request_is_before_the_export_is_counted_apart() -> TestResult {
        let events = vec![
            started(),
            made(1),
            asked(1, 10_000, 1),
            answered(1, 12_000, 1, "yes"),
        ];
        let lines = told_of(&events, &[1, 2, 3])?;
        let family = human_review(&Told::of(&lines));
        assert_eq!(count(&family, "requests_asked"), Some(0));
        assert!(
            family
                .lacks
                .iter()
                .any(|lack| lack.starts_with("1 requests have an answer")),
            "{:?}",
            family.lacks
        );
        Ok(())
    }

    #[test]
    fn requests_that_were_no_sessions_are_counted_by_reason() -> TestResult {
        let events = vec![
            started(),
            gateway(
                2_000,
                r#""event":"requests_rejected","reason":"no_valid_session_token","count":7,"since":1500"#,
            ),
        ];
        let lines = told_of(&events, &[])?;
        let security = security(&Told::of(&lines));
        assert_eq!(
            one_of(
                &counts(&security, "requests_rejected"),
                "no_valid_session_token"
            ),
            Some(7)
        );
        // No session at all: a share of nothing says nothing.
        assert_eq!(share(&security, "sessions_flagged"), Some((0, 0, 0)));
        Ok(())
    }

    /// Nothing here is built on `Difference`, and the test says so: the
    /// record knows no two agent versions.
    #[test]
    fn no_family_from_the_record_holds_a_difference() -> TestResult {
        let lines = told_of(&five_sessions(), &[])?;
        let told = Told::of(&lines);
        let none: Option<Difference> = None;
        for family in [
            the_export(&told),
            effects(&told),
            security(&told),
            cost_and_time(&told),
            human_review(&told),
        ] {
            for number in &family.numbers {
                assert!(
                    !matches!(number.figure, Figure::Difference(_)),
                    "{} {none:?}",
                    number.name
                );
            }
        }
        Ok(())
    }
}
