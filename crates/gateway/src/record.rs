//! The gateway's part in the record: it is the record's only writer.
//!
//! - [`write`] adds one event of the gateway's own.
//! - [`count_one_not_written`] notes an event that the store was to write
//!   in one step with something else, and could not.
//! - [`count_rejection`] and [`write_rejections`] turn the requests that
//!   were no session's tool call and no session's model call into one
//!   count a second for each reason.
//! - [`stamped`] reads an event that another source handed in at the
//!   operator door, and adds what only the gateway may say of it.
//! - [`check`] checks the whole stored record, as the gateway does before
//!   it serves.
//!
//! Nothing is enforced from the record. An event that reports a ledger
//! entry is written by the store, together with the entry
//! (`docs/decisions/0024`). An event written here that cannot be written
//! changes nothing about the call it tells of: it is counted, and the next
//! event that is written says how many were not.

use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use platform_core::json::Json;
use platform_core::record::{
    Event, GatewayEvent, Head, RecordCheck, Rejection, Said, Source, StoredEvent,
};
use platform_core::session::Session;
use platform_core::time::Timestamp;
use platform_store_sqlite::Store;

use crate::clock;
use crate::gateway::Gateway;

/// What the gateway still has to say and has not written yet.
#[derive(Default)]
pub struct Pending {
    /// Events of the gateway's own that could not be written since the last
    /// one that was.
    not_recorded: AtomicU64,
    /// Rejected requests not yet written as a count: for each reason, how
    /// many, and when the first of them came.
    rejected: Mutex<BTreeMap<Rejection, (u64, Timestamp)>>,
}

/// Adds one event of the gateway's own to the record. Returns whether it
/// was written. One that was not is counted, and the next one that is
/// written says the count.
pub fn write(gateway: &Gateway, what: GatewayEvent) -> bool {
    write_or_count(gateway, what, 1)
}

/// Counts one event that the store was to write in one step with
/// something else, and that was not written: the event that tells of a
/// model call's end, when the call could not be counted. The next event of
/// the gateway's own that is written says that one is missing.
pub fn count_one_not_written(gateway: &Gateway) {
    gateway.pending.not_recorded.fetch_add(1, Ordering::SeqCst);
}

/// Adds one event of the gateway's own to the record. If it cannot be
/// written, `lost` is added to the count of events not written: 1 for an
/// event that is then gone, 0 for one whose content the caller keeps and
/// writes again.
fn write_or_count(gateway: &Gateway, what: GatewayEvent, lost: u64) -> bool {
    // The count of events not written is taken, and put back, with this
    // event added, if this event cannot be written either.
    let not_recorded_before = gateway.pending.not_recorded.swap(0, Ordering::SeqCst);
    let written = clock::now().is_some_and(|at| {
        let event = Event {
            at,
            said: Said::ByTheGateway {
                not_recorded_before,
                what,
            },
        };
        gateway.with_store(|store| store.record(&event)).is_some()
    });
    if !written {
        gateway
            .pending
            .not_recorded
            .fetch_add(not_recorded_before.saturating_add(lost), Ordering::SeqCst);
        eprintln!("gateway: an event could not be written to the record");
    }
    written
}

/// Counts one request that was rejected before it could be a tool call
/// or a model call. The count is written by [`write_rejections`].
///
/// Anyone who can reach the agent door or the model door can send such
/// requests as fast as they like, with no session token. Were each one an
/// event, they could fill the disk.
///
/// A request is not counted while the clock cannot be read. The gateway
/// then rejects every request and can write no event either.
pub fn count_rejection(gateway: &Gateway, rejection: Rejection) {
    let Some(now) = clock::now() else {
        return;
    };
    match gateway.pending.rejected.lock() {
        Ok(mut rejected) => {
            let (count, _) = rejected.entry(rejection).or_insert((0, now));
            *count = count.saturating_add(1);
        }
        Err(_) => eprintln!("gateway: a rejected request could not be counted"),
    }
}

/// Writes the rejected requests counted so far: one event for each reason
/// that has any. The gateway calls this once a second.
pub fn write_rejections(gateway: &Gateway) {
    let counted = match gateway.pending.rejected.lock() {
        Ok(mut rejected) => std::mem::take(&mut *rejected),
        Err(_) => return,
    };
    for (reason, (count, since)) in counted {
        // A count that could not be written is kept, and written with the
        // next ones. So nothing is lost with it, and it does not add to the
        // count of events not written.
        let written = write_or_count(
            gateway,
            GatewayEvent::RequestsRejected {
                reason,
                count,
                since,
            },
            0,
        );
        if !written && let Ok(mut rejected) = gateway.pending.rejected.lock() {
            let (kept, first) = rejected.entry(reason).or_insert((0, since));
            *kept = kept.saturating_add(count);
            *first = (*first).min(since);
        }
    }
}

/// The members of an event that the gateway adds itself. Whoever hands an
/// event in may not send them.
const THE_GATEWAYS_TO_SAY: [&str; 6] = ["version", "at", "source", "standing", "tenant", "session"];

