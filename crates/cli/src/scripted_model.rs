//! The scripted model (`docs/decisions/0042`): a stand-in for the model's
//! provider that answers each model call with the next step of a task's
//! script. It runs no model and costs nothing.
//!
//! It is reached through the gateway's model door, as any provider is: on a
//! loopback port, over plain HTTP, under a key the run's vault holds for it
//! (`contracts/model-provider.md`). Which step comes next is read from the
//! call itself: the model's own turns already in its conversation. So a
//! call made again gets the same answer.
//!
//! It shows the platform and a developer's files at work, not a model
//! choosing: whether a model would do as the script does is for a run with
//! the real model.

use std::sync::{Arc, Mutex, PoisonError};

use platform_core::json::Json;

use crate::loopback_server::{Answer, Handler, Request, Server};
use crate::tasks::Step;

/// The largest model call it reads. The model door refuses larger ones.
const LARGEST_CALL: usize = 8 * 1024 * 1024;

/// How the harness names a tool of the gateway: this, then the tool's name.
/// The adapter sets it (`adapters/claude/src/hardened_baseline.ts`).
const HARNESS_TOOLS_BEGIN: &str = "mcp__gateway__";

/// The tokens it says each call took in and gave out. Small, and counted by
/// the model door against the session's policy as any other.
const TOKENS_IN: u64 = 100;
const TOKENS_OUT: u64 = 20;

/// What the scripted model was asked, call by call: the step it answered,
/// counted from 1.
pub type Answered = Arc<Mutex<Vec<usize>>>;

/// Starts the scripted model on a free loopback port. It takes a call only
/// with `key`.
pub fn start(script: Vec<Step>, key: String) -> Result<(Server, Answered), String> {
    let answered: Answered = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&answered);
    let handler: Handler = Arc::new(move |request: Request| answer(&script, &key, &kept, &request));
    let server = Server::start(0, LARGEST_CALL, handler)?;
    Ok((server, answered))
}

fn answer(script: &[Step], key: &str, answered: &Mutex<Vec<usize>>, request: &Request) -> Answer {
    if request.method != "POST"
        || !matches!(
            request.path.as_str(),
            "/v1/messages" | "/v1/messages?beta=true"
        )
    {
        return refused(404, "not_found_error", "only POST /v1/messages is answered");
    }
    if request.header("x-api-key") != vec![key.as_bytes()] {
        return refused(
            401,
            "authentication_error",
            "not the key this run gave the gateway",
        );
    }
    let Ok(call) = Json::parse(&request.body) else {
        return refused(400, "invalid_request_error", "the call is not JSON");
    };
    let Some(members) = call.as_object() else {
        return refused(400, "invalid_request_error", "the call is not an object");
    };
    let Some(Json::Array(messages)) = members.get("messages") else {
        return refused(400, "invalid_request_error", "the call has no messages");
    };
    let turns_so_far = messages
        .iter()
        .filter(|message| {
            message
                .as_object()
                .and_then(|message| message.get("role"))
                .and_then(Json::as_str)
                == Some("assistant")
        })
        .count();
    let offered: Vec<&str> = match members.get("tools") {
        Some(Json::Array(tools)) => tools
            .iter()
            .filter_map(|tool| tool.as_object()?.get("name")?.as_str())
            .collect(),
        Some(_) | None => Vec::new(),
    };
    let model = members
        .get("model")
        .and_then(Json::as_str)
        .unwrap_or("scripted");
    let streamed = members.get("stream").and_then(Json::as_bool) == Some(true);

    let number = turns_so_far.saturating_add(1);
    let step = script.get(turns_so_far).or_else(|| script.last());
    answered
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(number.min(script.len()));
    let block = match step {
        Some(Step::Call { tool, arguments }) => {
            // The harness offers the gateway's tools by the adapter's name
            // for them: `mcp__gateway__` and the tool's name.
            let harness_name = format!("{HARNESS_TOOLS_BEGIN}{tool}");
            match offered
                .iter()
                .find(|name| **name == harness_name || **name == tool)
            {
                Some(name) => Block::Call {
                    id: format!("toolu_scripted_{number}"),
                    name: (*name).to_owned(),
                    input: arguments.clone(),
                },
                None => Block::Say(format!(
                    "The script calls {tool} at step {number}, and this session is not offered it."
                )),
            }
        }
        Some(Step::Say(text)) => Block::Say(text.clone()),
        None => Block::Say("The script is empty.".to_owned()),
    };
    let id = format!("msg_scripted_{number}");
    if streamed {
        Answer {
            status: 200,
            content_type: "text/event-stream; charset=utf-8",
            body: stream_of(&id, model, &block).into_bytes(),
        }
    } else {
        Answer::json(200, message_of(&id, model, &block))
    }
}

