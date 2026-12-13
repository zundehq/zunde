//! The chain that makes a changed event detectable (invariant 12, the
//! record's half), and the check that the record and the ledger agree.
//!
//! Every event is stored with its place, the hash of the event before it
//! and a hash of its own, over all three and the event's text. Changing
//! any stored event breaks the chain from that event on.
//!
//! Like the ledger's chain, this one does not show events cut off the end,
//! or the whole record replaced by an older copy. The record's head, noted
//! somewhere else, does: see [`RecordCheck::holds`].

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use super::event::{Event, GatewayEvent, Said, of_ledger_entry};
use crate::framing;
use crate::hex;
use crate::json::Json;
use crate::ledger::{Attempt, ChainedEntry, EntryKind};
use crate::operation::OperationKey;

/// The hash stored with one event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventHash([u8; 32]);

impl EventHash {
    /// What the first event carries as "the hash before": there is none.
    pub const BEFORE_FIRST: EventHash = EventHash([0; 32]);

    pub fn from_bytes(bytes: [u8; 32]) -> EventHash {
        EventHash(bytes)
    }

    pub fn from_hex(text: &str) -> Option<EventHash> {
        hex::decode_32(text).map(EventHash)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(&self) -> String {
        hex::encode(&self.0)
    }
}

/// The hash an event must be stored with. `content` is the event in
/// canonical form.
pub fn hash_event(previous: &EventHash, sequence: u64, content: &str) -> EventHash {
    let sequence = sequence.to_be_bytes();
    EventHash(
        Sha256::digest(framing::join(&[
            b"event-record-v1",
            previous.as_bytes(),
            &sequence,
            content.as_bytes(),
        ]))
        .into(),
    )
}

/// An event as it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    /// The event's place, counted from 1 with no gaps.
    pub sequence: u64,
    /// The hash of the event before, or [`EventHash::BEFORE_FIRST`].
    pub previous: EventHash,
    pub hash: EventHash,
    /// What storage keeps beside the event so that it can find a session's
    /// events: the session, the source and the source's own count. Each
    /// must be what the event itself says.
    pub session: Option<String>,
    pub source: String,
    pub number: Option<u64>,
    /// The event in canonical form.
    pub content: String,
}

impl StoredEvent {
    /// The event as one line of an export: the event's own members, and
    /// beside them its place and its two hashes.
    pub fn to_export_line(&self) -> Option<String> {
        let Ok(Json::Object(mut members)) = Json::parse(self.content.as_bytes()) else {
            return None;
        };
        let sequence = i64::try_from(self.sequence).ok()?;
        members.insert("sequence".to_owned(), Json::Integer(sequence));
        members.insert("previous".to_owned(), Json::String(self.previous.to_hex()));
        members.insert("hash".to_owned(), Json::String(self.hash.to_hex()));
        Json::Object(members).to_canonical().ok()
    }
}

impl StoredEvent {
    /// Reads one line of an export back: an event, with its place and its
    /// two hashes beside it. The hashes are taken as written. Whether they
    /// are right is for whoever checks the chain.
    pub fn from_export_line(line: &str) -> Result<(StoredEvent, Event), String> {
        let Ok(Json::Object(mut members)) = Json::parse(line.as_bytes()) else {
            return Err("the line is not a JSON object".to_owned());
        };
        let sequence = members
            .remove("sequence")
            .and_then(|sequence| sequence.as_whole_number())
            .and_then(|sequence| u64::try_from(sequence).ok())
            .filter(|sequence| *sequence >= 1)
            .ok_or("`sequence` must be a place, 1 or more")?;
        let mut hash = |key: &str| {
            members
                .remove(key)
                .as_ref()
                .and_then(Json::as_str)
                .and_then(EventHash::from_hex)
                .ok_or(format!(
                    "`{key}` must be a hash, as 64 hexadecimal characters"
                ))
        };
        let (previous, hash) = (hash("previous")?, hash("hash")?);
        let event =
            Event::from_json(&Json::Object(members)).map_err(|not_an_event| not_an_event.reason)?;
        let stored = StoredEvent {
            sequence,
            previous,
            hash,
            session: event.session().map(|session| session.as_str().to_owned()),
            source: event.source().name().to_owned(),
            number: event.number(),
            content: event.to_content(),
        };
        Ok((stored, event))
    }
}

