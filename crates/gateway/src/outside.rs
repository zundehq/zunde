//! The connector: how the gateway talks to an outside system (step 8), and
//! how it asks afterwards whether an effect happened.
//!
//! There is one kind of connector, `http`, and it reaches only fake outside
//! systems on this machine. What it says and expects is written down in
//! `contracts/tool-contract.md`.
//!
//! Three rules shape this file:
//!
//! - **[`send`] takes a [`Permit`],** and a permit exists only after the
//!   intent is durable (invariant 6). The permit is used up by the send, so
//!   one permit cannot cover two sends. [`verify`], which only asks, takes
//!   an [`Unresolved`] and goes to a different address.
//! - **[`read`] takes a [`ReadPermit`],** and that exists only for a read
//!   that was consented to and counted against its session's caps
//!   (invariant 16). It goes to the address of a tool that only reads.
//! - **Only a definite answer counts** (invariant 7). A definite answer is a
//!   complete reply with status 200 whose body says, in so many words, that
//!   the effect happened or did not. Everything else is no answer: a refused
//!   connection, a timeout, a broken connection, another status, a body that
//!   cannot be read.
//! - **The gateway asks an outside system nothing about a version**
//!   (invariant 18). A call of a tool bound to a version carries the version
//!   among its arguments, and the outside system refuses an old one. Its
//!   reply may say so, and [`send`] passes that on as [`Heard::RefusedAsStale`].

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use platform_core::json::Json;
use platform_core::ledger::{Effect, Permit, SpentPermit, Unresolved};
use platform_core::read::ReadPermit;
use platform_core::secret::Secret;
use platform_core::tool_contract::{HttpConnector, LoopbackUrl, ReadConnector, VersionBinding};

/// The most bytes read from an outside system for one reply.
const LARGEST_REPLY: usize = 262_144;
/// The longest answer kept and passed on, in characters.
const LONGEST_ANSWER: usize = 16_384;

