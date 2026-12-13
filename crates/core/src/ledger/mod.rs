//! The effect ledger's rules (steps 5, 7 and 9; invariants 6 and 7).
//!
//! The ledger is an append-only record of intents, receipts and
//! resolutions. Its promise is **at most one effect per operation, plus
//! visible uncertainty**:
//!
//! - Nothing is sent before its intent is durable. The function that sends
//!   takes a [`Permit`], and the only way to get one is [`record_intent`],
//!   which returns it after storage has reported the intent durable.
//! - No intent is written without a [`Consent`]: policy allowed the call as
//!   it stands, or the operator approved this very operation.
//! - No intent is written that the session's caps have no room for.
//!   [`record_intent`] looks for room itself (`budget.rs`), on the storage
//!   it then writes to, so nothing can come between the look and the write.
//! - An attempt with an intent and nothing after it is unresolved. It is not
//!   known whether its effect happened, and nothing more is sent for that
//!   operation until a resolution settles it.
//! - A second attempt exists only after a resolution has recorded that the
//!   one before had no effect. A resolution holds the outside system's
//!   definite answer to being asked, or the operator's own word.
//!
//! The functions here are used in this order for one tool call:
//!
//! ```text
//! search ──> Found::Done / Failed       answer from the ledger; send nothing
//!        ──> Found::Unresolved          verify, then record_resolution, then search again
//!        ──> Found::Clear(clearance)
//!               └─ record_intent(clearance, consent, caps) ──> Permit, or no room
//!                      └─ the gateway's send takes the permit ──> SpentPermit
//!                             └─ record_receipt(spent permit, the definite answer)
//! ```

mod chain;
mod entry;

pub use chain::{ChainBroken, ChainedEntry, EntryHash, check_chain, hash_entry};
pub use entry::{Attempt, Effect, Entry, EntryKind, SettledBy};

use crate::budget::{self, Caps, NoRoom};
use crate::operation::{OperationKey, ToolCall};
use crate::policy::Consent;
use crate::storage::{LedgerStorage, StorageError};
use crate::time::Timestamp;

/// What the ledger holds for an operation, and so what may happen next.
#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    /// A send may be prepared: nothing is recorded, or the last attempt was
    /// settled as having had no effect.
    Clear(Clearance),
    /// The effect happened. The recorded answer is returned and nothing is sent.
    Done { answer: String },
    /// The outside system answered that the effect did not happen. The
    /// recorded answer is returned and nothing is sent.
    Failed { answer: String },
    /// An attempt was sent, or may have been, and has no receipt. Nothing is
    /// sent until a resolution exists.
    Unresolved(Unresolved),
}

/// Leave to record the intent of one attempt. Only [`search`] creates one.
#[derive(Debug, PartialEq, Eq)]
pub struct Clearance {
    operation: OperationKey,
    attempt: Attempt,
}

/// An attempt that has an intent and nothing after it. Only [`search`] creates one.
#[derive(Debug, PartialEq, Eq)]
pub struct Unresolved {
    operation: OperationKey,
    attempt: Attempt,
}

/// Leave to send one attempt, once. Only [`record_intent`] creates one, after
/// storage has reported the intent durable. It cannot be copied, and the
/// send takes it: see [`Permit::spend`].
#[derive(Debug, PartialEq, Eq)]
pub struct Permit {
    operation: OperationKey,
    attempt: Attempt,
}

/// A permit that has been used: its one send has been made, or has begun.
/// Nothing can be sent with it. [`record_receipt`] takes it.
#[derive(Debug, PartialEq, Eq)]
pub struct SpentPermit {
    operation: OperationKey,
    attempt: Attempt,
}

impl Unresolved {
    /// The name the outside system knows this attempt by.
    pub fn reference(&self) -> String {
        attempt_reference(&self.operation, self.attempt)
    }
}

impl Permit {
    /// The name the outside system knows this attempt by. It goes with the
    /// send, so that the outside system can be asked about it afterwards.
    pub fn reference(&self) -> String {
        attempt_reference(&self.operation, self.attempt)
    }

    /// Uses the permit up. The function that sends takes the permit and
    /// calls this before a byte leaves, so that one permit can never cover
    /// two sends: a second send with the same permit does not compile.
    pub fn spend(self) -> SpentPermit {
        SpentPermit {
            operation: self.operation,
            attempt: self.attempt,
        }
    }
}

