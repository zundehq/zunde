//! What is asked (step 2; invariant 4): the tools a gateway offers, each
//! declared by a tool contract.
//!
//! A contract is a JSON file the operator gives the gateway. It is read
//! strictly: an unknown field, a missing field or a value this stage does not
//! support refuses the whole contract, and the gateway does not start. The
//! format is described in `contracts/tool-contract.md`.
//!
//! A tool either has an effect or only reads, and its contract says which
//! ([`Does`]). The two have different fields, and a contract that mixes
//! them is refused.
//!
//! Every contract also says, in so many words, whether its tool's answers
//! are untrusted content (invariant 17). And the contract of a tool with an
//! effect may bind its calls to a version of what they act on
//! ([`VersionBinding`], invariant 18).

use std::collections::BTreeMap;

use crate::json::Json;
use crate::operation::Scope;
use crate::own_tools::OwnTool;
use crate::schema::{DoesNotFit, Schema};

/// A tool's name: a lowercase letter, then up to 63 more lowercase letters,
/// digits or `_`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ToolName(String);

impl ToolName {
    pub fn new(name: &str) -> Option<ToolName> {
        is_plain_name(name).then(|| ToolName(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The name a credential is kept under in the vault. Same shape as a tool's name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CredentialName(String);

impl CredentialName {
    pub fn new(name: &str) -> Option<CredentialName> {
        is_plain_name(name).then(|| CredentialName(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A lowercase letter, then up to 63 more lowercase letters, digits or `_`.
pub(crate) fn is_plain_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase())
        && characters.all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
        })
        && name.len() <= 64
}

/// An address on this machine: `http://127.0.0.1:<port><path>`.
///
/// Until the outside review in stage 10 the gateway reaches only fake
/// outside systems, and it speaks plain HTTP. A contract that points
/// anywhere else is refused, so a credential cannot be sent across a network
/// unencrypted by mistake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackUrl {
    pub port: u16,
    /// Starts with `/`. Letters, digits and `/ _ . -` only.
    pub path: String,
}

impl LoopbackUrl {
    pub fn new(url: &str) -> Option<LoopbackUrl> {
        let rest = url.strip_prefix("http://127.0.0.1:")?;
        let slash = rest.find('/')?;
        let (port, path) = rest.split_at_checked(slash)?;
        let plain_port = !port.is_empty()
            && !port.starts_with('0')
            && port.bytes().all(|byte| byte.is_ascii_digit());
        let plain_path = path.len() <= 200
            && path
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "/_.-".contains(character));
        if !plain_port || !plain_path {
            return None;
        }
        Some(LoopbackUrl {
            port: port.parse().ok()?,
            path: path.to_owned(),
        })
    }
}

/// How the gateway reaches the outside system behind a tool that has an
/// effect. There is one kind of connector, `http`, described in
/// `contracts/tool-contract.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpConnector {
    /// Where an operation is sent.
    pub send: LoopbackUrl,
    /// Where the gateway asks whether an operation's effect happened.
    pub verify: LoopbackUrl,
    /// Which credential from the vault goes with every request.
    pub credential: CredentialName,
}

/// How the gateway reaches the outside system behind a tool that only
/// reads: one address, asked afresh for every call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadConnector {
    /// Where a read is asked for.
    pub read: LoopbackUrl,
    /// Which credential from the vault goes with every request.
    pub credential: CredentialName,
}

/// What binds a tool's calls to a version of the thing they act on
/// (`docs/decisions/0032`). Every call names the version it was decided on,
/// and the outside system refuses a call that names another than the
/// thing's current one. By binding a tool, its operator says that the
/// outside system does: the gateway asks it nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionBinding {
    /// The argument in which a call names the version: a string that every
    /// call of the tool must carry.
    pub argument: String,
}