/// What the gateway heard back from a send.
pub enum Heard {
    /// The outside system said what happened. This becomes the receipt.
    Definite { effect: Effect, answer: String },
    /// The outside system of a tool bound to a version said that it did
    /// nothing, because the thing the call acts on is not at the version
    /// the call names. The receipt says that the effect did not happen.
    RefusedAsStale { answer: String },
    /// No definite answer. The attempt is unresolved.
    NothingDefinite { why: &'static str },
}

/// What came back from asking about an attempt afterwards.
pub enum Verified {
    /// The outside system said what happened. This becomes the resolution.
    ///
    /// "Did not happen" is the outside system's own promise that the attempt
    /// has had no effect and never will. The gateway does not conclude it
    /// from an effect merely not being visible yet.
    Settled { effect: Effect, answer: String },
    /// It could not say, or could not be asked. The attempt stays unresolved.
    Unknown { why: &'static str },
}

/// Sends one attempt of an operation to the outside system. This is the
/// only function that can cause an effect, and it takes the permit: the
/// permit is used up before a byte leaves, so it cannot be sent with twice.
///
/// `bound` is the tool's binding to a version, if its contract has one.
/// Only then may the reply say that the call was refused as stale.
pub fn send(
    permit: Permit,
    connector: &HttpConnector,
    bound: Option<&VersionBinding>,
    credential: &Secret,
    canonical_arguments: &str,
    wait: Duration,
) -> (SpentPermit, Heard) {
    let spent = permit.spend();
    let exchanged = exchange(
        &connector.send,
        credential,
        Some(&spent.reference()),
        canonical_arguments,
        wait,
        reader_for(bound),
    );
    let heard = match exchanged {
        Ok((said, answer)) => match (Effect::from_name(&said.effect), said.stale) {
            (Some(effect), false) => Heard::Definite { effect, answer },
            (Some(Effect::DidNotHappen), true) => Heard::RefusedAsStale { answer },
            // The reader lets `stale` stand beside `did_not_happen` only,
            // so the first of these does not come about. It is no answer
            // all the same.
            (Some(Effect::Happened), true) | (None, true | false) => Heard::NothingDefinite {
                why: "the outside system's answer did not say whether the effect happened",
            },
        },
        Err(why) => Heard::NothingDefinite { why },
    };
    (spent, heard)
}

/// Asks the outside system what became of an unresolved attempt. It goes to
/// the connector's `verify` address, which a tool contract may not make the
/// same as its `send` address, with the body `{}` and not the arguments:
/// it sends nothing that could cause the effect.
///
/// For a tool bound to a version the reply may carry the mark of a stale
/// call here too. It adds nothing: `did_not_happen` is the promise it
/// always is, and the one more attempt the ledger then allows is refused by
/// the outside system again, and recorded.
pub fn verify(
    unresolved: &Unresolved,
    connector: &HttpConnector,
    bound: Option<&VersionBinding>,
    credential: &Secret,
    wait: Duration,
) -> Verified {
    let exchanged = exchange(
        &connector.verify,
        credential,
        Some(&unresolved.reference()),
        "{}",
        wait,
        reader_for(bound),
    );
    match exchanged {
        Ok((said, answer)) => match Effect::from_name(&said.effect) {
            Some(effect) => Verified::Settled { effect, answer },
            None => Verified::Unknown {
                why: "the outside system could not say what happened",
            },
        },
        Err(why) => Verified::Unknown { why },
    }
}

/// Asks the outside system for one read, and gives its answer. It takes the
/// read's permit, which is used up by being handed over. The request goes
/// to the connector's `read` address with the call's arguments, and names
/// no attempt: a read is not an attempt of an operation.
///
/// An error is no answer. Nothing follows from it but that the agent is
/// told so: a read changes nothing, so there is nothing to be unsure of.
pub fn read(
    _permit: ReadPermit,
    connector: &ReadConnector,
    credential: &Secret,
    canonical_arguments: &str,
    wait: Duration,
) -> Result<String, &'static str> {
    exchange(
        &connector.read,
        credential,
        None,
        canonical_arguments,
        wait,
        read_answer_alone,
    )
    .map(|((), answer)| answer)
}

/// What a reply's body says besides its answer, and the answer. Or why
/// there is neither.
type Exchanged<Said> = Result<(Said, String), &'static str>;

/// One request and its reply. `read_body` says what the reply's body must
/// hold.
fn exchange<Said>(
    url: &LoopbackUrl,
    credential: &Secret,
    reference: Option<&str>,
    body: &str,
    wait: Duration,
    read_body: fn(&[u8]) -> Exchanged<Said>,
) -> Exchanged<Said> {
    const TOO_SLOW: &str = "the outside system did not answer in time";
    let give_up_at = Instant::now().checked_add(wait).ok_or(TOO_SLOW)?;
    let time_left = || {
        give_up_at
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(TOO_SLOW)
    };

    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, url.port));
    let mut stream = TcpStream::connect_timeout(&address, wait)
        .map_err(|_| "the outside system could not be reached")?;
    stream
        .set_write_timeout(Some(time_left()?))
        .map_err(|_| "the connection to the outside system could not be set up")?;

    // A send and a verification name their attempt. A read has none.
    let reference = reference
        .map(|reference| format!("Attempt-Reference: {reference}\r\n"))
        .unwrap_or_default();
    // The credential goes into the request and nowhere else.
    let mut request = Vec::new();
    request.extend_from_slice(
        format!(
            "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{reference}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nAuthorization: Bearer ",
            url.path,
            url.port,
            body.len()
        )
        .as_bytes(),
    );
    request.extend_from_slice(credential.expose().as_bytes());
    request.extend_from_slice(b"\r\n\r\n");
    request.extend_from_slice(body.as_bytes());
    stream
        .write_all(&request)
        .map_err(|_| "the request to the outside system could not be written")?;

    let mut received = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(body) = complete_body(&received)? {
            let (said, answer) = read_body(body)?;
            // A careless outside system may repeat the credential it was
            // sent. Its word on the effect still counts; its text does not
            // go to the ledger or to the agent.
            let answer = if answer.contains(credential.expose()) {
                "(the outside system's answer is withheld: it contained the credential)".to_owned()
            } else {
                answer
            };
            return Ok((said, answer));
        }
        stream
            .set_read_timeout(Some(time_left()?))
            .map_err(|_| "the connection to the outside system could not be set up")?;
        let count = match stream.read(&mut chunk) {
            Ok(count) => count,
            // A read that a signal interrupted has not failed. It is made
            // again, within the same time.
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(
                    "the connection to the outside system broke, or it did not answer in time",
                );
            }
        };
        if count == 0 {
            return Err("the outside system closed the connection before answering in full");
        }
        received.extend_from_slice(chunk.get(..count).unwrap_or_default());
        if received.len() > LARGEST_REPLY {
            return Err("the outside system's answer was too large");
        }
    }
}

