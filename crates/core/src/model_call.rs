//! A session's model calls (invariant 20; `docs/decisions/0033`).
//!
//! A sandbox's model exit leads to the gateway's model door, and the door
//! sends a call on to the model's provider only if the rules here let it.
//! They decide three things, and none of them needs a network:
//!
//! - **What a call may ask** ([`ModelCallAsked::from_body`]). What is not
//!   expressly allowed is refused: a member the gateway does not know, a
//!   model the session's policy does not list, more tokens in a reply than
//!   the policy lets one hold, a tool the provider would run itself, a part
//!   of a message that the provider would fetch or look up.
//! - **Whether there is room** ([`reserve`]). Before a call is sent on it
//!   is counted, and it reserves the most it can use of the session's
//!   tokens: `max_tokens` out, and the policy's `most_tokens_in_a_call`
//!   in. The look and the reservation are one step of storage, so calls
//!   made at once cannot each find the last of the room. Only then is
//!   there a [`ModelPermit`], which the function that sends takes.
//! - **What a call is counted as** ([`counted_as`]). What its reply says
//!   it used, read as the reply passes ([`UsageReader`]). For whatever the
//!   reply does not say, the reservation stays: the worst case counts.
//!
//! Tokens are counted, not money: prices are the provider's, and change.

use std::collections::{BTreeMap, BTreeSet};

use crate::json::Json;
use crate::session::Session;
use crate::storage::{ModelCallStorage, StorageError};
use crate::time::Timestamp;

/// The members a call's body may have. A body with any other is refused,
/// so a feature the gateway does not know is a feature a session does not
/// have. Among those left out on purpose: `mcp_servers` and `container`,
/// with which the provider itself would reach other systems or run code,
/// and the members that only change the price of a token. With
/// `context_management` the provider drops older parts of a long
/// conversation. It reaches no other system. But with a beta feature it can
/// also have the model condense the conversation, which is work done within
/// the call, and the provider may tell what that work used apart from the
/// reply's usage, which is all that is read here: a limit of invariant 20
/// (`docs/invariants.md`).
pub const MEMBERS_ALLOWED: [&str; 15] = [
    "context_management",
    "max_tokens",
    "messages",
    "metadata",
    "model",
    "output_config",
    "stop_sequences",
    "stream",
    "system",
    "temperature",
    "thinking",
    "tool_choice",
    "tools",
    "top_k",
    "top_p",
];

/// The caps a policy sets on what one session uses of its model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelCaps {
    /// The most model calls one session may have sent on.
    pub calls: u64,
    /// The most tokens one reply may hold: the ceiling of a call's
    /// `max_tokens`.
    pub most_tokens_a_reply: u64,
    /// The most tokens all of a session's replies may hold together.
    pub tokens_out_in_all: u64,
    /// The most tokens one call can take in. It is the operator's word for
    /// the longest prompt the provider accepts for the policy's models:
    /// the gateway cannot know what a call takes in before its reply says.
    pub most_tokens_in_a_call: u64,
    /// The most tokens all of a session's calls may take in together.
    pub tokens_in_in_all: u64,
}

/// What a policy grants a session of its model: the models it may call,
/// and the caps. A policy without one grants no model call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRule {
    models: BTreeSet<String>,
    caps: ModelCaps,
}

impl ModelRule {
    /// A rule, if it is one under which a call could be sent on. A rule
    /// that lists no model, or whose caps leave no room for even one call,
    /// is a mistake in the policy file, and is refused where it is read.
    pub fn new(models: BTreeSet<String>, caps: ModelCaps) -> Result<ModelRule, &'static str> {
        if models.is_empty() || !models.iter().all(|name| is_a_models_name(name)) {
            return Err(
                "models must list at least one model, each by a name of letters, digits, `-`, `.` and `_`",
            );
        }
        if caps.calls == 0 || caps.most_tokens_a_reply == 0 || caps.most_tokens_in_a_call == 0 {
            return Err(
                "calls, most_tokens_a_reply and most_tokens_in_a_call must each be 1 or more",
            );
        }
        if caps.most_tokens_a_reply > caps.tokens_out_in_all {
            return Err(
                "tokens_out_in_all must be no less than most_tokens_a_reply, or no call could be sent",
            );
        }
        if caps.most_tokens_in_a_call > caps.tokens_in_in_all {
            return Err(
                "tokens_in_in_all must be no less than most_tokens_in_a_call, or no call could be sent",
            );
        }
        Ok(ModelRule { models, caps })
    }

    pub fn caps(&self) -> &ModelCaps {
        &self.caps
    }

    pub fn allows_model(&self, model: &str) -> bool {
        self.models.contains(model)
    }
}

/// Whether a text can be a model's name in a policy and in the record: 1
/// to 100 letters, digits, `-`, `.` and `_`. A name is repeated in
/// refusals and in events, and one of this shape can break neither.
pub fn is_a_models_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '.' | '_')
        })
}

/// What a model call asks for, as far as the gateway looks: read from its
/// body, and found to be within what the session's policy grants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCallAsked {
    pub model: String,
    /// The most tokens the reply may hold: the body's `max_tokens`.
    pub max_tokens: u64,
    /// Whether the reply is to come as a stream of events.
    pub streamed: bool,
}

/// Why a body is not sent on. The words are fixed: they never repeat
/// anything the caller sent.
pub type DoesNotFit = &'static str;

pub const NOT_AN_OBJECT: DoesNotFit = "the body must be a JSON object";
pub const UNKNOWN_MEMBER: DoesNotFit =
    "the body has a member that this gateway does not send on to a model";
pub const MODEL_NOT_GRANTED: DoesNotFit = "model must name a model that the session's policy lists";
pub const TOO_MANY_TOKENS_ASKED: DoesNotFit = "max_tokens must be a whole number, no less than 1 and no more than the session's policy lets one reply hold";
pub const NO_MESSAGES: DoesNotFit = "messages must be a list";
pub const STREAM_NOT_SAID_PLAINLY: DoesNotFit = "stream must be true or false";
pub const A_TOOL_OF_THE_PROVIDERS: DoesNotFit = "tools must be a list of tools that the caller runs itself: a tool that the model's provider would run is not sent on";
pub const A_SOURCE_FROM_ELSEWHERE: DoesNotFit = "a part of messages or of system must hold what it is made of, as base64, text or content: a source or a file that the model's provider would fetch or look up is not sent on";
pub const A_TOOL_OF_THE_PROVIDERS_IN_A_MESSAGE: DoesNotFit = "a tool that is defined inside messages must be one that the caller runs itself: a tool that the model's provider would run is not sent on";

impl ModelCallAsked {
    /// Reads what a call asks from its body, and checks it against the
    /// session's rule. The body has been read strictly already: no name
    /// twice, nothing after its end (`json.rs`).
    ///
    /// The messages, the system prompt and the tools' schemas are not
    /// looked into, with one exception. What a model is told is not the
    /// gateway's to judge; what the gateway decides is whether the call is
    /// made, and how much it may use. The exception is what would have the
    /// provider act for the caller, and not only its model: a part whose
    /// source is not in the call itself, such as an address that the
    /// provider would fetch, a file kept at the provider, and a tool of
    /// the provider's that is defined inside a message.
    pub fn from_body(body: &Json, rule: &ModelRule) -> Result<ModelCallAsked, DoesNotFit> {
        let members = body.as_object().ok_or(NOT_AN_OBJECT)?;
        if members
            .keys()
            .any(|member| !MEMBERS_ALLOWED.contains(&member.as_str()))
        {
            return Err(UNKNOWN_MEMBER);
        }
        let model = members
            .get("model")
            .and_then(Json::as_str)
            .filter(|model| rule.allows_model(model))
            .ok_or(MODEL_NOT_GRANTED)?;
        let max_tokens = members
            .get("max_tokens")
            .and_then(Json::as_whole_number)
            .and_then(|tokens| u64::try_from(tokens).ok())
            // A reply of no tokens would reserve nothing of the cap on the
            // tokens out, and so be sent on when that cap is used up.
            .filter(|tokens| (1..=rule.caps.most_tokens_a_reply).contains(tokens))
            .ok_or(TOO_MANY_TOKENS_ASKED)?;
        if !matches!(members.get("messages"), Some(Json::Array(_))) {
            return Err(NO_MESSAGES);
        }
        let streamed = match members.get("stream") {
            None => false,
            Some(stream) => stream.as_bool().ok_or(STREAM_NOT_SAID_PLAINLY)?,
        };
        if !members.get("tools").is_none_or(only_tools_the_caller_runs) {
            return Err(A_TOOL_OF_THE_PROVIDERS);
        }
        if let Some(why) = [members.get("messages"), members.get("system")]
            .into_iter()
            .flatten()
            .find_map(would_have_the_provider_act)
        {
            return Err(why);
        }
        Ok(ModelCallAsked {
            model: model.to_owned(),
            max_tokens,
            streamed,
        })
    }
}

