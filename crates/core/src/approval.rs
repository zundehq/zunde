//! Whether a person agrees (step 6; invariant 9).
//!
//! A call that policy allows only with an approval waits as a [`Request`]
//! until the operator answers it or its time runs out. The rules:
//!
//! - **Silence is no.** A request that is not answered in time gives no
//!   consent, and an answer that arrives after its time counts for nothing.
//! - **An approval is for one exact call.** A request is opened from the
//!   call itself ([`Asked::about`]): the arguments the operator is shown and
//!   the operation the request is for are worked out from the same call.
//!   The consent it gives is tied to that operation.
//! - **An approval is used once.** [`Request::use_up`] takes the request
//!   itself, so after one consent there is no request left to give another.
//! - **A yes is to what the operator was shown.** A call that needs a
//!   person because its session was handed untrusted content gets nothing
//!   from a request that did not tell the operator so ([`Queue::ask`];
//!   invariant 17).
//!
//! - **The operator is not flooded.** One session can have only so many
//!   requests in the [`Queue`] at a time, and a no stands for as long as the
//!   request would have lived, so the same call cannot ask again at once.
//!
//! This module decides, from the requests and the time it is handed, where
//! each stands. The gateway does the waiting and reads the clock
//! (`gateway/src/approval_queue.rs`). Time here is [`SinceStart`], a clock
//! that cannot be set back. The queue is kept in memory only: after a
//! restart there are no requests and no approvals, which is silence.

use std::collections::BTreeMap;

use crate::content_gate::BecauseFlagged;
use crate::operation::{OperationKey, ToolCall};
use crate::policy::Consent;
use crate::session::{SessionId, Tenant};
use crate::time::SinceStart;
use crate::tool_contract::ToolName;

/// The name of one request for approval: 32 lowercase hexadecimal
/// characters, drawn at random. The operator answers a request by this
/// name, and the ledger keeps it with the intent the approval was used for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ApprovalId(String);

impl ApprovalId {
    pub fn new(id: &str) -> Option<ApprovalId> {
        let fits = id.len() == 32
            && id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        fits.then(|| ApprovalId(id.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The operator's answer to a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
}

/// Where a request stands at a given moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Not answered, and still in time.
    Waiting,
    /// The operator said yes, and the approval can still be used.
    Approved,
    /// The operator said no.
    Denied,
    /// Its time has run out. Whatever was or was not answered, it gives
    /// nothing from now on.
    TimeRanOut,
}

/// Why an answer was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAnswered {
    /// No request of that name is waiting: there never was one, it was
    /// used, or its time ran out.
    NoSuchRequest,
    /// The request's time had run out.
    TimeRanOut,
    /// The request already has its one answer.
    AlreadyAnswered,
}

/// What a request is asked for: the call, and why policy wants a person.
pub struct Asked<'a> {
    call: &'a ToolCall<'a>,
    why: &'a str,
    tells_of_the_flag: bool,
}

impl<'a> Asked<'a> {
    /// `why` and `because_flagged` are the two things policy's verdict says
    /// of a call that needs a person (`policy::Verdict::NeedsApproval`).
    pub fn about(
        call: &'a ToolCall<'a>,
        why: &'a str,
        because_flagged: BecauseFlagged,
    ) -> Asked<'a> {
        Asked {
            call,
            why,
            tells_of_the_flag: match because_flagged {
                BecauseFlagged::No => false,
                BecauseFlagged::Also | BecauseFlagged::Only => true,
            },
        }
    }

    /// The operation the request is for: the key of the call itself.
    pub fn operation(&self) -> OperationKey {
        self.call.operation()
    }
}

/// One request for approval, waiting in the approval queue.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub id: ApprovalId,
    pub operation: OperationKey,
    pub tenant: Tenant,
    /// The session whose call opened the request.
    pub asked_by: SessionId,
    pub tool: ToolName,
    /// The arguments in canonical form: exactly what would be sent.
    pub arguments: String,
    pub why: String,
    /// Whether `why` tells the operator that the session was handed
    /// untrusted content: the call that opened the request needed a person
    /// for that reason, alone or among others.
    pub tells_of_the_flag: bool,
    pub asked_at: SinceStart,
    /// From this moment on the request gives nothing.
    pub runs_out_at: SinceStart,
    answer: Option<Answer>,
}

