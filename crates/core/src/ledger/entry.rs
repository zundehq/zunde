//! What the ledger holds: intents, receipts and resolutions.

use crate::approval::ApprovalId;
use crate::operation::{OperationKey, Scope};
use crate::session::{SessionId, Tenant};
use crate::time::Timestamp;
use crate::tool_contract::ToolName;

/// One try at sending an operation. The first is attempt 1. A later attempt
/// exists only after a resolution has recorded that the one before had no effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Attempt(u32);

impl Attempt {
    pub const FIRST: Attempt = Attempt(1);

    /// An attempt's number, as stored. There is no attempt 0.
    pub fn new(number: u32) -> Option<Attempt> {
        (number >= 1).then_some(Attempt(number))
    }

    pub fn number(self) -> u32 {
        self.0
    }

    /// The attempt after this one, unless the numbers have run out.
    pub fn next(self) -> Option<Attempt> {
        self.0.checked_add(1).map(Attempt)
    }
}

/// What an outside system said, definitely, about an effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Happened,
    DidNotHappen,
}

impl Effect {
    /// The word used in the store and in hashes.
    pub fn name(self) -> &'static str {
        match self {
            Effect::Happened => "happened",
            Effect::DidNotHappen => "did_not_happen",
        }
    }

    pub fn from_name(name: &str) -> Option<Effect> {
        match name {
            "happened" => Some(Effect::Happened),
            "did_not_happen" => Some(Effect::DidNotHappen),
            _ => None,
        }
    }
}

/// Who settled an unresolved attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettledBy {
    /// The gateway asked the outside system, which gave a definite answer.
    Verifying,
    /// The operator said what happened, through the operator door.
    Operator,
}

impl SettledBy {
    /// The word used in the store and in hashes.
    pub fn name(self) -> &'static str {
        match self {
            SettledBy::Verifying => "verifying",
            SettledBy::Operator => "operator",
        }
    }

    pub fn from_name(name: &str) -> Option<SettledBy> {
        match name {
            "verifying" => Some(SettledBy::Verifying),
            "operator" => Some(SettledBy::Operator),
            _ => None,
        }
    }
}

/// One entry in the ledger. Entries are only ever added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub operation: OperationKey,
    pub attempt: Attempt,
    /// When the gateway recorded the entry.
    pub at: Timestamp,
    pub kind: EntryKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryKind {
    /// Written, and made durable, before an operation is sent. It holds
    /// everything the operation key was computed from, and the approval
    /// that was used for it, if policy asked for one.
    Intent {
        tenant: Tenant,
        /// The session whose call this attempt was made for.
        session: SessionId,
        tool: ToolName,
        /// The arguments in canonical form.
        arguments: String,
        /// The tool's scope when the intent was written.
        scope: Scope,
        approval: Option<ApprovalId>,
    },
    /// The outside system's definite answer to a send.
    Receipt { effect: Effect, answer: String },
    /// What settled an attempt that had no receipt: the outside system's
    /// definite answer when asked afterwards, or the operator's own word.
    Resolution {
        effect: Effect,
        answer: String,
        settled_by: SettledBy,
    },
}

impl EntryKind {
    /// The word used in the store and in hashes.
    pub fn name(&self) -> &'static str {
        match self {
            EntryKind::Intent { .. } => "intent",
            EntryKind::Receipt { .. } => "receipt",
            EntryKind::Resolution { .. } => "resolution",
        }
    }
}

impl Entry {
    /// The entry's content as pieces of bytes, in a fixed order, for hashing.
    pub(super) fn pieces(&self) -> Vec<Vec<u8>> {
        let mut pieces = vec![
            self.kind.name().as_bytes().to_vec(),
            self.operation.as_bytes().to_vec(),
            self.attempt.number().to_be_bytes().to_vec(),
            self.at.millis().to_be_bytes().to_vec(),
        ];
        match &self.kind {
            EntryKind::Intent {
                tenant,
                session,
                tool,
                arguments,
                scope,
                approval,
            } => {
                pieces.push(tenant.as_str().as_bytes().to_vec());
                pieces.push(session.as_str().as_bytes().to_vec());
                pieces.push(tool.as_str().as_bytes().to_vec());
                pieces.push(arguments.as_bytes().to_vec());
                pieces.push(scope.name().as_bytes().to_vec());
                // No approval is the empty piece. An approval's name is
                // never empty, so the two cannot be confused.
                pieces.push(
                    approval
                        .as_ref()
                        .map(|approval| approval.as_str().as_bytes().to_vec())
                        .unwrap_or_default(),
                );
            }
            EntryKind::Receipt { effect, answer } => {
                pieces.push(effect.name().as_bytes().to_vec());
                pieces.push(answer.as_bytes().to_vec());
            }
            EntryKind::Resolution {
                effect,
                answer,
                settled_by,
            } => {
                pieces.push(effect.name().as_bytes().to_vec());
                pieces.push(answer.as_bytes().to_vec());
                pieces.push(settled_by.name().as_bytes().to_vec());
            }
        }
        pieces
    }
}