impl SpentPermit {
    /// The name the outside system knows this attempt by.
    pub fn reference(&self) -> String {
        attempt_reference(&self.operation, self.attempt)
    }
}

/// The operation key and the attempt's number: one name for one attempt.
fn attempt_reference(operation: &OperationKey, attempt: Attempt) -> String {
    format!("{}-{}", operation.to_hex(), attempt.number())
}

/// The ledger could not be read or written, or does not make sense.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerError {
    Storage(StorageError),
    /// The entries stored for an operation are not a history these rules
    /// could have written. Nothing is done with such an operation.
    HistoryNotValid {
        why: &'static str,
    },
    /// A clearance was offered for a call it was not given for. The gateway
    /// never does this; the check guards against a mistake in a caller.
    ClearanceForAnotherOperation,
    /// A consent was offered for an operation it was not given for. As
    /// above: a guard against a mistake in a caller.
    ConsentForAnotherOperation,
}

/// Looks an operation up (step 5). Reads only.
pub fn search(
    storage: &mut dyn LedgerStorage,
    operation: &OperationKey,
) -> Result<Found, LedgerError> {
    let entries = storage
        .entries_of(operation)
        .map_err(LedgerError::Storage)?;
    let operation = *operation;
    // What the history says, and what that means for the next step. Two
    // histories give leave to prepare a send: no entries at all, and a last
    // attempt that a resolution settled as having had no effect.
    Ok(match read_history(&operation, &entries)? {
        History::Nothing => Found::Clear(Clearance {
            operation,
            attempt: Attempt::FIRST,
        }),
        History::NoEffectSoFar { last } => Found::Clear(Clearance {
            operation,
            attempt: last.next().ok_or(LedgerError::HistoryNotValid {
                why: "the operation has used every attempt number",
            })?,
        }),
        History::Unresolved { attempt } => Found::Unresolved(Unresolved { operation, attempt }),
        History::Done { answer } => Found::Done { answer },
        History::Failed { answer } => Found::Failed { answer },
    })
}

/// Writes the intent of one attempt and, once storage reports it durable,
/// gives the permit to send it (step 7).
///
/// It takes the clearance and the consent, so each covers one intent: the
/// ledger found the operation clear, and policy or the operator agreed to
/// it. An approval that was used is named in the intent.
///
/// It takes the caps that the session's policy sets on the tool, and looks
/// for room under them before it writes (invariant 16). The look and the
/// write use the storage this one call is handed, with nothing between
/// them. With no room nothing is written, and the answer says which cap
/// stands in the way. The clearance and the consent are used up all the
/// same.
///
/// If this returns an error, nothing may be sent. The intent may or may not
/// have been stored; if it was, the operation is found unresolved from then
/// on, which is the safe reading.
pub fn record_intent(
    storage: &mut dyn LedgerStorage,
    clearance: Clearance,
    consent: Consent,
    caps: &Caps,
    call: &ToolCall,
    now: Timestamp,
) -> Result<Result<Permit, NoRoom>, LedgerError> {
    let Clearance { operation, attempt } = clearance;
    // The intent must describe the very operation the clearance was given
    // for, so that a stored intent always matches its own key.
    if call.operation() != operation {
        return Err(LedgerError::ClearanceForAnotherOperation);
    }
    if *consent.operation() != operation {
        return Err(LedgerError::ConsentForAnotherOperation);
    }
    // The intent is what uses room up. Of two calls that both want the last
    // of it, the second one's look finds the first one's intent.
    if let Err(no_room) = budget::room_for(storage, caps, call) {
        return Ok(Err(no_room));
    }
    let intent = Entry {
        operation,
        attempt,
        at: now,
        kind: EntryKind::Intent {
            tenant: call.session.tenant.clone(),
            session: call.session.id.clone(),
            tool: call.tool.clone(),
            arguments: call.canonical_arguments.to_owned(),
            scope: call.scope,
            approval: consent.into_approval(),
        },
    };
    storage.append(&intent).map_err(LedgerError::Storage)?;
    Ok(Ok(Permit { operation, attempt }))
}

/// Records the outside system's definite answer to a send (step 9). It
/// takes the spent permit, so that one send has at most one receipt.
///
/// If this returns an error the attempt has no receipt, so the operation is
/// unresolved, whatever the outside system said.
pub fn record_receipt(
    storage: &mut dyn LedgerStorage,
    spent: SpentPermit,
    effect: Effect,
    answer: &str,
    now: Timestamp,
) -> Result<(), LedgerError> {
    let receipt = Entry {
        operation: spent.operation,
        attempt: spent.attempt,
        at: now,
        kind: EntryKind::Receipt {
            effect,
            answer: answer.to_owned(),
        },
    };
    storage.append(&receipt).map_err(LedgerError::Storage)
}