impl Request {
    /// Opens a request that can be answered and used for `lifetime_millis`
    /// from `now`.
    pub fn open(id: ApprovalId, asked: &Asked, now: SinceStart, lifetime_millis: u64) -> Request {
        Request {
            id,
            operation: asked.operation(),
            tenant: asked.call.session.tenant.clone(),
            asked_by: asked.call.session.id.clone(),
            tool: asked.call.tool.clone(),
            arguments: asked.call.canonical_arguments.to_owned(),
            why: asked.why.to_owned(),
            tells_of_the_flag: asked.tells_of_the_flag,
            asked_at: now,
            runs_out_at: now.plus_millis(lifetime_millis),
            answer: None,
        }
    }

    pub fn standing(&self, now: SinceStart) -> Standing {
        if now >= self.runs_out_at {
            return Standing::TimeRanOut;
        }
        match self.answer {
            None => Standing::Waiting,
            Some(Answer::Yes) => Standing::Approved,
            Some(Answer::No) => Standing::Denied,
        }
    }

    /// Records the operator's answer. A request takes one answer, and only
    /// while it is in time.
    pub fn answer(&mut self, answer: Answer, now: SinceStart) -> Result<(), NotAnswered> {
        match self.standing(now) {
            Standing::Waiting => {
                self.answer = Some(answer);
                Ok(())
            }
            Standing::TimeRanOut => Err(NotAnswered::TimeRanOut),
            Standing::Approved | Standing::Denied => Err(NotAnswered::AlreadyAnswered),
        }
    }

    /// Turns an approved request into the consent for its operation. It
    /// takes the request, so one approval gives one consent. `None` unless
    /// the operator said yes and the request is still in time.
    pub fn use_up(self, now: SinceStart) -> Option<Consent> {
        match self.standing(now) {
            Standing::Approved => Some(Consent::after_approval(self.operation, self.id)),
            Standing::Waiting | Standing::Denied | Standing::TimeRanOut => None,
        }
    }
}

/// What [`Queue::ask`] found or did for a call that needs an approval.
#[derive(Debug, PartialEq, Eq)]
pub enum Asking {
    /// A request for this operation is in the queue: the one this call just
    /// opened (`opened_now`), or one an earlier call opened.
    Open {
        approval: ApprovalId,
        /// From this moment on the request gives nothing.
        runs_out_at: SinceStart,
        opened_now: bool,
    },
    /// The session already has as many requests in the queue as one session
    /// may. No request was opened.
    TooManyWaiting,
}

/// The approval queue: every request that is in time, at most one for an
/// operation.
#[derive(Debug)]
pub struct Queue {
    requests: BTreeMap<OperationKey, Request>,
    most_for_one_session: usize,
}

impl Queue {
    /// An empty queue in which one session may have `most_for_one_session`
    /// requests at a time.
    pub fn new(most_for_one_session: usize) -> Queue {
        Queue {
            requests: BTreeMap::new(),
            most_for_one_session,
        }
    }

    /// Removes every request whose time has run out. Every other function
    /// here that is given the time does this first, so a request out of
    /// time is never found, answered or used.
    fn drop_those_out_of_time(&mut self, now: SinceStart) {
        self.requests
            .retain(|_, request| request.standing(now) != Standing::TimeRanOut);
    }