/// What a call of a tool does at its outside system. A contract says which
/// in `effect`, and the fields it has besides follow from that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Does {
    /// It changes something. Its calls are operations: the ledger records
    /// each, and none has its effect twice.
    Effect {
        /// How widely two calls count as the same operation.
        scope: Scope,
        connector: HttpConnector,
        /// What binds a call to a version, if the contract binds it.
        version: Option<VersionBinding>,
    },
    /// It only reads. The ledger holds nothing of its calls, and each is
    /// asked of the outside system afresh (`docs/decisions/0027`).
    Read { connector: ReadConnector },
    /// The gateway does it itself, and asks no outside system: one of its
    /// own tools (`own_tools.rs`). No contract file declares one.
    Own(OwnTool),
}

/// One tool, as declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolContract {
    pub name: ToolName,
    /// Shown to agents.
    pub description: String,
    /// What the arguments must look like. Always an object.
    arguments: Schema,
    /// The same schema as the operator wrote it, shown to agents.
    pub arguments_as_declared: Json,
    pub does: Does,
    /// Whether the tool's answers are untrusted content: text that someone
    /// the operator does not answer for may have written, and that may hold
    /// instructions meant for a model. The gateway takes the contract's
    /// word for it, and flags a session that is handed such an answer
    /// (`content_gate.rs`).
    pub untrusted_content: bool,
}

/// A contract was refused. The reason is for the operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractNotAccepted {
    pub reason: String,
}

fn refuse(reason: &str) -> ContractNotAccepted {
    ContractNotAccepted {
        reason: reason.to_owned(),
    }
}

impl ToolContract {
    pub fn from_json(declared: &Json) -> Result<ToolContract, ContractNotAccepted> {
        // Whether the tool has an effect decides which fields its contract
        // has. Only a plain `false` makes it a tool that only reads.
        // Anything else is read as a tool with an effect, and is refused
        // below unless it is a plain `true`.
        let only_reads = declared
            .as_object()
            .and_then(|members| members.get("effect"))
            == Some(&Json::Bool(false));
        let fields: &[&str] = if only_reads {
            &[
                "contract_version",
                "name",
                "description",
                "arguments",
                "effect",
                "untrusted_content",
                "connector",
            ]
        } else {
            &[
                "contract_version",
                "name",
                "description",
                "arguments",
                "effect",
                "untrusted_content",
                "scope",
                "connector",
            ]
        };
        // A tool with an effect may leave `version` out: its calls are then
        // bound to none, as they were before there was such a field. Every
        // other field must be there.
        let may_have: &[&str] = if only_reads { &[] } else { &["version"] };
        let members = members_of(declared, fields, may_have)
            .map_err(|reason| refuse(&format!("the contract {reason}")))?;
        let text = |key: &str| members.get(key).and_then(|value| value.as_str());

        if members.get("contract_version") != Some(&&Json::Integer(1)) {
            return Err(refuse("contract_version must be 1"));
        }
        let name = text("name").and_then(ToolName::new).ok_or_else(|| {
            refuse("name must be a lowercase letter followed by lowercase letters, digits or _")
        })?;
        if OwnTool::named(name.as_str()).is_some() {
            return Err(refuse(
                "name is that of one of the gateway's own tools, which no contract file may declare",
            ));
        }
        let description = text("description")
            .filter(|description| !description.is_empty() && description.chars().count() <= 1024)
            .ok_or_else(|| refuse("description must be text of 1 to 1024 characters"))?;
        let arguments_as_declared = *members
            .get("arguments")
            .ok_or_else(|| refuse("arguments is missing"))?;
        let arguments = Schema::from_json(arguments_as_declared, "arguments")
            .map_err(|error| refuse(&format!("{}: {}", error.at, error.reason)))?;
        if !matches!(arguments, Schema::Object(_)) {
            return Err(refuse("arguments must be an object schema"));
        }
        // Whether the answers are untrusted content is said in so many
        // words. A contract that says nothing, or anything but a plain
        // `true` or `false`, is refused: neither is a safe guess.
        let untrusted_content = match members.get("untrusted_content") {
            Some(Json::Bool(untrusted)) => *untrusted,
            Some(_) | None => {
                return Err(refuse(
                    "untrusted_content must be true, for a tool whose answers may hold text the operator does not answer for, or false",
                ));
            }
        };
        let connector = *members
            .get("connector")
            .ok_or_else(|| refuse("connector is missing"))?;
        let does = if only_reads {
            Does::read_from(connector)?
        } else if members.get("effect") == Some(&&Json::Bool(true)) {
            let version = match members.get("version") {
                None => None,
                Some(declared) => Some(VersionBinding::from_json(declared, &arguments)?),
            };
            Does::effect_from(text("scope"), connector, version)?
        } else {
            return Err(refuse(
                "effect must be true, for a tool that changes something, or false, for a tool that only reads",
            ));
        };
        Ok(ToolContract {
            name,
            description: description.to_owned(),
            arguments,
            arguments_as_declared: arguments_as_declared.clone(),
            does,
            untrusted_content,
        })
    }

