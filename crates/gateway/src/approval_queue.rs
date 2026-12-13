//! The approval queue as the running gateway holds it (step 6; invariant 9).
//!
//! The rules are `core`'s (`core/src/approval.rs`). This module adds what
//! `core` may not do: it reads the clock, draws the random name of a new
//! request, and lets a call wait for the operator's answer.
//!
//! The queue is kept in memory only. A gateway that restarts has no
//! requests and no approvals: silence is no.
//!
//! Two kinds of caller use it. A tool call waits here
//! ([`ApprovalQueue::wait_for_consent`]). The operator answers, lists and
//! removes requests, and each of those functions asks for the proof that
//! only the operator door can make (invariant 3).

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

use platform_core::approval::{Answer, ApprovalId, Asked, Asking, NotAnswered, Queue, Standing};
use platform_core::hex;
use platform_core::json::Json;
use platform_core::operation::OperationKey;
use platform_core::policy::Consent;
use platform_core::session::{SessionId, Tenant};
use platform_core::tool_contract::ToolName;

use crate::clock;
use crate::operator_door::AtTheOperatorDoor;
use crate::random;

/// The most requests one session can have in the queue at a time. One more
/// is not opened, and the call that needed it is held.
const MOST_FOR_ONE_SESSION: usize = 16;

pub struct ApprovalQueue {
    queue: Mutex<Queue>,
    /// Told whenever a request is answered or removed.
    something_changed: Condvar,
    /// How long one call waits for an answer before it ends as held.
    wait: Duration,
    /// How long a request can be answered and used.
    lifetime: Duration,
}

/// What a call that needs an approval ends up with.
pub enum Waited {
    /// The operator approved this operation, and the approval is now used up.
    Agreed(Consent),
    DeniedByOperator,
    /// No answer yet. The request stays open, and the same call made again
    /// finds it.
    StillWaiting,
    /// The request's time ran out with no answer that could be used.
    NoApprovalInTime,
    /// The session has as many requests in the queue as it may.
    TooManyWaiting,
    /// The session ran out or was ended. It opens no request, the requests
    /// it had are gone, and it uses up no approval.
    SessionEnded,
    /// The queue or the store could not be used, or no random name could
    /// be drawn.
    CouldNotCheck,
}

/// Who and what a request that was just answered was about, for the event.
pub struct Answered {
    pub operation: OperationKey,
    pub tenant: Tenant,
    pub session: SessionId,
    pub tool: ToolName,
}

impl ApprovalQueue {
    pub fn new(wait: Duration, lifetime: Duration) -> ApprovalQueue {
        ApprovalQueue {
            queue: Mutex::new(Queue::new(MOST_FOR_ONE_SESSION)),
            something_changed: Condvar::new(),
            wait,
            lifetime,
        }
    }

    /// How long a request can be answered and used, in milliseconds.
    pub fn lifetime_ms(&self) -> u64 {
        millis(self.lifetime)
    }

    /// The longest one call waits here.
    pub fn wait(&self) -> Duration {
        self.wait
    }