/// Settles an unresolved attempt: with the outside system's definite answer
/// to being asked afterwards, or with the operator's own word.
///
/// "It did not happen" gives leave for one more attempt. From the operator
/// it is the operator's promise that the attempt had no effect and never
/// will; the gateway cannot check it.
pub fn record_resolution(
    storage: &mut dyn LedgerStorage,
    unresolved: Unresolved,
    effect: Effect,
    answer: &str,
    settled_by: SettledBy,
    now: Timestamp,
) -> Result<(), LedgerError> {
    let resolution = Entry {
        operation: unresolved.operation,
        attempt: unresolved.attempt,
        at: now,
        kind: EntryKind::Resolution {
            effect,
            answer: answer.to_owned(),
            settled_by,
        },
    };
    storage.append(&resolution).map_err(LedgerError::Storage)
}

/// Checks that the entries stored for one operation, oldest first, are a
/// history these rules could have written.
pub fn check_history(operation: &OperationKey, entries: &[Entry]) -> Result<(), LedgerError> {
    read_history(operation, entries).map(|_| ())
}

/// Where an operation stands, read from its entries. [`search`] turns each
/// into what may happen next.
enum History {
    /// No entries.
    Nothing,
    /// The last attempt has an intent and nothing after it.
    Unresolved { attempt: Attempt },
    /// The effect happened, by receipt or by resolution.
    Done { answer: String },
    /// A receipt says the effect did not happen. This is final: the outside
    /// system answered the send itself.
    Failed { answer: String },
    /// A resolution says the last attempt had no effect. One more attempt
    /// may be made.
    NoEffectSoFar { last: Attempt },
}