    /// The contract of one of the gateway's own tools. It is written in
    /// the code and not in a file, and it is read as strictly as a file is.
    pub fn of_own_tool(tool: OwnTool) -> Result<ToolContract, ContractNotAccepted> {
        let name = ToolName::new(tool.name())
            .ok_or_else(|| refuse("an own tool's name is not a tool's name"))?;
        let arguments_as_declared = Json::parse(tool.arguments().as_bytes())
            .map_err(|_| refuse("an own tool's arguments are not JSON"))?;
        let arguments = Schema::from_json(&arguments_as_declared, "arguments")
            .map_err(|error| refuse(&format!("{}: {}", error.at, error.reason)))?;
        Ok(ToolContract {
            name,
            description: tool.description().to_owned(),
            arguments,
            arguments_as_declared,
            does: Does::Own(tool),
            // A memo is text that a program in a sandbox wrote, and every
            // such program is taken to be hostile, flagged or not. So what
            // `recall` answers is untrusted content, and the session it is
            // handed to is flagged first, as for any tool whose contract
            // says so. What the other two answer is the gateway's own word.
            untrusted_content: tool == OwnTool::Recall,
        })
    }

    /// Checks a call's arguments against the contract.
    pub fn check_arguments(&self, arguments: &Json) -> Result<(), DoesNotFit> {
        self.arguments.check(arguments, "arguments")
    }

    /// Whether every call of this tool carries a whole number under this
    /// name: the argument is declared as an integer and is required. A
    /// policy may set a limit only on such an argument, because a limit on
    /// one that may be left out could be escaped by leaving it out.
    pub fn always_has_whole_number(&self, argument: &str) -> bool {
        self.arguments.requires_whole_number(argument)
    }

    /// The same, and the whole number is never below zero. A policy may
    /// cap the total of such an argument only: a value below zero would
    /// give a session back what it had used up.
    pub fn always_has_whole_number_from_zero(&self, argument: &str) -> bool {
        self.arguments.requires_whole_number_from_zero(argument)
    }

    /// The credential that goes with every request to the tool's outside
    /// system. One of the gateway's own tools has none: it asks no outside
    /// system.
    pub fn credential(&self) -> Option<&CredentialName> {
        match &self.does {
            Does::Effect { connector, .. } => Some(&connector.credential),
            Does::Read { connector } => Some(&connector.credential),
            Does::Own(_) => None,
        }
    }
}

impl Does {
    /// What the contract of a tool with an effect says besides its name
    /// and its arguments: the scope of its operations, and where one is
    /// sent and verified.
    fn effect_from(
        scope: Option<&str>,
        connector: &Json,
        version: Option<VersionBinding>,
    ) -> Result<Does, ContractNotAccepted> {
        let scope = scope
            .and_then(Scope::from_name)
            .ok_or_else(|| refuse("scope must be \"session\" or \"tenant\""))?;
        let connector = members_of(connector, &["kind", "send", "verify", "credential"], &[])
            .map_err(|reason| refuse(&format!("the connector {reason}")))?;
        let connector_text = |key: &str| connector.get(key).and_then(|value| value.as_str());
        if connector_text("kind") != Some("http") {
            return Err(refuse("the connector's kind must be \"http\""));
        }
        let send = address(connector_text("send"), "send")?;
        let verify = address(connector_text("verify"), "verify")?;
        // Asking what happened must never be able to cause the effect.
        if send == verify {
            return Err(refuse(
                "the connector's verify address must differ from its send address",
            ));
        }
        Ok(Does::Effect {
            scope,
            connector: HttpConnector {
                send,
                verify,
                credential: credential_named(connector_text("credential"))?,
            },
            version,
        })
    }

