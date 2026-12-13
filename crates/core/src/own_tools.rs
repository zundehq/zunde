//! The gateway's own tools: `remember`, `recall` and `session_status`
//! (`contracts/own-tools.md`, `docs/decisions/0030`).
//!
//! What they do, the gateway does itself. No outside system is asked, so
//! they have no contract file, and no contract file may declare a tool of
//! one of their names. In everything else they are tools like any other: a
//! session is shown one only if its policy has a rule for it, its
//! arguments must fit the schema written here, policy judges every call,
//! and every call is counted against the session's caps.
//!
//! This module says what the three are called, what their arguments look
//! like, and what a call of one needs before it is answered: an
//! [`AnswerPermit`].
//! What `remember` and `recall` do is in `memory.rs`. What
//! `session_status` tells is a [`Status`].

use crate::budget::Caps;
use crate::json::Json;
use crate::memory::{LONGEST_FRESH_FOR_SECONDS, LONGEST_TEXT};
use crate::operation::ToolCall;
use crate::policy::Consent;
use crate::read::{self, NoPermit};
use crate::storage::ReadStorage;
use crate::time::Timestamp;

/// One of the gateway's own tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnTool {
    /// Keeps a text for the session's tenant, under a name, for a time.
    Remember,
    /// Gives the text the tenant has under a name, if it is fresh.
    Recall,
    /// Tells the session how it stands: its time, its calls, its flag.
    SessionStatus,
}

/// What a memo's name looks like, as a schema. It says what
/// `memory::MemoName` takes, and a unit test holds the two together.
const A_NAME: &str = r#"{"type":"string","minLength":1,"maxLength":64,"pattern":"^[a-z0-9_.-]*$"}"#;

impl OwnTool {
    pub const ALL: [OwnTool; 3] = [OwnTool::Remember, OwnTool::Recall, OwnTool::SessionStatus];

    /// The name a session calls the tool by.
    pub fn name(self) -> &'static str {
        match self {
            OwnTool::Remember => "remember",
            OwnTool::Recall => "recall",
            OwnTool::SessionStatus => "session_status",
        }
    }

    /// The own tool of this name, if there is one.
    pub fn named(name: &str) -> Option<OwnTool> {
        OwnTool::ALL.into_iter().find(|tool| tool.name() == name)
    }

    /// What a session is told the tool does.
    pub(crate) fn description(self) -> &'static str {
        match self {
            OwnTool::Remember => {
                "Keeps a text under a name for this session's tenant, for the time given. \
                 A later text under the same name takes its place."
            }
            OwnTool::Recall => {
                "Gives the text kept last under a name for this session's tenant, \
                 unless its time is up."
            }
            OwnTool::SessionStatus => {
                "Tells this session how it stands: the time it has left, the calls it has \
                 made and may make, and whether it was handed untrusted content."
            }
        }
    }

    /// The schema of the tool's arguments, as JSON text.
    pub(crate) fn arguments(self) -> String {
        match self {
            OwnTool::Remember => format!(
                r#"{{"type":"object","properties":{{"name":{A_NAME},"text":{{"type":"string","minLength":1,"maxLength":{LONGEST_TEXT}}},"fresh_for_seconds":{{"type":"integer","minimum":1,"maximum":{LONGEST_FRESH_FOR_SECONDS}}}}},"required":["name","text","fresh_for_seconds"],"additionalProperties":false}}"#
            ),
            OwnTool::Recall => format!(
                r#"{{"type":"object","properties":{{"name":{A_NAME}}},"required":["name"],"additionalProperties":false}}"#
            ),
            OwnTool::SessionStatus => {
                r#"{"type":"object","properties":{},"additionalProperties":false}"#.to_owned()
            }
        }
    }
}

/// An answer permit: leave to answer one call of one of the gateway's own
/// tools, once. Only [`permit`] creates one. It cannot be copied, and the function that
/// answers takes it.
#[derive(Debug, PartialEq, Eq)]
pub struct AnswerPermit(());

impl AnswerPermit {
    /// Uses the permit up. The function that answers the call does this
    /// before it reads or writes anything for the answer.
    pub(crate) fn use_up(self) {
        let AnswerPermit(()) = self;
    }

    /// A permit for the unit tests of what is done with one.
    #[cfg(test)]
    pub(crate) fn for_a_test() -> AnswerPermit {
        AnswerPermit(())
    }
}

/// Gives the permit to answer one call of one of the gateway's own tools. It is
/// given as a read's permit is, and for the same two things: the consent
/// must be for this very call, and the call is counted against the
/// session's caps before it is answered (`read.rs`).
pub fn permit(
    storage: &mut dyn ReadStorage,
    consent: Consent,
    caps: &Caps,
    call: &ToolCall,
    now: Timestamp,
) -> Result<AnswerPermit, NoPermit> {
    read::permit(storage, consent, caps, call, now).map(|_counted| AnswerPermit(()))
}

