//! The agent door: the only gateway address a sandbox can reach.
//!
//! Everything arriving here is untrusted. The door does three things, in
//! this order, and stops at the first that fails:
//!
//! 1. reads one HTTP request strictly ([`crate::http`]);
//! 2. finds out who is calling, from the session token
//!    ([`Gateway::identify_caller`], step 1 of `docs/invariants.md`;
//!    invariant 1);
//! 3. hands a request from a valid session to the MCP layer ([`mcp`]).
//!
//! A request that fails 1 or 2 is not a tool call. It gets an error and an
//! event, and nothing is written to the ledger.

mod mcp;

use std::net::TcpStream;

use platform_core::json::Json;
use platform_core::record::Rejection;
use platform_core::secret::Secret;

use crate::gateway::{Caller, Gateway};
use crate::http::{self, NotRead, Reply, Request};
use crate::record;

/// The most connections handled at once. One more is closed unanswered.
pub const MOST_CONNECTIONS: usize = 256;
/// The largest body of a request: a tool call's arguments are small.
const LARGEST_BODY: usize = 1_048_576;

/// Handles one connection: one request, one reply, and the connection is
/// closed.
pub fn handle_connection(gateway: &Gateway, stream: &mut TcpStream) {
    let reply = match http::read_request(stream, LARGEST_BODY) {
        Ok(request) => answer_request(gateway, &request),
        Err(NotRead::NothingSent) => return,
        Err(NotRead::NotAcceptable { status, why }) => {
            record::count_rejection(gateway, Rejection::NotReadable);
            problem(status, why, None)
        }
    };
    http::write_reply(stream, &reply);
}

fn answer_request(gateway: &Gateway, request: &Request) -> Reply {
    let rejected = |rejection, status, why, extra_header| {
        record::count_rejection(gateway, rejection);
        problem(status, why, extra_header)
    };
    if request.path != "/mcp" {
        return rejected(
            Rejection::NotReadable,
            404,
            "there is nothing at this path",
            None,
        );
    }
    if request.method != "POST" {
        return rejected(
            Rejection::NotReadable,
            405,
            "only POST is accepted",
            Some(("Allow", "POST")),
        );
    }
    // A browser adds an Origin header; nothing in a sandbox needs one. This
    // closes the door to a web page that tries to reach a local address.
    if !matches!(request.header("origin"), Ok(None)) {
        return rejected(
            Rejection::NotReadable,
            403,
            "requests that carry an Origin are not accepted",
            None,
        );
    }

    // Step 1: who is calling. The same answer for a missing token, a wrong
    // one, an expired one and one whose session the operator ended, so that
    // trying teaches nothing.
    let no_valid_token = || {
        rejected(
            Rejection::NoValidSessionToken,
            401,
            "no valid session token",
            Some(("WWW-Authenticate", "Bearer")),
        )
    };
    let Some(token) = bearer_token(request) else {
        return no_valid_token();
    };
    match gateway.identify_caller(&token) {
        Caller::Session(session) => mcp::answer_message(gateway, &session, request),
        Caller::NoValidToken => no_valid_token(),
        Caller::CouldNotCheck => rejected(
            Rejection::CouldNotCheck,
            503,
            "the gateway could not check the request; nothing was done",
            None,
        ),
    }
}

/// The token from `Authorization: Bearer <token>`, held as a secret from
/// here on. `None` if the header is missing, sent twice or shaped otherwise.
fn bearer_token(request: &Request) -> Option<Secret> {
    let value = request.header("authorization").ok()??;
    let token = std::str::from_utf8(value).ok()?.strip_prefix("Bearer ")?;
    Some(Secret::new(token.to_owned()))
}

/// A reply that says what was wrong, for a request that is not a tool call.
/// The message is one of this gateway's own fixed sentences.
fn problem(
    status: u16,
    why: &'static str,
    extra_header: Option<(&'static str, &'static str)>,
) -> Reply {
    let body = Json::object([("error", Json::string(why))])
        .to_canonical()
        .unwrap_or_default();
    Reply {
        status,
        extra_header,
        body: body.into_bytes(),
    }
}