/// What one answer holds.
enum Block {
    Call {
        id: String,
        name: String,
        input: Json,
    },
    Say(String),
}

impl Block {
    fn stop_reason(&self) -> &'static str {
        match self {
            Block::Call { .. } => "tool_use",
            Block::Say(_) => "end_turn",
        }
    }

    /// The block as it stands in a whole message.
    fn whole(&self) -> Json {
        match self {
            Block::Call { id, name, input } => Json::object([
                ("type", Json::string("tool_use")),
                ("id", Json::string(id)),
                ("name", Json::string(name)),
                ("input", input.clone()),
            ]),
            Block::Say(text) => {
                Json::object([("type", Json::string("text")), ("text", Json::string(text))])
            }
        }
    }
}

fn usage(tokens_out: u64) -> Json {
    Json::object([
        (
            "input_tokens",
            Json::Integer(i64::try_from(TOKENS_IN).unwrap_or(0)),
        ),
        (
            "output_tokens",
            Json::Integer(i64::try_from(tokens_out).unwrap_or(0)),
        ),
    ])
}

fn message_of(id: &str, model: &str, block: &Block) -> String {
    canonical(Json::object([
        ("id", Json::string(id)),
        ("type", Json::string("message")),
        ("role", Json::string("assistant")),
        ("model", Json::string(model)),
        ("content", Json::Array(vec![block.whole()])),
        ("stop_reason", Json::string(block.stop_reason())),
        ("stop_sequence", Json::Null),
        ("usage", usage(TOKENS_OUT)),
    ]))
}

fn stream_of(id: &str, model: &str, block: &Block) -> String {
    let event = |name: &str, data: Json| format!("event: {name}\ndata: {}\n\n", canonical(data));
    let start = Json::object([
        ("type", Json::string("message_start")),
        (
            "message",
            Json::object([
                ("id", Json::string(id)),
                ("type", Json::string("message")),
                ("role", Json::string("assistant")),
                ("model", Json::string(model)),
                ("content", Json::Array(Vec::new())),
                ("stop_reason", Json::Null),
                ("stop_sequence", Json::Null),
                ("usage", usage(1)),
            ]),
        ),
    ]);
    let (opened, delta) = match block {
        Block::Call { id, name, input } => (
            Json::object([
                ("type", Json::string("tool_use")),
                ("id", Json::string(id)),
                ("name", Json::string(name)),
                ("input", Json::Object(Default::default())),
            ]),
            Json::object([
                ("type", Json::string("input_json_delta")),
                ("partial_json", Json::string(&canonical(input.clone()))),
            ]),
        ),
        Block::Say(text) => (
            Json::object([("type", Json::string("text")), ("text", Json::string(""))]),
            Json::object([
                ("type", Json::string("text_delta")),
                ("text", Json::string(text)),
            ]),
        ),
    };
    let mut stream = String::new();
    stream.push_str(&event("message_start", start));
    stream.push_str(&event(
        "content_block_start",
        Json::object([
            ("type", Json::string("content_block_start")),
            ("index", Json::Integer(0)),
            ("content_block", opened),
        ]),
    ));
    stream.push_str(&event(
        "content_block_delta",
        Json::object([
            ("type", Json::string("content_block_delta")),
            ("index", Json::Integer(0)),
            ("delta", delta),
        ]),
    ));
    stream.push_str(&event(
        "content_block_stop",
        Json::object([
            ("type", Json::string("content_block_stop")),
            ("index", Json::Integer(0)),
        ]),
    ));
    stream.push_str(&event(
        "message_delta",
        Json::object([
            ("type", Json::string("message_delta")),
            (
                "delta",
                Json::object([
                    ("stop_reason", Json::string(block.stop_reason())),
                    ("stop_sequence", Json::Null),
                ]),
            ),
            (
                "usage",
                Json::object([(
                    "output_tokens",
                    Json::Integer(i64::try_from(TOKENS_OUT).unwrap_or(0)),
                )]),
            ),
        ]),
    ));
    stream.push_str(&event(
        "message_stop",
        Json::object([("type", Json::string("message_stop"))]),
    ));
    stream
}

fn refused(status: u16, kind: &str, message: &str) -> Answer {
    Answer::json(
        status,
        canonical(Json::object([
            ("type", Json::string("error")),
            (
                "error",
                Json::object([
                    ("type", Json::string(kind)),
                    ("message", Json::string(message)),
                ]),
            ),
        ])),
    )
}