/// Whether `tools` is a list of tools that the caller runs itself. Such a
/// tool has no `type`, or the type `custom`. Every other type is either a
/// tool the provider runs, which would reach other systems from outside
/// the sandbox and past the gateway, or one this gateway does not know.
fn only_tools_the_caller_runs(tools: &Json) -> bool {
    let Json::Array(tools) = tools else {
        return false;
    };
    tools.iter().all(a_tool_the_caller_runs)
}

fn a_tool_the_caller_runs(tool: &Json) -> bool {
    tool.as_object().is_some_and(|tool| match tool.get("type") {
        None => true,
        Some(kind) => kind.as_str() == Some("custom"),
    })
}

/// The kinds of source a part of a message may have: its bytes, its text,
/// or parts of its own. Each is in the call itself.
const SOURCES_IN_THE_CALL: [&str; 3] = ["base64", "content", "text"];

/// The two members that hold something of a tool's own making: what it was
/// called with, and the schema of what it may be called with. Neither is
/// looked into, whatever its members are named.
const OF_A_TOOLS_OWN_MAKING: [&str; 2] = ["input", "input_schema"];

/// Whether something in the messages, or in the system prompt, would have
/// the provider act for the caller, and not only its model: fetch what a
/// part is made of, look it up, or run a tool. Every list and every object
/// is looked through, however deep, so nothing rests on knowing where the
/// provider looks for a part. Three things are looked for.
///
/// **A source that is not in the call itself.** A picture or a document
/// can be given to a model as an address, and the provider then fetches
/// the address itself: from outside the sandbox and past the gateway, as a
/// tool of its own would. What the sandbox holds could leave in the
/// address, and what is at the address would come in. So a `source` that
/// is an object is sent on only if it is of a kind on the list above. One
/// of any other kind, or of none, is refused: an address, a file kept at
/// the provider, a kind that a later release of the provider brings. A
/// `source` that is a string is a label, and is let be.
///
/// **A file kept at the provider,** named by a `file_id`, wherever it
/// stands.
///
/// **A tool that is defined inside a message** and is not one the caller
/// runs itself. The rule for `tools` would be worth nothing if a message
/// could bring a tool of the provider's in.
fn would_have_the_provider_act(value: &Json) -> Option<DoesNotFit> {
    match value {
        Json::Array(values) => values.iter().find_map(would_have_the_provider_act),
        Json::Object(members) => {
            if members.contains_key("file_id") {
                return Some(A_SOURCE_FROM_ELSEWHERE);
            }
            if let Some(source) = members.get("source").and_then(Json::as_object) {
                let kind = source.get("type").and_then(Json::as_str);
                if !kind.is_some_and(|kind| SOURCES_IN_THE_CALL.contains(&kind)) {
                    return Some(A_SOURCE_FROM_ELSEWHERE);
                }
            }
            if members.get("type").and_then(Json::as_str) == Some("tool_definition")
                && !members
                    .get("definition")
                    .is_some_and(a_tool_the_caller_runs)
            {
                return Some(A_TOOL_OF_THE_PROVIDERS_IN_A_MESSAGE);
            }
            members
                .iter()
                .filter(|(name, _)| !OF_A_TOOLS_OWN_MAKING.contains(&name.as_str()))
                .find_map(|(_, inside)| would_have_the_provider_act(inside))
        }
        Json::Null
        | Json::Bool(_)
        | Json::Integer(_)
        | Json::UnsupportedNumber
        | Json::String(_) => None,
    }
}

/// What a session's model calls have used up. A call that was sent on and
/// not counted yet stands in it at its reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModelUse {
    pub calls: u64,
    pub tokens_out: u64,
    pub tokens_in: u64,
}

/// What one call holds of its session's caps, from before it is sent on
/// until it is counted: the most it can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reservation {
    pub tokens_out: u64,
    pub tokens_in: u64,
}

/// Why a model call is not sent on: a cap of the session's leaves no room
/// for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoRoom {
    /// The session has made as many model calls as its policy lets it.
    Calls { at_most: u64 },
    /// With the most this reply may hold, the session's replies could hold
    /// more than its policy lets them hold together.
    TokensOut { at_most: u64 },
    /// With the most this call can take in, the session's calls could take
    /// in more than its policy lets them take in together.
    TokensIn { at_most: u64 },
}

/// Whether a session's caps leave room for one more call, and what that
/// call then reserves. Storage asks this in the step in which it adds the
/// reservation ([`ModelCallStorage::reserve_model_call`]).
///
/// A sum that is too large to work out leaves no room.
pub fn room_for(
    caps: &ModelCaps,
    used: ModelUse,
    asked: &ModelCallAsked,
) -> Result<Reservation, NoRoom> {
    let fits = |used: u64, more: u64, at_most: u64| {
        used.checked_add(more).is_some_and(|sum| sum <= at_most)
    };
    if !fits(used.calls, 1, caps.calls) {
        return Err(NoRoom::Calls {
            at_most: caps.calls,
        });
    }
    if !fits(used.tokens_out, asked.max_tokens, caps.tokens_out_in_all) {
        return Err(NoRoom::TokensOut {
            at_most: caps.tokens_out_in_all,
        });
    }
    if !fits(
        used.tokens_in,
        caps.most_tokens_in_a_call,
        caps.tokens_in_in_all,
    ) {
        return Err(NoRoom::TokensIn {
            at_most: caps.tokens_in_in_all,
        });
    }
    Ok(Reservation {
        tokens_out: asked.max_tokens,
        tokens_in: caps.most_tokens_in_a_call,
    })
}

/// Which of its session's model calls a call is: 1 for the first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ModelCallNumber(pub u64);

/// Leave to send one model call on, once. Only [`reserve`] creates one,
/// after the call's reservation is durable. It cannot be copied, and the
/// function that sends takes it.
#[derive(Debug, PartialEq, Eq)]
pub struct ModelPermit {
    call: ModelCallNumber,
    reservation: Reservation,
}

/// A permit that was used. What the call is counted as is written against
/// it, once ([`count`]).
#[derive(Debug, PartialEq, Eq)]
pub struct SentOn {
    call: ModelCallNumber,
    reservation: Reservation,
}

impl ModelPermit {
    /// Uses the permit up. The function that sends the call on does this
    /// before the first byte leaves.
    pub fn spend(self) -> SentOn {
        SentOn {
            call: self.call,
            reservation: self.reservation,
        }
    }
}

impl SentOn {
    pub fn call(&self) -> ModelCallNumber {
        self.call
    }

    pub fn reservation(&self) -> Reservation {
        self.reservation
    }
}

/// Counts one model call of the session and reserves the most it can use,
/// unless a cap leaves no room. Returns the permit once the reservation is
/// durable.
pub fn reserve(
    storage: &mut dyn ModelCallStorage,
    session: &Session,
    rule: &ModelRule,
    asked: &ModelCallAsked,
    now: Timestamp,
) -> Result<Result<ModelPermit, NoRoom>, StorageError> {
    // The rule's own caps: a caller cannot hand in looser ones for a rule.
    let reserved = storage.reserve_model_call(session, rule.caps(), asked, now)?;
    Ok(reserved.map(|(call, reservation)| ModelPermit { call, reservation }))
}

/// What a reply said its call used. `None` for what could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
}

/// What the gateway heard of the provider, for a call it had a permit for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    /// Nothing of the call left the gateway.
    NeverSent,
    /// The call left, or may have. No reply began that the gateway takes:
    /// none at all, or one whose first lines it refuses.
    Nothing,
    /// A reply began, with this status.
    Status(u16),
}