/// The body of a reply, once all of it has arrived. `Ok(None)` while more is
/// expected. An error for anything that is not a complete `200` reply with
/// one declared length, no `Transfer-Encoding`, and nothing after its body.
fn complete_body(received: &[u8]) -> Result<Option<&[u8]>, &'static str> {
    const NOT_READABLE: &str = "the outside system's answer could not be read";
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut reply = httparse::Response::new(&mut headers);
    let head_length = match reply.parse(received) {
        Ok(httparse::Status::Complete(length)) => length,
        Ok(httparse::Status::Partial) => return Ok(None),
        Err(_) => return Err(NOT_READABLE),
    };
    if reply.code != Some(200) {
        return Err("the outside system answered with a status other than 200");
    }
    let mut lengths = reply
        .headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("content-length"));
    let (Some(length), None) = (lengths.next(), lengths.next()) else {
        return Err(NOT_READABLE);
    };
    let encoded = |header: &httparse::Header| header.name.eq_ignore_ascii_case("transfer-encoding");
    if reply.headers.iter().any(encoded) {
        return Err(NOT_READABLE);
    }
    let length: usize = std::str::from_utf8(length.value)
        .ok()
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|digits| digits.parse().ok())
        .ok_or(NOT_READABLE)?;
    let end = head_length.checked_add(length).ok_or(NOT_READABLE)?;
    if received.len() > end {
        return Err(NOT_READABLE);
    }
    Ok(received.get(head_length..end))
}

/// Reads `{"answer": "..."}` and nothing else: the reply to a read. A reply
/// that speaks of an effect is not one.
fn read_answer_alone(body: &[u8]) -> Result<((), String), &'static str> {
    const NOT_READABLE: &str = "the outside system's answer could not be read";
    let answer = Json::parse(body).map_err(|_| NOT_READABLE)?;
    let members = answer.as_object().ok_or(NOT_READABLE)?;
    if members.len() != 1 {
        return Err(NOT_READABLE);
    }
    let text = members
        .get("answer")
        .and_then(Json::as_str)
        .ok_or(NOT_READABLE)?;
    if text.chars().count() > LONGEST_ANSWER {
        return Err("the outside system's answer was too long");
    }
    Ok(((), text.to_owned()))
}

/// What the body of a reply to a send or to a verification says besides
/// its answer.
#[derive(Debug, PartialEq, Eq)]
struct EffectSaid {
    /// The word under `effect`.
    effect: String,
    /// Whether the outside system marked its refusal as one for the
    /// version the call names.
    stale: bool,
}

/// The reader of such a body for a tool: only the outside system of a tool
/// bound to a version may say `stale`.
fn reader_for(bound: Option<&VersionBinding>) -> fn(&[u8]) -> Exchanged<EffectSaid> {
    match bound {
        Some(_) => read_answer_of_a_bound_tool,
        None => read_answer,
    }
}

/// Reads `{"effect": "...", "answer": "..."}` and nothing else.
fn read_answer(body: &[u8]) -> Exchanged<EffectSaid> {
    read_effect_and_answer(body, false)
}

/// Reads the same, or `{"effect": "did_not_happen", "stale": true,
/// "answer": "..."}`, and nothing else. `stale` is `true` or it is left
/// out, and it stands beside `did_not_happen` only: a reply that says an
/// effect happened and was refused says nothing that can be relied on.
fn read_answer_of_a_bound_tool(body: &[u8]) -> Exchanged<EffectSaid> {
    read_effect_and_answer(body, true)
}

