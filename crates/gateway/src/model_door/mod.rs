//! The model door: where a sandbox's model exit leads (invariant 20;
//! `docs/decisions/0033`).
//!
//! A sandbox has no way to its model's provider. Its harness is pointed at
//! this door, and the door sends a model call on only for a session, only
//! if the call fits what the session's policy grants of a model, and only
//! after the most the call can use has been reserved in the store. The
//! model's key is in the gateway's vault and is put on the call as it is
//! sent on. Nothing in a sandbox ever holds it.
//!
//! Everything arriving here is untrusted, as at the agent door. A request
//! goes through these steps in this order, and stops at the first that
//! fails:
//!
//! 1. one HTTP request is read strictly ([`crate::http`]);
//! 2. it must be the one request a model call is: `POST /v1/messages`;
//! 3. who is calling: the session whose token is in `x-api-key`
//!    ([`Gateway::identify_caller`]);
//! 4. what the session's policy grants of a model, if anything;
//! 5. the headers and the body are held to it
//!    ([`ModelCallAsked::from_body`]);
//! 6. the call is counted and its room reserved, in the store
//!    ([`model_call::reserve`]);
//! 7. it is sent on, and the reply is passed back as it arrives, all but
//!    its end ([`provider::send_on`]);
//! 8. what the reply says the call used is counted, and the event that
//!    tells of the call's end is written with the count
//!    ([`model_call::count`]); then the caller gets the end of the reply.
//!
//! A request that fails before step 6 is no model call. It gets an error
//! and is counted among the rejected requests, and nothing is reserved for
//! it. From step 6 on the call is in the store, and whatever happens after
//! that, it counts: as what its reply said it used, or else as the most it
//! could have used.

mod provider;
mod tls;

use std::net::{SocketAddr, TcpStream};

use platform_core::json::Json;
use platform_core::model_call::{self, ModelCallAsked, ModelPermit, NoRoom};
use platform_core::record::Rejection;
use platform_core::secret::Secret;
use platform_core::session::{self, Session};

use crate::clock;
use crate::crash_point;
use crate::gateway::{Caller, Gateway};
use crate::http::{self, NotRead, Reply, Request, SentTwice};
use crate::record;

pub use provider::{ModelProvider, Reach};

/// A gateway's model door: where it listens, and where it sends model
/// calls on. The operator door says the address to whoever asks, so that a
/// sandbox is pointed at this gateway's own door.
pub struct ModelDoor {
    pub address: SocketAddr,
    pub provider: ModelProvider,
    /// How the provider is reached: made from the provider's `at` when the
    /// gateway starts.
    pub reach: Reach,
}

/// The most connections handled at once. A model call can take minutes,
/// and each holds its request in memory, so the number is smaller than the
/// agent door's.
pub const MOST_CONNECTIONS: usize = 64;
/// The largest body of a model call. A long conversation is some hundreds
/// of kilobytes; one with pictures in it is more.
const LARGEST_MODEL_CALL: usize = 8_388_608;

/// The two forms of the one path. The harness sends the second, and the
/// call is sent on to the form it came by.
const PATHS: [&str; 2] = ["/v1/messages", "/v1/messages?beta=true"];

/// Handles one connection: one request, one reply, and the connection is
/// closed.
pub fn handle_connection(gateway: &Gateway, stream: &mut TcpStream) {
    // Only a gateway that has a model door listens for these connections.
    let Some(door) = &gateway.model_door else {
        return;
    };
    let request = match http::read_request(stream, LARGEST_MODEL_CALL) {
        Ok(request) => request,
        Err(NotRead::NothingSent) => return,
        Err(NotRead::NotAcceptable { status, why }) => {
            record::count_rejection(gateway, Rejection::ModelCallNotReadable);
            http::write_reply(stream, &refusal(status, "invalid_request_error", why, STOP));
            return;
        }
    };
    let admitted = match admit(gateway, &door.provider, &request) {
        Ok(admitted) => admitted,
        Err(reply) => {
            http::write_reply(stream, &reply);
            return;
        }
    };

    crash_point::reached("after_model_call_reserved");

    // Step 7. From here on the reply is the provider's, passed back as it
    // arrives; `send_on` writes it to the stream itself, all but its end.
    let checked = provider::Checked {
        session: &admitted.session,
        path: admitted.path,
        body: &request.body,
        beta_features: &admitted.beta_features,
        streamed: admitted.streamed,
    };
    let (sent_on, ended, last_words) = provider::send_on(
        gateway,
        &door.provider,
        &door.reach,
        admitted.permit,
        &checked,
        stream,
    );

    crash_point::reached("after_model_reply_passed");

    // Step 8. What the call counts as is `core`'s to say
    // ([`model_call::reply_of`]). The store writes the count and the event
    // that tells of the call's end in one step.
    let call = sent_on.call();
    let counted = clock::now().and_then(|now| {
        gateway
            .with_store(|store| model_call::count(store, &admitted.session, sent_on, &ended, now))
    });
    if counted.is_none() {
        // The call stays at what it reserved, which is the most it can
        // have used. Its event was not written, and the next event of the
        // gateway's own says that one is missing.
        record::count_one_not_written(gateway);
        eprintln!(
            "gateway: model call {} of a session could not be counted; it stays at what it reserved",
            call.0
        );
    }
    // Only now is the caller told that its call has ended. One that asks
    // again at once finds this call counted, and not at its reservation.
    last_words.send();
}