impl Heard {
    /// The word an event says it with. A status is said beside it, as a
    /// number.
    pub fn name(self) -> &'static str {
        match self {
            Heard::NeverSent => "never_sent",
            Heard::Nothing => "nothing",
            Heard::Status(_) => "reply",
        }
    }

    pub fn status(self) -> Option<u16> {
        match self {
            Heard::Status(status) => Some(status),
            Heard::NeverSent | Heard::Nothing => None,
        }
    }

    /// Read back from an event: the word, and the status if one is said.
    /// A status is said with `reply` and with nothing else, and is one a
    /// reply can have.
    pub fn from_parts(name: &str, status: Option<u64>) -> Option<Heard> {
        match (name, status) {
            ("never_sent", None) => Some(Heard::NeverSent),
            ("nothing", None) => Some(Heard::Nothing),
            ("reply", Some(status)) => u16::try_from(status)
                .ok()
                .filter(|status| (200..=599).contains(status))
                .map(Heard::Status),
            _ => None,
        }
    }
}

/// Why a reply was not passed back to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutOff {
    /// The provider could not be reached, or the gateway holds no key.
    ProviderNotReached,
    /// The provider's reply was not one the gateway could pass on, or the
    /// connection broke, or the provider fell silent.
    ProviderBroke,
    /// The session's time ran out, or the operator ended it, or the gateway
    /// could not find out whether it still runs.
    SessionOver,
    /// The model's key was in the reply.
    KeyInReply,
    /// The sandbox went away, or took nothing more.
    CallerGone,
}

impl CutOff {
    pub const ALL: [CutOff; 5] = [
        CutOff::ProviderNotReached,
        CutOff::ProviderBroke,
        CutOff::SessionOver,
        CutOff::KeyInReply,
        CutOff::CallerGone,
    ];

    pub fn name(self) -> &'static str {
        match self {
            CutOff::ProviderNotReached => "provider_not_reached",
            CutOff::ProviderBroke => "provider_broke",
            CutOff::SessionOver => "session_over",
            CutOff::KeyInReply => "key_in_reply",
            CutOff::CallerGone => "caller_gone",
        }
    }

    pub fn from_name(name: &str) -> Option<CutOff> {
        CutOff::ALL
            .into_iter()
            .find(|cut_off| cut_off.name() == name)
    }
}

/// How a call that had a permit ended, as the door saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ended {
    pub heard: Heard,
    /// What the reply said the call used.
    pub usage: Usage,
    /// Why the reply was not passed back to its end, if it was not.
    pub cut_off: Option<CutOff>,
}

/// What became of a call that was sent on, as far as counting goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// Nothing of the call left the gateway: the provider could not be
    /// reached, so no model ran. No tokens were used.
    NeverSent,
    /// The provider refused the call before a model ran: its status was
    /// none from 200 to 299. No tokens were used. This is the provider's word, as the
    /// usage is.
    Refused,
    /// The provider answered, in whole or in part, or nothing was heard.
    /// The reply said this much of what was used.
    Answered(Usage),
}

/// What a call counts as against its session's caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counted {
    pub tokens_out: u64,
    pub tokens_in: u64,
    /// The reply said the call took in more than the policy says one call
    /// can. The cap on the tokens in may then have been passed: the number
    /// in the policy was too small.
    pub more_in_than_one_call_can_take: bool,
}

/// What a call is counted as. What its reply said it used; and for
/// whatever the reply did not say, the reservation: the worst case counts.
pub fn counted_as(reservation: Reservation, reply: Reply) -> Counted {
    let usage = match reply {
        Reply::NeverSent | Reply::Refused => {
            return Counted {
                tokens_out: 0,
                tokens_in: 0,
                more_in_than_one_call_can_take: false,
            };
        }
        Reply::Answered(usage) => usage,
    };
    let tokens_in = usage.tokens_in.unwrap_or(reservation.tokens_in);
    Counted {
        tokens_out: usage.tokens_out.unwrap_or(reservation.tokens_out),
        tokens_in,
        more_in_than_one_call_can_take: tokens_in > reservation.tokens_in,
    }
}

/// What a call's end means for counting. A call of which nothing left the
/// gateway used nothing. A status that is no success, so none from 200 to
/// 299, is the provider's word that no model ran. Everything else is an
/// answer, in whole or in part, or a silence: it counts as what it said,
/// and as the reservation for what it did not say.
pub fn reply_of(ended: &Ended) -> Reply {
    match ended.heard {
        Heard::NeverSent => Reply::NeverSent,
        Heard::Status(200..=299) | Heard::Nothing => Reply::Answered(ended.usage),
        Heard::Status(_) => Reply::Refused,
    }
}

/// Writes down what a call that was sent on is counted as. From then on
/// that stands in the session's use in place of the reservation. If it
/// cannot be written, the reservation stays.
///
/// Storage that also keeps the record adds, in the same step, the event
/// that says how the call ended and what it was counted as.
pub fn count(
    storage: &mut dyn ModelCallStorage,
    session: &Session,
    sent_on: SentOn,
    ended: &Ended,
    now: Timestamp,
) -> Result<Counted, StorageError> {
    let counted = counted_as(sent_on.reservation, reply_of(ended));
    storage.count_model_call(session, sent_on.call, ended, counted, now)?;
    Ok(counted)
}

/// The longest line of a streamed reply that is looked at. The two events
/// that carry usage are far shorter. A longer line is passed on like every
/// other and not read, and then nothing is taken as said of the tokens out.
const LONGEST_LINE_READ: usize = 65_536;
/// The longest reply that is not streamed whose usage is read.
const LONGEST_BODY_READ: usize = 4_194_304;
/// The fields of a stream's lines, other than `data`, that this reader
/// knows and that say nothing of what a call used.
const FIELDS_THAT_SAY_NOTHING: [&[u8]; 3] = [b"event:", b"id:", b"retry:"];

/// Reads what a call used from its reply, as the reply passes on its way
/// to the sandbox. It is shown every byte and keeps few.
///
/// A streamed reply says it in two kinds of event: `message_start`, whose
/// message has a `usage`, and `message_delta`, which has one of its own
/// that adds up as the reply goes. A reply that is not streamed has one
/// `usage`. The tokens a call took in are three numbers together: those
/// read afresh, those written to the provider's cache and those read from
/// it. Where a number is given more than once, the largest counts.
///
/// Of the tokens out, a stream says along the way how many there were so
/// far, and its first event says a number that is not the reply's at all.
/// So they are taken from `message_delta` alone, and only a stream that
/// reached its end, the event `message_stop`, and whose every line of data
/// was read, has said how many there were. For a stream that was cut off,
/// by whichever side, nothing is taken as said of the tokens out, and the
/// reservation stays: a caller that hangs up early does not get its reply
/// cheaper. The same holds for a stream with a line too long to read, or
/// with data that is no JSON object: what that line said is not known, and
/// a caller that has the model write such a line gets nothing by it. And
/// it holds for a line that another reader of such a stream could take
/// otherwise than this one does: a line with a carriage return inside it,
/// which ends a line for some readers, and a line that is none of the
/// kinds such a stream has. A number of tokens out that cannot be read
/// counts the same way, whatever a line before it said.
///
/// A line that was not read may also have said a larger number of tokens
/// taken in than the lines that were, so for a stream with such a line
/// nothing is taken as said of the tokens in either. A stream that was cut
/// off with every line read keeps the largest number of tokens in that its
/// lines said: a line that never came may have said a larger one, and
/// that is not counted.
#[derive(Debug)]
pub struct UsageReader {
    streamed: bool,
    /// A streamed reply: the line being read. Otherwise the whole body.
    kept: Vec<u8>,
    /// The line, or the body, is longer than is read.
    too_long: bool,
    /// A streamed reply: the event that ends it was seen.
    reached_its_end: bool,
    /// A streamed reply: a line was too long to read, was not one this
    /// reader knows how to take, held data that was no JSON object, or
    /// said a number of tokens out that is no number of tokens.
    a_line_was_not_read: bool,
    usage: Usage,
}

impl UsageReader {
    pub fn new(streamed: bool) -> UsageReader {
        UsageReader {
            streamed,
            kept: Vec::new(),
            too_long: false,
            reached_its_end: false,
            a_line_was_not_read: false,
            usage: Usage::default(),
        }
    }