fn read_effect_and_answer(body: &[u8], may_say_stale: bool) -> Exchanged<EffectSaid> {
    const NOT_READABLE: &str = "the outside system's answer could not be read";
    let answer = Json::parse(body).map_err(|_| NOT_READABLE)?;
    let members = answer.as_object().ok_or(NOT_READABLE)?;
    let effect = members
        .get("effect")
        .and_then(Json::as_str)
        .ok_or(NOT_READABLE)?;
    let text = members
        .get("answer")
        .and_then(Json::as_str)
        .ok_or(NOT_READABLE)?;
    let stale = match members.get("stale") {
        None => false,
        Some(Json::Bool(true)) if may_say_stale && effect == Effect::DidNotHappen.name() => true,
        Some(_) => return Err(NOT_READABLE),
    };
    let members_expected = if stale { 3 } else { 2 };
    if members.len() != members_expected {
        return Err(NOT_READABLE);
    }
    if text.chars().count() > LONGEST_ANSWER {
        return Err("the outside system's answer was too long");
    }
    let said = EffectSaid {
        effect: effect.to_owned(),
        stale,
    };
    Ok((said, text.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: &str, headers: &str, body: &str) -> Vec<u8> {
        format!("HTTP/1.1 {status}\r\n{headers}\r\n{body}").into_bytes()
    }

    #[test]
    fn a_complete_200_reply_gives_its_body() {
        let received = reply("200 OK", "Content-Length: 2\r\n", "{}");
        assert_eq!(complete_body(&received), Ok(Some(&b"{}"[..])));
    }

    #[test]
    fn a_reply_still_arriving_is_waited_for() {
        let whole = reply("200 OK", "Content-Length: 10\r\n", "0123456789");
        for cut in [0, 5, 20, whole.len().saturating_sub(1)] {
            assert_eq!(
                complete_body(whole.get(..cut).unwrap_or_default()),
                Ok(None),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn anything_but_a_200_with_one_plain_length_is_no_answer() {
        for received in [
            reply("500 Internal Server Error", "Content-Length: 2\r\n", "{}"),
            reply("201 Created", "Content-Length: 2\r\n", "{}"),
            reply("200 OK", "", "{}"),
            reply("200 OK", "Content-Length: 2\r\nContent-Length: 2\r\n", "{}"),
            reply("200 OK", "Content-Length: +2\r\n", "{}"),
            reply("200 OK", "Content-Length: two\r\n", "{}"),
            reply("200 OK", "Content-Length: 2\r\n", "{}{}"),
            reply(
                "200 OK",
                "Content-Length: 2\r\nTransfer-Encoding: chunked\r\n",
                "{}",
            ),
            b"not http at all\r\n\r\n".to_vec(),
        ] {
            assert!(
                complete_body(&received).is_err(),
                "{}",
                String::from_utf8_lossy(&received)
            );
        }
    }

    #[test]
    fn the_reply_to_a_read_is_an_answer_and_nothing_else() {
        assert_eq!(
            read_answer_alone(br#"{"answer":"paid on 3 May"}"#),
            Ok(((), "paid on 3 May".to_owned()))
        );
        for body in [
            // What a send is answered with is not the reply to a read.
            br#"{"effect":"happened","answer":"paid"}"#.as_slice(),
            br#"{"answer":"paid","more":1}"#,
            br#"{"answer":7}"#,
            br#"{"answer":"a","answer":"b"}"#,
            br#"{"text":"paid"}"#,
            br#"["paid"]"#,
            br#""paid""#,
            b"{}",
            b"",
        ] {
            assert!(
                read_answer_alone(body).is_err(),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
        let long = format!(
            r#"{{"answer":"{}"}}"#,
            "a".repeat(LONGEST_ANSWER.saturating_add(1))
        );
        assert!(read_answer_alone(long.as_bytes()).is_err());
    }

    #[test]
    fn only_the_two_expected_members_are_an_answer() {
        assert_eq!(
            read_answer(br#"{"effect":"happened","answer":"paid"}"#),
            Ok((said("happened", false), "paid".to_owned()))
        );
        for body in [
            &br#"{"effect":"happened"}"#[..],
            br#"{"effect":"happened","answer":"paid","more":1}"#,
            br#"{"effect":true,"answer":"paid"}"#,
            br#"{"effect":"happened","answer":7}"#,
            br#"{"effect":"happened","effect":"did_not_happen","answer":""}"#,
            br#"["happened","paid"]"#,
            b"paid",
            b"",
        ] {
            assert!(
                read_answer(body).is_err(),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
        let long = format!(
            r#"{{"effect":"happened","answer":"{}"}}"#,
            "a".repeat(LONGEST_ANSWER + 1)
        );
        assert!(read_answer(long.as_bytes()).is_err());
    }

    fn said(effect: &str, stale: bool) -> EffectSaid {
        EffectSaid {
            effect: effect.to_owned(),
            stale,
        }
    }

    #[test]
    fn only_the_reply_for_a_bound_tool_may_say_stale() {
        const STALE: &[u8] = br#"{"effect":"did_not_happen","stale":true,"answer":"at version 4"}"#;
        assert_eq!(
            read_answer_of_a_bound_tool(STALE),
            Ok((said("did_not_happen", true), "at version 4".to_owned()))
        );
        // Without the mark it reads what every tool's reply may say.
        for (body, effect) in [
            (
                &br#"{"effect":"did_not_happen","answer":"no"}"#[..],
                "did_not_happen",
            ),
            (&br#"{"effect":"happened","answer":"no"}"#[..], "happened"),
            (&br#"{"effect":"who knows","answer":"no"}"#[..], "who knows"),
        ] {
            assert_eq!(
                read_answer_of_a_bound_tool(body),
                Ok((said(effect, false), "no".to_owned())),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
        // For a tool that is not bound, a reply with the mark is no answer.
        assert!(read_answer(STALE).is_err());
        // Nor is one in which the mark is anything but `true`, stands
        // beside another word than `did_not_happen`, or has company.
        for body in [
            &br#"{"effect":"did_not_happen","stale":false,"answer":""}"#[..],
            br#"{"effect":"did_not_happen","stale":"true","answer":""}"#,
            br#"{"effect":"did_not_happen","stale":1,"answer":""}"#,
            br#"{"effect":"did_not_happen","stale":null,"answer":""}"#,
            br#"{"effect":"happened","stale":true,"answer":""}"#,
            br#"{"effect":"who knows","stale":true,"answer":""}"#,
            br#"{"effect":"did_not_happen","stale":true,"answer":"","more":1}"#,
            br#"{"effect":"did_not_happen","stale":true}"#,
            br#"{"stale":true,"answer":""}"#,
        ] {
            assert!(
                read_answer_of_a_bound_tool(body).is_err(),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }
}
