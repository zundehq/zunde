//! What the sandbox runtime's own log of a sandbox says, as events.
//!
//! The log is text, one line for each thing the runtime noted. Three kinds
//! of line become events (`contracts/events/README.md`): a connection that
//! was opened or denied, an HTTP request that was let through or denied at
//! one of the exits, and the policy the sandbox loaded. Every other line is
//! counted and not kept.
//!
//! **Parts of a line come from inside the sandbox:** the path of the
//! program that asked, the address, the URL, the name of a tool. They say
//! what the program asked for, and a program can ask for anything. So a
//! line is read piece by piece in the one layout the runtime was seen to
//! write (`docs/facts.md`), and what the runtime itself adds at the end of
//! a line is read from the end. A line laid out any other way is not
//! understood: it is counted, and nothing is guessed from it.
//!
//! **This reading takes each line for one record of the runtime's.** That
//! is not always so: a program can make a record of several lines, and
//! write the later ones as it likes. Whoever reads the log must have ruled
//! that out first, which `sandbox_runtime::read_log` does, and must make no
//! events of a log where it could not (`record.rs`).

use platform_core::record::HandedIn;
use platform_core::record::event::{Decision, MOST_LOG_TEXT_BYTES};
use platform_core::time::Timestamp;

/// What was read from a sandbox's log.
pub struct FromTheLog {
    /// How many lines the log had.
    pub lines: u64,
    /// The events made of them, in the log's order, each with the time the
    /// runtime wrote on its line.
    pub events: Vec<(Timestamp, HandedIn)>,
}

/// Reads a sandbox's log into events.
pub fn read(log: &str) -> FromTheLog {
    let mut lines = 0u64;
    let mut events = Vec::new();
    for line in log.lines() {
        lines = lines.saturating_add(1);
        events.extend(one_line(line));
    }
    FromTheLog { lines, events }
}

/// The event one line makes, if it is one of the three kinds.
///
/// A line begins `[SECONDS.MILLIS] [sandbox] [OCSF ] [ocsf] CLASS:ACTIVITY
/// [SEVERITY] ` and goes on as its kind does.
fn one_line(line: &str) -> Option<(Timestamp, HandedIn)> {
    let (time, rest) = line
        .strip_prefix('[')?
        .split_once("] [sandbox] [OCSF ] [ocsf] ")?;
    let seen_at = time_of(time)?;
    let (class, rest) = rest.split_once(" [")?;
    let (_severity, rest) = rest.split_once("] ")?;
    let what = match class.split_once(':')? {
        ("NET", "OPEN") => connection(rest)?,
        ("HTTP", method) => request(method, rest)?,
        ("CONFIG", "LOADED") => policy_loaded(rest)?,
        _ => return None,
    };
    Some((seen_at, what))
}

/// The time on a line, `SECONDS.MILLIS`, in milliseconds since 1970.
fn time_of(text: &str) -> Option<Timestamp> {
    let (seconds, millis) = text.split_once('.')?;
    let all_digits =
        |digits: &str| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    if !all_digits(seconds) || !all_digits(millis) || millis.len() != 3 {
        return None;
    }
    let seconds: i64 = seconds.parse().ok()?;
    let millis: i64 = millis.parse().ok()?;
    seconds
        .checked_mul(1000)?
        .checked_add(millis)
        .map(Timestamp::from_millis)
}

/// `ALLOWED ` or `DENIED ` at the front, and what follows it.
fn decision(rest: &str) -> Option<(Decision, &str)> {
    if let Some(rest) = rest.strip_prefix("ALLOWED ") {
        Some((Decision::Allowed, rest))
    } else {
        rest.strip_prefix("DENIED ")
            .map(|rest| (Decision::Denied, rest))
    }
}

/// One word the runtime wrote: no space in it, no bracket, and not empty.
fn word(text: &str) -> Option<&str> {
    let plain = !text.is_empty()
        && !text
            .chars()
            .any(|one| one.is_whitespace() || one.is_control() || one == '[' || one == ']');
    plain.then_some(text)
}

