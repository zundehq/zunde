//! The part of MCP the agent door speaks: offering tools and running them.
//!
//! Written by hand and kept small (`docs/decisions/0005`). It answers four
//! methods, `initialize`, `ping`, `tools/list` and `tools/call`, in revision
//! 2025-11-25 of the protocol, with one JSON reply for each request and no
//! streams. A message with no `id` is a notice, such as the
//! `notifications/initialized` a client sends once: it is accepted with 202
//! and gets no answer. This code is reached only with a valid session.
//!
//! What is read strictly here (invariant 8): the body must be strict JSON;
//! a message has no members beyond the four JSON-RPC ones; and an
//! `Mcp-Method` or `Mcp-Name` header, if sent, must agree with the body.

use std::collections::BTreeMap;

use platform_core::json::Json;
use platform_core::outcome::Outcome;
use platform_core::record::Rejection;
use platform_core::session::Session;

use crate::gateway::Gateway;
use crate::http::{Reply, Request};
use crate::record;
use crate::tool_call::{self, Counted};

/// The one revision of MCP this gateway speaks.
const REVISION: &str = "2025-11-25";

// JSON-RPC's error codes.
const PARSE_ERROR: i64 = -32_700;
const INVALID_REQUEST: i64 = -32_600;
const METHOD_NOT_FOUND: i64 = -32_601;
const INVALID_PARAMS: i64 = -32_602;
/// A code of the range JSON-RPC leaves to the server: the session has made
/// as many tool calls as it may in all.
const OUT_OF_CALLS: i64 = -32_000;

/// Answers the MCP message in one request from a valid session.
pub fn answer_message(gateway: &Gateway, session: &Session, request: &Request) -> Reply {
    let rejected = |status, code, message: &str| {
        record::count_rejection(gateway, Rejection::NotReadable);
        error_reply(status, &Json::Null, code, message)
    };

    if !matches!(request.header("content-type"), Ok(Some(kind)) if is_json(kind)) {
        return rejected(415, INVALID_REQUEST, "the body must be application/json");
    }
    if !matches!(request.header("mcp-protocol-version"), Ok(None))
        && request.header("mcp-protocol-version") != Ok(Some(REVISION.as_bytes()))
    {
        return rejected(
            400,
            INVALID_REQUEST,
            "MCP-Protocol-Version names a revision this gateway does not speak; it speaks 2025-11-25",
        );
    }

    // The body: one JSON-RPC message with nothing extra in it.
    let message = match Json::parse(&request.body) {
        Ok(message) => message,
        Err(not_json) => {
            return rejected(
                400,
                PARSE_ERROR,
                &format!(
                    "the body is not JSON this gateway accepts: {}",
                    not_json.reason
                ),
            );
        }
    };
    let Some(members) = message.as_object() else {
        return rejected(
            400,
            INVALID_REQUEST,
            "the body must be one JSON-RPC message",
        );
    };
    let no_parameters = BTreeMap::new();
    let (method, id, parameters) = {
        let known = members
            .keys()
            .all(|key| ["jsonrpc", "id", "method", "params"].contains(&key.as_str()));
        let version = members.get("jsonrpc").and_then(Json::as_str);
        let method = members.get("method").and_then(Json::as_str);
        let id = match members.get("id") {
            None => Ok(None),
            Some(id @ (Json::String(_) | Json::Integer(_))) => Ok(Some(id)),
            Some(
                Json::Null
                | Json::Bool(_)
                | Json::UnsupportedNumber
                | Json::Array(_)
                | Json::Object(_),
            ) => Err(()),
        };
        let parameters = match members.get("params") {
            None => Ok(&no_parameters),
            Some(Json::Object(parameters)) => Ok(parameters),
            Some(
                Json::Null
                | Json::Bool(_)
                | Json::Integer(_)
                | Json::UnsupportedNumber
                | Json::String(_)
                | Json::Array(_),
            ) => Err(()),
        };
        match (known, version, method, id, parameters) {
            (true, Some("2.0"), Some(method), Ok(id), Ok(parameters)) => (method, id, parameters),
            _ => {
                return rejected(
                    400,
                    INVALID_REQUEST,
                    "the body is not a JSON-RPC 2.0 request",
                );
            }
        }
    };

    // A message without an id is a notification. It asks for nothing and
    // gets no answer, whatever method it names: a tool is never run for one.
    let Some(id) = id else {
        return Reply {
            status: 202,
            extra_header: None,
            body: Vec::new(),
        };
    };

    let header_agrees = |header: &str, with: &str| match request.header(header) {
        Ok(None) => true,
        Ok(Some(value)) => value == with.as_bytes(),
        Err(_) => false,
    };
    // A header that names the method must name the one the body names
    // (invariant 8). For a tool call the disagreement is an outcome, denied,
    // with its event, like every other tool call that is not let through.
    // For any other method the request is rejected.
    let method_agrees = header_agrees("mcp-method", method);
    if !method_agrees && method != "tools/call" {
        record::count_rejection(gateway, Rejection::NotReadable);
        return error_reply(
            400,
            id,
            INVALID_REQUEST,
            "the Mcp-Method header disagrees with the body",
        );
    }

    match method {
        "tools/call" => {
            let known = parameters
                .keys()
                .all(|key| ["name", "arguments", "_meta"].contains(&key.as_str()));
            let name = parameters.get("name").and_then(Json::as_str);
            let no_arguments = Json::Object(BTreeMap::new());
            let arguments = match parameters.get("arguments") {
                None => Some(&no_arguments),
                Some(arguments @ Json::Object(_)) => Some(arguments),
                Some(
                    Json::Null
                    | Json::Bool(_)
                    | Json::Integer(_)
                    | Json::UnsupportedNumber
                    | Json::String(_)
                    | Json::Array(_),
                ) => None,
            };
            let (true, Some(name), Some(arguments)) = (known, name, arguments) else {
                record::count_rejection(gateway, Rejection::NotReadable);
                return error_reply(
                    200,
                    id,
                    INVALID_PARAMS,
                    "a tool call takes the tool's name and an object of arguments",
                );
            };
            // Every tool call of a session is counted, whatever becomes
            // of it, and before anything else is done for it (invariant
            // 16). A session that has made as many as its policy lets it
            // make in all gets nothing more: no check, no event, no answer
            // but this one. Such calls are counted across all sessions.
            match tool_call::count(gateway, session) {
                Counted::Yes => {}
                Counted::OutOfCalls => {
                    record::count_rejection(gateway, Rejection::OutOfCalls);
                    return error_reply(
                        200,
                        id,
                        OUT_OF_CALLS,
                        "this session has made as many tool calls as its policy allows in all; nothing was done",
                    );
                }
                // A call that could not be counted is not handled: it is
                // refused, as every call is that the gateway could not
                // check, whatever it asked for.
                Counted::CouldNotCount => {
                    let finished = tool_call::refuse_uncounted(gateway, session);
                    return result_reply(id, tool_result(&finished));
                }
            }
            let finished = if method_agrees && header_agrees("mcp-name", name) {
                tool_call::handle(gateway, session, name, arguments)
            } else {
                tool_call::deny_for_disagreeing_header(gateway, session)
            };
            result_reply(id, tool_result(&finished))
        }
        "initialize" => result_reply(
            id,
            Json::object([
                ("protocolVersion", Json::string(REVISION)),
                ("capabilities", Json::object([("tools", Json::object([]))])),
                (
                    "serverInfo",
                    Json::object([
                        ("name", Json::string("gateway")),
                        ("version", Json::string(env!("CARGO_PKG_VERSION"))),
                    ]),
                ),
            ]),
        ),
        "ping" => result_reply(id, Json::object([])),
        "tools/list" => {
            // A session is shown the tools its policy has a rule for, and
            // no others. A call to any other tool is denied (step 2).
            let policy = gateway.policies.named(&session.policy);
            let tools = gateway
                .tools
                .values()
                .filter(|tool| policy.is_some_and(|policy| policy.has_a_rule_for(&tool.name)))
                .map(|tool| {
                    Json::object([
                        ("name", Json::string(tool.name.as_str())),
                        ("description", Json::string(&tool.description)),
                        ("inputSchema", tool.arguments_as_declared.clone()),
                    ])
                })
                .collect();
            result_reply(id, Json::object([("tools", Json::Array(tools))]))
        }
        _ => error_reply(
            200,
            id,
            METHOD_NOT_FOUND,
            "this gateway offers tools only: initialize, ping, tools/list and tools/call",
        ),
    }
}

