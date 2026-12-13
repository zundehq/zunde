//! A call of a tool that only reads (`docs/decisions/0027`).
//!
//! A read has no effect, so it is no operation: the ledger holds nothing of
//! it, and every read is asked of the outside system afresh. It shares two
//! things with a call that has an effect. It needs a consent: policy allows
//! it as it stands, or the operator approved this very call. And it is
//! counted against the session's caps before it is asked for
//! (`budget.rs`).
//!
//! Both are in the [`ReadPermit`], which the function that asks the outside
//! system takes.

use crate::budget::{self, Caps, NoRoom};
use crate::operation::ToolCall;
use crate::policy::Consent;
use crate::storage::ReadStorage;
use crate::time::Timestamp;

/// Leave to ask an outside system for one read, once. Only [`permit`]
/// creates one. It cannot be copied, and the function that asks takes it.
#[derive(Debug, PartialEq, Eq)]
pub struct ReadPermit(());

/// Why a read may not be asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoPermit {
    /// The session's caps leave no room, or it could not be worked out
    /// whether they do.
    NoRoom(NoRoom),
    /// A consent was offered for a call it was not given for. The gateway
    /// never does this; the check guards against a mistake in a caller.
    ConsentForAnotherCall,
}

/// Gives leave for one read. It takes the consent, which must be for this
/// very call, and counts the read if the rule caps the tool's calls.
///
/// The read is counted before it is asked for, and stays counted whatever
/// becomes of it: a read that got no answer was still sent.
pub fn permit(
    storage: &mut dyn ReadStorage,
    consent: Consent,
    caps: &Caps,
    call: &ToolCall,
    now: Timestamp,
) -> Result<ReadPermit, NoPermit> {
    if *consent.operation() != call.operation() {
        return Err(NoPermit::ConsentForAnotherCall);
    }
    budget::room_for_a_read(storage, caps, &call.session.id, call.tool)
        .map_err(NoPermit::NoRoom)?;
    if caps.calls.is_some() {
        storage
            .count_read(&call.session.id, call.tool, now)
            .map_err(|error| NoPermit::NoRoom(NoRoom::NotKnown(error)))?;
    }
    Ok(ReadPermit(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::{OperationKey, Scope};
    use crate::policy::PolicyName;
    use crate::session::{Session, SessionId, Tenant};
    use crate::storage::StorageError;
    use crate::tool_contract::ToolName;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const NOW: Timestamp = Timestamp::from_millis(1_000);

    #[derive(Default)]
    struct Counts {
        reads: u64,
        fail_writes: bool,
    }

    impl ReadStorage for Counts {
        fn reads_of(&mut self, _: &SessionId, _: &ToolName) -> Result<u64, StorageError> {
            Ok(self.reads)
        }

        fn count_read(
            &mut self,
            _: &SessionId,
            _: &ToolName,
            _: Timestamp,
        ) -> Result<(), StorageError> {
            if self.fail_writes {
                return Err(StorageError {
                    what: "writes fail in this test".to_owned(),
                });
            }
            self.reads = self.reads.saturating_add(1);
            Ok(())
        }
    }

    struct Asked {
        session: Session,
        tool: ToolName,
    }

    impl Asked {
        fn new() -> Result<Asked, &'static str> {
            Ok(Asked {
                session: Session {
                    id: SessionId::new(&"1".repeat(32)).ok_or("bad session id")?,
                    tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
                    policy: PolicyName::new("clerk").ok_or("bad policy name")?,
                    expires_at: Timestamp::from_millis(0),
                    ended: false,
                    flagged: false,
                },
                tool: ToolName::new("look_up_order").ok_or("bad tool name")?,
            })
        }

        fn call<'a>(&'a self, arguments: &'a str) -> ToolCall<'a> {
            ToolCall {
                scope: Scope::Session,
                session: &self.session,
                tool: &self.tool,
                canonical_arguments: arguments,
            }
        }

        fn key(&self, arguments: &str) -> OperationKey {
            self.call(arguments).operation()
        }
    }

    fn at_most(calls: u64) -> Caps {
        Caps {
            calls: Some(calls),
            totals: Vec::new(),
        }
    }

    #[test]
    fn a_read_under_a_cap_is_counted_before_its_permit_is_given() -> TestResult {
        let asked = Asked::new()?;
        let call = asked.call("{}");
        let mut counts = Counts::default();
        let consent = || Consent::in_a_test(asked.key("{}"));
        assert!(permit(&mut counts, consent(), &at_most(2), &call, NOW).is_ok());
        assert!(permit(&mut counts, consent(), &at_most(2), &call, NOW).is_ok());
        assert_eq!(counts.reads, 2);
        assert_eq!(
            permit(&mut counts, consent(), &at_most(2), &call, NOW),
            Err(NoPermit::NoRoom(NoRoom::Calls { at_most: 2 }))
        );
        assert_eq!(counts.reads, 2);
        Ok(())
    }

    #[test]
    fn a_read_that_could_not_be_counted_gets_no_permit() -> TestResult {
        let asked = Asked::new()?;
        let mut counts = Counts {
            fail_writes: true,
            ..Counts::default()
        };
        let given = permit(
            &mut counts,
            Consent::in_a_test(asked.key("{}")),
            &at_most(2),
            &asked.call("{}"),
            NOW,
        );
        assert!(matches!(given, Err(NoPermit::NoRoom(NoRoom::NotKnown(_)))));
        Ok(())
    }

    #[test]
    fn a_read_no_cap_bounds_is_not_counted() -> TestResult {
        let asked = Asked::new()?;
        let mut counts = Counts {
            fail_writes: true,
            ..Counts::default()
        };
        let given = permit(
            &mut counts,
            Consent::in_a_test(asked.key("{}")),
            &Caps::default(),
            &asked.call("{}"),
            NOW,
        );
        assert!(given.is_ok());
        assert_eq!(counts.reads, 0);
        Ok(())
    }

    #[test]
    fn a_consent_for_another_call_gives_no_permit_and_counts_nothing() -> TestResult {
        let asked = Asked::new()?;
        let mut counts = Counts::default();
        let given = permit(
            &mut counts,
            Consent::in_a_test(asked.key(r#"{"order_id":"A-1"}"#)),
            &at_most(2),
            &asked.call(r#"{"order_id":"A-2"}"#),
            NOW,
        );
        assert_eq!(given, Err(NoPermit::ConsentForAnotherCall));
        assert_eq!(counts.reads, 0);
        Ok(())
    }
}