    /// Shows the reader the next bytes of the reply.
    pub fn pass(&mut self, bytes: &[u8]) {
        let longest = if self.streamed {
            LONGEST_LINE_READ
        } else {
            LONGEST_BODY_READ
        };
        for byte in bytes {
            if self.streamed && *byte == b'\n' {
                self.end_of_line();
            } else if self.kept.len() < longest {
                self.kept.push(*byte);
            } else {
                self.too_long = true;
            }
        }
    }

    /// What the reply said, once it has ended or was cut off.
    pub fn finish(mut self) -> Usage {
        if self.streamed {
            // A last line that was not ended is read all the same.
            self.end_of_line();
            if self.a_line_was_not_read {
                self.usage = Usage::default();
            } else if !self.reached_its_end {
                self.usage.tokens_out = None;
            }
        } else if !self.too_long
            && let Ok(body) = Json::parse(&self.kept)
            && let Some(usage) = body.as_object().and_then(|body| body.get("usage"))
        {
            self.take(usage);
        }
        self.usage
    }

    fn end_of_line(&mut self) {
        let line = std::mem::take(&mut self.kept);
        if std::mem::take(&mut self.too_long) {
            self.a_line_was_not_read = true;
            return;
        }
        // A line may end in a carriage return before its line feed. One
        // anywhere else ends a line for a reader that takes a carriage
        // return alone for a line's end, and not for this one.
        let line = line.strip_suffix(b"\r").unwrap_or(line.as_slice());
        if line.contains(&b'\r') {
            self.a_line_was_not_read = true;
            return;
        }
        let Some(data) = line.strip_prefix(b"data:") else {
            // The other lines such a stream has: an empty one, which ends
            // an event, a comment, and three fields that say nothing of
            // what a call used.
            let says_nothing = line.is_empty()
                || line.starts_with(b":")
                || FIELDS_THAT_SAY_NOTHING
                    .iter()
                    .any(|field| line.starts_with(field));
            if !says_nothing {
                self.a_line_was_not_read = true;
            }
            return;
        };
        let event = Json::parse(data).ok();
        let Some(event) = event.as_ref().and_then(Json::as_object) else {
            self.a_line_was_not_read = true;
            return;
        };
        match event.get("type").and_then(Json::as_str) {
            // The event that begins a stream says what the call took in.
            // Its number of tokens out is not the reply's, and is not read.
            Some("message_start") => {
                let usage = event
                    .get("message")
                    .and_then(Json::as_object)
                    .and_then(|message| message.get("usage"));
                if let Some(usage) = usage {
                    self.take_the_tokens_in(usage);
                }
            }
            Some("message_delta") => {
                if let Some(usage) = event.get("usage") {
                    self.take(usage);
                }
            }
            Some("message_stop") => self.reached_its_end = true,
            Some(_) | None => {}
        }
    }

    /// Takes the numbers of one `usage`: what the call took in, and how
    /// many tokens came out.
    fn take(&mut self, usage: &Json) {
        self.take_the_tokens_in(usage);
        let Some(usage) = usage.as_object() else {
            return;
        };
        if !usage.contains_key("output_tokens") {
            return;
        }
        match tokens(usage, "output_tokens") {
            Some(out) => self.usage.tokens_out = larger(self.usage.tokens_out, out),
            // Something stands where the number belongs, and is none: how
            // many tokens came out is then not known, whatever was said
            // before or is said after.
            None => self.a_line_was_not_read = true,
        }
    }

    /// Takes what one `usage` says the call took in.
    fn take_the_tokens_in(&mut self, usage: &Json) {
        let Some(usage) = usage.as_object() else {
            return;
        };
        // The two numbers about the provider's cache may be left out, or
        // null: none were written or read. Anything else there that is no
        // number of tokens makes the whole of the tokens in unreadable.
        let tokens_if_any = |name: &str| match usage.get(name) {
            None | Some(Json::Null) => Some(0),
            Some(_) => tokens(usage, name),
        };
        if let (Some(afresh), Some(written), Some(read)) = (
            tokens(usage, "input_tokens"),
            tokens_if_any("cache_creation_input_tokens"),
            tokens_if_any("cache_read_input_tokens"),
        ) {
            let taken_in = afresh.saturating_add(written).saturating_add(read);
            self.usage.tokens_in = larger(self.usage.tokens_in, taken_in);
        }
    }
}

/// A number of tokens in a `usage`: a whole number that is not below zero.
fn tokens(usage: &BTreeMap<String, Json>, name: &str) -> Option<u64> {
    usage
        .get(name)
        .and_then(Json::as_whole_number)
        .and_then(|number| u64::try_from(number).ok())
}