    /// What the contract of a tool that only reads says besides its name
    /// and its arguments: where a read is asked for. It has no scope, for
    /// a read is no operation, and nowhere to verify, for there is no
    /// effect to ask about.
    fn read_from(connector: &Json) -> Result<Does, ContractNotAccepted> {
        let connector = members_of(connector, &["kind", "read", "credential"], &[])
            .map_err(|reason| refuse(&format!("the connector {reason}")))?;
        let connector_text = |key: &str| connector.get(key).and_then(|value| value.as_str());
        if connector_text("kind") != Some("http") {
            return Err(refuse("the connector's kind must be \"http\""));
        }
        Ok(Does::Read {
            connector: ReadConnector {
                read: address(connector_text("read"), "read")?,
                credential: credential_named(connector_text("credential"))?,
            },
        })
    }
}

impl VersionBinding {
    /// Reads a contract's `version`. The argument it names must be one
    /// that every call carries, as a string that is not empty: a version
    /// that a call could leave out, or leave empty, would bind nothing.
    fn from_json(
        declared: &Json,
        arguments: &Schema,
    ) -> Result<VersionBinding, ContractNotAccepted> {
        let version = members_of(declared, &["argument"], &[])
            .map_err(|reason| refuse(&format!("the version {reason}")))?;
        let argument = version
            .get("argument")
            .and_then(|value| value.as_str())
            .filter(|argument| arguments.requires_string_that_is_not_empty(argument))
            .ok_or_else(|| {
                refuse(
                    "the version's argument must name a required string argument of the tool, \
                     one that cannot be empty",
                )
            })?;
        Ok(VersionBinding {
            argument: argument.to_owned(),
        })
    }
}

/// The address a connector gives under `key`.
fn address(declared: Option<&str>, key: &str) -> Result<LoopbackUrl, ContractNotAccepted> {
    declared.and_then(LoopbackUrl::new).ok_or_else(|| {
        refuse(&format!(
            "the connector's {key} must be http://127.0.0.1:<port>/<path>: only fake outside systems on this machine are reached before stage 10"
        ))
    })
}

fn credential_named(declared: Option<&str>) -> Result<CredentialName, ContractNotAccepted> {
    declared
        .and_then(CredentialName::new)
        .ok_or_else(|| refuse("the connector's credential must name a credential in the vault"))
}