/// The place and hash of the newest event: what an operator notes
/// somewhere else to detect a record that was cut short or put back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    pub sequence: u64,
    pub hash: EventHash,
}

/// The first place where the stored record is not what was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordBroken {
    /// The event's place, or 0 when the fault is not at one event.
    pub sequence: u64,
    pub why: String,
}

/// A check of the whole record, fed one stored event at a time, oldest
/// first, so that the record never has to be held in memory whole.
///
/// It checks the chain, that each stored event is an event of the format,
/// and that the record and the ledger agree: every ledger entry has its
/// event, in the ledger's order, and no event reports an entry the ledger
/// does not hold.
pub struct RecordCheck<'a> {
    events: u64,
    previous: EventHash,
    ledger: &'a [ChainedEntry],
    /// How many of the ledger's entries have had their event so far.
    entries_reported: usize,
    /// Where in the ledger the intent of each attempt met so far is.
    intents: BTreeMap<(OperationKey, Attempt), usize>,
    /// A place to look for, and the hash that must be there.
    must_hold: Option<Head>,
    held: bool,
}

impl<'a> RecordCheck<'a> {
    /// A check against the whole ledger, oldest entry first. `must_hold`
    /// is a head noted earlier, if the caller has one.
    pub fn new(ledger: &'a [ChainedEntry], must_hold: Option<Head>) -> RecordCheck<'a> {
        RecordCheck {
            events: 0,
            previous: EventHash::BEFORE_FIRST,
            ledger,
            entries_reported: 0,
            intents: BTreeMap::new(),
            must_hold,
            held: false,
        }
    }

    /// Checks the next stored event.
    pub fn next(&mut self, stored: &StoredEvent) -> Result<(), RecordBroken> {
        let broken = |why: &str| RecordBroken {
            sequence: stored.sequence,
            why: why.to_owned(),
        };
        let expected = self
            .events
            .checked_add(1)
            .ok_or_else(|| broken("too many events to count"))?;
        if stored.sequence != expected {
            return Err(broken("an event is missing or out of place"));
        }
        if stored.previous != self.previous {
            return Err(broken("the event does not follow the one before it"));
        }
        if stored.hash != hash_event(&self.previous, stored.sequence, &stored.content) {
            return Err(broken("the event's content does not match its hash"));
        }

        // The stored text must be an event, in the one form an event is
        // written in. A text that hashes rightly and reads as nothing, or
        // as an event with something added, was not written by the gateway.
        let event = Json::parse(stored.content.as_bytes())
            .ok()
            .and_then(|json| Event::from_json(&json).ok())
            .filter(|event| event.to_content() == stored.content)
            .ok_or_else(|| broken("the stored text is not an event of the format"))?;
        let beside_it_matches = stored.session.as_deref()
            == event.session().map(|session| session.as_str())
            && stored.source == event.source().name()
            && stored.number == event.number();
        if !beside_it_matches {
            return Err(broken(
                "what is stored beside the event is not what the event says",
            ));
        }

        if let Said::ByTheGateway {
            what: GatewayEvent::LedgerEntry { .. },
            ..
        } = &event.said
        {
            let entry = self.ledger.get(self.entries_reported).ok_or_else(|| {
                broken("the event reports a ledger entry that the ledger does not hold")
            })?;
            // The event that this entry must have been written with. A
            // receipt or a resolution is reported with the tenant, the
            // session and the tool of its attempt's intent.
            let attempt = (entry.entry.operation, entry.entry.attempt);
            let intent = match &entry.entry.kind {
                EntryKind::Intent { .. } => Some(entry),
                EntryKind::Receipt { .. } | EntryKind::Resolution { .. } => self
                    .intents
                    .get(&attempt)
                    .and_then(|place| self.ledger.get(*place)),
            };
            let expected = intent.and_then(|intent| match &intent.entry.kind {
                EntryKind::Intent {
                    tenant,
                    session,
                    tool,
                    ..
                } => Some(of_ledger_entry(entry, tenant, session, tool)),
                EntryKind::Receipt { .. } | EntryKind::Resolution { .. } => None,
            });
            if expected.as_ref() != Some(&event) {
                return Err(broken(
                    "the event does not report the ledger entry that is next in the ledger",
                ));
            }
            if matches!(entry.entry.kind, EntryKind::Intent { .. }) {
                self.intents.insert(attempt, self.entries_reported);
            }
            self.entries_reported = self.entries_reported.saturating_add(1);
        }

        if self
            .must_hold
            .is_some_and(|head| head.sequence == stored.sequence)
        {
            if self.must_hold.map(|head| head.hash) != Some(stored.hash) {
                return Err(broken(
                    "the record does not hold, at this place, the hash that was noted for it",
                ));
            }
            self.held = true;
        }
        self.previous = stored.hash;
        self.events = expected;
        Ok(())
    }

    /// Ends the check. Returns the record's head, or `None` for a record
    /// with nothing in it.
    pub fn holds(self) -> Result<Option<Head>, RecordBroken> {
        let broken = |why: String| RecordBroken { sequence: 0, why };
        if self.entries_reported != self.ledger.len() {
            return Err(broken(format!(
                "the ledger holds {} entries and the record reports {} of them",
                self.ledger.len(),
                self.entries_reported
            )));
        }
        if let Some(noted) = self.must_hold
            && !self.held
        {
            return Err(broken(format!(
                "the record ends at place {} and so does not reach place {}, which was noted for it: \
                 its end was cut off, or an older copy was put in its place",
                self.events, noted.sequence
            )));
        }
        Ok((self.events > 0).then_some(Head {
            sequence: self.events,
            hash: self.previous,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{Effect, Entry, EntryHash, hash_entry};
    use crate::operation::Scope;
    use crate::session::{SessionId, Tenant};
    use crate::time::Timestamp;
    use crate::tool_contract::ToolName;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A ledger of one operation: an intent and the receipt that settles it.
    fn a_ledger() -> Result<Vec<ChainedEntry>, &'static str> {
        let operation = OperationKey::from_bytes([7; 32]);
        let at = Timestamp::from_millis(1_000);
        let entries = [
            EntryKind::Intent {
                tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
                session: SessionId::new(&"a".repeat(32)).ok_or("bad session")?,
                tool: ToolName::new("pay_order").ok_or("bad tool")?,
                arguments: "{}".to_owned(),
                scope: Scope::Session,
                approval: None,
            },
            EntryKind::Receipt {
                effect: Effect::Happened,
                answer: "paid".to_owned(),
            },
        ];
        let mut ledger = Vec::new();
        let mut previous = EntryHash::BEFORE_FIRST;
        for (sequence, kind) in (1u64..).zip(entries) {
            let entry = Entry {
                operation,
                attempt: Attempt::FIRST,
                at,
                kind,
            };
            let hash = hash_entry(&previous, sequence, &entry);
            ledger.push(ChainedEntry {
                sequence,
                previous,
                hash,
                entry,
            });
            previous = hash;
        }
        Ok(ledger)
    }

    /// The events as they would be stored, one after the other.
    fn stored(events: &[Event]) -> Vec<StoredEvent> {
        let mut record = Vec::new();
        let mut previous = EventHash::BEFORE_FIRST;
        for (sequence, event) in (1u64..).zip(events) {
            let content = event.to_content();
            let hash = hash_event(&previous, sequence, &content);
            record.push(StoredEvent {
                sequence,
                previous,
                hash,
                session: event.session().map(|session| session.as_str().to_owned()),
                source: event.source().name().to_owned(),
                number: event.number(),
                content,
            });
            previous = hash;
        }
        record
    }

    fn started() -> Event {
        Event {
            at: Timestamp::from_millis(500),
            said: Said::ByTheGateway {
                not_recorded_before: 0,
                what: GatewayEvent::Started { ledger_entries: 0 },
            },
        }
    }

    /// The events a gateway would have written for [`a_ledger`]: that it
    /// started, and one event for each entry.
    fn its_events(ledger: &[ChainedEntry]) -> Result<Vec<Event>, &'static str> {
        let Some(EntryKind::Intent {
            tenant,
            session,
            tool,
            ..
        }) = ledger.first().map(|stored| &stored.entry.kind)
        else {
            return Err("the ledger does not begin with an intent");
        };
        let mut events = vec![started()];
        events.extend(
            ledger
                .iter()
                .map(|entry| of_ledger_entry(entry, tenant, session, tool)),
        );
        Ok(events)
    }

    fn check(
        ledger: &[ChainedEntry],
        record: &[StoredEvent],
        must_hold: Option<Head>,
    ) -> Result<Option<Head>, RecordBroken> {
        let mut check = RecordCheck::new(ledger, must_hold);
        for stored in record {
            check.next(stored)?;
        }
        check.holds()
    }

    #[test]
    fn the_export_in_the_contracts_folder_is_a_chain() -> TestResult {
        let export = include_str!("../../../../contracts/events/examples/an-export.jsonl");
        let mut previous = EventHash::BEFORE_FIRST;
        for (place, line) in (1u64..).zip(export.lines()) {
            let (stored, _) = StoredEvent::from_export_line(line)?;
            assert_eq!(stored.sequence, place);
            assert_eq!(stored.previous, previous);
            assert_eq!(
                stored.hash,
                hash_event(&previous, place, &stored.content),
                "line {place}"
            );
            assert_eq!(stored.to_export_line().as_deref(), Some(line));
            previous = stored.hash;
        }
        assert_eq!(export.lines().count(), 19);
        Ok(())
    }

    #[test]
    fn a_record_as_it_was_written_holds() -> TestResult {
        let ledger = a_ledger()?;
        let record = stored(&its_events(&ledger)?);
        let head = check(&ledger, &record, None).map_err(|broken| broken.why)?;
        assert_eq!(head.map(|head| head.sequence), Some(3));
        assert_eq!(
            head.map(|head| head.hash),
            record.last().map(|last| last.hash)
        );
        assert_eq!(check(&[], &[], None), Ok(None));
        Ok(())
    }

    #[test]
    fn an_event_that_was_changed_removed_or_moved_breaks_the_chain() -> TestResult {
        let ledger = a_ledger()?;
        let record = stored(&its_events(&ledger)?);
        let broken_at = |record: &[StoredEvent]| {
            check(&ledger, record, None)
                .err()
                .map(|broken| broken.sequence)
        };

        let mut changed = record.clone();
        if let Some(second) = changed.get_mut(1) {
            second.content = second.content.replace("pay_order", "pay_other");
        }
        assert_eq!(broken_at(&changed), Some(2));

        let mut removed = record.clone();
        removed.remove(1);
        assert_eq!(broken_at(&removed), Some(3));

        let mut moved = record.clone();
        moved.swap(1, 2);
        assert_eq!(broken_at(&moved), Some(3));

        // An event put in with every hash after it worked out again holds
        // as a chain, and is caught only where it disagrees with the ledger.
        let mut events = its_events(&ledger)?;
        events.insert(1, started());
        assert_eq!(broken_at(&stored(&events)), None);
        Ok(())
    }

    #[test]
    fn a_stored_text_that_is_not_an_event_as_written_is_refused() -> TestResult {
        let ledger = a_ledger()?;
        let events = its_events(&ledger)?;
        // The same event with a space in it, and its hash worked out for
        // that text: a chain, and not what the gateway writes.
        let mut record = stored(&events);
        if let Some(first) = record.first_mut() {
            first.content = first.content.replace("\"at\":", "\"at\": ");
            first.hash = hash_event(&first.previous, first.sequence, &first.content);
        }
        let broken = check(&ledger, record.get(..1).ok_or("no event")?, None)
            .err()
            .ok_or("it held")?;
        assert!(
            broken.why.contains("not an event of the format"),
            "{}",
            broken.why
        );

        // What is stored beside an event must be what the event says.
        for change in [
            |stored: &mut StoredEvent| stored.session = None,
            |stored: &mut StoredEvent| stored.source = "session_runner".to_owned(),
            |stored: &mut StoredEvent| stored.number = Some(1),
        ] {
            let mut record = stored(&events);
            if let Some(second) = record.get_mut(1) {
                change(second);
            }
            let broken = check(&ledger, &record, None).err().ok_or("it held")?;
            assert_eq!(broken.sequence, 2);
            assert!(broken.why.contains("beside the event"), "{}", broken.why);
        }
        Ok(())
    }

    #[test]
    fn the_record_and_the_ledger_must_tell_of_the_same_entries() -> TestResult {
        let ledger = a_ledger()?;
        let events = its_events(&ledger)?;
        let why = |ledger: &[ChainedEntry], events: &[Event]| {
            check(ledger, &stored(events), None)
                .err()
                .map(|broken| broken.why)
                .unwrap_or_default()
        };

        // An entry whose event is not in the record.
        assert!(
            why(&ledger, events.get(..2).ok_or("too few")?).contains("reports 1 of them"),
            "{}",
            why(&ledger, events.get(..2).ok_or("too few")?)
        );
        // An event for an entry the ledger does not hold: its end was cut off.
        assert!(
            why(ledger.get(..1).ok_or("too few")?, &events).contains("does not hold"),
            "{}",
            why(ledger.get(..1).ok_or("too few")?, &events)
        );
        // The events of two entries the wrong way round.
        let mut swapped = events.clone();
        swapped.swap(1, 2);
        assert!(why(&ledger, &swapped).contains("next in the ledger"));
        // An event that says something else of its entry than the entry does.
        let mut other = events.clone();
        if let Some(Event {
            said:
                Said::ByTheGateway {
                    what: GatewayEvent::LedgerEntry { tool, .. },
                    ..
                },
            ..
        }) = other.get_mut(1)
        {
            *tool = ToolName::new("refund_order").ok_or("bad tool")?;
        }
        assert!(why(&ledger, &other).contains("next in the ledger"));
        Ok(())
    }

    #[test]
    fn a_head_noted_earlier_shows_a_record_cut_short_or_put_back() -> TestResult {
        let ledger = a_ledger()?;
        let record = stored(&its_events(&ledger)?);
        let noted = check(&ledger, &record, None)
            .map_err(|broken| broken.why)?
            .ok_or("no head")?;

        // The record as it was, and the record grown since: both hold.
        assert!(check(&ledger, &record, Some(noted)).is_ok());
        let mut grown = its_events(&ledger)?;
        grown.push(started());
        assert!(check(&ledger, &stored(&grown), Some(noted)).is_ok());

        // Its end cut off, with the ledger's end cut off to match.
        let cut = check(
            ledger.get(..1).ok_or("too few")?,
            record.get(..2).ok_or("too few")?,
            Some(noted),
        );
        assert!(cut.err().ok_or("it held")?.why.contains("cut off"));

        // Another record of the same length: a chain, with another hash
        // at the place that was noted.
        let mut other = its_events(&ledger)?;
        if let Some(first) = other.first_mut() {
            first.at = Timestamp::from_millis(501);
        }
        let put_back = check(&ledger, &stored(&other), Some(noted));
        assert!(
            put_back
                .err()
                .ok_or("it held")?
                .why
                .contains("noted for it")
        );
        Ok(())
    }
}