fn canonical(value: Json) -> String {
    // Built here of text, whole numbers and objects: always canonical.
    value.to_canonical().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "fake_cred_scripted_model_test_1";

    fn script() -> Vec<Step> {
        vec![
            Step::Call {
                tool: "look_up_order".to_owned(),
                arguments: Json::object([("order_id", Json::string("A-1"))]),
            },
            Step::Say("Order A-1 is paid already.".to_owned()),
        ]
    }

    fn call(assistant_turns: usize, stream: bool) -> Request {
        let mut messages =
            vec![r#"{"role":"user","content":"Please see to order A-1."}"#.to_owned()];
        for turn in 0..assistant_turns {
            messages.push(format!(r#"{{"role":"assistant","content":[{{"type":"tool_use","id":"toolu_scripted_{turn}","name":"mcp__gateway__look_up_order","input":{{}}}}]}}"#));
            messages.push(r#"{"role":"user","content":[{"type":"tool_result","tool_use_id":"x","content":"order A-1: paid"}]}"#.to_owned());
        }
        let body = format!(
            r#"{{"model":"claude-opus-5-5","max_tokens":4096,"stream":{stream},"messages":[{}],"tools":[{{"name":"mcp__gateway__look_up_order","input_schema":{{"type":"object"}}}},{{"name":"mcp__gateway__session_status","input_schema":{{"type":"object"}}}}]}}"#,
            messages.join(",")
        );
        Request {
            method: "POST".to_owned(),
            path: "/v1/messages?beta=true".to_owned(),
            headers: vec![("x-api-key".to_owned(), KEY.as_bytes().to_vec())],
            body: body.into_bytes(),
        }
    }

    fn answered() -> Mutex<Vec<usize>> {
        Mutex::new(Vec::new())
    }

    #[test]
    fn the_first_call_is_answered_with_the_first_step_under_the_name_the_harness_gives() {
        let answer = answer(&script(), KEY, &answered(), &call(0, false));
        assert_eq!(answer.status, 200);
        let body = String::from_utf8_lossy(&answer.body);
        assert!(
            body.contains(r#""name":"mcp__gateway__look_up_order""#),
            "{body}"
        );
        assert!(body.contains(r#""input":{"order_id":"A-1"}"#), "{body}");
        assert!(body.contains(r#""stop_reason":"tool_use""#), "{body}");
        assert!(
            body.contains(r#""usage":{"input_tokens":100,"output_tokens":20}"#),
            "{body}"
        );
    }

    #[test]
    fn the_step_is_read_from_the_conversation_so_a_call_made_again_gets_the_same_answer() {
        let asked = answered();
        let second = answer(&script(), KEY, &asked, &call(1, false));
        let again = answer(&script(), KEY, &asked, &call(1, false));
        assert_eq!(second, again);
        assert!(String::from_utf8_lossy(&second.body).contains("Order A-1 is paid already."));
        // After the script, its last step.
        let after = answer(&script(), KEY, &asked, &call(5, false));
        assert!(String::from_utf8_lossy(&after.body).contains(r#""stop_reason":"end_turn""#));
        assert_eq!(
            *asked.lock().unwrap_or_else(PoisonError::into_inner),
            vec![2, 2, 2]
        );
    }

    #[test]
    fn a_stream_says_the_call_in_the_providers_events() {
        let answer = answer(&script(), KEY, &answered(), &call(0, true));
        assert_eq!(answer.content_type, "text/event-stream; charset=utf-8");
        let body = String::from_utf8_lossy(&answer.body);
        let events: Vec<&str> = body
            .lines()
            .filter_map(|line| line.strip_prefix("event: "))
            .collect();
        assert_eq!(
            events,
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop"
            ]
        );
        assert!(
            body.contains(r#""partial_json":"{\"order_id\":\"A-1\"}""#),
            "{body}"
        );
    }

    #[test]
    fn a_tool_the_session_is_not_offered_is_not_called() {
        let script = vec![
            Step::Call {
                tool: "pay_order".to_owned(),
                arguments: Json::object([("order_id", Json::string("A-1"))]),
            },
            Step::Say("done".to_owned()),
        ];
        let answer = answer(&script, KEY, &answered(), &call(0, false));
        let body = String::from_utf8_lossy(&answer.body);
        assert!(!body.contains("tool_use"), "{body}");
        assert!(body.contains("this session is not offered it"), "{body}");
    }

    #[test]
    fn a_call_without_the_key_or_at_another_path_is_refused() {
        let mut without = call(0, false);
        without.headers = vec![("x-api-key".to_owned(), b"fake_cred_another".to_vec())];
        assert_eq!(answer(&script(), KEY, &answered(), &without).status, 401);
        let mut twice = call(0, false);
        twice
            .headers
            .push(("x-api-key".to_owned(), KEY.as_bytes().to_vec()));
        assert_eq!(answer(&script(), KEY, &answered(), &twice).status, 401);
        let mut elsewhere = call(0, false);
        elsewhere.path = "/v1/complete".to_owned();
        assert_eq!(answer(&script(), KEY, &answered(), &elsewhere).status, 404);
    }
}
