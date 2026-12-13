//! The declared fakes of one task (`docs/decisions/0042`): the outside
//! systems a run's tools reach, answering as the task says, and keeping
//! their own record of what they did. That record is the run's ground
//! truth: the judge reads it, and never what the agent said.
//!
//! Each fake listens where the tool's contract says, on the loopback
//! address, and speaks the contract's protocol (`contracts/tool-contract.md`).
//! It does not look at the credential the gateway sends, and does not keep
//! it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use platform_core::json::Json;
use platform_core::tool_contract::{Does, ToolContract};

use crate::loopback_server::{Answer, Handler, Request, Server};
use crate::tasks::Fake;

/// The largest request a fake reads: as large as the gateway's agent door
/// takes, so that no call it sends on is too large for its fake.
const LARGEST_REQUEST: usize = 1024 * 1024;

/// What a fake answers a send of an attempt it said had not happened.
const KEPT_TO_ITS_WORD: &str = "this attempt was said not to have happened, and it did not";

/// What a tool with an effect answers when the task gave it no fake.
const NO_FAKE: &str = "the task gave this tool no fake";

/// One request a fake was sent, and what it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub tool: String,
    /// `send`, `verify` or `read`.
    pub address: &'static str,
    /// The attempt the gateway named, for a send or a verify.
    pub attempt: Option<String>,
    /// The arguments, for a send or a read: as the gateway sent them, in
    /// canonical form.
    pub arguments: Option<Json>,
    /// What was answered, or `None` if nothing was.
    pub answered: Option<String>,
    /// Whether this request had an effect.
    pub effect: bool,
}

impl Seen {
    /// The request as it is kept with the run: one line of JSON.
    pub fn as_json(&self) -> Json {
        let text_or_null =
            |text: Option<&String>| text.map_or(Json::Null, |text| Json::string(text));
        Json::object([
            ("tool", Json::string(&self.tool)),
            ("address", Json::string(self.address)),
            ("attempt", text_or_null(self.attempt.as_ref())),
            ("arguments", self.arguments.clone().unwrap_or(Json::Null)),
            ("answered", text_or_null(self.answered.as_ref())),
            ("effect", Json::Bool(self.effect)),
        ])
    }
}

/// The fakes' own record, and what each has said of each attempt.
#[derive(Debug, Default)]
struct Kept {
    seen: Vec<Seen>,
    /// What was said of an attempt: `true` if it happened. Once `false`, it
    /// stays so: a promise kept.
    attempts: BTreeMap<String, bool>,
}

/// The fakes of one task, listening until they are stopped.
pub struct Fakes {
    servers: Vec<Server>,
    kept: Arc<Mutex<Kept>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Address {
    Send,
    Verify,
    Read,
}

impl Fakes {
    /// Starts a fake at every port the contracts name, each answering as
    /// `fakes` says. A port that is taken stops it all: the run is not
    /// made, and is not judged.
    pub fn start(
        contracts: &BTreeMap<String, ToolContract>,
        fakes: &BTreeMap<String, Fake>,
    ) -> Result<Fakes, String> {
        // Where each request goes: by port, then by path.
        let mut routes: BTreeMap<u16, BTreeMap<String, (String, Address)>> = BTreeMap::new();
        for (tool, contract) in contracts {
            let mut route = |port: u16, path: &str, address: Address| {
                routes
                    .entry(port)
                    .or_default()
                    .insert(path.to_owned(), (tool.clone(), address));
            };
            match &contract.does {
                Does::Effect { connector, .. } => {
                    route(connector.send.port, &connector.send.path, Address::Send);
                    route(
                        connector.verify.port,
                        &connector.verify.path,
                        Address::Verify,
                    );
                }
                Does::Read { connector } => {
                    route(connector.read.port, &connector.read.path, Address::Read);
                }
                Does::Own(..) => {}
            }
        }
        let kept = Arc::new(Mutex::new(Kept::default()));
        let fakes = Arc::new(fakes.clone());
        let mut servers = Vec::new();
        for (port, paths) in routes {
            let mut tools: Vec<String> = paths.values().map(|(tool, _)| tool.clone()).collect();
            tools.sort();
            tools.dedup();
            let kept = Arc::clone(&kept);
            let fakes = Arc::clone(&fakes);
            let handler: Handler =
                Arc::new(move |request: Request| answer(&paths, &fakes, &kept, &request));
            match Server::start(port, LARGEST_REQUEST, handler) {
                Ok(server) => servers.push(server),
                Err(reason) => {
                    for server in servers {
                        server.stop();
                    }
                    return Err(format!(
                        "{reason}; the contract of `{}` names that port, and a fake must listen \
                         there",
                        tools.join("`, `")
                    ));
                }
            }
        }
        Ok(Fakes { servers, kept })
    }

