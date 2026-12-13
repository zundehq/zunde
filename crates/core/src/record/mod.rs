//! The record: every event, in the order the gateway recorded it.
//!
//! - [`event`] says what an event is: its four sources and the kinds each
//!   may say.
//! - `format.rs` writes an event as JSON and reads one back, strictly.
//! - [`chain`] gives each stored event its hash, and checks a whole record:
//!   its chain, and that it agrees with the ledger.
//! - [`rebuild`] reads an export of the record and says what it tells of
//!   each session and each operation, and what it shows to be missing.
//!
//! Nothing is enforced from the record. The ledger is what the rules rest
//! on; the record is how a run is told afterwards, to people and to the
//! stages that measure.

pub mod chain;
pub mod event;
mod format;
pub mod rebuild;

pub use chain::{EventHash, Head, RecordBroken, RecordCheck, StoredEvent, hash_event};
pub use event::{Event, GatewayEvent, HandedIn, Reason, Rejection, Said, Source};
pub use format::NotAnEvent;

/// Why events that were handed in are not taken into the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotTaken {
    /// A source's own count must go up from one event to the next. The
    /// record already holds this number of that source, or a later one.
    CountDoesNotGoUp { last: u64 },
    /// The record holds as many events of that source as it takes for one
    /// session.
    Full { most: u64 },
}

/// Whether events of one source may be added to what the record already
/// holds of that source for one session: `already` events, the last of
/// them numbered `last`. `numbers` are the new events' own counts, in the
/// order they were handed in.
///
/// A count may jump. It may not stand still or go back: a number is in the
/// record once.
pub fn may_be_handed_in(
    source: Source,
    already: u64,
    last: Option<u64>,
    numbers: &[u64],
) -> Result<(), NotTaken> {
    let mut last = last.unwrap_or(0);
    for number in numbers {
        if *number <= last {
            return Err(NotTaken::CountDoesNotGoUp { last });
        }
        last = *number;
    }
    if let Some(most) = source.most_for_one_session() {
        let new = u64::try_from(numbers.len()).unwrap_or(u64::MAX);
        if already.saturating_add(new) > most {
            return Err(NotTaken::Full { most });
        }
    }
    Ok(())
}
