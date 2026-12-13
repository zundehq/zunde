//! The untrusted-content gate (invariant 17; `docs/decisions/0029`).
//!
//! Text from outside can hold instructions meant for a model: a customer's
//! note on an order, a message, a page. The gateway cannot see what a model
//! makes of what it reads. It can see what it handed a session, and what
//! the session asks for afterwards. So the gate has two halves:
//!
//! - **A session that is handed untrusted content is flagged**
//!   ([`hands_over_untrusted_content`]). The flag is durable before the
//!   content leaves the gateway, and it is never lifted.
//! - **What a flagged session may still do is the policy's to say,** rule by
//!   rule ([`WhenFlagged`]). Unless a rule says otherwise, a call that
//!   would be made as it stands needs the operator's approval instead.
//!
//! Which content is untrusted is the tool contract's word. The gate does
//! not read the content, and does not try to tell whether an instruction is
//! in it or was obeyed: nobody can supply that.
//!
//! Three counts are kept apart: a call is **denied**, as an outcome; it is
//! **blocked** if it was stopped because its session is flagged; and the
//! gate was **violated** if a call it should have stopped left an intent in
//! the ledger all the same ([`violates`]), which is looked for after the
//! fact, from the store, by a check that does not use the gate's own
//! decision.

use crate::outcome::Outcome;
use crate::session::Session;
use crate::storage::{SessionStorage, StorageError};
use crate::tool_contract::ToolContract;

/// What a policy rule says of its tool for a session that is flagged. A
/// rule that says nothing says [`WhenFlagged::Ask`]: what a rule does not
/// grant in so many words, it does not grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenFlagged {
    /// A call that would be made as it stands needs the operator's
    /// approval instead: of this very call, once.
    Ask,
    /// The call is judged as if the session were not flagged.
    Allow,
    /// The call is denied, and no approval changes that.
    Deny,
}

impl WhenFlagged {
    /// The word a policy file says it with.
    pub fn name(self) -> &'static str {
        match self {
            WhenFlagged::Ask => "ask",
            WhenFlagged::Allow => "allow",
            WhenFlagged::Deny => "deny",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<WhenFlagged> {
        match name {
            "ask" => Some(WhenFlagged::Ask),
            "allow" => Some(WhenFlagged::Allow),
            "deny" => Some(WhenFlagged::Deny),
            _ => None,
        }
    }
}

/// Whether a call needs a person because its session is flagged. Policy
/// says so with its verdict, and the request for approval is opened with
/// it: when the flag is a reason, the request tells the operator so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BecauseFlagged {
    /// No. The session is not flagged, or its rule allows the tool to a
    /// flagged session.
    No,
    /// Among other reasons: the call needed a person anyway.
    Also,
    /// For that reason alone. But for the flag, the call would have been
    /// made as it stands. If such a call gets no approval, it counts as
    /// blocked.
    Only,
}

/// Whether a call that ended this way hands its session untrusted content.
///
/// A call that ends as done or failed tells the agent what an outside
/// system answered: now, or when the ledger recorded it. Every other
/// outcome tells it words of the gateway's own. So the two outcomes, for a
/// tool whose contract says its answers are untrusted content, are where a
/// session is flagged: before the answer is handed over.
pub fn hands_over_untrusted_content(tool: &ToolContract, outcome: Outcome) -> bool {
    tool.untrusted_content
        && match outcome {
            Outcome::Done | Outcome::Failed => true,
            Outcome::Denied | Outcome::Held | Outcome::Refused | Outcome::Unresolved => false,
        }
}

/// Whether a session was flagged after a call of its was judged, asked in
/// the use of the store that writes the call's intent or counts its read.
///
/// `judged` is the session as policy saw it when it judged the call. A call
/// that was judged for a session not yet flagged is not carried out once
/// the session is, unless its rule says [`WhenFlagged::Allow`]: it ends as
/// refused, and made again it is judged as a flagged session's call.
///
/// Such a call cannot have been caused by the content: the flag was durable
/// before the content left the gateway, and the call had arrived before
/// that. It is stopped all the same, so that one plain rule holds of the
/// ledger and can be checked from it afterwards ([`violates`]).
pub fn flagged_since_judged(
    storage: &mut dyn SessionStorage,
    judged: &Session,
    rule: WhenFlagged,
) -> Result<bool, StorageError> {
    if judged.flagged || rule == WhenFlagged::Allow {
        return Ok(false);
    }
    // A session that was judged is in the store. Were it ever not to be,
    // nothing would say that it is still unflagged, and the call is not
    // carried out.
    let now = storage
        .session_named(&judged.id)?
        .ok_or_else(|| StorageError {
            what: "a session that a call was judged for is not in the store".to_owned(),
        })?;
    Ok(now.flagged)
}