    /// Finds the request for the call's operation, or opens one under the
    /// name `new_id` if there is none and the session may have one more.
    ///
    /// A request that does not tell of the flag is no request for a call
    /// that needs a person because its session is flagged. Such a request
    /// was opened before the session was flagged, or for another session.
    /// It is taken out of the queue, whether it still waits or was
    /// approved, and the call opens its own, which tells the operator of
    /// the flag. A no stands: nobody is asked again for what was denied.
    ///
    /// The request is taken out before the session's room for one more is
    /// looked at. A call whose session has no room opens nothing, and the
    /// request it took out is gone all the same: a limit that decision
    /// 0029 states.
    pub fn ask(
        &mut self,
        asked: &Asked,
        new_id: ApprovalId,
        now: SinceStart,
        lifetime_millis: u64,
    ) -> Asking {
        self.drop_those_out_of_time(now);
        let operation = asked.operation();
        let says_too_little = self.requests.get(&operation).is_some_and(|request| {
            asked.tells_of_the_flag
                && !request.tells_of_the_flag
                && request.standing(now) != Standing::Denied
        });
        if says_too_little {
            self.requests.remove(&operation);
        }
        if let Some(request) = self.requests.get(&operation) {
            return Asking::Open {
                approval: request.id.clone(),
                runs_out_at: request.runs_out_at,
                opened_now: false,
            };
        }
        let of_this_session = self
            .requests
            .values()
            .filter(|request| request.asked_by == asked.call.session.id)
            .count();
        if of_this_session >= self.most_for_one_session {
            return Asking::TooManyWaiting;
        }
        let request = Request::open(new_id.clone(), asked, now, lifetime_millis);
        let runs_out_at = request.runs_out_at;
        self.requests.insert(operation, request);
        Asking::Open {
            approval: new_id,
            runs_out_at,
            opened_now: true,
        }
    }

    /// Where the request for this operation stands. `None` if there is no
    /// request for it, which includes one whose time has run out.
    pub fn standing_of(&mut self, operation: &OperationKey, now: SinceStart) -> Option<Standing> {
        self.drop_those_out_of_time(now);
        self.requests
            .get(operation)
            .map(|request| request.standing(now))
    }

    /// Takes an approved request out of the queue and turns it into the
    /// consent for its operation. A request that is not approved stays
    /// where it is, and gives nothing.
    pub fn use_up(&mut self, operation: &OperationKey, now: SinceStart) -> Option<Consent> {
        if self.standing_of(operation, now)? != Standing::Approved {
            return None;
        }
        self.requests.remove(operation)?.use_up(now)
    }

    /// Records the operator's answer to the request of this name, and
    /// returns the request as it now stands.
    pub fn answer(
        &mut self,
        approval: &ApprovalId,
        answer: Answer,
        now: SinceStart,
    ) -> Result<&Request, NotAnswered> {
        self.drop_those_out_of_time(now);
        let request = self
            .requests
            .values_mut()
            .find(|request| request.id == *approval)
            .ok_or(NotAnswered::NoSuchRequest)?;
        request.answer(answer, now)?;
        Ok(request)
    }

    /// Removes every request a session opened, when the session is ended.
    pub fn drop_those_of(&mut self, session: &SessionId) {
        self.requests
            .retain(|_, request| request.asked_by != *session);
    }

    /// Every request in the queue, oldest first, for the operator.
    pub fn in_time(&mut self, now: SinceStart) -> Vec<&Request> {
        self.drop_those_out_of_time(now);
        let mut requests: Vec<&Request> = self.requests.values().collect();
        requests.sort_by(|one, other| (one.asked_at, &one.id).cmp(&(other.asked_at, &other.id)));
        requests
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::Scope;
    use crate::policy::PolicyName;
    use crate::session::Session;
    use crate::time::Timestamp;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(millis: u64) -> SinceStart {
        SinceStart::from_millis(millis)
    }

    /// Who asks in these tests: a session of tenant-a, and the tool.
    struct Caller {
        session: Session,
        tool: ToolName,
    }

    fn caller(id_character: &str) -> Result<Caller, &'static str> {
        Ok(Caller {
            session: Session {
                id: SessionId::new(&id_character.repeat(32)).ok_or("bad session id")?,
                tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
                policy: PolicyName::new("clerk").ok_or("bad policy name")?,
                expires_at: Timestamp::from_millis(0),
                ended: false,
                flagged: false,
            },
            tool: ToolName::new("pay_order").ok_or("bad tool name")?,
        })
    }

    impl Caller {
        /// This caller's call with these arguments. The tool is shared
        /// across its tenant here, so two sessions that make the same call
        /// ask for the same operation.
        fn call<'a>(&'a self, canonical_arguments: &'a str) -> ToolCall<'a> {
            ToolCall {
                scope: Scope::Tenant,
                session: &self.session,
                tool: &self.tool,
                canonical_arguments,
            }
        }
    }

    const ARGUMENTS: &str = r#"{"amount_minor":20000}"#;