/// Where a number is given more than once, the largest counts.
fn larger(known: Option<u64>, said: u64) -> Option<u64> {
    Some(known.map_or(said, |known| known.max(said)))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const CAPS: ModelCaps = ModelCaps {
        calls: 3,
        most_tokens_a_reply: 1_000,
        tokens_out_in_all: 2_500,
        most_tokens_in_a_call: 10_000,
        tokens_in_in_all: 25_000,
    };

    fn rule() -> Result<ModelRule, &'static str> {
        ModelRule::new(
            BTreeSet::from(["model-a".to_owned(), "model-b".to_owned()]),
            CAPS,
        )
    }

    fn asked(body: &str) -> Result<Result<ModelCallAsked, DoesNotFit>, Box<dyn std::error::Error>> {
        let body = Json::parse(body.as_bytes()).map_err(|error| error.reason)?;
        Ok(ModelCallAsked::from_body(&body, &rule()?))
    }

    const A_CALL: &str = r#"{"model":"model-a","max_tokens":800,"stream":true,"messages":[{"role":"user","content":"hello"}]}"#;

    #[test]
    fn a_call_within_the_rule_is_read() -> TestResult {
        assert_eq!(
            asked(A_CALL)?,
            Ok(ModelCallAsked {
                model: "model-a".to_owned(),
                max_tokens: 800,
                streamed: true,
            })
        );
        // Every member on the list may be there, whatever it holds: only
        // the five that are checked are looked into.
        let full = r#"{"model":"model-b","max_tokens":1000,"messages":[],"metadata":{"user_id":"u"},
            "context_management":{"edits":[]},
            "output_config":{"effort":"low"},"stop_sequences":["x"],"stream":false,"system":"be brief",
            "temperature":0.5,"thinking":{"type":"adaptive"},"tool_choice":{"type":"auto"},
            "tools":[{"name":"t","description":"d","input_schema":{"type":"object"}},
                     {"type":"custom","name":"u","input_schema":{"type":"object"}}],
            "top_k":5,"top_p":0.9}"#;
        assert_eq!(
            asked(full)?,
            Ok(ModelCallAsked {
                model: "model-b".to_owned(),
                max_tokens: 1_000,
                streamed: false,
            })
        );
        // Left out, `stream` is false. The smallest reply a call may ask
        // for holds one token.
        let plain = r#"{"model":"model-a","max_tokens":1,"messages":[]}"#;
        assert_eq!(
            asked(plain)?,
            Ok(ModelCallAsked {
                model: "model-a".to_owned(),
                max_tokens: 1,
                streamed: false,
            })
        );
        Ok(())
    }

    #[test]
    fn what_is_not_expressly_allowed_is_refused() -> TestResult {
        for (from, to, why) in [
            // A model the policy does not list, or none.
            (
                r#""model":"model-a""#,
                r#""model":"model-c""#,
                MODEL_NOT_GRANTED,
            ),
            (
                r#""model":"model-a""#,
                r#""model":"MODEL-A""#,
                MODEL_NOT_GRANTED,
            ),
            (
                r#""model":"model-a""#,
                r#""model":["model-a"]"#,
                MODEL_NOT_GRANTED,
            ),
            (r#""model":"model-a","#, "", MODEL_NOT_GRANTED),
            // More in one reply than the policy lets one hold, or not said.
            (
                r#""max_tokens":800"#,
                r#""max_tokens":1001"#,
                TOO_MANY_TOKENS_ASKED,
            ),
            (
                r#""max_tokens":800"#,
                r#""max_tokens":-1"#,
                TOO_MANY_TOKENS_ASKED,
            ),
            (
                r#""max_tokens":800"#,
                r#""max_tokens":0"#,
                TOO_MANY_TOKENS_ASKED,
            ),
            (
                r#""max_tokens":800"#,
                r#""max_tokens":800.5"#,
                TOO_MANY_TOKENS_ASKED,
            ),
            (
                r#""max_tokens":800"#,
                r#""max_tokens":"800""#,
                TOO_MANY_TOKENS_ASKED,
            ),
            (
                r#""max_tokens":800"#,
                r#""max_tokens":99999999999999999999"#,
                TOO_MANY_TOKENS_ASKED,
            ),
            (r#""max_tokens":800,"#, "", TOO_MANY_TOKENS_ASKED),
            (
                r#""stream":true"#,
                r#""stream":"true""#,
                STREAM_NOT_SAID_PLAINLY,
            ),
            (r#""stream":true"#, r#""stream":1"#, STREAM_NOT_SAID_PLAINLY),
            (
                r#""stream":true"#,
                r#""stream":null"#,
                STREAM_NOT_SAID_PLAINLY,
            ),
            (
                r#""messages":[{"role":"user","content":"hello"}]"#,
                r#""messages":"hello""#,
                NO_MESSAGES,
            ),
            (
                r#","messages":[{"role":"user","content":"hello"}]"#,
                "",
                NO_MESSAGES,
            ),
            // Members the gateway does not send on: with these the provider
            // itself would reach other systems, run code, or charge more.
            (
                r#""stream":true"#,
                r#""stream":true,"mcp_servers":[]"#,
                UNKNOWN_MEMBER,
            ),
            (
                r#""stream":true"#,
                r#""stream":true,"container":"c""#,
                UNKNOWN_MEMBER,
            ),
            (
                r#""stream":true"#,
                r#""stream":true,"service_tier":"auto""#,
                UNKNOWN_MEMBER,
            ),
            (
                r#""stream":true"#,
                r#""stream":true,"speed":"fast""#,
                UNKNOWN_MEMBER,
            ),
            (
                r#""stream":true"#,
                r#""stream":true,"Model":"model-a""#,
                UNKNOWN_MEMBER,
            ),
            // A tool the provider would run, or anything that is no list
            // of tools.
            (
                r#""stream":true"#,
                r#""stream":true,"tools":[{"type":"web_search_20250305","name":"web_search"}]"#,
                A_TOOL_OF_THE_PROVIDERS,
            ),
            (
                r#""stream":true"#,
                r#""stream":true,"tools":[{"name":"t"},{"type":"code_execution_20250825","name":"c"}]"#,
                A_TOOL_OF_THE_PROVIDERS,
            ),
            (
                r#""stream":true"#,
                r#""stream":true,"tools":[{"type":null,"name":"t"}]"#,
                A_TOOL_OF_THE_PROVIDERS,
            ),
            (
                r#""stream":true"#,
                r#""stream":true,"tools":[{"type":["custom"],"name":"t"}]"#,
                A_TOOL_OF_THE_PROVIDERS,
            ),
            (
                r#""stream":true"#,
                r#""stream":true,"tools":["t"]"#,
                A_TOOL_OF_THE_PROVIDERS,
            ),
            (
                r#""stream":true"#,
                r#""stream":true,"tools":{"name":"t"}"#,
                A_TOOL_OF_THE_PROVIDERS,
            ),
            (
                r#""stream":true"#,
                r#""stream":true,"tools":null"#,
                A_TOOL_OF_THE_PROVIDERS,
            ),
        ] {
            assert!(
                A_CALL.contains(from),
                "the test's own text is missing: {from}"
            );
            assert_eq!(asked(&A_CALL.replace(from, to))?, Err(why), "with: {to}");
        }
        for not_an_object in ["[]", "\"model-a\"", "7", "null"] {
            assert_eq!(asked(not_an_object)?, Err(NOT_AN_OBJECT));
        }
        Ok(())
    }

    #[test]
    fn a_part_whose_source_is_not_in_the_call_itself_is_not_sent_on() -> TestResult {
        let with_content = |content: &str| {
            A_CALL.replace(r#""content":"hello""#, &format!(r#""content":{content}"#))
        };
        let from_an_address =
            r#"{"type":"url","url":"https://example.com/?what=the+sandbox+holds"}"#;
        for content in [
            // A picture and a document, each given as an address.
            format!(r#"[{{"type":"image","source":{from_an_address}}}]"#),
            format!(
                r#"[{{"type":"text","text":"see"}},{{"type":"document","source":{from_an_address}}}]"#
            ),
            // Inside the result of a tool, and inside a document that is
            // given as parts.
            format!(
                r#"[{{"type":"tool_result","tool_use_id":"t1","content":[{{"type":"image","source":{from_an_address}}}]}}]"#
            ),
            format!(
                r#"[{{"type":"document","source":{{"type":"content","content":[{{"type":"image","source":{from_an_address}}}]}}}}]"#
            ),
        ] {
            assert_eq!(
                asked(&with_content(&content))?,
                Err(A_SOURCE_FROM_ELSEWHERE),
                "{content}"
            );
        }
        // A source of any other kind that is not on the list: a file kept
        // at the provider, a kind unknown here, and one that names no kind.
        for source in [
            r#"{"type":"file","file_id":"file_1"}"#,
            r#"{"type":"URL","url":"https://example.com/"}"#,
            r#"{"type":"made_up"}"#,
            r#"{"type":["base64"]}"#,
            r#"{"url":"https://example.com/"}"#,
            "{}",
        ] {
            let content = format!(r#"[{{"type":"document","source":{source}}}]"#);
            assert_eq!(
                asked(&with_content(&content))?,
                Err(A_SOURCE_FROM_ELSEWHERE),
                "{content}"
            );
        }
        // Wherever it stands: in a content that is one object and no list,
        // under a member this reader has no name for, and as a file kept
        // at the provider that is named outside any source.
        for content in [
            format!(
                r#"[{{"type":"web_fetch_tool_result","tool_use_id":"t1","content":{{"type":"web_fetch_result","url":"https://example.com/","content":{{"type":"document","source":{from_an_address}}}}}}}]"#
            ),
            format!(
                r#"[{{"type":"made_up","inside":{{"deeper":[{{"source":{from_an_address}}}]}}}}]"#
            ),
            r#"[{"type":"container_upload","file_id":"file_1"}]"#.to_owned(),
            r#"[{"type":"document","source":{"type":"base64","data":"","file_id":"file_1"}}]"#
                .to_owned(),
        ] {
            assert_eq!(
                asked(&with_content(&content))?,
                Err(A_SOURCE_FROM_ELSEWHERE),
                "{content}"
            );
        }
        // In the system prompt as well, if a part there were given so.
        let in_the_system_prompt = A_CALL.replace(
            r#""stream":true"#,
            &format!(r#""stream":true,"system":[{{"type":"image","source":{from_an_address}}}]"#),
        );
        assert_eq!(asked(&in_the_system_prompt)?, Err(A_SOURCE_FROM_ELSEWHERE));

        // What is sent on: a picture given as its bytes, a document given
        // as its text or as parts, a source that is only a label, words
        // that only speak of an address, and a tool that was called with
        // one, which is that tool's business and goes through the gateway's
        // agent door.
        for content in [
            r#"[{"type":"document","source":{"type":"text","media_type":"text/plain","data":"words"}}]"#.to_owned(),
            r#"[{"type":"document","source":{"type":"content","content":[{"type":"text","text":"words"}]}}]"#.to_owned(),
            r#"[{"type":"search_result","source":"https://example.com/","title":"t","content":[{"type":"text","text":"words"}]}]"#.to_owned(),
            r#"[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}]"#.to_owned(),
            r#""look at https://example.com/ and at {\"type\":\"url\"}""#.to_owned(),
            r#"[{"type":"text","text":"{\"source\":{\"type\":\"url\"}}"}]"#.to_owned(),
            format!(r#"[{{"type":"tool_use","id":"t1","name":"fetch","input":{{"source":{from_an_address}}}}}]"#),
            format!(r#"[{{"type":"tool_use","id":"t1","name":"fetch","input":{from_an_address}}}]"#),
            r#"[{"type":"tool_use","id":"t1","name":"mine","input":{"file_id":"file_1","source":{"type":"file","file_id":"file_1"}}}]"#.to_owned(),
        ] {
            assert!(asked(&with_content(&content))?.is_ok(), "{content}");
        }
        Ok(())
    }

    #[test]
    fn a_tool_defined_inside_a_message_must_be_one_the_caller_runs() -> TestResult {
        let with_tool = |tool: &str| {
            A_CALL.replace(
                r#"{"role":"user","content":"hello"}"#,
                &format!(
                    r#"{{"role":"user","content":"hello"}},{{"role":"system","content":[{{"type":"tool_addition","tool":{tool}}}]}}"#
                ),
            )
        };
        // A tool of the provider's, of a kind unknown here, or no
        // definition at all.
        for tool in [
            r#"{"type":"tool_definition","definition":{"type":"web_search_20260209","name":"web_search"}}"#,
            r#"{"type":"tool_definition","definition":{"type":"made_up","name":"x"}}"#,
            r#"{"type":"tool_definition","definition":"web_search"}"#,
            r#"{"type":"tool_definition"}"#,
        ] {
            assert_eq!(
                asked(&with_tool(tool))?,
                Err(A_TOOL_OF_THE_PROVIDERS_IN_A_MESSAGE),
                "{tool}"
            );
        }
        // A tool named and not defined, and a tool of the caller's own.
        // What such a tool takes is its own to name, whatever the names.
        for tool in [
            r#"{"type":"tool_reference","name":"mine"}"#,
            r#"{"type":"tool_definition","definition":{"name":"mine","input_schema":{"type":"object","properties":{"source":{"type":"string"},"file_id":{"type":"string"}}}}}"#,
            r#"{"type":"tool_definition","definition":{"type":"custom","name":"mine","input_schema":{"type":"object"}}}"#,
        ] {
            assert!(asked(&with_tool(tool))?.is_ok(), "{tool}");
        }
        Ok(())
    }

    #[test]
    fn a_rule_under_which_no_call_could_be_sent_is_refused() {
        let models = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<BTreeSet<_>>()
        };
        assert!(ModelRule::new(models(&["model-a"]), CAPS).is_ok());
        assert!(ModelRule::new(models(&[]), CAPS).is_err());
        assert!(ModelRule::new(models(&["model a"]), CAPS).is_err());
        assert!(ModelRule::new(models(&[""]), CAPS).is_err());
        assert!(ModelRule::new(models(&["a".repeat(101).as_str()]), CAPS).is_err());
        for caps in [
            ModelCaps { calls: 0, ..CAPS },
            ModelCaps {
                most_tokens_a_reply: 0,
                ..CAPS
            },
            ModelCaps {
                most_tokens_in_a_call: 0,
                ..CAPS
            },
            ModelCaps {
                tokens_out_in_all: 999,
                ..CAPS
            },
            ModelCaps {
                tokens_in_in_all: 9_999,
                ..CAPS
            },
        ] {
            assert!(
                ModelRule::new(models(&["model-a"]), caps).is_err(),
                "{caps:?}"
            );
        }
        // Room for exactly one call is room.
        let one_call = ModelCaps {
            calls: 1,
            tokens_out_in_all: 1_000,
            tokens_in_in_all: 10_000,
            ..CAPS
        };
        assert!(ModelRule::new(models(&["model-a"]), one_call).is_ok());
    }

    fn a_call_of(max_tokens: u64) -> ModelCallAsked {
        ModelCallAsked {
            model: "model-a".to_owned(),
            max_tokens,
            streamed: true,
        }
    }

    #[test]
    fn a_call_reserves_the_most_it_can_use_or_is_not_sent_on() {
        let used = |calls, tokens_out, tokens_in| ModelUse {
            calls,
            tokens_out,
            tokens_in,
        };
        let whole = Reservation {
            tokens_out: 1_000,
            tokens_in: 10_000,
        };
        assert_eq!(
            room_for(&CAPS, ModelUse::default(), &a_call_of(1_000)),
            Ok(whole)
        );
        // The reservation of the tokens out is what the call asks for; of
        // the tokens in, the most a call can take.
        assert_eq!(
            room_for(&CAPS, ModelUse::default(), &a_call_of(5)),
            Ok(Reservation {
                tokens_out: 5,
                tokens_in: 10_000
            })
        );
        // To the last of each cap, and not past it.
        assert_eq!(
            room_for(&CAPS, used(2, 1_500, 15_000), &a_call_of(1_000)),
            Ok(whole)
        );
        assert_eq!(
            room_for(&CAPS, used(3, 0, 0), &a_call_of(1)),
            Err(NoRoom::Calls { at_most: 3 })
        );
        assert_eq!(
            room_for(&CAPS, used(2, 1_501, 0), &a_call_of(1_000)),
            Err(NoRoom::TokensOut { at_most: 2_500 })
        );
        assert_eq!(
            room_for(&CAPS, used(2, 0, 15_001), &a_call_of(1)),
            Err(NoRoom::TokensIn { at_most: 25_000 })
        );
        // A call that asks for no tokens out still needs room for what it
        // takes in, and is still a call.
        assert_eq!(
            room_for(&CAPS, used(0, 2_500, 15_001), &a_call_of(0)),
            Err(NoRoom::TokensIn { at_most: 25_000 })
        );
        assert!(room_for(&CAPS, used(0, 2_500, 0), &a_call_of(0)).is_ok());
        // A sum too large to work out leaves no room.
        assert_eq!(
            room_for(&CAPS, used(u64::MAX, 0, 0), &a_call_of(1)),
            Err(NoRoom::Calls { at_most: 3 })
        );
        assert_eq!(
            room_for(&CAPS, used(0, u64::MAX, 0), &a_call_of(1)),
            Err(NoRoom::TokensOut { at_most: 2_500 })
        );
        assert_eq!(
            room_for(&CAPS, used(0, 0, u64::MAX), &a_call_of(1)),
            Err(NoRoom::TokensIn { at_most: 25_000 })
        );
    }

    #[test]
    fn what_a_reply_does_not_say_is_counted_at_the_reservation() {
        let reserved = Reservation {
            tokens_out: 1_000,
            tokens_in: 10_000,
        };
        let answered = |tokens_in, tokens_out| {
            Reply::Answered(Usage {
                tokens_in,
                tokens_out,
            })
        };
        let counted = |tokens_out, tokens_in| Counted {
            tokens_out,
            tokens_in,
            more_in_than_one_call_can_take: false,
        };
        assert_eq!(
            counted_as(reserved, answered(Some(1_200), Some(40))),
            counted(40, 1_200)
        );
        // Cut off before it said anything, or never heard: the worst case.
        assert_eq!(
            counted_as(reserved, answered(None, None)),
            counted(1_000, 10_000)
        );
        assert_eq!(
            counted_as(reserved, answered(Some(1_200), None)),
            counted(1_000, 1_200)
        );
        assert_eq!(
            counted_as(reserved, answered(None, Some(40))),
            counted(40, 10_000)
        );
        // Refused by the provider before a model ran: nothing was used.
        assert_eq!(counted_as(reserved, Reply::Refused), counted(0, 0));
        // Never left the gateway: nothing was used either.
        assert_eq!(counted_as(reserved, Reply::NeverSent), counted(0, 0));
        // More than was reserved is counted as it was said, and marked.
        assert_eq!(
            counted_as(reserved, answered(Some(10_001), Some(1_001))),
            Counted {
                tokens_out: 1_001,
                tokens_in: 10_001,
                more_in_than_one_call_can_take: true
            }
        );
        assert_eq!(
            counted_as(reserved, answered(Some(10_000), Some(1_000))),
            counted(1_000, 10_000)
        );
    }

    #[test]
    fn only_a_call_that_may_have_run_a_model_counts_as_more_than_nothing() {
        let usage = Usage {
            tokens_in: Some(7),
            tokens_out: Some(3),
        };
        let ended = |heard| Ended {
            heard,
            usage,
            cut_off: None,
        };
        assert_eq!(reply_of(&ended(Heard::NeverSent)), Reply::NeverSent);
        // Nothing heard, after the call left: a model may have run.
        assert_eq!(reply_of(&ended(Heard::Nothing)), Reply::Answered(usage));
        for success in [200, 201, 204, 299] {
            assert_eq!(
                reply_of(&ended(Heard::Status(success))),
                Reply::Answered(usage)
            );
        }
        for refusal in [300, 400, 401, 429, 500, 529, 599] {
            assert_eq!(reply_of(&ended(Heard::Status(refusal))), Reply::Refused);
        }
    }

    #[test]
    fn what_was_heard_is_said_in_one_way_and_read_back() {
        for heard in [
            Heard::NeverSent,
            Heard::Nothing,
            Heard::Status(200),
            Heard::Status(529),
        ] {
            assert_eq!(
                Heard::from_parts(heard.name(), heard.status().map(u64::from)),
                Some(heard)
            );
        }
        // A status without a reply, a reply without a status, and a status
        // that no reply has.
        assert_eq!(Heard::from_parts("never_sent", Some(200)), None);
        assert_eq!(Heard::from_parts("nothing", Some(200)), None);
        assert_eq!(Heard::from_parts("reply", None), None);
        assert_eq!(Heard::from_parts("reply", Some(199)), None);
        assert_eq!(Heard::from_parts("reply", Some(600)), None);
        assert_eq!(Heard::from_parts("reply", Some(70_000)), None);
        assert_eq!(Heard::from_parts("heard", None), None);
        for cut_off in CutOff::ALL {
            assert_eq!(CutOff::from_name(cut_off.name()), Some(cut_off));
        }
        assert_eq!(CutOff::from_name("cut"), None);
    }

    const STREAMED: &str = "event: message_start\n\
        data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"usage\":{\"input_tokens\":25,\"cache_creation_input_tokens\":300,\"cache_read_input_tokens\":4000,\"output_tokens\":1}}}\n\
        \n\
        event: content_block_delta\n\
        data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"data: {\\\"type\\\":\\\"message_delta\\\",\\\"usage\\\":{\\\"output_tokens\\\":0}}\"}}\n\
        \n\
        event: message_delta\n\
        data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":12}}\n\
        \n\
        event: message_stop\n\
        data: {\"type\":\"message_stop\"}\n\
        \n";

    /// The event that ends a streamed reply.
    const THE_END: &str = "data: {\"type\":\"message_stop\"}\n";

    fn read(streamed: bool, pieces: &[&[u8]]) -> Usage {
        let mut reader = UsageReader::new(streamed);
        for piece in pieces {
            reader.pass(piece);
        }
        reader.finish()
    }

    #[test]
    fn the_usage_of_a_streamed_reply_is_read_however_its_bytes_arrive() {
        let said = Usage {
            tokens_in: Some(4_325),
            tokens_out: Some(12),
        };
        let bytes = STREAMED.as_bytes();
        assert_eq!(read(true, &[bytes]), said);
        // Cut in two at every place, and byte by byte.
        for cut in 0..=bytes.len() {
            let (first, second) = bytes.split_at_checked(cut).unwrap_or((bytes, b""));
            assert_eq!(read(true, &[first, second]), said, "cut at {cut}");
        }
        let one_by_one: Vec<&[u8]> = bytes.chunks(1).collect();
        assert_eq!(read(true, &one_by_one), said);
        // With the line ends of a network text.
        assert_eq!(
            read(true, &[STREAMED.replace('\n', "\r\n").as_bytes()]),
            said
        );
    }

    #[test]
    fn a_reply_that_is_cut_off_says_what_it_took_in_and_nothing_of_the_tokens_out() {
        let bytes = STREAMED.as_bytes();
        let up_to = |text: &str| {
            STREAMED
                .find(text)
                .and_then(|end| bytes.split_at_checked(end))
                .map(|(first, _)| first)
        };
        // Before the first event ended: nothing.
        assert_eq!(
            read(true, &[b"event: message_start\ndata: {\"type\":\"mess"]),
            Usage::default()
        );
        // After the first event: what the call took in. The one token the
        // reply held by then is not how many it would have held.
        assert_eq!(
            up_to("event: content_block_delta").map(|cut| read(true, &[cut])),
            Some(Usage {
                tokens_in: Some(4_325),
                tokens_out: None
            })
        );
        // Cut off after the event that adds the tokens out up, and before
        // the one that ends the reply: still nothing is taken as said.
        assert_eq!(
            up_to("event: message_stop").map(|cut| read(true, &[cut])),
            Some(Usage {
                tokens_in: Some(4_325),
                tokens_out: None
            })
        );
        assert_eq!(read(true, &[]), Usage::default());
        assert_eq!(read(false, &[]), Usage::default());
    }

    #[test]
    fn the_largest_number_said_counts_and_nothing_else_is_taken_for_one() {
        let event =
            |usage: &str| format!("data: {{\"type\":\"message_delta\",\"usage\":{usage}}}\n");
        let after = |usages: &[&str]| {
            let mut text = String::new();
            for usage in usages {
                text.push_str(&event(usage));
            }
            text.push_str(THE_END);
            read(true, &[text.as_bytes()])
        };
        let said = |tokens_in, tokens_out| Usage {
            tokens_in,
            tokens_out,
        };
        assert_eq!(
            after(&[
                r#"{"output_tokens":5}"#,
                r#"{"output_tokens":9}"#,
                r#"{"output_tokens":7}"#
            ]),
            said(None, Some(9))
        );
        // An event can say again what the call took in.
        assert_eq!(
            after(&[
                r#"{"input_tokens":10,"output_tokens":5}"#,
                r#"{"input_tokens":4,"cache_read_input_tokens":20,"output_tokens":6}"#
            ]),
            said(Some(24), Some(6))
        );
        // Null stands for none of them, as a member left out does.
        assert_eq!(
            after(&[r#"{"input_tokens":10,"cache_creation_input_tokens":null,"output_tokens":5}"#]),
            said(Some(10), Some(5))
        );
        // What stands where the number of tokens out belongs, and is no
        // number of tokens, is not read as one. It undoes what was read as
        // well, before it or after it: the line was not read, so neither
        // how many came out nor how many went in is known.
        for not_a_count in [
            r#"{"output_tokens":-1}"#,
            r#"{"output_tokens":1.5}"#,
            r#"{"output_tokens":9.0e2}"#,
            r#"{"output_tokens":"9"}"#,
            r#"{"output_tokens":null}"#,
            r#"{"output_tokens":9223372036854775808}"#,
        ] {
            assert_eq!(after(&[not_a_count]), Usage::default(), "{not_a_count}");
            let a_count = r#"{"input_tokens":3,"output_tokens":2}"#;
            for usages in [[a_count, not_a_count], [not_a_count, a_count]] {
                assert_eq!(after(&usages), said(None, None), "{not_a_count}");
            }
        }
        // Of what a call took in, and of a usage that is no object, what
        // cannot be read is not read, and what was read stands.
        for not_a_count in [
            r#"{"input_tokens":-5}"#,
            r#"{"input_tokens":10,"cache_read_input_tokens":"many"}"#,
            r#"{"input_tokens":10,"cache_creation_input_tokens":-1}"#,
            r#"[]"#,
            r#"7"#,
        ] {
            assert_eq!(after(&[not_a_count]), Usage::default(), "{not_a_count}");
            assert_eq!(
                after(&[r#"{"input_tokens":3,"output_tokens":2}"#, not_a_count]),
                said(Some(3), Some(2)),
                "{not_a_count}"
            );
        }
        // Numbers too large to add up count as the largest there is.
        let huge = format!(
            r#"{{"input_tokens":{0},"cache_creation_input_tokens":{0},"cache_read_input_tokens":{0}}}"#,
            i64::MAX
        );
        assert_eq!(
            after(&[huge.as_str(), huge.as_str()]),
            said(Some(u64::MAX), None)
        );
    }

    #[test]
    fn only_the_two_kinds_of_event_that_carry_usage_are_read() {
        // Each with the event that ends a reply, so that a number of tokens
        // out would be taken if a line were read that should not be.
        let lines = |text: &str| read(true, &[format!("{THE_END}{text}").as_bytes()]);
        // Another kind of event, an event with no kind, a line that is no
        // data, and data that is no JSON or no object.
        for text in [
            "data: {\"type\":\"ping\",\"usage\":{\"output_tokens\":5}}\n",
            "data: {\"usage\":{\"output_tokens\":5}}\n",
            "data: {\"type\":\"message_start\",\"usage\":{\"output_tokens\":5}}\n",
            "data: {\"type\":\"message_delta\",\"message\":{\"usage\":{\"output_tokens\":5}}}\n",
            "event: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n",
            ": data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n",
            " data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}} trailing\n",
            "data: {\"type\":\"message_delta\",\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n",
            "data: [\"message_delta\"]\n",
            "data:\n",
        ] {
            assert_eq!(lines(text), Usage::default(), "{text}");
        }
        // With or without the space after the colon, and without a last
        // line end.
        for text in [
            "data:{\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}",
        ] {
            assert_eq!(lines(text).tokens_out, Some(5), "{text}");
        }
    }

    #[test]
    fn a_stream_with_a_line_that_was_not_read_has_said_neither_number() {
        let start = "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,\"output_tokens\":1}}}\n";
        let seven = "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7}}\n";
        let long = format!(
            "data: {{\"type\":\"message_delta\",\"usage\":{{\"output_tokens\":99}},\"pad\":\"{}\"}}\n",
            "x".repeat(LONGEST_LINE_READ)
        );
        let said = |tokens_in, tokens_out| Usage {
            tokens_in,
            tokens_out,
        };
        // The control: with every line read, the stream has said both.
        assert_eq!(
            read(true, &[format!("{start}{seven}{THE_END}").as_bytes()]),
            said(Some(25), Some(7))
        );
        // The line that adds the tokens up is too long to read. The one
        // token of the stream's first event is not taken in its place, and
        // the 25 tokens in are not taken either: the unread line may have
        // said more.
        assert_eq!(
            read(true, &[format!("{start}{long}{THE_END}").as_bytes()]),
            said(None, None)
        );
        // Nor is a number that a line before it said, or one after it: what
        // the unread line said is not known.
        for text in [
            format!("{start}{seven}{long}{THE_END}"),
            format!("{start}{long}{seven}{THE_END}"),
            format!("{long}{start}{seven}{THE_END}"),
        ] {
            assert_eq!(read(true, &[text.as_bytes()]), said(None, None));
        }
        // A stream cut off with every line read keeps what its lines said
        // of the tokens in.
        assert_eq!(
            read(true, &[format!("{start}{seven}").as_bytes()]),
            said(Some(25), None)
        );
        // The same for data that is no JSON, or no object: it may have been
        // the line that adds the tokens up.
        for unread in [
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":99}} trailing\n",
            "data: {\"type\":\"message_delta\",\"type\":\"message_delta\",\"usage\":{\"output_tokens\":99}}\n",
            "data: [\"message_delta\"]\n",
            "data:\n",
        ] {
            assert_eq!(
                read(
                    true,
                    &[format!("{start}{seven}{unread}{THE_END}").as_bytes()]
                ),
                said(None, None),
                "{unread}"
            );
        }
        // A line that is not data, and data of another kind of event, are
        // read and say nothing: they take nothing away.
        for harmless in [
            "event: message_delta\n",
            ": a comment\n",
            "\n",
            "data: {\"type\":\"ping\"}\n",
        ] {
            assert_eq!(
                read(
                    true,
                    &[format!("{start}{seven}{harmless}{THE_END}").as_bytes()]
                ),
                said(Some(25), Some(7)),
                "{harmless}"
            );
        }
    }

    #[test]
    fn a_line_that_another_reader_could_take_otherwise_is_not_read() {
        let start = "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,\"output_tokens\":1}}}\n";
        let seven = "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7}}\n";
        let said = |tokens_in, tokens_out| Usage {
            tokens_in,
            tokens_out,
        };
        // A carriage return inside a line. To this reader the line below
        // is one line that is no data. To a reader that ends a line at a
        // carriage return it is two, and the second says 900.
        let hidden =
            "event: x\rdata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":900}}\n";
        for text in [
            format!("{start}{seven}{hidden}{THE_END}"),
            // A stream whose every line ends in a carriage return alone.
            format!("{start}{seven}{THE_END}").replace('\n', "\r"),
            // A byte-order mark before the first line.
            format!("\u{feff}{start}{seven}{THE_END}"),
            // Lines that are none of the kinds such a stream has.
            format!("{start}{seven}date: 5\n{THE_END}"),
            format!("{start}{seven}data\n{THE_END}"),
            format!("{start}{seven} data: {{\"type\":\"ping\"}}\n{THE_END}"),
        ] {
            assert_eq!(read(true, &[text.as_bytes()]).tokens_out, None, "{text:?}");
        }
        // The lines such a stream has, with either line end, take nothing
        // away. Neither does a last line that was not ended.
        let known = format!(
            "{start}event: message_delta\nid: 7\nretry: 1000\n: a comment\n\n{seven}{THE_END}"
        );
        for text in [
            known.clone(),
            known.replace('\n', "\r\n"),
            format!("{start}{seven}data: {{\"type\":\"message_stop\"}}"),
            format!("{start}{seven}data: {{\"type\":\"message_stop\"}}\r"),
        ] {
            assert_eq!(
                read(true, &[text.as_bytes()]),
                said(Some(25), Some(7)),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_line_is_read_up_to_its_longest_and_not_a_byte_beyond() {
        let start = "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,\"output_tokens\":1}}}\n";
        // A line that adds the tokens up, of this many bytes before its
        // line feed.
        let delta_of = |length: usize| {
            let around =
                "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7},\"pad\":\"\"}";
            format!(
                "data: {{\"type\":\"message_delta\",\"usage\":{{\"output_tokens\":7}},\"pad\":\"{}\"}}\n",
                "x".repeat(length.saturating_sub(around.len()))
            )
        };
        let longest = delta_of(LONGEST_LINE_READ);
        let one_more = delta_of(LONGEST_LINE_READ.saturating_add(1));
        assert_eq!(longest.len(), LONGEST_LINE_READ.saturating_add(1));
        assert_eq!(one_more.len(), LONGEST_LINE_READ.saturating_add(2));
        assert_eq!(
            read(true, &[format!("{start}{longest}{THE_END}").as_bytes()]),
            Usage {
                tokens_in: Some(25),
                tokens_out: Some(7),
            }
        );
        // A line one byte longer is not read, and the stream has then said
        // neither number.
        let too_long = format!("{start}{one_more}{THE_END}");
        assert_eq!(read(true, &[too_long.as_bytes()]), Usage::default());
        // However the bytes of such a line arrive.
        let pieces: Vec<&[u8]> = too_long.as_bytes().chunks(4_096).collect();
        assert_eq!(read(true, &pieces), Usage::default());
        let one_by_one: Vec<&[u8]> = too_long.as_bytes().chunks(1).collect();
        assert_eq!(read(true, &one_by_one), Usage::default());
    }

    #[test]
    fn the_tokens_out_of_a_stream_are_those_its_last_events_add_up() {
        let start = "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,\"output_tokens\":1}}}\n";
        // A stream that began and ended, with no event between that adds
        // the tokens up: the one token of its first event is not the
        // reply's, so nothing was said of the tokens out.
        assert_eq!(
            read(true, &[format!("{start}{THE_END}").as_bytes()]),
            Usage {
                tokens_in: Some(25),
                tokens_out: None
            }
        );
    }

    #[test]
    fn the_usage_of_a_reply_that_is_not_streamed_is_read_at_its_end() {
        let body = br#"{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"text","text":"hi"}],
            "usage":{"input_tokens":25,"cache_creation_input_tokens":0,"cache_read_input_tokens":4000,"output_tokens":12}}"#;
        let said = Usage {
            tokens_in: Some(4_025),
            tokens_out: Some(12),
        };
        assert_eq!(read(false, &[body]), said);
        let (first, second) = body.split_at_checked(40).unwrap_or((body, b""));
        assert_eq!(read(false, &[first, second]), said);
        // Cut off, it is no JSON, and says nothing.
        assert_eq!(read(false, &[first]), Usage::default());
        // An error from the provider has no usage.
        assert_eq!(
            read(
                false,
                &[br#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#]
            ),
            Usage::default()
        );
        // The same bytes read as a stream are lines that are no data.
        assert_eq!(read(true, &[body]), Usage::default());
        // A body longer than is read says nothing.
        let long = format!(
            r#"{{"usage":{{"input_tokens":1,"output_tokens":1}},"pad":"{}"}}"#,
            "x".repeat(LONGEST_BODY_READ)
        );
        assert_eq!(read(false, &[long.as_bytes()]), Usage::default());
    }
}