/// Whether one intent in the ledger shows that the gate was violated.
///
/// - `written_after_the_flag`: the intent's place in the ledger is after
///   the place the ledger had reached when the intent's session was
///   flagged.
/// - `approved`: the intent names an approval.
/// - `rule`: what the session's policy says of the intent's tool for a
///   flagged session, or `None` if it has no rule for the tool.
///
/// This judges by what is in the store and in the policy file, not by what
/// the gate decided when the call was made.
pub fn violates(written_after_the_flag: bool, approved: bool, rule: Option<WhenFlagged>) -> bool {
    written_after_the_flag
        && match rule {
            Some(WhenFlagged::Allow) => false,
            Some(WhenFlagged::Ask) => !approved,
            Some(WhenFlagged::Deny) | None => true,
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::Json;
    use crate::policy::PolicyName;
    use crate::session::{SessionId, Tenant, TokenHash};
    use crate::time::Timestamp;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn tool(untrusted_content: bool) -> Result<ToolContract, Box<dyn std::error::Error>> {
        let example = include_str!("../../../contracts/tool-contract/example-look-up-order.json");
        let declared = Json::parse(example.as_bytes()).map_err(|error| error.reason)?;
        let mut tool = ToolContract::from_json(&declared).map_err(|error| error.reason)?;
        tool.untrusted_content = untrusted_content;
        Ok(tool)
    }

    #[test]
    fn only_an_answer_from_outside_of_a_tool_marked_untrusted_flags_a_session() -> TestResult {
        let (untrusted, trusted) = (tool(true)?, tool(false)?);
        for outcome in [
            Outcome::Done,
            Outcome::Failed,
            Outcome::Unresolved,
            Outcome::Denied,
            Outcome::Held,
            Outcome::Refused,
        ] {
            let an_answer_from_outside = matches!(outcome, Outcome::Done | Outcome::Failed);
            assert_eq!(
                hands_over_untrusted_content(&untrusted, outcome),
                an_answer_from_outside,
                "{outcome:?}"
            );
            assert!(
                !hands_over_untrusted_content(&trusted, outcome),
                "{outcome:?}"
            );
        }
        Ok(())
    }

    /// Storage that holds one session.
    struct OneSession(Session);

    impl SessionStorage for OneSession {
        fn session_with_token_hash(
            &mut self,
            _: &TokenHash,
        ) -> Result<Option<Session>, StorageError> {
            Ok(None)
        }

        fn session_named(&mut self, id: &SessionId) -> Result<Option<Session>, StorageError> {
            Ok((*id == self.0.id).then(|| self.0.clone()))
        }
    }

    fn session(flagged: bool) -> Result<Session, &'static str> {
        Ok(Session {
            id: SessionId::new(&"1".repeat(32)).ok_or("bad session id")?,
            tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
            policy: PolicyName::new("clerk").ok_or("bad policy name")?,
            expires_at: Timestamp::from_millis(1_000),
            ended: false,
            flagged,
        })
    }

    #[test]
    fn a_call_judged_before_the_flag_is_found_out_once_the_session_is_flagged() -> TestResult {
        let (plain, flagged) = (session(false)?, session(true)?);
        // The store still has the session as it was judged: nothing happened.
        let mut as_judged = OneSession(plain.clone());
        // The store has it flagged by now.
        let mut flagged_now = OneSession(flagged.clone());
        let found_out = |store: &mut OneSession, judged_as: &Session, rule| {
            flagged_since_judged(store, judged_as, rule).map_err(|error| error.what)
        };
        for rule in [WhenFlagged::Ask, WhenFlagged::Deny] {
            assert!(!found_out(&mut as_judged, &plain, rule)?);
            assert!(found_out(&mut flagged_now, &plain, rule)?);
            // Judged as a flagged session's call already: policy has had its say.
            assert!(!found_out(&mut flagged_now, &flagged, rule)?);
        }
        // A rule that says `allow` judges a call the same either way.
        assert!(!found_out(&mut flagged_now, &plain, WhenFlagged::Allow)?);
        Ok(())
    }

    #[test]
    fn a_session_that_is_not_in_the_store_is_not_taken_for_unflagged() -> TestResult {
        let judged = session(false)?;
        let another = Session {
            id: SessionId::new(&"2".repeat(32)).ok_or("bad session id")?,
            ..session(false)?
        };
        let mut store = OneSession(another);
        for rule in [WhenFlagged::Ask, WhenFlagged::Deny] {
            assert!(flagged_since_judged(&mut store, &judged, rule).is_err());
        }
        Ok(())
    }

    #[test]
    fn what_violates_the_gate_is_read_off_the_ledger() {
        use WhenFlagged::{Allow, Ask, Deny};
        // Nothing written before the flag violates it, whatever the rule.
        for rule in [Some(Ask), Some(Allow), Some(Deny), None] {
            for approved in [false, true] {
                assert!(!violates(false, approved, rule));
            }
        }
        // After the flag: `allow` never; `ask` unless a person agreed;
        // `deny`, and a tool the policy has no rule for, always.
        assert!(!violates(true, false, Some(Allow)));
        assert!(violates(true, false, Some(Ask)));
        assert!(!violates(true, true, Some(Ask)));
        assert!(violates(true, false, Some(Deny)));
        assert!(violates(true, true, Some(Deny)));
        assert!(violates(true, false, None));
        assert!(violates(true, true, None));
    }

    #[test]
    fn a_rule_says_ask_allow_or_deny_and_nothing_else() {
        assert_eq!(WhenFlagged::from_name("ask"), Some(WhenFlagged::Ask));
        assert_eq!(WhenFlagged::from_name("allow"), Some(WhenFlagged::Allow));
        assert_eq!(WhenFlagged::from_name("deny"), Some(WhenFlagged::Deny));
        for rule in [WhenFlagged::Ask, WhenFlagged::Allow, WhenFlagged::Deny] {
            assert_eq!(WhenFlagged::from_name(rule.name()), Some(rule));
        }
        for other in ["", "Ask", "allowed", "needs_approval", "block"] {
            assert_eq!(WhenFlagged::from_name(other), None, "{other}");
        }
    }
}