    fn locked(&self) -> Option<MutexGuard<'_, Queue>> {
        let locked = self.queue.lock().ok();
        if locked.is_none() {
            eprintln!(
                "gateway: the approval queue is unusable after an earlier fault in this process"
            );
        }
        locked
    }

    /// Finds or opens the request for a call that needs an approval, and
    /// waits for the operator's answer, for at most this queue's wait.
    /// `still_running` says whether the calling session may still act, or
    /// `None` if that cannot be found out. `opened` is told the name of a
    /// request this call opened.
    ///
    /// Only [`Waited::Agreed`] lets the call go on, and it carries the one
    /// consent the approval gives.
    pub fn wait_for_consent(
        &self,
        asked: &Asked,
        still_running: impl Fn() -> Option<bool>,
        opened: impl FnOnce(&ApprovalId),
    ) -> Waited {
        let Some(new_id) = random::bytes::<16>()
            .ok()
            .and_then(|bytes| ApprovalId::new(&hex::encode(&bytes)))
        else {
            eprintln!("gateway: no random name could be drawn for a request for approval");
            return Waited::CouldNotCheck;
        };
        let Some(mut queue) = self.locked() else {
            return Waited::CouldNotCheck;
        };
        // The session is looked at with the queue in hand. The operator
        // door ends a session in the store first and removes its requests
        // from this queue afterwards. So either this sees the session
        // ended and opens nothing, or the request it opens is in the queue
        // before the session's requests are removed, and goes with them.
        // The call may have waited a long time for its turn to get here.
        //
        // The order is always the queue first and the store second. No
        // code takes the queue while it holds the store.
        match still_running() {
            Some(true) => {}
            Some(false) => return Waited::SessionEnded,
            None => return Waited::CouldNotCheck,
        }
        let operation = asked.operation();
        let arrived = clock::since_start();
        let give_up_at = arrived.plus_millis(millis(self.wait));
        let runs_out_at = match queue.ask(asked, new_id, arrived, millis(self.lifetime)) {
            Asking::TooManyWaiting => return Waited::TooManyWaiting,
            Asking::Open {
                approval,
                runs_out_at,
                opened_now,
            } => {
                // Told with the queue in hand: whatever is written about
                // a new request is written before the operator can find
                // the request and answer it.
                if opened_now {
                    opened(&approval);
                }
                runs_out_at
            }
        };

        loop {
            let now = clock::since_start();
            match queue.standing_of(&operation, now) {
                // The session is looked at before the approval is used up.
                // A call whose session has ended or run out would be refused
                // at step 7 anyway, and with a tool shared across its tenant
                // another session may be waiting for this same yes: it is
                // left for that session.
                Some(Standing::Approved) => {
                    return match still_running() {
                        Some(true) => match queue.use_up(&operation, now) {
                            Some(consent) => Waited::Agreed(consent),
                            None => Waited::NoApprovalInTime,
                        },
                        Some(false) => Waited::SessionEnded,
                        None => Waited::CouldNotCheck,
                    };
                }
                Some(Standing::Denied) => return Waited::DeniedByOperator,
                // No request any more. Its time ran out, or the session
                // that opened it was ended; if that is this call's own
                // session, the call is told so.
                Some(Standing::TimeRanOut) | None => {
                    return match still_running() {
                        Some(true) => Waited::NoApprovalInTime,
                        Some(false) => Waited::SessionEnded,
                        None => Waited::CouldNotCheck,
                    };
                }
                Some(Standing::Waiting) => {}
            }
            let left = now
                .millis_until(give_up_at)
                .min(now.millis_until(runs_out_at));
            if now >= give_up_at {
                return Waited::StillWaiting;
            }
            // Sleeps until something changes, the request runs out or this
            // call's wait ends, whichever is first; then looks again.
            let Ok((woken, _)) = self
                .something_changed
                .wait_timeout(queue, Duration::from_millis(left.max(1)))
            else {
                return Waited::CouldNotCheck;
            };
            queue = woken;
        }
    }

    /// Records the operator's answer to a request, and wakes the call that
    /// waits for it. `None` if the queue cannot be used. `answered` is told
    /// who and what an answer that was recorded was about.
    pub fn answer(
        &self,
        _asked_for: &AtTheOperatorDoor,
        approval: &ApprovalId,
        answer: Answer,
        answered: impl FnOnce(&Answered),
    ) -> Option<Result<(), NotAnswered>> {
        let mut queue = self.locked()?;
        let recorded = queue
            .answer(approval, answer, clock::since_start())
            .map(|request| Answered {
                operation: request.operation,
                tenant: request.tenant.clone(),
                session: request.asked_by.clone(),
                tool: request.tool.clone(),
            });
        // Told with the queue in hand, as the opening of a request is: a
        // call that waits for this answer cannot go on until the queue is
        // let go, so whatever is written about the answer is written
        // before anything the call does with it.
        if let Ok(about) = &recorded {
            answered(about);
        }
        self.something_changed.notify_all();
        Some(recorded.map(|_| ()))
    }

    /// Removes the requests a session opened, when the operator ends it,
    /// and wakes the calls that wait for them. `None` if the queue cannot
    /// be used.
    pub fn drop_those_of(&self, _asked_for: &AtTheOperatorDoor, session: &SessionId) -> Option<()> {
        let mut queue = self.locked()?;
        queue.drop_those_of(session);
        self.something_changed.notify_all();
        Some(())
    }

    /// Every request in the queue, oldest first, as the operator is shown
    /// them. `None` if the queue cannot be used.
    pub fn shown_to_the_operator(&self, _asked_for: &AtTheOperatorDoor) -> Option<Vec<Json>> {
        let mut queue = self.locked()?;
        let now = clock::since_start();
        let shown = queue
            .in_time(now)
            .into_iter()
            .map(|request| {
                let standing = match request.standing(now) {
                    Standing::Waiting => "waiting",
                    Standing::Approved => "approved",
                    Standing::Denied => "denied",
                    Standing::TimeRanOut => "out_of_time",
                };
                Json::object([
                    ("approval", Json::string(request.id.as_str())),
                    ("standing", Json::string(standing)),
                    ("tenant", Json::string(request.tenant.as_str())),
                    ("session", Json::string(request.asked_by.as_str())),
                    ("tool", Json::string(request.tool.as_str())),
                    ("arguments", Json::string(&request.arguments)),
                    ("why", Json::string(&request.why)),
                    ("operation", Json::String(request.operation.to_hex())),
                    (
                        "runs_out_in_ms",
                        Json::Integer(
                            i64::try_from(now.millis_until(request.runs_out_at))
                                .unwrap_or(i64::MAX),
                        ),
                    ),
                ])
            })
            .collect();
        Some(shown)
    }
}