/// How a session stands, as `session_status` tells it. Each figure is read
/// with the store in hand, at the moment the call is answered.
///
/// It is what a session must not lose track of, held where the session
/// cannot change it: a harness may drop anything from its own context, and
/// the gateway's count is the one that decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    /// Whole seconds until the session's time is up, rounded down.
    pub time_left_seconds: u64,
    /// Whether the session was handed untrusted content.
    pub flagged: bool,
    /// The tool calls the session has made, this one included.
    pub calls_made: u64,
    /// The most tool calls the session's policy lets it make in all.
    pub calls_at_most: u64,
}

impl Status {
    /// What the session is told, as JSON text.
    pub fn told(self, permit: AnswerPermit) -> String {
        permit.use_up();
        let count = |count: u64| Json::Integer(i64::try_from(count).unwrap_or(i64::MAX));
        Json::object([
            ("time_left_seconds", count(self.time_left_seconds)),
            ("flagged", Json::Bool(self.flagged)),
            (
                "calls",
                Json::object([
                    ("made", count(self.calls_made)),
                    ("at_most", count(self.calls_at_most)),
                ]),
            ),
        ])
        .to_canonical()
        // Cannot happen: nothing in it is a number that is not whole.
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::Json;
    use crate::memory::{ToRemember, name_to_recall};
    use crate::tool_contract::{Does, ToolContract};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn contract(tool: OwnTool) -> Result<ToolContract, Box<dyn std::error::Error>> {
        ToolContract::of_own_tool(tool).map_err(|error| error.reason.into())
    }

    fn fits(tool: OwnTool, arguments: &str) -> Result<bool, Box<dyn std::error::Error>> {
        let arguments = Json::parse(arguments.as_bytes()).map_err(|error| error.reason)?;
        Ok(contract(tool)?.check_arguments(&arguments).is_ok())
    }

    #[test]
    fn each_own_tool_has_a_contract_that_says_what_it_is() -> TestResult {
        for tool in OwnTool::ALL {
            let contract = contract(tool)?;
            assert_eq!(contract.name.as_str(), tool.name());
            assert_eq!(contract.does, Does::Own(tool));
            // A memo was written by a program in a sandbox, so what
            // `recall` hands over is untrusted content. What the other two
            // say is the gateway's own word.
            assert_eq!(contract.untrusted_content, tool == OwnTool::Recall);
            // It asks no outside system, so it needs no credential.
            assert!(contract.credential().is_none());
            assert_eq!(OwnTool::named(tool.name()), Some(tool));
        }
        assert_eq!(OwnTool::named("pay_order"), None);
        assert_eq!(OwnTool::named("Remember"), None);
        Ok(())
    }

    #[test]
    fn the_schemas_let_through_what_the_memory_rules_can_read() -> TestResult {
        let longest_text = "a".repeat(LONGEST_TEXT);
        // At the edges of what is allowed, the schema and the rules agree.
        for (arguments, allowed) in [
            (remember("a", "x", 1), true),
            (
                remember(&"n".repeat(64), &longest_text, LONGEST_FRESH_FOR_SECONDS),
                true,
            ),
            (remember("", "x", 1), false),
            (remember(&"n".repeat(65), "x", 1), false),
            (remember("Name", "x", 1), false),
            (remember("a b", "x", 1), false),
            (remember("-a", "x", 1), true),
            (remember(".a_b-c.0", "x", 1), true),
            (remember("a/b", "x", 1), false),
            (remember("a", "", 1), false),
            (remember("a", &format!("{longest_text}a"), 1), false),
            (remember("a", "x", 0), false),
            (
                remember("a", "x", LONGEST_FRESH_FOR_SECONDS.saturating_add(1)),
                false,
            ),
        ] {
            assert_eq!(fits(OwnTool::Remember, &arguments)?, allowed, "{arguments}");
            let read = Json::parse(arguments.as_bytes()).map_err(|error| error.reason)?;
            assert_eq!(
                ToRemember::from_arguments(&read).is_some(),
                allowed,
                "{arguments}"
            );
        }
        assert!(fits(OwnTool::Recall, r#"{"name":"order-7.note"}"#)?);
        assert!(!fits(OwnTool::Recall, r#"{}"#)?);
        assert!(!fits(OwnTool::Recall, r#"{"name":"a","text":"x"}"#)?);
        let read = Json::parse(br#"{"name":"order-7.note"}"#).map_err(|error| error.reason)?;
        assert!(name_to_recall(&read).is_some());

        assert!(fits(OwnTool::SessionStatus, "{}")?);
        assert!(!fits(OwnTool::SessionStatus, r#"{"verbose":true}"#)?);
        Ok(())
    }

    #[test]
    fn a_status_is_told_as_it_was_read() {
        let status = Status {
            time_left_seconds: 570,
            flagged: true,
            calls_made: 12,
            calls_at_most: 2_000,
        };
        assert_eq!(
            status.told(AnswerPermit::for_a_test()),
            r#"{"calls":{"at_most":2000,"made":12},"flagged":true,"time_left_seconds":570}"#
        );
    }

    /// The arguments of a call of `remember`, as JSON text. The names and
    /// texts of this test need no escaping.
    fn remember(name: &str, text: &str, fresh_for_seconds: i64) -> String {
        format!(r#"{{"name":"{name}","text":"{text}","fresh_for_seconds":{fresh_for_seconds}}}"#)
    }
}