    /// A request for the call with [`ARGUMENTS`], opened at 1,000, that
    /// lives for 500.
    fn request() -> Result<Request, &'static str> {
        let caller = caller("1")?;
        let call = caller.call(ARGUMENTS);
        let asked = Asked::about(&call, "amount_minor is above 10000", BecauseFlagged::No);
        let id = ApprovalId::new(&"a".repeat(32)).ok_or("bad approval id")?;
        Ok(Request::open(id, &asked, at(1_000), 500))
    }

    #[test]
    fn a_request_is_for_the_call_it_was_opened_from() -> TestResult {
        let caller = caller("1")?;
        let request = request()?;
        // The operation is the key of the very arguments the operator is shown.
        assert_eq!(request.arguments, ARGUMENTS);
        assert_eq!(request.operation, caller.call(ARGUMENTS).operation());
        assert_ne!(
            request.operation,
            caller.call(r#"{"amount_minor":20001}"#).operation()
        );
        assert_eq!(request.asked_by, caller.session.id);
        Ok(())
    }

    #[test]
    fn silence_is_no() -> TestResult {
        let waiting = request()?;
        assert_eq!(waiting.standing(at(1_000)), Standing::Waiting);
        assert_eq!(waiting.standing(at(1_499)), Standing::Waiting);
        assert_eq!(waiting.standing(at(1_500)), Standing::TimeRanOut);
        // Never answered: no consent, in time or after it.
        assert_eq!(request()?.use_up(at(1_200)), None);
        assert_eq!(request()?.use_up(at(9_999)), None);
        Ok(())
    }

    #[test]
    fn a_yes_in_time_gives_one_consent_for_that_operation() -> TestResult {
        let mut approved = request()?;
        assert_eq!(approved.answer(Answer::Yes, at(1_100)), Ok(()));
        assert_eq!(approved.standing(at(1_100)), Standing::Approved);
        let consent = approved.use_up(at(1_200)).ok_or("no consent")?;
        assert_eq!(
            consent.operation(),
            &caller("1")?.call(ARGUMENTS).operation()
        );
        assert_eq!(
            consent.into_approval().as_ref().map(ApprovalId::as_str),
            Some("a".repeat(32).as_str())
        );
        // `approved` was moved into `use_up`: there is no request left to
        // use a second time, and code that tried would not compile.
        Ok(())
    }

    #[test]
    fn an_answer_after_the_time_counts_for_nothing() -> TestResult {
        let mut late = request()?;
        assert_eq!(
            late.answer(Answer::Yes, at(1_500)),
            Err(NotAnswered::TimeRanOut)
        );
        assert_eq!(late.standing(at(1_500)), Standing::TimeRanOut);
        assert_eq!(late.use_up(at(1_500)), None);
        Ok(())
    }

    #[test]
    fn a_yes_that_is_not_used_in_time_is_lost() -> TestResult {
        let mut approved = request()?;
        assert_eq!(approved.answer(Answer::Yes, at(1_499)), Ok(()));
        assert_eq!(approved.standing(at(1_500)), Standing::TimeRanOut);
        assert_eq!(approved.use_up(at(1_500)), None);
        Ok(())
    }

    #[test]
    fn a_no_gives_no_consent_and_a_request_takes_one_answer() -> TestResult {
        let mut denied = request()?;
        assert_eq!(denied.answer(Answer::No, at(1_100)), Ok(()));
        assert_eq!(denied.standing(at(1_100)), Standing::Denied);
        // The answer cannot be changed afterwards, either way.
        assert_eq!(
            denied.answer(Answer::Yes, at(1_200)),
            Err(NotAnswered::AlreadyAnswered)
        );
        assert_eq!(denied.use_up(at(1_200)), None);

        let mut approved = request()?;
        assert_eq!(approved.answer(Answer::Yes, at(1_100)), Ok(()));
        assert_eq!(
            approved.answer(Answer::No, at(1_200)),
            Err(NotAnswered::AlreadyAnswered)
        );
        assert_eq!(approved.standing(at(1_200)), Standing::Approved);
        Ok(())
    }

    #[test]
    fn a_time_that_cannot_be_counted_runs_out_and_never_wraps_round() -> TestResult {
        // A lifetime so long that the end cannot be counted stays at the
        // far end of the clock. It does not come round to an early moment.
        let caller = caller("1")?;
        let call = caller.call("{}");
        let asked = Asked::about(&call, "", BecauseFlagged::No);
        let id = ApprovalId::new(&"b".repeat(32)).ok_or("bad approval id")?;
        let request = Request::open(id, &asked, at(u64::MAX - 10), 1_000);
        assert_eq!(request.runs_out_at, at(u64::MAX));
        assert_eq!(request.standing(at(u64::MAX - 1)), Standing::Waiting);
        assert_eq!(request.standing(at(u64::MAX)), Standing::TimeRanOut);
        Ok(())
    }

    /// The arguments of the call these tests number `operation`.
    fn arguments_of(operation: u8) -> String {
        format!(r#"{{"order":{operation}}}"#)
    }

    impl Caller {
        /// Asks for an approval of the call numbered `operation`, at `now`,
        /// with a lifetime of 500.
        fn ask(&self, queue: &mut Queue, operation: u8, now: u64) -> Result<Asking, &'static str> {
            let arguments = arguments_of(operation);
            let call = self.call(&arguments);
            let asked = Asked::about(&call, "", BecauseFlagged::No);
            Ok(queue.ask(&asked, id_of(operation)?, at(now), 500))
        }

        /// The same call, asked for because this caller's session is
        /// flagged: alone, or among other reasons.
        fn ask_as_flagged(
            &self,
            queue: &mut Queue,
            operation: u8,
            new_id: u8,
            now: u64,
        ) -> Result<Asking, &'static str> {
            let arguments = arguments_of(operation);
            let call = self.call(&arguments);
            let asked = Asked::about(&call, "", BecauseFlagged::Also);
            Ok(queue.ask(&asked, id_of(new_id)?, at(now), 500))
        }
    }

    fn id_of(operation: u8) -> Result<ApprovalId, &'static str> {
        ApprovalId::new(&format!("{operation:02x}").repeat(16)).ok_or("bad id")
    }

    /// The key of the call numbered `operation`, whichever session of the
    /// tenant makes it.
    fn key(operation: u8) -> Result<OperationKey, &'static str> {
        Ok(caller("9")?.call(&arguments_of(operation)).operation())
    }

    #[test]
    fn a_yes_that_was_not_told_of_the_flag_gives_a_flagged_sessions_call_nothing() -> TestResult {
        let mut queue = Queue::new(16);
        let caller = caller("1")?;
        let opened = |approval: u8, now: u64| -> Result<Asking, &'static str> {
            Ok(Asking::Open {
                approval: id_of(approval)?,
                runs_out_at: at(now.saturating_add(500)),
                opened_now: true,
            })
        };

        // A request opened before the flag, and approved. The call made
        // again after the flag does not find it: it opens its own, and the
        // yes is gone with the old request.
        assert_eq!(caller.ask(&mut queue, 1, 1_000)?, opened(1, 1_000)?);
        assert!(queue.answer(&id_of(1)?, Answer::Yes, at(1_010)).is_ok());
        assert_eq!(
            caller.ask_as_flagged(&mut queue, 1, 11, 1_020)?,
            opened(11, 1_020)?
        );
        assert_eq!(
            queue.standing_of(&key(1)?, at(1_030)),
            Some(Standing::Waiting)
        );
        assert_eq!(queue.use_up(&key(1)?, at(1_030)), None);
        assert_eq!(
            queue.answer(&id_of(1)?, Answer::Yes, at(1_030)).err(),
            Some(NotAnswered::NoSuchRequest)
        );
        // The request that tells of the flag is found by every later call
        // for the operation, flagged or not, and its yes is used once.
        assert!(queue.answer(&id_of(11)?, Answer::Yes, at(1_040)).is_ok());
        for found in [
            caller.ask_as_flagged(&mut queue, 1, 12, 1_050)?,
            caller.ask(&mut queue, 1, 1_050)?,
        ] {
            assert_eq!(
                found,
                Asking::Open {
                    approval: id_of(11)?,
                    runs_out_at: at(1_520),
                    opened_now: false
                }
            );
        }
        assert!(queue.use_up(&key(1)?, at(1_060)).is_some());

        // One that still waits is taken out the same way.
        assert_eq!(caller.ask(&mut queue, 2, 2_000)?, opened(2, 2_000)?);
        assert_eq!(
            caller.ask_as_flagged(&mut queue, 2, 21, 2_010)?,
            opened(21, 2_010)?
        );
        assert_eq!(
            queue.answer(&id_of(2)?, Answer::Yes, at(2_020)).err(),
            Some(NotAnswered::NoSuchRequest)
        );

        // A no stands, flag or no flag: nobody is asked again.
        assert_eq!(caller.ask(&mut queue, 3, 3_000)?, opened(3, 3_000)?);
        assert!(queue.answer(&id_of(3)?, Answer::No, at(3_010)).is_ok());
        assert_eq!(
            caller.ask_as_flagged(&mut queue, 3, 31, 3_020)?,
            Asking::Open {
                approval: id_of(3)?,
                runs_out_at: at(3_500),
                opened_now: false
            }
        );
        assert_eq!(
            queue.standing_of(&key(3)?, at(3_030)),
            Some(Standing::Denied)
        );

        // The request taken out no longer counts against its session.
        let mut small = Queue::new(1);
        assert_eq!(caller.ask(&mut small, 4, 4_000)?, opened(4, 4_000)?);
        assert_eq!(
            caller.ask_as_flagged(&mut small, 4, 41, 4_010)?,
            opened(41, 4_010)?
        );
        Ok(())
    }

    #[test]
    fn the_queue_holds_one_request_for_an_operation() -> TestResult {
        let mut queue = Queue::new(16);
        let caller = caller("1")?;
        assert_eq!(
            caller.ask(&mut queue, 1, 1_000)?,
            Asking::Open {
                approval: id_of(1)?,
                runs_out_at: at(1_500),
                opened_now: true
            }
        );
        // Asked again, by this session or another, the same request is found.
        let other = self::caller("2")?;
        for again in [&caller, &other] {
            assert_eq!(
                again.ask(&mut queue, 1, 1_100)?,
                Asking::Open {
                    approval: id_of(1)?,
                    runs_out_at: at(1_500),
                    opened_now: false
                }
            );
        }
        assert_eq!(queue.in_time(at(1_100)).len(), 1);
        Ok(())
    }

    #[test]
    fn an_approval_in_the_queue_is_used_once_and_only_for_its_operation() -> TestResult {
        let mut queue = Queue::new(16);
        let caller = caller("1")?;
        caller.ask(&mut queue, 1, 1_000)?;
        caller.ask(&mut queue, 2, 1_000)?;
        // Not answered yet: nothing to use.
        assert_eq!(queue.use_up(&key(1)?, at(1_050)), None);
        assert!(queue.answer(&id_of(1)?, Answer::Yes, at(1_100)).is_ok());

        // The other operation was not approved.
        assert_eq!(queue.use_up(&key(2)?, at(1_200)), None);
        let consent = queue.use_up(&key(1)?, at(1_200)).ok_or("no consent")?;
        assert_eq!(consent.operation(), &key(1)?);
        // Used: it is gone, and cannot be used or answered again.
        assert_eq!(queue.use_up(&key(1)?, at(1_200)), None);
        assert_eq!(queue.standing_of(&key(1)?, at(1_200)), None);
        assert_eq!(
            queue.answer(&id_of(1)?, Answer::Yes, at(1_200)).err(),
            Some(NotAnswered::NoSuchRequest)
        );
        // The same call would have to ask, and be approved, afresh.
        assert!(matches!(
            caller.ask(&mut queue, 1, 1_200)?,
            Asking::Open {
                opened_now: true,
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn a_request_out_of_time_is_gone_whatever_was_answered() -> TestResult {
        let mut queue = Queue::new(16);
        let caller = caller("1")?;
        caller.ask(&mut queue, 1, 1_000)?;
        caller.ask(&mut queue, 2, 1_000)?;
        assert!(queue.answer(&id_of(2)?, Answer::Yes, at(1_499)).is_ok());

        // At 1,500 both have run out: the unanswered one cannot be
        // answered, and the approved one cannot be used.
        assert_eq!(
            queue.answer(&id_of(1)?, Answer::Yes, at(1_500)).err(),
            Some(NotAnswered::NoSuchRequest)
        );
        assert_eq!(queue.use_up(&key(2)?, at(1_500)), None);
        assert!(queue.in_time(at(1_500)).is_empty());
        Ok(())
    }

    #[test]
    fn a_no_stands_until_the_request_runs_out() -> TestResult {
        let mut queue = Queue::new(16);
        let caller = caller("1")?;
        caller.ask(&mut queue, 1, 1_000)?;
        assert!(queue.answer(&id_of(1)?, Answer::No, at(1_100)).is_ok());
        // The same call asked again is still denied; the operator is not
        // asked a second time.
        assert_eq!(
            caller.ask(&mut queue, 1, 1_200)?,
            Asking::Open {
                approval: id_of(1)?,
                runs_out_at: at(1_500),
                opened_now: false
            }
        );
        assert_eq!(
            queue.standing_of(&key(1)?, at(1_200)),
            Some(Standing::Denied)
        );
        assert_eq!(queue.use_up(&key(1)?, at(1_200)), None);
        // Once the request has run out, the call may ask afresh.
        assert!(matches!(
            caller.ask(&mut queue, 1, 1_500)?,
            Asking::Open {
                opened_now: true,
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn one_session_can_have_only_so_many_requests_in_the_queue() -> TestResult {
        let mut queue = Queue::new(2);
        let greedy = caller("1")?;
        let other = caller("2")?;
        greedy.ask(&mut queue, 1, 1_000)?;
        greedy.ask(&mut queue, 2, 1_000)?;
        assert_eq!(greedy.ask(&mut queue, 3, 1_000)?, Asking::TooManyWaiting);
        assert_eq!(queue.in_time(at(1_000)).len(), 2);
        // Another session is not held back by the first one's requests.
        assert!(matches!(
            other.ask(&mut queue, 4, 1_000)?,
            Asking::Open {
                opened_now: true,
                ..
            }
        ));
        // An answer does not make room: the request is still in the queue.
        assert!(queue.answer(&id_of(1)?, Answer::No, at(1_010)).is_ok());
        assert_eq!(greedy.ask(&mut queue, 3, 1_020)?, Asking::TooManyWaiting);
        // Time does.
        assert!(matches!(
            greedy.ask(&mut queue, 3, 1_500)?,
            Asking::Open {
                opened_now: true,
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn ending_a_session_removes_the_requests_it_opened() -> TestResult {
        let mut queue = Queue::new(16);
        let ended = caller("1")?;
        let other = caller("2")?;
        ended.ask(&mut queue, 1, 1_000)?;
        ended.ask(&mut queue, 2, 1_000)?;
        other.ask(&mut queue, 3, 1_000)?;
        assert!(queue.answer(&id_of(1)?, Answer::Yes, at(1_010)).is_ok());

        queue.drop_those_of(&ended.session.id);
        // Even the approval already given is gone with the session.
        assert_eq!(queue.use_up(&key(1)?, at(1_020)), None);
        let left = queue.in_time(at(1_020));
        assert_eq!(left.len(), 1);
        assert_eq!(left.first().map(|request| &request.id), Some(&id_of(3)?));
        Ok(())
    }

    #[test]
    fn the_operator_sees_the_oldest_request_first() -> TestResult {
        let mut queue = Queue::new(16);
        let caller = caller("1")?;
        caller.ask(&mut queue, 9, 1_000)?;
        caller.ask(&mut queue, 1, 1_001)?;
        let order: Vec<&ApprovalId> = queue
            .in_time(at(1_002))
            .into_iter()
            .map(|request| &request.id)
            .collect();
        assert_eq!(order, [&id_of(9)?, &id_of(1)?]);
        Ok(())
    }

    #[test]
    fn an_approval_id_has_one_shape() {
        assert!(ApprovalId::new(&"0".repeat(32)).is_some());
        assert!(ApprovalId::new(&"0".repeat(31)).is_none());
        assert!(ApprovalId::new(&"A".repeat(32)).is_none());
        assert!(ApprovalId::new("").is_none());
    }
}
