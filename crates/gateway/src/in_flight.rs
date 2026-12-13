//! One call at a time for one operation.
//!
//! Two calls for the same operation can arrive together. The first must
//! finish its search, its intent, its send and its receipt before the second
//! searches, so that the second finds the first one's record. Calls for
//! different operations do not wait for each other.
//!
//! This is a convenience inside one gateway process: it lets the second
//! caller get the recorded answer. The guarantee does not rest on it. The
//! store refuses a second intent for the same attempt, whoever asks.

use std::collections::BTreeSet;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use platform_core::operation::OperationKey;

#[derive(Default)]
pub struct InFlight {
    operations: Mutex<BTreeSet<[u8; 32]>>,
    one_finished: Condvar,
}

/// Held by the one call that is handling an operation. Dropping it lets the
/// next call for that operation go.
pub struct Turn<'a> {
    in_flight: &'a InFlight,
    operation: [u8; 32],
}

impl InFlight {
    /// Waits until no other call is handling `operation`, then takes the
    /// turn. `None` if that takes longer than `wait`.
    pub fn wait_for_turn(&self, operation: &OperationKey, wait: Duration) -> Option<Turn<'_>> {
        let give_up_at = Instant::now().checked_add(wait)?;
        let mut operations = self.operations.lock().ok()?;
        while operations.contains(operation.as_bytes()) {
            let left = give_up_at.checked_duration_since(Instant::now())?;
            let (still_locked, _) = self.one_finished.wait_timeout(operations, left).ok()?;
            operations = still_locked;
        }
        operations.insert(*operation.as_bytes());
        Some(Turn {
            in_flight: self,
            operation: *operation.as_bytes(),
        })
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if let Ok(mut operations) = self.in_flight.operations.lock() {
            operations.remove(&self.operation);
        }
        self.in_flight.one_finished.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> OperationKey {
        OperationKey::from_bytes([byte; 32])
    }

    #[test]
    fn a_second_call_for_the_same_operation_waits_and_a_different_one_does_not() {
        let in_flight = InFlight::default();
        let short = Duration::from_millis(30);
        let first = in_flight.wait_for_turn(&key(1), short);
        assert!(first.is_some());
        assert!(in_flight.wait_for_turn(&key(1), short).is_none());
        assert!(in_flight.wait_for_turn(&key(2), short).is_some());
        drop(first);
        assert!(in_flight.wait_for_turn(&key(1), short).is_some());
    }

    #[test]
    fn a_waiting_call_goes_as_soon_as_the_first_finishes() {
        let in_flight = InFlight::default();
        let first = in_flight.wait_for_turn(&key(1), Duration::from_secs(5));
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                in_flight
                    .wait_for_turn(&key(1), Duration::from_secs(5))
                    .is_some()
            });
            std::thread::sleep(Duration::from_millis(50));
            drop(first);
            assert!(matches!(waiter.join(), Ok(true)));
        });
    }
}