/// `application/json`, with or without a parameter such as `; charset=utf-8`.
fn is_json(content_type: &[u8]) -> bool {
    let kind = content_type
        .split(|byte| *byte == b';')
        .next()
        .unwrap_or_default();
    kind.trim_ascii().eq_ignore_ascii_case(b"application/json")
}

/// What the agent sees for one tool call: the outcome and, for done and
/// failed, the outside system's answer. Anything but done is marked as an
/// error, so that no agent mistakes it for success.
///
/// A call that ended as done or failed, and whose answer was not handed
/// over, is told why under `reason` and is marked as an error as well: the
/// agent did not get what the outside system said.
fn tool_result(finished: &tool_call::Finished) -> Json {
    let about = match finished.outcome {
        Outcome::Done | Outcome::Failed if !finished.answer_not_handed_over => "answer",
        Outcome::Done
        | Outcome::Failed
        | Outcome::Unresolved
        | Outcome::Denied
        | Outcome::Held
        | Outcome::Refused => "reason",
    };
    let told = Json::object([
        ("outcome", Json::string(finished.outcome.name())),
        (about, Json::string(&finished.told)),
    ]);
    // A value made of strings always has a canonical form. Were it ever
    // not to, the agent is shown an error and never a success.
    let text = told.to_canonical();
    let is_error =
        finished.outcome != Outcome::Done || finished.answer_not_handed_over || text.is_err();
    Json::object([
        (
            "content",
            Json::Array(vec![Json::object([
                ("type", Json::string("text")),
                ("text", Json::String(text.unwrap_or_default())),
            ])]),
        ),
        ("isError", Json::Bool(is_error)),
    ])
}

fn result_reply(id: &Json, result: Json) -> Reply {
    json_reply(
        200,
        Json::object([
            ("jsonrpc", Json::string("2.0")),
            ("id", id.clone()),
            ("result", result),
        ]),
    )
}

fn error_reply(status: u16, id: &Json, code: i64, message: &str) -> Reply {
    json_reply(
        status,
        Json::object([
            ("jsonrpc", Json::string("2.0")),
            ("id", id.clone()),
            (
                "error",
                Json::object([
                    ("code", Json::Integer(code)),
                    ("message", Json::string(message)),
                ]),
            ),
        ]),
    )
}

fn json_reply(status: u16, body: Json) -> Reply {
    match body.to_canonical() {
        Ok(text) => Reply {
            status,
            extra_header: None,
            body: text.into_bytes(),
        },
        // Cannot happen: nothing built here holds an unsupported number.
        // If it ever does, the caller gets an error and not a wrong reply.
        Err(_) => Reply {
            status: 503,
            extra_header: None,
            body: Vec::new(),
        },
    }
}