/// The text, cut to the most bytes an event takes from a log, at the end
/// of a character. `None` if it is empty.
fn cut(text: &str) -> Option<String> {
    let mut end = text.len().min(MOST_LOG_TEXT_BYTES);
    while !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    text.get(..end)
        .filter(|kept| !kept.is_empty())
        .map(str::to_owned)
}

/// `[policy:RULE engine:ENGINE]`: the rule.
fn rule_in(group: &str) -> Option<&str> {
    let (rule, engine) = group
        .strip_prefix("[policy:")?
        .strip_suffix(']')?
        .split_once(" engine:")?;
    word(engine)?;
    word(rule)
}

/// A connection: `ALLOWED PROGRAM -> ADDRESS [policy:RULE engine:ENGINE]`
/// or `DENIED PROGRAM -> ADDRESS [reason:WHY]`.
///
/// The program's path is the program's own to choose, and may hold
/// anything, an arrow and brackets too. So the line is read from its end:
/// the last group in brackets, then the address before it, then the last
/// arrow. What is left in front is the program.
fn connection(rest: &str) -> Option<HandedIn> {
    let (decision, rest) = decision(rest)?;
    let (rest, group) = rest.rsplit_once(" [")?;
    let group = format!("[{group}");
    let rule = match rule_in(&group) {
        Some(rule) => Some(rule.to_owned()),
        None => {
            word(group.strip_prefix("[reason:")?.strip_suffix(']')?)?;
            None
        }
    };
    let (program, to) = rest.rsplit_once(" -> ")?;
    Some(HandedIn::Connection {
        decision,
        program: cut(program)?,
        to: cut(word(to)?)?,
        rule: rule.as_deref().and_then(cut),
    })
}

/// A request: `ALLOWED METHOD URL [policy:RULE engine:ENGINE] ...`, the
/// same with `DENIED`, or the same with no URL at all.
///
/// The groups after the rule are the runtime's notes. Where they hold
/// `rule_methods=M tools=T`, M is the MCP method and T the tool, each to
/// its first space, and `-` for none. The tool's name is the caller's to
/// choose.
fn request(method: &str, rest: &str) -> Option<HandedIn> {
    let (decision, rest) = decision(rest)?;
    let rest = rest.strip_prefix(method)?.strip_prefix(' ')?;
    let (url, rest) = match rest.strip_prefix(' ') {
        // Two spaces: the runtime wrote no URL.
        Some(rest) => (None, rest),
        None => {
            let (url, rest) = rest.split_once(' ')?;
            (Some(word(url)?), rest)
        }
    };
    let (group, notes) = match rest.find("] ") {
        Some(end) => rest.split_at_checked(end.saturating_add(1))?,
        None => (rest, ""),
    };
    let rule = rule_in(group)?;
    // `-` is the runtime's word for none.
    let noted = |value: &str| if value == "-" { None } else { cut(value) };
    let (mcp_method, tool) = match notes.split_once(" rule_methods=") {
        Some((_, after)) => {
            let mut words = after.split([' ', ']']);
            let methods = words.next().and_then(noted);
            let tool = words
                .next()
                .and_then(|word| word.strip_prefix("tools="))
                .and_then(noted);
            (methods, tool)
        }
        None => (None, None),
    };
    Some(HandedIn::Request {
        decision,
        method: cut(word(method)?)?,
        url: url.and_then(cut),
        rule: cut(rule),
        mcp_method,
        tool,
    })
}