/// A request that passed steps 2 to 6.
struct Admitted {
    session: Session,
    permit: ModelPermit,
    /// The form of the path the request came by: one of [`PATHS`].
    path: &'static str,
    /// The beta features the call names, each of them on the provider's
    /// list, as they are sent on.
    beta_features: String,
    streamed: bool,
}

/// An honest harness that is told this does not ask again.
const STOP: Option<(&str, &str)> = Some(("x-should-retry", "false"));

/// Steps 2 to 6. An `Err` is the reply that refuses the request; by then
/// the rejection is counted.
fn admit(
    gateway: &Gateway,
    provider: &ModelProvider,
    request: &Request,
) -> Result<Admitted, Reply> {
    let rejected = |rejection, status, kind, why, stop| {
        record::count_rejection(gateway, rejection);
        refusal(status, kind, why, stop)
    };
    let not_readable = |status, why| {
        rejected(
            Rejection::ModelCallNotReadable,
            status,
            "invalid_request_error",
            why,
            STOP,
        )
    };
    let does_not_fit = |why| {
        rejected(
            Rejection::ModelCallDoesNotFit,
            400,
            "invalid_request_error",
            why,
            STOP,
        )
    };
    let could_not_check = || {
        // Not marked with STOP: what could not be checked now may be
        // checked a moment later, and asking again is harmless.
        rejected(
            Rejection::CouldNotCheck,
            503,
            "api_error",
            "the gateway could not check the model call; nothing was sent on",
            None,
        )
    };

    // Step 2. What is sent on is the form of the path as it is written
    // here, not as the caller wrote it.
    let Some(path) = PATHS.iter().find(|path| **path == request.path).copied() else {
        return Err(rejected(
            Rejection::ModelCallNotReadable,
            404,
            "not_found_error",
            "there is nothing at this path",
            STOP,
        ));
    };
    if request.method != "POST" {
        return Err(not_readable(405, "only POST is accepted"));
    }
    if !matches!(request.header("origin"), Ok(None)) {
        return Err(not_readable(
            403,
            "requests that carry an Origin are not accepted",
        ));
    }

    // Step 3. The same answer for a missing token, a wrong one, an expired
    // one and one whose session the operator ended.
    let no_valid_token = || {
        rejected(
            Rejection::ModelCallWithoutSession,
            403,
            "permission_error",
            "no valid session token",
            STOP,
        )
    };
    let Some(token) = session_token(request) else {
        return Err(no_valid_token());
    };
    let session = match gateway.identify_caller(&token) {
        Caller::Session(session) => session,
        Caller::NoValidToken => return Err(no_valid_token()),
        Caller::CouldNotCheck => return Err(could_not_check()),
    };

    // Step 4.
    let Some(rule) = gateway
        .policies
        .named(&session.policy)
        .and_then(|policy| policy.model())
    else {
        return Err(rejected(
            Rejection::ModelCallDoesNotFit,
            403,
            "permission_error",
            "the session's policy grants no model call",
            STOP,
        ));
    };

    // Step 5.
    if !matches!(
        request.header("anthropic-version"),
        Ok(Some(version)) if version == provider.api_version.as_bytes()
    ) {
        return Err(does_not_fit(
            "anthropic-version must be given once, and be the version this gateway sends on",
        ));
    }
    let named = match request.header("anthropic-beta") {
        Ok(named) => named,
        Err(SentTwice) => return Err(does_not_fit("anthropic-beta was sent more than once")),
    };
    let Some(beta_features) = beta_features_named(named, &provider.beta_features) else {
        return Err(does_not_fit(
            "anthropic-beta names a feature that this gateway does not send on to a model",
        ));
    };
    let Ok(body) = Json::parse(&request.body) else {
        return Err(does_not_fit(
            "the body is not JSON as this gateway reads it: one value, no name twice, nothing after its end",
        ));
    };
    let asked = ModelCallAsked::from_body(&body, rule).map_err(does_not_fit)?;

    // Step 6. The session is looked at again in the use of the store that
    // reserves: one that ended since step 3 reserves nothing.
    let Some(now) = clock::now() else {
        return Err(could_not_check());
    };
    let reserved = gateway.with_store(|store| {
        if !session::still_running(store, &session.id, now)? {
            return Ok(None);
        }
        model_call::reserve(store, &session, rule, &asked, now).map(Some)
    });
    let permit = match reserved {
        Some(Some(Ok(permit))) => permit,
        Some(Some(Err(no_room))) => {
            return Err(rejected(
                Rejection::ModelCallNoRoom,
                429,
                "rate_limit_error",
                no_room_said(no_room),
                STOP,
            ));
        }
        Some(None) => return Err(no_valid_token()),
        None => return Err(could_not_check()),
    };
    Ok(Admitted {
        session,
        permit,
        path,
        beta_features,
        streamed: asked.streamed,
    })
}