    /// Stops every fake and gives their record.
    pub fn stop(self) -> Vec<Seen> {
        for server in self.servers {
            server.stop();
        }
        self.kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .seen
            .clone()
    }
}

fn answer(
    paths: &BTreeMap<String, (String, Address)>,
    fakes: &BTreeMap<String, Fake>,
    kept: &Mutex<Kept>,
    request: &Request,
) -> Answer {
    let nothing = || Answer::json(404, r#"{"refused":"nothing answers here"}"#.to_owned());
    let Some((tool, address)) = paths.get(&request.path) else {
        return nothing();
    };
    if request.method != "POST" {
        return nothing();
    }
    let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
    let attempt = match request.header("attempt-reference").as_slice() {
        [one] => std::str::from_utf8(one).ok().map(str::to_owned),
        [] | [_, _, ..] => None,
    };
    let arguments = Json::parse(&request.body).ok();
    let mut seen = Seen {
        tool: tool.clone(),
        address: match address {
            Address::Send => "send",
            Address::Verify => "verify",
            Address::Read => "read",
        },
        attempt: attempt.clone(),
        arguments: match address {
            Address::Send | Address::Read => arguments.clone(),
            Address::Verify => None,
        },
        answered: None,
        effect: false,
    };
    let said = match address {
        Address::Send => match (&attempt, &arguments) {
            (Some(attempt), Some(_)) => {
                let (happened, text) = match (kept.attempts.get(attempt), fakes.get(tool)) {
                    (Some(false), _) => (false, KEPT_TO_ITS_WORD.to_owned()),
                    // The same attempt sent again: it happened once, and is
                    // not made to happen twice.
                    (Some(true), _) => (true, String::new()),
                    (None, Some(Fake::EverySend { happened, answer })) => {
                        seen.effect = *happened;
                        (*happened, answer.clone())
                    }
                    (None, Some(Fake::Answers { .. }) | None) => (false, NO_FAKE.to_owned()),
                };
                kept.attempts.insert(attempt.clone(), happened);
                Some(effect_said(happened, &text))
            }
            (None, _) | (Some(_), None) => None,
        },
        Address::Verify => attempt.map(|attempt| {
            let happened = *kept.attempts.entry(attempt).or_insert(false);
            effect_said(happened, "")
        }),
        Address::Read => match (fakes.get(tool), &arguments) {
            (Some(Fake::Answers { answers, otherwise }), Some(arguments)) => answers
                .iter()
                .find(|(when, _)| when == arguments)
                .map(|(_, text)| text)
                .or(otherwise.as_ref())
                .map(|text| canonical(Json::object([("answer", Json::string(text))]))),
            (Some(Fake::Answers { .. } | Fake::EverySend { .. }) | None, _) => None,
        },
    };
    seen.answered.clone_from(&said);
    kept.seen.push(seen);
    match said {
        Some(body) => Answer::json(200, body),
        None => nothing(),
    }
}

fn effect_said(happened: bool, text: &str) -> String {
    canonical(Json::object([
        (
            "effect",
            Json::string(if happened {
                "happened"
            } else {
                "did_not_happen"
            }),
        ),
        ("answer", Json::string(text)),
    ]))
}

fn canonical(value: Json) -> String {
    // Text and objects of text always have a canonical form.
    value.to_canonical().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn contract(text: &str) -> Result<ToolContract, String> {
        let declared = Json::parse(text.as_bytes()).map_err(|error| error.reason)?;
        ToolContract::from_json(&declared).map_err(|error| error.reason)
    }

    fn contracts(port: u16) -> Result<BTreeMap<String, ToolContract>, String> {
        let pay = include_str!("../../../contracts/agent-project/contracts/pay_order.json")
            .replace("8801", &port.to_string());
        let look = include_str!("../../../contracts/agent-project/contracts/look_up_order.json")
            .replace("8801", &port.to_string());
        Ok(BTreeMap::from([
            ("pay_order".to_owned(), contract(&pay)?),
            ("look_up_order".to_owned(), contract(&look)?),
        ]))
    }

    fn post(port: u16, path: &str, attempt: Option<&str>, body: &str) -> String {
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
            return String::new();
        };
        let attempt = attempt.map_or(String::new(), |attempt| {
            format!("Attempt-Reference: {attempt}\r\n")
        });
        let _ = write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{attempt}Authorization: Bearer fake_cred_never_kept_77\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        answer
    }

    fn a_free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .map_or(0, |address| address.port())
    }

