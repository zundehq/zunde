//! What a session may use up (invariant 16).
//!
//! A policy rule can set caps on its tool: how many calls of it one session
//! may have sent, and how much a whole-number argument may add up to over
//! those calls. A limit bounds one call. A cap bounds what a session's
//! calls come to together.
//!
//! **What a session has used up of a tool with an effect is read from the
//! ledger.** Every attempt whose intent names the session and the tool
//! counts, unless a receipt or a resolution says that its effect did not
//! happen. So an attempt that is unresolved counts in full. The intent is
//! itself the debit: nothing is kept beside the ledger that could come to
//! disagree with it.
//!
//! **A read leaves nothing in the ledger,** so storage counts a session's
//! reads of a tool, and a read is counted before it is asked for
//! (`read.rs`).
//!
//! **Only a send uses anything up.** A call that is denied, held or
//! refused, and a call answered from the ledger, sends nothing and counts
//! for nothing. Asking an outside system what became of an attempt is
//! never counted, and needs no room.
//!
//! **The ledger looks for room as part of writing an intent**
//! (`ledger::record_intent`): the look and the write are one call, on the
//! storage that call is handed. No caller can write an intent without the
//! look, or put anything between the two, so two calls cannot both take the
//! last of the room.

use std::collections::BTreeMap;

use crate::json::Json;
use crate::ledger::{Attempt, Effect, Entry, EntryKind};
use crate::operation::{OperationKey, ToolCall};
use crate::session::SessionId;
use crate::storage::{LedgerStorage, ReadStorage, StorageError};
use crate::tool_contract::ToolName;

/// The caps one policy rule sets on its tool, for one session. A rule that
/// sets none has the empty value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Caps {
    /// The most calls of the tool that one session may have sent.
    pub calls: Option<u64>,
    /// The most each of these arguments may add up to over those calls.
    pub totals: Vec<Total>,
}

/// A cap on what one whole-number argument adds up to, such as the amounts
/// a session has paid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Total {
    pub argument: String,
    pub at_most: i64,
}

impl Caps {
    pub fn sets_none(&self) -> bool {
        self.calls.is_none() && self.totals.is_empty()
    }
}

/// Why a call may not be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoRoom {
    /// The session has sent as many calls of the tool as its policy lets it.
    Calls { at_most: u64 },
    /// With this call, an argument would add up to more than its cap.
    Total { argument: String, at_most: i64 },
    /// What the session has used up could not be worked out. Nothing is
    /// sent: a cap that cannot be checked is a cap that is reached.
    NotKnown(StorageError),
}

/// Looks for room under a rule's caps for one more call of a tool with an
/// effect. Reads only.
///
/// The look that counts is the one `ledger::record_intent` makes as it
/// writes the intent (step 7). The gateway also looks before it asks the
/// operator (step 6), so that nobody is asked to approve what the caps have
/// no room for. That earlier look decides nothing for good.
///
/// The call's own operation is not yet among what the session has used up:
/// the ledger gave a clearance for it, so it has no attempt that counts.
pub fn room_for(
    storage: &mut dyn LedgerStorage,
    caps: &Caps,
    call: &ToolCall,
) -> Result<(), NoRoom> {
    if caps.sets_none() {
        return Ok(());
    }
    let entries = storage
        .entries_of_session(&call.session.id)
        .map_err(NoRoom::NotKnown)?;
    let used = used_up(&entries, &call.session.id, call.tool, &caps.totals)?;
    if let Some(at_most) = caps.calls
        && used.calls >= at_most
    {
        return Err(NoRoom::Calls { at_most });
    }
    let arguments = arguments_of(call.canonical_arguments)?;
    for (total, so_far) in caps.totals.iter().zip(used.totals) {
        // A sum too large for a whole number is past every cap.
        let with_this_call = so_far.checked_add(whole_number(&arguments, &total.argument)?);
        if with_this_call.is_none_or(|with_this_call| with_this_call > total.at_most) {
            return Err(NoRoom::Total {
                argument: total.argument.clone(),
                at_most: total.at_most,
            });
        }
    }
    Ok(())
}

/// Looks for room under a rule's caps for one more read of a tool. Reads
/// only: `read::permit` counts the read.
pub fn room_for_a_read(
    storage: &mut dyn ReadStorage,
    caps: &Caps,
    session: &SessionId,
    tool: &ToolName,
) -> Result<(), NoRoom> {
    let Some(at_most) = caps.calls else {
        return Ok(());
    };
    let counted = storage.reads_of(session, tool).map_err(NoRoom::NotKnown)?;
    if counted >= at_most {
        return Err(NoRoom::Calls { at_most });
    }
    Ok(())
}