/// Reads an operation's entries, oldest first. The only histories accepted
/// are those the functions above can write:
///
/// ```text
/// intent(1)
/// intent(1) receipt(1)
/// intent(1) resolution(1, happened)
/// intent(1) resolution(1, did not happen) intent(2) ...
/// ```
///
/// and every intent must describe the operation it is stored under: its
/// tenant, session, tool, arguments and scope give that operation's key.
fn read_history(operation: &OperationKey, entries: &[Entry]) -> Result<History, LedgerError> {
    let not_valid = |why| LedgerError::HistoryNotValid { why };
    let mut history = History::Nothing;
    for entry in entries {
        if entry.operation != *operation {
            return Err(not_valid("an entry belongs to another operation"));
        }
        if let EntryKind::Intent {
            tenant,
            session,
            tool,
            arguments,
            scope,
            approval: _,
        } = &entry.kind
            && OperationKey::of(*scope, tenant, session, tool, arguments) != *operation
        {
            return Err(not_valid("an intent does not describe its own operation"));
        }
        history = match (&entry.kind, history) {
            (EntryKind::Intent { .. }, History::Nothing) if entry.attempt == Attempt::FIRST => {
                History::Unresolved {
                    attempt: entry.attempt,
                }
            }
            (EntryKind::Intent { .. }, History::NoEffectSoFar { last })
                if last.next() == Some(entry.attempt) =>
            {
                History::Unresolved {
                    attempt: entry.attempt,
                }
            }
            (EntryKind::Intent { .. }, _) => return Err(not_valid("an intent where none may be")),
            (EntryKind::Receipt { effect, answer }, History::Unresolved { attempt })
                if attempt == entry.attempt =>
            {
                match effect {
                    Effect::Happened => History::Done {
                        answer: answer.clone(),
                    },
                    Effect::DidNotHappen => History::Failed {
                        answer: answer.clone(),
                    },
                }
            }
            (EntryKind::Receipt { .. }, _) => {
                return Err(not_valid("a receipt with no open attempt to answer"));
            }
            (
                EntryKind::Resolution {
                    effect,
                    answer,
                    settled_by: _,
                },
                History::Unresolved { attempt },
            ) if attempt == entry.attempt => match effect {
                Effect::Happened => History::Done {
                    answer: answer.clone(),
                },
                Effect::DidNotHappen => History::NoEffectSoFar { last: attempt },
            },
            (EntryKind::Resolution { .. }, _) => {
                return Err(not_valid("a resolution with no open attempt to settle"));
            }
        };
    }
    Ok(history)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::{Answer, ApprovalId, Asked, Request};
    use crate::content_gate::BecauseFlagged;
    use crate::operation::Scope;
    use crate::policy::PolicyName;
    use crate::session::{Session, SessionId, Tenant};
    use crate::time::SinceStart;
    use crate::tool_contract::ToolName;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A ledger kept in memory. It refuses what real storage must refuse,
    /// and can be told to fail.
    #[derive(Default)]
    struct MemoryLedger {
        entries: Vec<Entry>,
        fail_reads: bool,
        fail_writes: bool,
    }

    impl LedgerStorage for MemoryLedger {
        fn entries_of(&mut self, operation: &OperationKey) -> Result<Vec<Entry>, StorageError> {
            if self.fail_reads {
                return Err(StorageError {
                    what: "reads fail in this test".to_owned(),
                });
            }
            Ok(self
                .entries
                .iter()
                .filter(|entry| entry.operation == *operation)
                .cloned()
                .collect())
        }

        fn entries_of_session(&mut self, session: &SessionId) -> Result<Vec<Entry>, StorageError> {
            let asked_by_it = |entry: &&Entry| matches!(&entry.kind, EntryKind::Intent { session: asked_by, .. } if asked_by == session);
            let operations: Vec<OperationKey> = self
                .entries
                .iter()
                .filter(asked_by_it)
                .map(|entry| entry.operation)
                .collect();
            Ok(self
                .entries
                .iter()
                .filter(|entry| operations.contains(&entry.operation))
                .cloned()
                .collect())
        }

        fn append(&mut self, entry: &Entry) -> Result<(), StorageError> {
            if self.fail_writes {
                return Err(StorageError {
                    what: "writes fail in this test".to_owned(),
                });
            }
            let is_intent = |kind: &EntryKind| matches!(kind, EntryKind::Intent { .. });
            let taken = self.entries.iter().any(|stored| {
                stored.operation == entry.operation
                    && stored.attempt == entry.attempt
                    && is_intent(&stored.kind) == is_intent(&entry.kind)
            });
            if taken {
                return Err(StorageError {
                    what: "that place in the ledger is taken".to_owned(),
                });
            }
            self.entries.push(entry.clone());
            Ok(())
        }
    }

    struct Call {
        scope: Scope,
        session: Session,
        tool: ToolName,
        arguments: &'static str,
    }

    impl Call {
        fn new(arguments: &'static str) -> Result<Call, &'static str> {
            Call::from_session("1", Scope::Session, arguments)
        }

        fn from_session(
            id_character: &str,
            scope: Scope,
            arguments: &'static str,
        ) -> Result<Call, &'static str> {
            Ok(Call {
                scope,
                session: Session {
                    id: SessionId::new(&id_character.repeat(32)).ok_or("bad session id")?,
                    tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
                    policy: PolicyName::new("clerk").ok_or("bad policy name")?,
                    expires_at: Timestamp::from_millis(0),
                    ended: false,
                    flagged: false,
                },
                tool: ToolName::new("pay_order").ok_or("bad tool name")?,
                arguments,
            })
        }

        fn key(&self) -> OperationKey {
            OperationKey::of(
                self.scope,
                &self.session.tenant,
                &self.session.id,
                &self.tool,
                self.arguments,
            )
        }

        fn intended(&self) -> ToolCall<'_> {
            ToolCall {
                scope: self.scope,
                session: &self.session,
                tool: &self.tool,
                canonical_arguments: self.arguments,
            }
        }

        /// A consent for this call, as policy gives one.
        fn consent(&self) -> Consent {
            Consent::in_a_test(self.key())
        }
    }

    const NOW: Timestamp = Timestamp::from_millis(1_000);

    fn clearance(ledger: &mut MemoryLedger, call: &Call) -> Result<Clearance, String> {
        match search(ledger, &call.key()) {
            Ok(Found::Clear(clearance)) => Ok(clearance),
            other => Err(format!("expected clear, found {other:?}")),
        }
    }

    fn unresolved(ledger: &mut MemoryLedger, call: &Call) -> Result<Unresolved, String> {
        match search(ledger, &call.key()) {
            Ok(Found::Unresolved(unresolved)) => Ok(unresolved),
            other => Err(format!("expected unresolved, found {other:?}")),
        }
    }

    fn permit(ledger: &mut MemoryLedger, call: &Call) -> Result<Permit, String> {
        let clearance = clearance(ledger, call)?;
        record_intent(
            ledger,
            clearance,
            call.consent(),
            &Caps::default(),
            &call.intended(),
            NOW,
        )
        .map_err(|error| format!("{error:?}"))?
        .map_err(|no_room| format!("{no_room:?}"))
    }

    #[test]
    fn a_new_operation_is_clear_and_its_permit_comes_after_the_intent() -> TestResult {
        let mut ledger = MemoryLedger::default();
        let call = Call::new("{}")?;
        let permit = permit(&mut ledger, &call)?;
        assert_eq!(permit.reference(), format!("{}-1", call.key().to_hex()));
        assert_eq!(ledger.entries.len(), 1);
        assert!(matches!(
            ledger.entries.first().map(|entry| &entry.kind),
            Some(EntryKind::Intent { .. })
        ));
        Ok(())
    }

    #[test]
    fn no_permit_if_the_intent_could_not_be_stored() -> TestResult {
        let mut ledger = MemoryLedger::default();
        let call = Call::new("{}")?;
        let clearance = clearance(&mut ledger, &call)?;
        ledger.fail_writes = true;
        assert!(
            record_intent(
                &mut ledger,
                clearance,
                call.consent(),
                &Caps::default(),
                &call.intended(),
                NOW
            )
            .is_err()
        );
        assert!(ledger.entries.is_empty());
        Ok(())
    }

    #[test]
    fn an_intent_with_nothing_after_it_is_unresolved() -> TestResult {
        let mut ledger = MemoryLedger::default();
        let call = Call::new("{}")?;
        let _permit_never_used = permit(&mut ledger, &call)?;
        let open = unresolved(&mut ledger, &call)?;
        assert_eq!(open.reference(), format!("{}-1", call.key().to_hex()));
        // Asking again changes nothing: still unresolved, still no leave to send.
        assert!(matches!(
            search(&mut ledger, &call.key()),
            Ok(Found::Unresolved(_))
        ));
        assert_eq!(ledger.entries.len(), 1);
        Ok(())
    }

    #[test]
    fn a_receipt_settles_the_operation_and_the_answer_is_returned_from_then_on() -> TestResult {
        let call = Call::new("{}")?;

        let mut ledger = MemoryLedger::default();
        let sent = permit(&mut ledger, &call)?.spend();
        record_receipt(&mut ledger, sent, Effect::Happened, "paid", NOW)
            .map_err(|error| format!("{error:?}"))?;
        assert_eq!(
            search(&mut ledger, &call.key()),
            Ok(Found::Done {
                answer: "paid".to_owned()
            })
        );
        assert_eq!(
            search(&mut ledger, &call.key()),
            Ok(Found::Done {
                answer: "paid".to_owned()
            })
        );

        let mut ledger = MemoryLedger::default();
        let sent = permit(&mut ledger, &call)?.spend();
        record_receipt(&mut ledger, sent, Effect::DidNotHappen, "no funds", NOW)
            .map_err(|error| format!("{error:?}"))?;
        assert_eq!(
            search(&mut ledger, &call.key()),
            Ok(Found::Failed {
                answer: "no funds".to_owned()
            })
        );
        Ok(())
    }

    #[test]
    fn a_receipt_that_could_not_be_stored_leaves_the_operation_unresolved() -> TestResult {
        let mut ledger = MemoryLedger::default();
        let call = Call::new("{}")?;
        let sent = permit(&mut ledger, &call)?.spend();
        ledger.fail_writes = true;
        assert!(record_receipt(&mut ledger, sent, Effect::Happened, "paid", NOW).is_err());
        ledger.fail_writes = false;
        assert!(matches!(
            search(&mut ledger, &call.key()),
            Ok(Found::Unresolved(_))
        ));
        Ok(())
    }

    #[test]
    fn a_resolution_that_the_effect_happened_settles_it_as_done() -> TestResult {
        let mut ledger = MemoryLedger::default();
        let call = Call::new("{}")?;
        let _lost = permit(&mut ledger, &call)?;
        let open = unresolved(&mut ledger, &call)?;
        record_resolution(
            &mut ledger,
            open,
            Effect::Happened,
            "paid",
            SettledBy::Verifying,
            NOW,
        )
        .map_err(|error| format!("{error:?}"))?;
        assert_eq!(
            search(&mut ledger, &call.key()),
            Ok(Found::Done {
                answer: "paid".to_owned()
            })
        );
        Ok(())
    }

    #[test]
    fn a_second_attempt_exists_only_after_a_resolution_of_no_effect() -> TestResult {
        let mut ledger = MemoryLedger::default();
        let call = Call::new("{}")?;
        let _lost = permit(&mut ledger, &call)?;
        let open = unresolved(&mut ledger, &call)?;
        record_resolution(
            &mut ledger,
            open,
            Effect::DidNotHappen,
            "",
            SettledBy::Operator,
            NOW,
        )
        .map_err(|error| format!("{error:?}"))?;
        assert!(matches!(
            ledger.entries.last().map(|entry| &entry.kind),
            Some(EntryKind::Resolution {
                settled_by: SettledBy::Operator,
                ..
            })
        ));

        let second = permit(&mut ledger, &call)?;
        assert_eq!(second.reference(), format!("{}-2", call.key().to_hex()));
        record_receipt(&mut ledger, second.spend(), Effect::Happened, "paid", NOW)
            .map_err(|error| format!("{error:?}"))?;
        assert_eq!(
            search(&mut ledger, &call.key()),
            Ok(Found::Done {
                answer: "paid".to_owned()
            })
        );
        Ok(())
    }

    #[test]
    fn two_holders_of_the_same_clearance_cannot_both_get_a_permit() -> TestResult {
        let mut ledger = MemoryLedger::default();
        let call = Call::new("{}")?;
        let first = clearance(&mut ledger, &call)?;
        let second = clearance(&mut ledger, &call)?;
        let intended = call.intended();
        let (consent, none) = (call.consent(), Caps::default());
        let written = record_intent(&mut ledger, first, consent, &none, &intended, NOW);
        assert!(matches!(written, Ok(Ok(_))));
        let consent = call.consent();
        assert!(record_intent(&mut ledger, second, consent, &none, &intended, NOW).is_err());
        Ok(())
    }

    #[test]
    fn a_clearance_cannot_be_used_for_another_operation() -> TestResult {
        let mut ledger = MemoryLedger::default();
        let asked = Call::new(r#"{"order_id":"A-1"}"#)?;
        let other = Call::new(r#"{"order_id":"A-2"}"#)?;
        let clearance = clearance(&mut ledger, &asked)?;
        assert_eq!(
            record_intent(
                &mut ledger,
                clearance,
                asked.consent(),
                &Caps::default(),
                &other.intended(),
                NOW
            ),
            Err(LedgerError::ClearanceForAnotherOperation)
        );
        assert!(ledger.entries.is_empty());
        Ok(())
    }

    #[test]
    fn a_consent_cannot_be_used_for_another_operation() -> TestResult {
        // Policy allowed, or the operator approved, a payment for order A-2.
        // That gives no leave to write an intent for order A-1.
        let mut ledger = MemoryLedger::default();
        let asked = Call::new(r#"{"order_id":"A-1"}"#)?;
        let other = Call::new(r#"{"order_id":"A-2"}"#)?;
        let clearance = clearance(&mut ledger, &asked)?;
        assert_eq!(
            record_intent(
                &mut ledger,
                clearance,
                other.consent(),
                &Caps::default(),
                &asked.intended(),
                NOW
            ),
            Err(LedgerError::ConsentForAnotherOperation)
        );
        assert!(ledger.entries.is_empty());
        Ok(())
    }

    #[test]
    fn no_intent_is_written_that_the_caps_have_no_room_for() -> TestResult {
        // One call of the tool for each session. The first intent uses the
        // room up, and the look that the second one's writing makes finds it.
        let mut ledger = MemoryLedger::default();
        let one_call = Caps {
            calls: Some(1),
            totals: Vec::new(),
        };
        let first = Call::new(r#"{"order_id":"A-1"}"#)?;
        let cleared = clearance(&mut ledger, &first)?;
        let written = record_intent(
            &mut ledger,
            cleared,
            first.consent(),
            &one_call,
            &first.intended(),
            NOW,
        );
        assert!(matches!(written, Ok(Ok(_))));

        let second = Call::new(r#"{"order_id":"A-2"}"#)?;
        let cleared = clearance(&mut ledger, &second)?;
        let written = record_intent(
            &mut ledger,
            cleared,
            second.consent(),
            &one_call,
            &second.intended(),
            NOW,
        );
        assert_eq!(written, Ok(Err(NoRoom::Calls { at_most: 1 })));
        assert_eq!(ledger.entries.len(), 1);
        Ok(())
    }

    #[test]
    fn an_intent_names_the_approval_that_was_used_for_it() -> TestResult {
        let mut ledger = MemoryLedger::default();
        let call = Call::new(r#"{"order_id":"A-1"}"#)?;
        let id = ApprovalId::new(&"a".repeat(32)).ok_or("bad approval id")?;
        let intended = call.intended();
        let asked = Asked::about(&intended, "every call of this tool", BecauseFlagged::No);
        let start = SinceStart::from_millis(0);
        let mut request = Request::open(id.clone(), &asked, start, 1_000);
        request
            .answer(Answer::Yes, start)
            .map_err(|error| format!("{error:?}"))?;
        let consent = request.use_up(start).ok_or("no consent")?;

        let clearance = clearance(&mut ledger, &call)?;
        record_intent(
            &mut ledger,
            clearance,
            consent,
            &Caps::default(),
            &call.intended(),
            NOW,
        )
        .map_err(|error| format!("{error:?}"))?
        .map_err(|no_room| format!("{no_room:?}"))?;
        assert!(matches!(
            ledger.entries.first().map(|entry| &entry.kind),
            Some(EntryKind::Intent { approval: Some(used), .. }) if *used == id
        ));

        // An intent that policy allowed outright names no approval.
        let plain = Call::new(r#"{"order_id":"A-2"}"#)?;
        let _permit = permit(&mut ledger, &plain)?;
        assert!(matches!(
            ledger.entries.last().map(|entry| &entry.kind),
            Some(EntryKind::Intent { approval: None, .. })
        ));
        Ok(())
    }

    #[test]
    fn with_the_tenant_as_scope_a_second_session_finds_what_the_first_did() -> TestResult {
        let mut ledger = MemoryLedger::default();
        let first = Call::from_session("1", Scope::Tenant, r#"{"order_id":"A-1"}"#)?;
        let second = Call::from_session("2", Scope::Tenant, r#"{"order_id":"A-1"}"#)?;
        assert_eq!(first.key(), second.key());

        let sent = permit(&mut ledger, &first)?.spend();
        record_receipt(&mut ledger, sent, Effect::Happened, "paid", NOW)
            .map_err(|error| format!("{error:?}"))?;
        assert_eq!(
            search(&mut ledger, &second.key()),
            Ok(Found::Done {
                answer: "paid".to_owned()
            })
        );

        // With one session as scope, the same two calls are two operations.
        let alone = Call::from_session("2", Scope::Session, r#"{"order_id":"A-1"}"#)?;
        assert!(matches!(
            search(&mut ledger, &alone.key()),
            Ok(Found::Clear(_))
        ));
        Ok(())
    }

    #[test]
    fn an_intent_that_does_not_describe_its_own_operation_is_not_a_valid_history() -> TestResult {
        let call = Call::new(r#"{"order_id":"A-1"}"#)?;
        let stored = |change: &dyn Fn(&mut EntryKind)| -> Vec<Entry> {
            let mut kind = EntryKind::Intent {
                tenant: call.session.tenant.clone(),
                session: call.session.id.clone(),
                tool: call.tool.clone(),
                arguments: call.arguments.to_owned(),
                scope: call.scope,
                approval: None,
            };
            change(&mut kind);
            vec![Entry {
                operation: call.key(),
                attempt: Attempt::FIRST,
                at: NOW,
                kind,
            }]
        };
        assert!(check_history(&call.key(), &stored(&|_| {})).is_ok());

        let other_arguments = stored(&|kind| {
            if let EntryKind::Intent { arguments, .. } = kind {
                *arguments = r#"{"order_id":"A-2"}"#.to_owned();
            }
        });
        let other_scope = stored(&|kind| {
            if let EntryKind::Intent { scope, .. } = kind {
                *scope = Scope::Tenant;
            }
        });
        for entries in [other_arguments, other_scope] {
            assert!(matches!(
                check_history(&call.key(), &entries),
                Err(LedgerError::HistoryNotValid { .. })
            ));
        }
        Ok(())
    }

    #[test]
    fn a_read_failure_is_an_error_and_never_clear() -> TestResult {
        let mut ledger = MemoryLedger::default();
        let call = Call::new("{}")?;
        let _lost = permit(&mut ledger, &call)?;
        ledger.fail_reads = true;
        assert!(matches!(
            search(&mut ledger, &call.key()),
            Err(LedgerError::Storage(_))
        ));
        Ok(())
    }

    #[test]
    fn a_history_the_rules_could_not_have_written_is_an_error() -> TestResult {
        let call = Call::new("{}")?;
        let entry = |attempt: u32, kind: EntryKind| -> Result<Entry, &'static str> {
            Ok(Entry {
                operation: call.key(),
                attempt: Attempt::new(attempt).ok_or("bad attempt number")?,
                at: NOW,
                kind,
            })
        };
        let intent = || EntryKind::Intent {
            tenant: call.session.tenant.clone(),
            session: call.session.id.clone(),
            tool: call.tool.clone(),
            arguments: call.arguments.to_owned(),
            scope: call.scope,
            approval: None,
        };
        let receipt = |effect| EntryKind::Receipt {
            effect,
            answer: String::new(),
        };
        let resolution = |effect| EntryKind::Resolution {
            effect,
            answer: String::new(),
            settled_by: SettledBy::Verifying,
        };

        let impossible: Vec<Vec<Entry>> = vec![
            vec![entry(1, receipt(Effect::Happened))?],
            vec![entry(1, resolution(Effect::Happened))?],
            vec![entry(2, intent())?],
            vec![entry(1, intent())?, entry(1, intent())?],
            vec![entry(1, intent())?, entry(2, intent())?],
            vec![entry(1, intent())?, entry(2, receipt(Effect::Happened))?],
            vec![
                entry(1, intent())?,
                entry(1, receipt(Effect::Happened))?,
                entry(1, receipt(Effect::Happened))?,
            ],
            vec![
                entry(1, intent())?,
                entry(1, receipt(Effect::DidNotHappen))?,
                entry(2, intent())?,
            ],
            vec![
                entry(1, intent())?,
                entry(1, resolution(Effect::Happened))?,
                entry(2, intent())?,
            ],
            vec![
                entry(1, intent())?,
                entry(1, receipt(Effect::Happened))?,
                entry(1, resolution(Effect::DidNotHappen))?,
            ],
            vec![
                entry(1, intent())?,
                entry(1, resolution(Effect::DidNotHappen))?,
                entry(3, intent())?,
            ],
        ];
        for entries in impossible {
            let mut ledger = MemoryLedger {
                entries,
                ..MemoryLedger::default()
            };
            assert!(
                matches!(
                    search(&mut ledger, &call.key()),
                    Err(LedgerError::HistoryNotValid { .. })
                ),
                "accepted: {:?}",
                ledger
                    .entries
                    .iter()
                    .map(|entry| (entry.attempt.number(), entry.kind.name()))
                    .collect::<Vec<_>>()
            );
        }
        Ok(())
    }

    #[test]
    fn changing_any_stored_entry_breaks_the_chain() -> TestResult {
        let call = Call::new("{}")?;
        let mut ledger = MemoryLedger::default();
        let sent = permit(&mut ledger, &call)?.spend();
        record_receipt(&mut ledger, sent, Effect::Happened, "paid", NOW)
            .map_err(|error| format!("{error:?}"))?;

        let mut chained = Vec::new();
        let mut previous = EntryHash::BEFORE_FIRST;
        for (sequence, entry) in (1u64..).zip(ledger.entries.iter()) {
            let hash = hash_entry(&previous, sequence, entry);
            chained.push(ChainedEntry {
                sequence,
                previous,
                hash,
                entry: entry.clone(),
            });
            previous = hash;
        }
        assert_eq!(check_chain(&chained), Ok(2));

        let mut edited = chained.clone();
        if let Some(receipt) = edited.last_mut() {
            receipt.entry.kind = EntryKind::Receipt {
                effect: Effect::DidNotHappen,
                answer: "paid".to_owned(),
            };
        }
        assert_eq!(
            check_chain(&edited).map_err(|broken| broken.sequence),
            Err(2)
        );

        let mut edited = chained.clone();
        if let Some(intent) = edited.first_mut() {
            intent.entry.at = Timestamp::from_millis(2_000);
        }
        assert_eq!(
            check_chain(&edited).map_err(|broken| broken.sequence),
            Err(1)
        );

        let without_the_first: Vec<ChainedEntry> = chained.iter().skip(1).cloned().collect();
        assert!(check_chain(&without_the_first).is_err());

        let mut swapped = chained.clone();
        swapped.reverse();
        assert!(check_chain(&swapped).is_err());
        Ok(())
    }
}