/// The members of an object that must have every key in `keys`, may have
/// those in `may_have`, and may have no other. The error says what is
/// wrong, to follow the words "the contract", "the connector" or "the
/// version".
fn members_of<'a>(
    value: &'a Json,
    keys: &[&str],
    may_have: &[&str],
) -> Result<BTreeMap<&'a str, &'a Json>, String> {
    let members = value.as_object().ok_or("must be an object")?;
    if let Some(unknown) = members
        .keys()
        .find(|key| !keys.contains(&key.as_str()) && !may_have.contains(&key.as_str()))
    {
        return Err(format!(
            "has a field that is not part of the format: `{unknown}`"
        ));
    }
    if let Some(missing) = keys.iter().find(|key| !members.contains_key(**key)) {
        return Err(format!("is missing the field `{missing}`"));
    }
    Ok(members
        .iter()
        .map(|(key, value)| (key.as_str(), value))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PAY_ORDER: &str = r#"{
        "contract_version": 1,
        "name": "pay_order",
        "description": "Pays one order.",
        "arguments": {
            "type": "object",
            "properties": {"order_id": {"type": "string", "minLength": 1, "maxLength": 20, "pattern": "^[A-Z0-9-]*$"}},
            "required": ["order_id"],
            "additionalProperties": false
        },
        "effect": true,
        "untrusted_content": false,
        "scope": "session",
        "connector": {
            "kind": "http",
            "send": "http://127.0.0.1:18101/pay",
            "verify": "http://127.0.0.1:18101/verify",
            "credential": "fake_payments"
        }
    }"#;

    fn contract(text: &str) -> Result<ToolContract, Box<dyn std::error::Error>> {
        let declared = Json::parse(text.as_bytes()).map_err(|error| error.reason)?;
        ToolContract::from_json(&declared).map_err(|error| error.reason.into())
    }

    #[test]
    fn the_examples_in_the_contracts_folder_are_accepted() -> TestResult {
        let second = include_str!("../../../contracts/tool-contract/example-refund-order.json");
        assert_eq!(contract(second)?.name.as_str(), "refund_order");
        let example = include_str!("../../../contracts/tool-contract/example-pay-order.json");
        let tool = contract(example)?;
        assert_eq!(tool.name.as_str(), "pay_order");
        let fitting = Json::parse(br#"{"order_id":"A-1","amount_minor":2500,"currency":"EUR"}"#)
            .map_err(|error| error.reason)?;
        assert!(tool.check_arguments(&fitting).is_ok());
        Ok(())
    }

    #[test]
    fn a_complete_contract_is_accepted() -> TestResult {
        let pay = contract(PAY_ORDER)?;
        assert_eq!(pay.name.as_str(), "pay_order");
        let Does::Effect {
            connector, version, ..
        } = &pay.does
        else {
            return Err("read as a tool that only reads".into());
        };
        assert_eq!(*version, None);
        assert_eq!(
            connector.send,
            LoopbackUrl {
                port: 18101,
                path: "/pay".to_owned()
            }
        );
        assert!(!pay.untrusted_content);
        assert_eq!(
            pay.credential().map(CredentialName::as_str),
            Some("fake_payments")
        );
        let good = Json::parse(br#"{"order_id":"A-1"}"#).map_err(|error| error.reason)?;
        let bad = Json::parse(br#"{"order_id":"a-1"}"#).map_err(|error| error.reason)?;
        assert!(pay.check_arguments(&good).is_ok());
        assert!(pay.check_arguments(&bad).is_err());
        Ok(())
    }

    #[test]
    fn any_change_that_leaves_the_format_is_refused() {
        for (from, to) in [
            (r#""contract_version": 1"#, r#""contract_version": 2"#),
            (r#""name": "pay_order""#, r#""name": "Pay-Order""#),
            (r#""name": "pay_order","#, ""),
            (
                r#""description": "Pays one order.""#,
                r#""description": """#,
            ),
            (r#""effect": true"#, r#""effect": false"#),
            (r#""scope": "session""#, r#""scope": "everyone""#),
            (r#""scope": "session""#, r#""scope": "Tenant""#),
            (r#""kind": "http""#, r#""kind": "mcp""#),
            (
                r#""scope": "session","#,
                r#""scope": "session", "retries": 3,"#,
            ),
            (r#""kind": "http","#, r#""kind": "http", "timeout": 5,"#),
            (
                r#""additionalProperties": false"#,
                r#""additionalProperties": true"#,
            ),
            (
                r#""credential": "fake_payments""#,
                r#""credential": "Fake Payments""#,
            ),
            ("http://127.0.0.1:18101/pay", "https://127.0.0.1:18101/pay"),
            (
                "http://127.0.0.1:18101/pay",
                "http://payments.example:18101/pay",
            ),
            (
                "http://127.0.0.1:18101/pay",
                "http://127.0.0.1.example:18101/pay",
            ),
            (
                "http://127.0.0.1:18101/pay",
                "http://127.0.0.1:18101@payments.example/pay",
            ),
            ("http://127.0.0.1:18101/pay", "http://127.0.0.1:99999/pay"),
            ("http://127.0.0.1:18101/pay", "http://127.0.0.1:018101/pay"),
            ("http://127.0.0.1:18101/pay", "http://127.0.0.1:18101"),
            (
                "http://127.0.0.1:18101/pay",
                "http://127.0.0.1:18101/pay?to=elsewhere",
            ),
            // Asking what happened at the address that makes it happen.
            (
                "http://127.0.0.1:18101/verify",
                "http://127.0.0.1:18101/pay",
            ),
            (
                "http://127.0.0.1:18101/verify",
                "http://localhost:18101/verify",
            ),
        ] {
            assert!(
                PAY_ORDER.contains(from),
                "the test's own text is missing: {from}"
            );
            assert!(
                contract(&PAY_ORDER.replace(from, to)).is_err(),
                "accepted with: {to}"
            );
        }
    }

    /// The scope a contract declares, if it is one of a tool with an effect.
    fn scope_of(tool: &ToolContract) -> Option<Scope> {
        match &tool.does {
            Does::Effect { scope, .. } => Some(*scope),
            Does::Read { .. } | Does::Own(_) => None,
        }
    }

    #[test]
    fn no_contract_file_declares_one_of_the_gateways_own_tools() -> TestResult {
        for own in OwnTool::ALL {
            for text in [PAY_ORDER, LOOK_UP_ORDER] {
                let name = if text == PAY_ORDER {
                    r#""name": "pay_order""#
                } else {
                    r#""name": "look_up_order""#
                };
                let renamed = text.replace(name, &format!(r#""name": "{}""#, own.name()));
                assert_ne!(renamed, text);
                assert!(contract(&renamed).is_err(), "accepted as {}", own.name());
            }
        }
        // Another name that only looks like one is a tool like any other.
        let renamed = PAY_ORDER.replace(r#""name": "pay_order""#, r#""name": "remember_me""#);
        assert_eq!(contract(&renamed)?.name.as_str(), "remember_me");
        Ok(())
    }

    #[test]
    fn a_tool_declares_its_scope() -> TestResult {
        assert_eq!(scope_of(&contract(PAY_ORDER)?), Some(Scope::Session));
        let wider = PAY_ORDER.replace(r#""scope": "session""#, r#""scope": "tenant""#);
        assert_eq!(scope_of(&contract(&wider)?), Some(Scope::Tenant));
        Ok(())
    }

    const LOOK_UP_ORDER: &str = r#"{
        "contract_version": 1,
        "name": "look_up_order",
        "description": "Says what is known of one order.",
        "arguments": {
            "type": "object",
            "properties": {"order_id": {"type": "string", "minLength": 1, "maxLength": 20, "pattern": "^[A-Z0-9-]*$"}},
            "required": ["order_id"],
            "additionalProperties": false
        },
        "effect": false,
        "untrusted_content": false,
        "connector": {
            "kind": "http",
            "read": "http://127.0.0.1:18101/orders",
            "credential": "fake_payments"
        }
    }"#;

    #[test]
    fn a_tool_that_only_reads_has_one_address_and_no_scope() -> TestResult {
        let example = include_str!("../../../contracts/tool-contract/example-look-up-order.json");
        assert_eq!(contract(example)?.name.as_str(), "look_up_order");
        let look_up = contract(LOOK_UP_ORDER)?;
        assert_eq!(
            look_up.does,
            Does::Read {
                connector: ReadConnector {
                    read: LoopbackUrl {
                        port: 18101,
                        path: "/orders".to_owned()
                    },
                    credential: CredentialName::new("fake_payments").ok_or("bad name")?,
                }
            }
        );
        assert_eq!(
            look_up.credential().map(CredentialName::as_str),
            Some("fake_payments")
        );
        Ok(())
    }

    #[test]
    fn a_contract_cannot_mix_the_fields_of_the_two_kinds_of_tool() {
        for (from, to) in [
            // A read has no scope and nowhere to send or to verify.
            (
                r#""effect": false,"#,
                r#""effect": false, "scope": "session","#,
            ),
            (
                r#""read": "http://127.0.0.1:18101/orders""#,
                r#""send": "http://127.0.0.1:18101/orders""#,
            ),
            (
                r#""kind": "http","#,
                r#""kind": "http", "verify": "http://127.0.0.1:18101/verify","#,
            ),
            // Whether a tool has an effect is said in so many words.
            (r#""effect": false"#, r#""effect": 0"#),
            (r#""effect": false"#, r#""effect": "false""#),
            (r#""effect": false"#, r#""effect": null"#),
            (r#""effect": false,"#, ""),
            (
                "http://127.0.0.1:18101/orders",
                "https://orders.example/orders",
            ),
        ] {
            assert!(
                LOOK_UP_ORDER.contains(from),
                "the test's own text is missing: {from}"
            );
            assert!(
                contract(&LOOK_UP_ORDER.replace(from, to)).is_err(),
                "accepted with: {to}"
            );
        }
        // And a tool with an effect has no address to read at.
        let mixed = PAY_ORDER.replace(
            r#""kind": "http","#,
            r#""kind": "http", "read": "http://127.0.0.1:18101/orders","#,
        );
        assert_ne!(mixed, PAY_ORDER);
        assert!(contract(&mixed).is_err());
    }

    #[test]
    fn a_contract_says_whether_its_answers_are_untrusted_content() -> TestResult {
        const SAYS_NOT: &str = r#""untrusted_content": false"#;
        for text in [PAY_ORDER, LOOK_UP_ORDER] {
            assert!(text.contains(SAYS_NOT), "the test's own text is missing it");
            assert!(!contract(text)?.untrusted_content);
            let untrusted = text.replace(SAYS_NOT, r#""untrusted_content": true"#);
            assert!(contract(&untrusted)?.untrusted_content);
            // Said in so many words, or the contract is refused: neither
            // answer is a safe guess.
            for to in [
                r#""untrusted_content": 0"#,
                r#""untrusted_content": "false""#,
                r#""untrusted_content": null"#,
                r#""untrusted_content": []"#,
                r#""note": false"#,
            ] {
                assert!(
                    contract(&text.replace(SAYS_NOT, to)).is_err(),
                    "accepted with: {to}"
                );
            }
            let left_out = text.replace(&format!("{SAYS_NOT},"), "");
            assert_ne!(left_out, text);
            assert!(contract(&left_out).is_err());
        }
        Ok(())
    }

    /// `PAY_ORDER` bound to a version: every call must name one.
    fn bound_to_a_version() -> String {
        PAY_ORDER
            .replace(
                r#""properties": {"#,
                r#""properties": {"seen_version": {"type": "string", "minLength": 1, "maxLength": 40}, "#,
            )
            .replace(
                r#""required": ["order_id"]"#,
                r#""required": ["order_id", "seen_version"]"#,
            )
            .replace(
                r#""scope": "session","#,
                r#""scope": "session", "version": {"argument": "seen_version"},"#,
            )
    }

    #[test]
    fn a_tool_with_an_effect_can_be_bound_to_a_version() -> TestResult {
        let bound = bound_to_a_version();
        let Does::Effect { version, .. } = contract(&bound)?.does else {
            return Err("read as a tool that only reads".into());
        };
        assert_eq!(
            version,
            Some(VersionBinding {
                argument: "seen_version".to_owned()
            })
        );

        const BINDING: &str = r#""version": {"argument": "seen_version"}"#;
        for to in [
            // The argument must be a string that every call carries.
            r#""version": {"argument": "order"}"#,
            r#""version": {"argument": ""}"#,
            r#""version": {"argument": 1}"#,
            r#""version": {}"#,
            // Nothing else is part of the format. The gateway asks an
            // outside system nothing about a version.
            r#""version": {"argument": "seen_version", "current": "http://127.0.0.1:18101/current"}"#,
            r#""version": "seen_version""#,
            r#""version": true"#,
            r#""version": null"#,
        ] {
            assert!(bound.contains(BINDING), "the test's own text is missing it");
            assert!(
                contract(&bound.replace(BINDING, to)).is_err(),
                "accepted with: {to}"
            );
        }
        // A version that a call may leave out, or that is not a string,
        // would bind nothing.
        let optional = bound.replace(
            r#""required": ["order_id", "seen_version"]"#,
            r#""required": ["order_id"]"#,
        );
        assert_ne!(optional, bound);
        assert!(contract(&optional).is_err());
        let a_number = bound.replace(
            r#""seen_version": {"type": "string", "minLength": 1, "maxLength": 40}"#,
            r#""seen_version": {"type": "integer", "minimum": 0, "maximum": 100}"#,
        );
        assert_ne!(a_number, bound);
        assert!(contract(&a_number).is_err());
        // Nor would a version that a call may give as the empty string,
        // which is what a schema allows that says no shortest length.
        for may_be_empty in [
            r#""seen_version": {"type": "string", "minLength": 0, "maxLength": 40}"#,
            r#""seen_version": {"type": "string", "maxLength": 40}"#,
            r#""seen_version": {"type": "string", "enum": ["1", ""]}"#,
        ] {
            let changed = bound.replace(
                r#""seen_version": {"type": "string", "minLength": 1, "maxLength": 40}"#,
                may_be_empty,
            );
            assert_ne!(changed, bound);
            assert!(contract(&changed).is_err(), "accepted with: {may_be_empty}");
        }
        // One of a list of versions, none of them empty, does bind.
        let listed = bound.replace(
            r#""seen_version": {"type": "string", "minLength": 1, "maxLength": 40}"#,
            r#""seen_version": {"type": "string", "enum": ["1", "2"]}"#,
        );
        assert_ne!(listed, bound);
        assert!(contract(&listed).is_ok());
        // A tool that only reads acts on nothing, so it is bound to nothing.
        let read_bound = LOOK_UP_ORDER.replace(
            r#""effect": false,"#,
            r#""effect": false, "version": {"argument": "order_id"},"#,
        );
        assert_ne!(read_bound, LOOK_UP_ORDER);
        assert!(contract(&read_bound).is_err());
        Ok(())
    }

    #[test]
    fn a_total_can_rest_only_on_a_whole_number_that_is_never_below_zero() -> TestResult {
        let tool = contract(include_str!(
            "../../../contracts/tool-contract/example-pay-order.json"
        ))?;
        assert!(tool.always_has_whole_number_from_zero("amount_minor"));
        assert!(!tool.always_has_whole_number_from_zero("order_id"));
        let may_be_negative = contract(&PAY_ORDER.replace(
            r#""properties": {"#,
            r#""properties": {"change": {"type": "integer", "minimum": -5, "maximum": 100}, "#,
        ).replace(r#""required": ["order_id"]"#, r#""required": ["order_id", "change"]"#))?;
        assert!(may_be_negative.always_has_whole_number("change"));
        assert!(!may_be_negative.always_has_whole_number_from_zero("change"));
        Ok(())
    }

    #[test]
    fn a_limit_can_rest_only_on_a_whole_number_that_is_always_there() -> TestResult {
        let tool = contract(include_str!(
            "../../../contracts/tool-contract/example-pay-order.json"
        ))?;
        assert!(tool.always_has_whole_number("amount_minor"));
        // A string, and a name the tool does not have.
        assert!(!tool.always_has_whole_number("order_id"));
        assert!(!tool.always_has_whole_number("amount"));
        // A whole number that a call may leave out.
        let optional = contract(&PAY_ORDER.replace(
            r#""properties": {"#,
            r#""properties": {"tip_minor": {"type": "integer", "minimum": 0, "maximum": 100}, "#,
        ))?;
        assert!(!optional.always_has_whole_number("tip_minor"));
        Ok(())
    }

    #[test]
    fn arguments_must_be_an_object() {
        let not_an_object = PAY_ORDER.replace(
            r#""type": "object",
            "properties": {"order_id": {"type": "string", "minLength": 1, "maxLength": 20, "pattern": "^[A-Z0-9-]*$"}},
            "required": ["order_id"],
            "additionalProperties": false"#,
            r#""type": "boolean""#,
        );
        assert_ne!(not_an_object, PAY_ORDER);
        assert!(contract(&not_an_object).is_err());
    }
}