/// What one session has used up of one tool with an effect.
struct Used {
    /// How many of its calls were sent and not settled as having had no
    /// effect.
    calls: u64,
    /// What each capped argument adds up to over those calls, in the order
    /// of the caps.
    totals: Vec<i64>,
}

/// Reads what a session has used up of a tool from the ledger's entries.
fn used_up(
    entries: &[Entry],
    session: &SessionId,
    tool: &ToolName,
    totals: &[Total],
) -> Result<Used, NoRoom> {
    // The arguments of each attempt the session made at the tool, and how
    // each attempt that was settled was settled.
    let mut asked: BTreeMap<(OperationKey, Attempt), &str> = BTreeMap::new();
    let mut settled: BTreeMap<(OperationKey, Attempt), Effect> = BTreeMap::new();
    for entry in entries {
        let attempt = (entry.operation, entry.attempt);
        match &entry.kind {
            EntryKind::Intent {
                session: asked_by,
                tool: asked_of,
                arguments,
                ..
            } => {
                if asked_by == session && asked_of == tool {
                    asked.insert(attempt, arguments);
                }
            }
            EntryKind::Receipt { effect, .. } | EntryKind::Resolution { effect, .. } => {
                settled.insert(attempt, *effect);
            }
        }
    }
    // An attempt counts unless it was settled as not having happened. One
    // with nothing after its intent may have had its effect: it counts.
    let counts =
        |attempt: &(OperationKey, Attempt)| settled.get(attempt) != Some(&Effect::DidNotHappen);
    let mut used = Used {
        calls: 0,
        totals: totals.iter().map(|_| 0).collect(),
    };
    for (attempt, arguments) in &asked {
        if !counts(attempt) {
            continue;
        }
        used.calls = used.calls.saturating_add(1);
        let arguments = arguments_of(arguments)?;
        for (so_far, total) in used.totals.iter_mut().zip(totals) {
            *so_far = so_far
                .checked_add(whole_number(&arguments, &total.argument)?)
                .ok_or_else(|| not_known("arguments whose totals are too large to add up"))?;
        }
    }
    Ok(used)
}

fn arguments_of(canonical: &str) -> Result<Json, NoRoom> {
    Json::parse(canonical.as_bytes()).map_err(|_| not_known("arguments that cannot be read"))
}

/// The value a call gives a capped argument. A policy may cap only an
/// argument that every call must give as a whole number not below zero
/// (`Policies::check_against`), so anything else here is an intent written
/// under another contract, and is not guessed at.
fn whole_number(arguments: &Json, name: &str) -> Result<i64, NoRoom> {
    match arguments.as_object().and_then(|members| members.get(name)) {
        Some(Json::Integer(value)) if *value >= 0 => Ok(*value),
        Some(_) | None => Err(not_known(
            "a capped argument that is missing, is not a whole number, or is below zero",
        )),
    }
}