/// Reads one event that was handed in for a session by `source`, and adds
/// what only the gateway may say of it: the time, the tenant, the session,
/// the source and its standing. The result is an event of that source, of a
/// kind that source may say, or an error for whoever handed it in.
pub fn stamped(
    handed_in: &Json,
    session: &Session,
    source: Source,
    at: Timestamp,
) -> Result<Event, String> {
    let Json::Object(members) = handed_in else {
        return Err("an event must be a JSON object".to_owned());
    };
    if let Some(not_theirs) = THE_GATEWAYS_TO_SAY
        .iter()
        .find(|key| members.contains_key(**key))
    {
        return Err(format!(
            "`{not_theirs}` is the gateway's to say, and is not taken from an event that is handed in"
        ));
    }
    let mut members = members.clone();
    for (key, value) in [
        ("version", Json::Integer(1)),
        ("at", Json::Integer(at.millis())),
        ("source", Json::string(source.name())),
        ("standing", Json::string(source.standing().name())),
        ("tenant", Json::string(session.tenant.as_str())),
        ("session", Json::string(session.id.as_str())),
    ] {
        members.insert(key.to_owned(), value);
    }
    Event::from_json(&Json::Object(members)).map_err(|not_an_event| not_an_event.reason)
}

/// What a record that passed the check holds.
pub struct Checked {
    /// The place and hash of its newest event, or `None` if it is empty.
    pub head: Option<Head>,
}

/// Checks the whole record: its chain, that every stored event is an event
/// of the format, and that it reports every entry of the ledger and no
/// other. `must_hold` is a head noted earlier, if the caller has one: the
/// record must still hold that hash at that place.
///
/// The ledger and the events are read as they are at one moment. The
/// operator's command runs this beside a gateway that may be serving, and
/// an entry written between the two readings would otherwise look like an
/// event that reports an entry the ledger does not hold.
pub fn check(store: &mut Store, must_hold: Option<Head>) -> Result<Checked, String> {
    store
        .as_at_one_moment(|store| check_as_it_is(store, must_hold))
        .map_err(|error| error.what)?
}

fn check_as_it_is(store: &mut Store, must_hold: Option<Head>) -> Result<Checked, String> {
    let ledger = store.whole_ledger().map_err(|error| error.what)?;
    let mut check = RecordCheck::new(&ledger, must_hold);
    let mut broken = None;
    store
        .each_event(
            0,
            None,
            &mut |stored: StoredEvent| match check.next(&stored) {
                Ok(()) => ControlFlow::Continue(()),
                Err(found) => {
                    broken = Some(found);
                    ControlFlow::Break(())
                }
            },
        )
        .map_err(|error| error.what)?;
    let checked = match broken {
        Some(broken) => Err(broken),
        None => check.holds(),
    };
    checked
        .map(|head| Checked { head })
        .map_err(|broken| match broken.sequence {
            0 => format!("the record does not hold: {}", broken.why),
            place => format!("the record was changed at event {place}: {}", broken.why),
        })
}

#[cfg(test)]
mod tests {
    use platform_core::policy::PolicyName;
    use platform_core::session::{SessionId, Tenant};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn a_session() -> Result<Session, &'static str> {
        Ok(Session {
            id: SessionId::new(&"a".repeat(32)).ok_or("bad session id")?,
            tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
            policy: PolicyName::new("clerk").ok_or("bad policy name")?,
            expires_at: Timestamp::from_millis(0),
            ended: false,
            flagged: false,
        })
    }

    fn parsed(text: &str) -> Result<Json, String> {
        Json::parse(text.as_bytes()).map_err(|error| error.reason)
    }

    #[test]
    fn what_is_handed_in_gets_its_source_and_its_session_from_the_gateway() -> TestResult {
        let session = a_session()?;
        let at = Timestamp::from_millis(9_000);
        let report = parsed(
            r#"{"event":"report","number":3,"seen_at":8000,"text":"{\"claimed\":\"said\"}"}"#,
        )?;
        let event = stamped(&report, &session, Source::SandboxProgram, at)?;
        assert_eq!(event.at, at);
        assert_eq!(event.source(), Source::SandboxProgram);
        assert_eq!(event.session(), Some(&session.id));
        assert_eq!(event.number(), Some(3));

        // The same line under another source's name is not that source's kind.
        assert!(stamped(&report, &session, Source::SessionRunner, at).is_err());
        assert!(stamped(&report, &session, Source::SandboxRuntime, at).is_err());
        // Nothing can be handed in as the gateway's own.
        assert!(stamped(&report, &session, Source::Gateway, at).is_err());
        let finished = parsed(
            r#"{"event":"tool_call_finished","number":1,"seen_at":1,"outcome":"done","reason":"sent"}"#,
        )?;
        for source in [
            Source::Gateway,
            Source::SessionRunner,
            Source::SandboxRuntime,
            Source::SandboxProgram,
        ] {
            assert!(stamped(&finished, &session, source, at).is_err());
        }
        Ok(())
    }

    #[test]
    fn whoever_hands_an_event_in_cannot_say_what_the_gateway_says() -> TestResult {
        let session = a_session()?;
        let at = Timestamp::from_millis(9_000);
        for (key, value) in [
            ("version", "1"),
            ("at", "1"),
            ("source", r#""gateway""#),
            ("standing", r#""observed""#),
            ("tenant", r#""tenant-b""#),
            ("session", r#""bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb""#),
        ] {
            let with_it = parsed(&format!(
                r#"{{"event":"command_started","number":1,"seen_at":1,"{key}":{value}}}"#
            ))?;
            let refused = stamped(&with_it, &session, Source::SessionRunner, at)
                .err()
                .ok_or("it was taken")?;
            assert!(refused.contains("the gateway's to say"), "{refused}");
        }
        // A member no kind has, and a value that is no object.
        let with_more = parsed(r#"{"event":"command_started","number":1,"seen_at":1,"note":"x"}"#)?;
        assert!(stamped(&with_more, &session, Source::SessionRunner, at).is_err());
        assert!(stamped(&Json::string("x"), &session, Source::SessionRunner, at).is_err());
        Ok(())
    }
}