/// The policy a sandbox loaded: a sentence, then `[version:N] [hash:H]`.
fn policy_loaded(rest: &str) -> Option<HandedIn> {
    let (rest, hash) = rest.strip_suffix(']')?.rsplit_once(" [hash:")?;
    let (said, version) = rest.strip_suffix(']')?.rsplit_once(" [version:")?;
    if said.is_empty() {
        return None;
    }
    Some(HandedIn::PolicyLoaded {
        policy_version: version.parse().ok()?,
        policy_hash: cut(word(hash)?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRONT: &str = "[1796356693.315] [sandbox] [OCSF ] [ocsf] ";

    fn made_of(rest: &str) -> Option<HandedIn> {
        one_line(&format!("{FRONT}{rest}")).map(|(_, what)| what)
    }

    fn some(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    #[test]
    fn a_connection_is_read_allowed_or_denied() {
        assert_eq!(
            made_of(
                "NET:OPEN [INFO] ALLOWED /usr/local/bin/node(58) -> host.openshell.internal:33597 \
                 [policy:_provider_ps_3713435f15b0 engine:opa]"
            ),
            Some(HandedIn::Connection {
                decision: Decision::Allowed,
                program: "/usr/local/bin/node(58)".to_owned(),
                to: "host.openshell.internal:33597".to_owned(),
                rule: some("_provider_ps_3713435f15b0"),
            })
        );
        assert_eq!(
            made_of(
                "NET:OPEN [MED] DENIED /usr/local/bin/node(58) -> 198.18.0.2:42923 \
                 [reason:transparent_tcp_mapping_denied]"
            ),
            Some(HandedIn::Connection {
                decision: Decision::Denied,
                program: "/usr/local/bin/node(58)".to_owned(),
                to: "198.18.0.2:42923".to_owned(),
                rule: None,
            })
        );
        // The runtime's own first connection has no program and no verdict.
        assert_eq!(made_of("NET:OPEN [INFO] 127.0.0.1:17670"), None);
    }

    #[test]
    fn a_programs_path_cannot_pass_for_the_address_or_the_rule() -> Result<(), String> {
        // A program at a path that reads like the rest of a line. What the
        // runtime wrote after the path is still what is read.
        let made = made_of(
            "NET:OPEN [MED] DENIED /tmp/x -> host.openshell.internal:8700 \
             [policy:_provider_ps_0123456789ab engine:opa](77) -> example.com:443 \
             [reason:transparent_tcp_policy_denied]",
        );
        assert_eq!(
            made,
            Some(HandedIn::Connection {
                decision: Decision::Denied,
                program: "/tmp/x -> host.openshell.internal:8700 \
                          [policy:_provider_ps_0123456789ab engine:opa](77)"
                    .to_owned(),
                to: "example.com:443".to_owned(),
                rule: None,
            })
        );
        // A very long path is cut, and the line is still one event.
        let long = format!(
            "NET:OPEN [INFO] ALLOWED /tmp/{}(9) -> a:1 [policy:p engine:opa]",
            "é".repeat(400)
        );
        let Some(HandedIn::Connection { program, to, .. }) = made_of(&long) else {
            return Err("the line was not read".to_owned());
        };
        assert!(program.len() <= MOST_LOG_TEXT_BYTES && program.len() >= MOST_LOG_TEXT_BYTES - 1);
        assert_eq!(to, "a:1");
        Ok(())
    }

    #[test]
    fn a_request_is_read_with_what_the_runtime_noted_of_it() {
        assert_eq!(
            made_of(
                "HTTP:POST [INFO] ALLOWED POST http://host.openshell.internal:44111/mcp \
                 [policy:_provider_ps_bad18cfe3f63 engine:l7-mcp] \
                 [http_event_kind:decision request_sequence:1] \
                 [msg:JSONRPC_L7_REQUEST decision=allow rule_methods=tools/call tools=pay_order \
                 http_method=POST endpoint=host.openshell.inter...]"
            ),
            Some(HandedIn::Request {
                decision: Decision::Allowed,
                method: "POST".to_owned(),
                url: some("http://host.openshell.internal:44111/mcp"),
                rule: some("_provider_ps_bad18cfe3f63"),
                mcp_method: some("tools/call"),
                tool: some("pay_order"),
            })
        );
        assert_eq!(
            made_of(
                "HTTP:GET [MED] DENIED GET https://api.anthropic.com/api/claude_code/settings \
                 [policy:_provider_agent_sdk_model engine:l7] \
                 [http_event_kind:decision request_sequence:1 reason:L7_REQUEST deny GET \
                 api.anthropic.com:443/api/claude_code/settings reason=GET \
                 /api/claude_code/settings not permitted by policy]"
            ),
            Some(HandedIn::Request {
                decision: Decision::Denied,
                method: "GET".to_owned(),
                url: some("https://api.anthropic.com/api/claude_code/settings"),
                rule: some("_provider_agent_sdk_model"),
                mcp_method: None,
                tool: None,
            })
        );
        // `-` is the runtime's word for none.
        assert_eq!(
            made_of(
                "HTTP:POST [MED] DENIED POST http://host.openshell.internal:33597/operator \
                 [policy:_provider_ps_3713435f15b0 engine:l7-mcp] \
                 [http_event_kind:decision request_sequence:1 reason:JSONRPC_L7_REQUEST \
                 decision=deny rule_methods=tools/list tools=- http_method=POST \
                 endpoint=host.openshell.internal:33597/operator policy_version=1 \
                 reason=POST /operator not permitted by policy]"
            ),
            Some(HandedIn::Request {
                decision: Decision::Denied,
                method: "POST".to_owned(),
                url: some("http://host.openshell.internal:33597/operator"),
                rule: some("_provider_ps_3713435f15b0"),
                mcp_method: some("tools/list"),
                tool: None,
            })
        );
        // A line the runtime wrote with no URL in it.
        assert_eq!(
            made_of(
                "HTTP:POST [HIGH] DENIED POST  [policy:other_service engine:credential-binding] \
                 [http_event_kind:decision request_sequence:2 reason:credential_endpoint_mismatch]"
            ),
            Some(HandedIn::Request {
                decision: Decision::Denied,
                method: "POST".to_owned(),
                url: None,
                rule: some("other_service"),
                mcp_method: None,
                tool: None,
            })
        );
    }

    #[test]
    fn a_request_laid_out_another_way_is_not_understood() {
        for rest in [
            // The method after the verdict is not the one in the class.
            "HTTP:POST [INFO] ALLOWED GET http://a/mcp [policy:p engine:l7-mcp]",
            // No rule follows the URL: a URL with a space in it, for one.
            "HTTP:POST [INFO] ALLOWED POST http://a/mcp x [policy:p engine:l7-mcp]",
            "HTTP:POST [INFO] ALLOWED POST http://a/mcp",
            // No verdict.
            "HTTP:POST [INFO] POST http://a/mcp [policy:p engine:l7-mcp]",
            "HTTP:POST [INFO] PERHAPS POST http://a/mcp [policy:p engine:l7-mcp]",
        ] {
            assert_eq!(made_of(rest), None, "{rest}");
        }
    }

    #[test]
    fn the_policy_a_sandbox_loaded_is_read() {
        let hash = "d409b53ae9896402ab0f3a4a48ac21ac34ccc2634f149c267ed0cf28b113e15e";
        assert_eq!(
            made_of(&format!(
                "CONFIG:LOADED [INFO] Acknowledged initial policy revision as loaded \
                 [version:1] [hash:{hash}]"
            )),
            Some(HandedIn::PolicyLoaded {
                policy_version: 1,
                policy_hash: hash.to_owned(),
            })
        );
        assert_eq!(
            made_of("CONFIG:LOADED [INFO] loaded [version:one] [hash:abc]"),
            None
        );
        assert_eq!(made_of("CONFIG:LOADED [INFO] loaded [version:1]"), None);
    }

    #[test]
    fn every_other_line_is_counted_and_makes_nothing() {
        let log = [
            "[1796356716.982] [sandbox] [INFO ] [openshell_supervisor] Starting sandbox supervision",
            "[1796356717.279] [sandbox] [OCSF ] [ocsf] NET:LISTEN [INFO] 127.0.0.1:3128",
            "[1796356717.300] [sandbox] [OCSF ] [ocsf] SSH:LISTEN [INFO]",
            "[1796356718.024] [sandbox] [OCSF ] [ocsf] NET:REFUSE [MED] DENIED example.com [reason:policy_dns_ineligible]",
            "[1796356718.617] [sandbox] [OCSF ] [ocsf] NET:OPEN [INFO] ALLOWED /app/claude(65) -> api.anthropic.com:443 [policy:_provider_agent_sdk_model engine:opa]",
            "not a line of the log at all",
            "",
            // A time that is not a time.
            "[soon] [sandbox] [OCSF ] [ocsf] NET:OPEN [INFO] ALLOWED /a(1) -> b:1 [policy:p engine:opa]",
            "[1.5] [sandbox] [OCSF ] [ocsf] NET:OPEN [INFO] ALLOWED /a(1) -> b:1 [policy:p engine:opa]",
        ]
        .join("\n");
        let read = read(&log);
        assert_eq!(read.lines, 9);
        assert_eq!(read.events.len(), 1);
        assert_eq!(
            read.events.first().map(|(seen_at, _)| *seen_at),
            Some(Timestamp::from_millis(1_796_356_718_617))
        );
    }

    /// The gateway takes the events of one command all or none, and after a
    /// refusal the runner sends no more of that source. A line that made an
    /// event the gateway refuses would so cost the record everything else
    /// the log held. Whatever a program puts into a line, an event made of
    /// the line is one the format takes.
    #[test]
    fn every_event_made_of_a_line_is_one_the_format_takes() -> Result<(), String> {
        use platform_core::json::Json;
        use platform_core::record::Event;

        let long = "x".repeat(5_000);
        let wide = "\u{e9}".repeat(600);
        let odd = "\u{0}\u{1b}[2J\u{7f}\u{e9}\u{202e}\"\\{}";
        let mut lines = Vec::new();
        for text in [
            long.as_str(),
            wide.as_str(),
            odd,
            "a",
            " ",
            "[",
            "]",
            "->",
            "-",
        ] {
            lines.push(format!(
                "{FRONT}NET:OPEN [INFO] ALLOWED /tmp/{text}/node(58) -> host:1 [policy:{text} engine:opa]"
            ));
            lines.push(format!(
                "{FRONT}NET:OPEN [MED] DENIED /tmp/x(1) -> {text} [reason:{text}]"
            ));
            lines.push(format!(
                "{FRONT}HTTP:{text} [INFO] ALLOWED {text} http://h/{text} [policy:{text} engine:{text}] \
                 [http_event_kind:decision request_sequence:1] \
                 [msg:JSONRPC_L7_REQUEST decision=allow rule_methods={text} tools={text} http_method=POST]"
            ));
            lines.push(format!(
                "{FRONT}HTTP:POST [MED] DENIED POST {text} [policy:p engine:l7-mcp reason:{text}] \
                 [http_event_kind:decision request_sequence:1] [msg:{text}]"
            ));
            lines.push(format!(
                "{FRONT}CONFIG:LOADED [INFO] Acknowledged initial policy revision as loaded [version:7] [hash:{text}]"
            ));
        }
        let read = read(&lines.join("\n"));
        // The control: lines like these do make events, of all three kinds.
        let made = |is: fn(&HandedIn) -> bool| read.events.iter().any(|(_, what)| is(what));
        assert!(made(|what| matches!(what, HandedIn::Connection { .. })));
        assert!(made(|what| matches!(what, HandedIn::Request { .. })));
        assert!(made(|what| matches!(what, HandedIn::PolicyLoaded { .. })));
        for (seen_at, what) in &read.events {
            let Json::Object(mut members) = what.to_hand_in(1, *seen_at) else {
                return Err("an event is not handed in as an object".to_owned());
            };
            // What the gateway adds itself before it reads the event.
            for (key, value) in [
                ("version", Json::Integer(1)),
                ("at", Json::Integer(1)),
                ("source", Json::string("sandbox_runtime")),
                ("standing", Json::string("observed")),
                ("tenant", Json::string("tenant-a")),
                ("session", Json::string("0123456789abcdef0123456789abcdef")),
            ] {
                members.insert(key.to_owned(), value);
            }
            Event::from_json(&Json::Object(members))
                .map_err(|refused| format!("{what:?} is not taken: {}", refused.reason))?;
        }
        Ok(())
    }
}