fn not_known(found: &str) -> NoRoom {
    NoRoom::NotKnown(StorageError {
        what: format!("what a session has used up cannot be worked out: a call has {found}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::Scope;
    use crate::policy::PolicyName;
    use crate::session::{Session, Tenant};
    use crate::time::Timestamp;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const AT: Timestamp = Timestamp::from_millis(1_000);

    /// The ledger's entries, and a count of reads, kept in memory.
    #[derive(Default)]
    struct Memory {
        entries: Vec<Entry>,
        reads: u64,
        fail: bool,
    }

    impl Memory {
        fn failing() -> Result<(), StorageError> {
            Err(StorageError {
                what: "storage fails in this test".to_owned(),
            })
        }
    }

    impl LedgerStorage for Memory {
        fn entries_of(&mut self, operation: &OperationKey) -> Result<Vec<Entry>, StorageError> {
            Ok(self
                .entries
                .iter()
                .filter(|entry| entry.operation == *operation)
                .cloned()
                .collect())
        }

        fn entries_of_session(&mut self, _: &SessionId) -> Result<Vec<Entry>, StorageError> {
            if self.fail {
                Memory::failing()?;
            }
            // More than was asked for: what does not belong to the session
            // must be left out by the rules themselves.
            Ok(self.entries.clone())
        }

        fn append(&mut self, entry: &Entry) -> Result<(), StorageError> {
            self.entries.push(entry.clone());
            Ok(())
        }
    }

    impl ReadStorage for Memory {
        fn reads_of(&mut self, _: &SessionId, _: &ToolName) -> Result<u64, StorageError> {
            if self.fail {
                Memory::failing()?;
            }
            Ok(self.reads)
        }

        fn count_read(
            &mut self,
            _: &SessionId,
            _: &ToolName,
            _: Timestamp,
        ) -> Result<(), StorageError> {
            self.reads = self.reads.saturating_add(1);
            Ok(())
        }
    }

    fn session(id_character: &str) -> Result<Session, &'static str> {
        Ok(Session {
            id: SessionId::new(&id_character.repeat(32)).ok_or("bad session id")?,
            tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
            policy: PolicyName::new("clerk").ok_or("bad policy name")?,
            expires_at: Timestamp::from_millis(0),
            ended: false,
            flagged: false,
        })
    }

    fn tool(name: &str) -> Result<ToolName, &'static str> {
        ToolName::new(name).ok_or("bad tool name")
    }

    fn payment(amount: i64) -> String {
        format!(r#"{{"amount":{amount}}}"#)
    }

    /// The intent of one attempt of a payment by `session`.
    fn intent(
        session: &Session,
        tool: &ToolName,
        amount: i64,
        attempt: u32,
    ) -> Result<Entry, &'static str> {
        let arguments = payment(amount);
        Ok(Entry {
            operation: OperationKey::of(
                Scope::Session,
                &session.tenant,
                &session.id,
                tool,
                &arguments,
            ),
            attempt: Attempt::new(attempt).ok_or("bad attempt")?,
            at: AT,
            kind: EntryKind::Intent {
                tenant: session.tenant.clone(),
                session: session.id.clone(),
                tool: tool.clone(),
                arguments,
                scope: Scope::Session,
                approval: None,
            },
        })
    }

    fn receipt(of: &Entry, effect: Effect) -> Entry {
        Entry {
            operation: of.operation,
            attempt: of.attempt,
            at: AT,
            kind: EntryKind::Receipt {
                effect,
                answer: String::new(),
            },
        }
    }

    fn caps(calls: Option<u64>, total: Option<i64>) -> Caps {
        Caps {
            calls,
            totals: total
                .map(|at_most| Total {
                    argument: "amount".to_owned(),
                    at_most,
                })
                .into_iter()
                .collect(),
        }
    }

    /// Whether the caps leave room for `session` to pay `amount` more.
    fn room(
        memory: &mut Memory,
        caps: &Caps,
        session: &Session,
        amount: i64,
    ) -> Result<Result<(), NoRoom>, &'static str> {
        let tool = tool("pay_order")?;
        let arguments = payment(amount);
        Ok(room_for(
            memory,
            caps,
            &ToolCall {
                scope: Scope::Session,
                session,
                tool: &tool,
                canonical_arguments: &arguments,
            },
        ))
    }

    #[test]
    fn a_rule_with_no_caps_always_has_room_and_reads_nothing() -> TestResult {
        let mut memory = Memory {
            fail: true,
            ..Memory::default()
        };
        assert!(room(&mut memory, &Caps::default(), &session("1")?, 5)?.is_ok());
        Ok(())
    }

    #[test]
    fn calls_are_counted_up_to_the_cap_and_no_further() -> TestResult {
        let (payer, pay) = (session("1")?, tool("pay_order")?);
        let mut memory = Memory::default();
        let two = caps(Some(2), None);
        assert!(room(&mut memory, &two, &payer, 1)?.is_ok());
        memory.entries.push(intent(&payer, &pay, 10, 1)?);
        assert!(room(&mut memory, &two, &payer, 1)?.is_ok());
        memory.entries.push(intent(&payer, &pay, 20, 1)?);
        assert_eq!(
            room(&mut memory, &two, &payer, 1)?,
            Err(NoRoom::Calls { at_most: 2 })
        );
        Ok(())
    }

    #[test]
    fn a_total_has_room_up_to_its_cap_exactly() -> TestResult {
        let (payer, pay) = (session("1")?, tool("pay_order")?);
        let mut memory = Memory::default();
        memory.entries.push(intent(&payer, &pay, 60, 1)?);
        let hundred = caps(None, Some(100));
        assert!(room(&mut memory, &hundred, &payer, 40)?.is_ok());
        assert_eq!(
            room(&mut memory, &hundred, &payer, 41)?,
            Err(NoRoom::Total {
                argument: "amount".to_owned(),
                at_most: 100
            })
        );
        Ok(())
    }

    #[test]
    fn an_unresolved_attempt_counts_and_one_that_did_not_happen_does_not() -> TestResult {
        let (payer, pay) = (session("1")?, tool("pay_order")?);
        let hundred = caps(Some(1), Some(100));

        // An intent with nothing after it may have had its effect.
        let mut memory = Memory::default();
        let open = intent(&payer, &pay, 100, 1)?;
        memory.entries.push(open.clone());
        assert!(room(&mut memory, &hundred, &payer, 1)?.is_err());

        // Done counts too.
        let mut done = Memory::default();
        done.entries.push(open.clone());
        done.entries.push(receipt(&open, Effect::Happened));
        assert!(room(&mut done, &hundred, &payer, 1)?.is_err());

        // Settled as not having happened, it is given back.
        memory.entries.push(receipt(&open, Effect::DidNotHappen));
        assert!(room(&mut memory, &hundred, &payer, 100)?.is_ok());
        Ok(())
    }

    #[test]
    fn a_second_attempt_counts_once() -> TestResult {
        let (payer, pay) = (session("1")?, tool("pay_order")?);
        let mut memory = Memory::default();
        let first = intent(&payer, &pay, 60, 1)?;
        memory.entries.push(first.clone());
        memory.entries.push(Entry {
            kind: EntryKind::Resolution {
                effect: Effect::DidNotHappen,
                answer: String::new(),
                settled_by: crate::ledger::SettledBy::Verifying,
            },
            ..receipt(&first, Effect::DidNotHappen)
        });
        memory.entries.push(intent(&payer, &pay, 60, 2)?);
        assert!(room(&mut memory, &caps(Some(2), Some(100)), &payer, 40)?.is_ok());
        assert!(room(&mut memory, &caps(Some(2), Some(100)), &payer, 41)?.is_err());
        assert!(room(&mut memory, &caps(Some(1), None), &payer, 1)?.is_err());
        Ok(())
    }

    #[test]
    fn what_another_session_or_another_tool_used_is_not_counted() -> TestResult {
        let (payer, other) = (session("1")?, session("2")?);
        let (pay, refund) = (tool("pay_order")?, tool("refund_order")?);
        let mut memory = Memory::default();
        memory.entries.push(intent(&other, &pay, 100, 1)?);
        memory.entries.push(intent(&payer, &refund, 100, 1)?);
        assert!(room(&mut memory, &caps(Some(1), Some(100)), &payer, 100)?.is_ok());
        Ok(())
    }

    #[test]
    fn a_total_too_large_to_count_leaves_no_room() -> TestResult {
        let (payer, pay) = (session("1")?, tool("pay_order")?);
        let mut memory = Memory::default();
        let nearly_all = i64::MAX.saturating_sub(1);
        memory.entries.push(intent(&payer, &pay, i64::MAX, 1)?);
        memory.entries.push(intent(&payer, &pay, nearly_all, 1)?);
        assert!(matches!(
            room(&mut memory, &caps(None, Some(nearly_all)), &payer, 0)?,
            Err(NoRoom::NotKnown(_))
        ));
        Ok(())
    }

    #[test]
    fn a_cap_as_large_as_a_whole_number_can_be_is_still_a_cap() -> TestResult {
        // The sum of what was used and what is asked does not stop at the
        // largest whole number and so pass: it is past the cap.
        let (payer, pay) = (session("1")?, tool("pay_order")?);
        let mut memory = Memory::default();
        memory.entries.push(intent(&payer, &pay, i64::MAX, 1)?);
        let all = caps(None, Some(i64::MAX));
        assert!(room(&mut memory, &all, &payer, 0)?.is_ok());
        assert!(matches!(
            room(&mut memory, &all, &payer, 5)?,
            Err(NoRoom::Total { .. })
        ));
        Ok(())
    }

    #[test]
    fn what_cannot_be_worked_out_leaves_no_room() -> TestResult {
        let (payer, pay) = (session("1")?, tool("pay_order")?);
        let hundred = caps(None, Some(100));

        let mut failing = Memory {
            fail: true,
            ..Memory::default()
        };
        assert!(matches!(
            room(&mut failing, &hundred, &payer, 1)?,
            Err(NoRoom::NotKnown(_))
        ));

        // An amount below zero would give room back. It is not taken.
        let mut memory = Memory::default();
        assert!(matches!(
            room(&mut memory, &hundred, &payer, -1)?,
            Err(NoRoom::NotKnown(_))
        ));
        memory.entries.push(intent(&payer, &pay, -50, 1)?);
        assert!(matches!(
            room(&mut memory, &hundred, &payer, 1)?,
            Err(NoRoom::NotKnown(_))
        ));
        Ok(())
    }

    #[test]
    fn reads_have_room_until_the_count_reaches_the_cap() -> TestResult {
        let (reader, look_up) = (session("1")?, tool("look_up_order")?);
        let mut memory = Memory::default();
        let two = caps(Some(2), None);
        assert!(room_for_a_read(&mut memory, &two, &reader.id, &look_up).is_ok());
        memory.reads = 2;
        assert_eq!(
            room_for_a_read(&mut memory, &two, &reader.id, &look_up),
            Err(NoRoom::Calls { at_most: 2 })
        );
        // No cap on calls: nothing is read, and there is room.
        memory.fail = true;
        assert!(room_for_a_read(&mut memory, &Caps::default(), &reader.id, &look_up).is_ok());
        assert!(matches!(
            room_for_a_read(&mut memory, &two, &reader.id, &look_up),
            Err(NoRoom::NotKnown(_))
        ));
        Ok(())
    }
}
