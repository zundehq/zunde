//! What a tool call ends as. The set is closed: code that handles an outcome
//! names every member, so adding one makes the compiler point at every place
//! that must decide what to do with it.

/// The outcome of one tool call from a valid session. Each is defined in
/// `docs/glossary.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The effect happened: a receipt says so, or a resolution does.
    Done,
    /// A receipt says the effect did not happen.
    Failed,
    /// Sent, or possibly sent, and no receipt. Not known whether the effect happened.
    Unresolved,
    /// Stopped before anything was sent, because it is not allowed.
    Denied,
    /// An approval was needed and none has been given in time. Nothing was sent.
    Held,
    /// The gateway could not finish its checks, so nothing was sent.
    Refused,
}

impl Outcome {
    /// The word used in replies and events.
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Done => "done",
            Outcome::Failed => "failed",
            Outcome::Unresolved => "unresolved",
            Outcome::Denied => "denied",
            Outcome::Held => "held",
            Outcome::Refused => "refused",
        }
    }

    pub fn from_name(name: &str) -> Option<Outcome> {
        [
            Outcome::Done,
            Outcome::Failed,
            Outcome::Unresolved,
            Outcome::Denied,
            Outcome::Held,
            Outcome::Refused,
        ]
        .into_iter()
        .find(|outcome| outcome.name() == name)
    }
}