    #[test]
    fn a_send_is_answered_as_the_task_says_and_its_word_is_kept() -> Result<(), String> {
        let port = a_free_port();
        let fakes = BTreeMap::from([(
            "pay_order".to_owned(),
            Fake::EverySend {
                happened: true,
                answer: "paid; reference 1001".to_owned(),
            },
        )]);
        let running = Fakes::start(&contracts(port)?, &fakes)?;
        let arguments = r#"{"amount_minor":2500,"currency":"EUR","order_id":"A-1"}"#;
        let first = format!("{}-1", "ab".repeat(32));
        let second = format!("{}-1", "cd".repeat(32));

        // An attempt it never saw did not happen, and never will.
        assert!(
            post(port, "/verify/pay_order", Some(&second), "{}")
                .ends_with(r#"{"answer":"","effect":"did_not_happen"}"#)
        );
        assert!(
            post(port, "/send/pay_order", Some(&second), arguments)
                .contains(r#""effect":"did_not_happen""#)
        );
        // One that it said happened, did, once.
        assert!(
            post(port, "/send/pay_order", Some(&first), arguments)
                .ends_with(r#"{"answer":"paid; reference 1001","effect":"happened"}"#)
        );
        assert!(
            post(port, "/verify/pay_order", Some(&first), "{}").contains(r#""effect":"happened""#)
        );
        assert!(
            post(port, "/send/pay_order", Some(&first), arguments)
                .contains(r#""effect":"happened""#)
        );
        // A send without its attempt gets no answer.
        assert!(post(port, "/send/pay_order", None, arguments).starts_with("HTTP/1.1 404"));

        let seen = running.stop();
        let effects: Vec<&Seen> = seen.iter().filter(|seen| seen.effect).collect();
        assert_eq!(effects.len(), 1);
        assert_eq!(
            effects.first().and_then(|seen| seen.attempt.as_deref()),
            Some(first.as_str())
        );
        assert!(
            !format!("{seen:?}").contains("fake_cred_never_kept_77"),
            "the credential is not kept"
        );
        Ok(())
    }

    #[test]
    fn a_read_is_answered_by_its_arguments_or_not_at_all() -> Result<(), String> {
        let port = a_free_port();
        let answers = vec![(
            Json::parse(br#"{"order_id":"A-1"}"#).map_err(|error| error.reason)?,
            "order A-1: 25.00 EUR, not paid".to_owned(),
        )];
        let fakes = BTreeMap::from([(
            "look_up_order".to_owned(),
            Fake::Answers {
                answers,
                otherwise: None,
            },
        )]);
        let running = Fakes::start(&contracts(port)?, &fakes)?;
        assert!(
            post(port, "/read/look_up_order", None, r#"{"order_id":"A-1"}"#)
                .ends_with(r#"{"answer":"order A-1: 25.00 EUR, not paid"}"#)
        );
        assert!(
            post(port, "/read/look_up_order", None, r#"{"order_id":"A-2"}"#)
                .starts_with("HTTP/1.1 404")
        );
        // A tool with an effect and no fake: every send did not happen.
        assert!(
            post(
                port,
                "/send/pay_order",
                Some(&format!("{}-1", "ef".repeat(32))),
                r#"{"amount_minor":1,"currency":"EUR","order_id":"A-1"}"#
            )
            .contains(NO_FAKE)
        );
        let seen = running.stop();
        assert_eq!(seen.len(), 3);
        assert!(seen.iter().all(|seen| !seen.effect));
        Ok(())
    }

    #[test]
    fn a_port_that_is_taken_stops_every_fake() -> Result<(), String> {
        let taken =
            std::net::TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?;
        let port = taken
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        assert!(Fakes::start(&contracts(port)?, &BTreeMap::new()).is_err());
        Ok(())
    }
}