/// The session token: the value of `x-api-key`, where the sandbox's edge
/// puts it in place of the placeholder the harness was given as its key.
/// `None` if the header is missing or sent twice.
fn session_token(request: &Request) -> Option<Secret> {
    let value = request.header("x-api-key").ok()??;
    Some(Secret::new(std::str::from_utf8(value).ok()?.to_owned()))
}

/// The beta features a call names in `anthropic-beta`, joined as they are
/// sent on. `None` if it names one that is not on the provider's list.
/// What is sent on is made of the list's own names, and of nothing the
/// caller wrote.
fn beta_features_named(named: Option<&[u8]>, on_the_list: &[String]) -> Option<String> {
    let Some(named) = named else {
        return Some(String::new());
    };
    let mut allowed = Vec::new();
    for feature in std::str::from_utf8(named).ok()?.split(',') {
        let listed = on_the_list
            .iter()
            .find(|listed| listed.as_str() == feature.trim())?;
        allowed.push(listed.as_str());
    }
    Some(allowed.join(","))
}

/// The words for a session that has no room. They name the cap, which is
/// the session's own policy's, and nothing else.
fn no_room_said(no_room: NoRoom) -> &'static str {
    match no_room {
        NoRoom::Calls { .. } => {
            "this session has made as many model calls as its policy lets it; nothing was sent on"
        }
        NoRoom::TokensOut { .. } => {
            "with the tokens this reply may hold, this session's replies could hold more than its \
             policy lets them hold in all; nothing was sent on"
        }
        NoRoom::TokensIn { .. } => {
            "with the tokens one call can take in, this session's calls could take in more than its \
             policy lets them in all; nothing was sent on"
        }
    }
}

/// A reply that refuses, in the shape the provider's own errors have, so
/// that a harness shows its words. The message is one of this gateway's own
/// fixed sentences.
fn refusal(
    status: u16,
    kind: &'static str,
    why: &'static str,
    extra_header: Option<(&'static str, &'static str)>,
) -> Reply {
    let body = Json::object([
        ("type", Json::string("error")),
        (
            "error",
            Json::object([("type", Json::string(kind)), ("message", Json::string(why))]),
        ),
    ])
    .to_canonical()
    .unwrap_or_default();
    Reply {
        status,
        extra_header,
        body: body.into_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_beta_features_on_the_list_are_sent_on_and_in_the_lists_own_words() {
        let on_the_list = ["feature-a".to_owned(), "feature-b".to_owned()];
        let named = |text: &'static str| beta_features_named(Some(text.as_bytes()), &on_the_list);
        // A call that names none sends none on.
        assert_eq!(beta_features_named(None, &on_the_list), Some(String::new()));
        assert_eq!(named("feature-a"), Some("feature-a".to_owned()));
        // Blanks around a name are the caller's, and do not go on.
        assert_eq!(
            named("feature-b , feature-a"),
            Some("feature-b,feature-a".to_owned())
        );
        // One name that is not on the list refuses the call, wherever it
        // stands, and so does a name that is only nearly one of the list's.
        for not_on_it in [
            "feature-c",
            "feature-a,feature-c",
            "feature-c,feature-a",
            "feature-a,",
            ",feature-a",
            "",
            "Feature-a",
            "feature-a\r\nx-api-key: other",
            "feature-a;q=1",
        ] {
            assert_eq!(named(not_on_it), None, "{not_on_it:?}");
        }
        assert_eq!(beta_features_named(Some(&[0xff, 0xfe]), &on_the_list), None);
        // A gateway that lists none sends none on.
        assert_eq!(beta_features_named(Some(b"feature-a"), &[]), None);
    }

    #[test]
    fn a_refusal_has_the_shape_of_the_providers_errors() -> Result<(), String> {
        let reply = refusal(429, "rate_limit_error", "no room", STOP);
        assert_eq!(reply.status, 429);
        assert_eq!(reply.extra_header, Some(("x-should-retry", "false")));
        let body = Json::parse(&reply.body).map_err(|error| error.reason)?;
        let error = body
            .as_object()
            .and_then(|members| members.get("error"))
            .and_then(Json::as_object)
            .ok_or("no error member")?;
        assert_eq!(
            error.get("type").and_then(Json::as_str),
            Some("rate_limit_error")
        );
        assert_eq!(error.get("message").and_then(Json::as_str), Some("no room"));
        Ok(())
    }
}