/// A length of time in whole milliseconds. One too long to count is the
/// longest there is.
fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use platform_core::content_gate::BecauseFlagged;
    use platform_core::operation::{Scope, ToolCall};
    use platform_core::policy::PolicyName;
    use platform_core::session::Session;
    use platform_core::time::Timestamp;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The queue counts time in whole milliseconds. A wait that is worked
    /// out from two such counts can end up to one millisecond before its
    /// time, so a test that requires a call to have waited allows for that
    /// one. Run beside the other tests here, the two that required the
    /// full time failed in 9 of 300 runs.
    const THE_CLOCKS_STEP: Duration = Duration::from_millis(1);

    struct Caller {
        session: Session,
        tool: ToolName,
    }

    fn caller() -> Result<Caller, &'static str> {
        Ok(Caller {
            session: Session {
                id: SessionId::new(&"1".repeat(32)).ok_or("bad session id")?,
                tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
                policy: PolicyName::new("clerk").ok_or("bad policy name")?,
                expires_at: Timestamp::from_millis(0),
                ended: false,
                flagged: false,
            },
            tool: ToolName::new("pay_order").ok_or("bad tool name")?,
        })
    }

    /// Makes the caller's call numbered `operation` wait for consent, as a
    /// call of a session that is running or not.
    fn wait_as(
        queue: &ApprovalQueue,
        caller: &Caller,
        operation: u8,
        still_running: Option<bool>,
        opened: impl FnOnce(&ApprovalId),
    ) -> Waited {
        let arguments = format!(r#"{{"amount_minor":20000,"order":{operation}}}"#);
        let call = ToolCall {
            scope: Scope::Session,
            session: &caller.session,
            tool: &caller.tool,
            canonical_arguments: &arguments,
        };
        let asked = Asked::about(&call, "amount_minor is above 10000", BecauseFlagged::No);
        queue.wait_for_consent(&asked, || still_running, opened)
    }

    fn wait(queue: &ApprovalQueue, caller: &Caller, operation: u8) -> Waited {
        wait_as(queue, caller, operation, Some(true), |_| {})
    }

    fn queue(wait_ms: u64, lifetime_ms: u64) -> Arc<ApprovalQueue> {
        Arc::new(ApprovalQueue::new(
            Duration::from_millis(wait_ms),
            Duration::from_millis(lifetime_ms),
        ))
    }

    fn how_many(queue: &ApprovalQueue) -> Option<usize> {
        queue
            .shown_to_the_operator(&AtTheOperatorDoor::in_a_test())
            .map(|shown| shown.len())
    }

    /// The name of the one request in the queue.
    fn the_one_request(queue: &ApprovalQueue) -> Result<ApprovalId, &'static str> {
        let shown = queue
            .shown_to_the_operator(&AtTheOperatorDoor::in_a_test())
            .ok_or("the queue is unusable")?;
        let [only] = shown.as_slice() else {
            return Err("expected one request in the queue");
        };
        only.as_object()
            .and_then(|request| request.get("approval"))
            .and_then(Json::as_str)
            .and_then(ApprovalId::new)
            .ok_or("the request has no name")
    }

    /// Answers the one request as soon as it appears, from another thread.
    fn answer_when_asked(
        queue: &Arc<ApprovalQueue>,
        answer: Answer,
    ) -> std::thread::JoinHandle<Result<(), String>> {
        let queue = Arc::clone(queue);
        std::thread::spawn(move || {
            for _ in 0..2_000 {
                if let Ok(approval) = the_one_request(&queue) {
                    let door = AtTheOperatorDoor::in_a_test();
                    return match queue.answer(&door, &approval, answer, |_| {}) {
                        Some(Ok(())) => Ok(()),
                        other => Err(format!("not answered: {:?}", other.map(|done| done.err()))),
                    };
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err("no request appeared".to_owned())
        })
    }

    #[test]
    fn with_no_answer_the_call_ends_as_still_waiting() -> TestResult {
        let caller = caller()?;
        let queue = queue(30, 600_000);
        let began = Instant::now();
        let mut opened = 0;
        assert!(matches!(
            wait_as(&queue, &caller, 1, Some(true), |_| opened += 1),
            Waited::StillWaiting
        ));
        assert!(began.elapsed() + THE_CLOCKS_STEP >= Duration::from_millis(30));
        // The same call again finds the request that is already open.
        assert!(matches!(
            wait_as(&queue, &caller, 1, Some(true), |_| opened += 1),
            Waited::StillWaiting
        ));
        assert_eq!(opened, 1);
        assert_eq!(how_many(&queue), Some(1));
        Ok(())
    }

    #[test]
    fn a_request_that_runs_out_while_the_call_waits_ends_it_and_is_gone() -> TestResult {
        let caller = caller()?;
        // The call would wait a minute. Its request lives for a tenth of a
        // second, and that is what ends the wait.
        let queue = queue(60_000, 100);
        let began = Instant::now();
        assert!(matches!(wait(&queue, &caller, 1), Waited::NoApprovalInTime));
        assert!(began.elapsed() + THE_CLOCKS_STEP >= Duration::from_millis(100));
        assert!(began.elapsed() < Duration::from_millis(30_000));
        assert_eq!(how_many(&queue), Some(0));
        Ok(())
    }

    #[test]
    fn what_is_written_about_an_answer_is_written_before_the_call_goes_on() -> TestResult {
        use std::sync::atomic::{AtomicBool, Ordering};

        let caller = caller()?;
        let queue = queue(60_000, 600_000);
        let written = Arc::new(AtomicBool::new(false));
        let operator = {
            let (queue, written) = (Arc::clone(&queue), Arc::clone(&written));
            std::thread::spawn(move || {
                for _ in 0..2_000 {
                    if let Ok(approval) = the_one_request(&queue) {
                        let door = AtTheOperatorDoor::in_a_test();
                        // Writing takes a while, as a write to a disk does.
                        return queue
                            .answer(&door, &approval, Answer::Yes, |_| {
                                std::thread::sleep(Duration::from_millis(200));
                                written.store(true, Ordering::SeqCst);
                            })
                            .is_some_and(|answered| answered.is_ok());
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                false
            })
        };
        let waited = wait(&queue, &caller, 1);
        // The moment the call has its consent, the writing is done.
        let written_first = written.load(Ordering::SeqCst);
        assert!(matches!(waited, Waited::Agreed(_)));
        assert!(
            written_first,
            "the call went on before the answer was written"
        );
        assert!(
            operator
                .join()
                .map_err(|_| "the operator's thread failed")?
        );

        // An answer that is not recorded writes nothing.
        let approval = ApprovalId::new(&"0".repeat(32)).ok_or("bad name")?;
        let mut told = false;
        let door = AtTheOperatorDoor::in_a_test();
        assert!(matches!(
            queue.answer(&door, &approval, Answer::Yes, |_| told = true),
            Some(Err(NotAnswered::NoSuchRequest))
        ));
        assert!(!told);
        Ok(())
    }

    #[test]
    fn a_yes_wakes_the_waiting_call_and_is_used_once() -> TestResult {
        let caller = caller()?;
        // The call would wait a minute, so only being woken ends it sooner.
        let queue = queue(60_000, 600_000);
        let operator = answer_when_asked(&queue, Answer::Yes);
        let began = Instant::now();
        let waited = wait(&queue, &caller, 1);
        operator
            .join()
            .map_err(|_| "the operator's thread failed")??;
        assert!(matches!(waited, Waited::Agreed(_)));
        assert!(began.elapsed() < Duration::from_millis(30_000));

        // The approval is gone. The same call asks afresh, and is not agreed.
        let queue = Arc::new(ApprovalQueue {
            wait: Duration::from_millis(20),
            ..Arc::try_unwrap(queue).map_err(|_| "the queue is shared")?
        });
        assert!(matches!(wait(&queue, &caller, 1), Waited::StillWaiting));
        Ok(())
    }

    #[test]
    fn a_no_wakes_the_waiting_call_and_stands_for_the_next_one() -> TestResult {
        let caller = caller()?;
        let queue = queue(60_000, 600_000);
        let operator = answer_when_asked(&queue, Answer::No);
        let began = Instant::now();
        let waited = wait(&queue, &caller, 1);
        operator
            .join()
            .map_err(|_| "the operator's thread failed")??;
        assert!(matches!(waited, Waited::DeniedByOperator));
        assert!(began.elapsed() < Duration::from_millis(30_000));

        // One answer only.
        let approval = the_one_request(&queue)?;
        assert!(matches!(
            queue.answer(
                &AtTheOperatorDoor::in_a_test(),
                &approval,
                Answer::Yes,
                |_| {}
            ),
            Some(Err(NotAnswered::AlreadyAnswered))
        ));
        // The no stands: the same call is denied at once, again and again.
        for _ in 0..2 {
            assert!(matches!(wait(&queue, &caller, 1), Waited::DeniedByOperator));
        }
        // A no to one operation says nothing about another.
        let queue = Arc::new(ApprovalQueue {
            wait: Duration::from_millis(20),
            ..Arc::try_unwrap(queue).map_err(|_| "the queue is shared")?
        });
        assert!(matches!(wait(&queue, &caller, 2), Waited::StillWaiting));
        Ok(())
    }

    #[test]
    fn a_seventeenth_request_of_one_session_is_not_opened() -> TestResult {
        let caller = caller()?;
        let queue = queue(1, 600_000);
        for operation in 1..=16 {
            assert!(matches!(
                wait(&queue, &caller, operation),
                Waited::StillWaiting
            ));
        }
        assert!(matches!(wait(&queue, &caller, 17), Waited::TooManyWaiting));
        assert_eq!(how_many(&queue), Some(16));
        Ok(())
    }

    #[test]
    fn a_session_that_is_not_running_opens_no_request() -> TestResult {
        let caller = caller()?;
        let queue = queue(1, 600_000);
        let mut opened = 0;
        assert!(matches!(
            wait_as(&queue, &caller, 1, Some(false), |_| opened += 1),
            Waited::SessionEnded
        ));
        // And if nobody can say whether it is running, none either.
        assert!(matches!(
            wait_as(&queue, &caller, 1, None, |_| opened += 1),
            Waited::CouldNotCheck
        ));
        assert_eq!(opened, 0);
        assert_eq!(how_many(&queue), Some(0));
        Ok(())
    }

    #[test]
    fn ending_a_session_removes_its_requests_and_wakes_its_waiting_call() -> TestResult {
        let caller = caller()?;
        let queue = queue(60_000, 600_000);
        // The operator's part, from another thread: once the request is
        // there, the session is ended and its requests are removed.
        let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let operator = {
            let (queue, ended) = (Arc::clone(&queue), Arc::clone(&ended));
            let session = caller.session.id.clone();
            std::thread::spawn(move || -> Result<(), String> {
                for _ in 0..2_000 {
                    if the_one_request(&queue).is_ok() {
                        ended.store(true, std::sync::atomic::Ordering::SeqCst);
                        return queue
                            .drop_those_of(&AtTheOperatorDoor::in_a_test(), &session)
                            .ok_or_else(|| "the queue is unusable".to_owned());
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err("no request appeared".to_owned())
            })
        };
        let began = Instant::now();
        let arguments = r#"{"amount_minor":20000}"#;
        let call = ToolCall {
            scope: Scope::Session,
            session: &caller.session,
            tool: &caller.tool,
            canonical_arguments: arguments,
        };
        let waited = queue.wait_for_consent(
            &Asked::about(&call, "amount_minor is above 10000", BecauseFlagged::No),
            || Some(!ended.load(std::sync::atomic::Ordering::SeqCst)),
            |_| {},
        );
        operator
            .join()
            .map_err(|_| "the operator's thread failed")??;
        assert!(matches!(waited, Waited::SessionEnded));
        assert!(began.elapsed() < Duration::from_millis(30_000));
        assert_eq!(how_many(&queue), Some(0));
        Ok(())
    }
}
