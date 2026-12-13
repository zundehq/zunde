//! The agent definition, version 1 (`contracts/agent-definition.md`): what
//! one agent version is, read from `agent.json` and its instructions, and
//! the name that version goes by.
//!
//! A definition grants nothing (`docs/decisions/0040`). Nothing read here
//! is a rule: the gateway holds every session to its policy, which the
//! operator writes.

use platform_core::hex;
use platform_core::json::Json;
use platform_core::model_call::is_a_models_name;
use platform_core::policy::PolicyName;
use platform_core::tool_contract::ToolName;
use sha2::{Digest, Sha256};

/// The largest `agent.json` that is read.
pub const LARGEST_DEFINITION: u64 = 64 * 1024;

/// The largest file of instructions that is read.
pub const LARGEST_INSTRUCTIONS: u64 = 64 * 1024;

/// How the name of every session image begins, as
/// `sandbox/session-image.sh name` prints it.
const IMAGE_BEGINS: &str = "localhost/platform-session:";

/// The members a definition has, and no others.
const MEMBERS: [&str; 11] = [
    "agent_definition_version",
    "name",
    "instructions",
    "model",
    "image",
    "max_turns",
    "max_budget_usd",
    "max_reply_tokens",
    "policy",
    "lifetime_seconds",
    "tools",
];

/// One agent version, as written down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    /// The agent's name.
    pub name: String,
    /// The name of the file of instructions, in the definition's folder.
    pub instructions_file: String,
    pub model: String,
    pub image: String,
    pub max_turns: u32,
    /// As the adapter's command line takes it: `"0.50"`.
    pub max_budget_usd: String,
    pub max_reply_tokens: u32,
    pub policy: PolicyName,
    pub lifetime_seconds: u32,
    pub tools: Vec<ToolName>,
}

/// An agent version's name and the whole hash it is drawn from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// The agent's name, a dash, and the first twelve hexadecimal digits of
    /// the hash: `orders-3f9a0c1d2e4b`.
    pub name: String,
    pub sha256: [u8; 32],
}

/// A definition or its instructions were not accepted. The reason is for
/// the developer, and names a member, never a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAccepted {
    pub reason: String,
}

fn refuse(reason: impl Into<String>) -> NotAccepted {
    NotAccepted {
        reason: reason.into(),
    }
}

impl Definition {
    pub fn from_json(declared: &Json) -> Result<Definition, NotAccepted> {
        let members = declared
            .as_object()
            .ok_or_else(|| refuse("a definition is one JSON object"))?;
        if let Some(other) = members.keys().find(|key| !MEMBERS.contains(&key.as_str())) {
            return Err(refuse(format!(
                "`{other}` is not a member of an agent definition"
            )));
        }
        let member = |name: &str| {
            members
                .get(name)
                .ok_or_else(|| refuse(format!("`{name}` is missing")))
        };
        let text = |name: &str| {
            member(name)?
                .as_str()
                .ok_or_else(|| refuse(format!("`{name}` must be text")))
        };
        let whole = |name: &str, lowest: i64, highest: i64| -> Result<u32, NotAccepted> {
            member(name)?
                .as_whole_number()
                .filter(|number| (lowest..=highest).contains(number))
                .and_then(|number| u32::try_from(number).ok())
                .ok_or_else(|| {
                    refuse(format!(
                        "`{name}` must be a whole number from {lowest} to {highest}"
                    ))
                })
        };

        if member("agent_definition_version")?.as_whole_number() != Some(1) {
            return Err(refuse("`agent_definition_version` must be 1"));
        }
        let name = text("name")?;
        if !is_an_agents_name(name) {
            return Err(refuse(
                "`name` must be a lowercase letter, then up to 39 lowercase letters, digits or `-`",
            ));
        }
        let instructions_file = text("instructions")?;
        if !is_a_files_name(instructions_file) {
            return Err(refuse(
                "`instructions` must name a file in the definition's folder: a lowercase letter \
                 or a digit, then up to 63 lowercase letters, digits, `-`, `_` or `.`",
            ));
        }
        if instructions_file == "agent.json" {
            return Err(refuse(
                "`instructions` names agent.json itself: the instructions are a file of their own",
            ));
        }
        let model = text("model")?;
        if !is_a_models_name(model) {
            return Err(refuse(
                "`model` must be written as a policy writes a model's name: 1 to 100 letters, \
                 digits, `-`, `.` or `_`",
            ));
        }
        let image = text("image")?;
        if !is_a_session_image(image) {
            return Err(refuse(format!(
                "`image` must be the whole name `sandbox/session-image.sh name` prints: \
                 `{IMAGE_BEGINS}` and twelve hexadecimal digits"
            )));
        }
        let max_turns = whole("max_turns", 1, 1000)?;
        let max_budget_usd = text("max_budget_usd")?;
        if !is_an_amount(max_budget_usd) {
            return Err(refuse(
                "`max_budget_usd` must be text such as \"0.50\": up to four digits, then \
                 optionally a point and one or two digits, above zero",
            ));
        }
        let max_reply_tokens = whole("max_reply_tokens", 1, 1_000_000)?;
        let policy = PolicyName::new(text("policy")?)
            .ok_or_else(|| refuse("`policy` is not a policy's name"))?;
        let lifetime_seconds = whole("lifetime_seconds", 10, 86_400)?;
        let Json::Array(listed) = member("tools")? else {
            return Err(refuse("`tools` must be a list of tools' names"));
        };
        if listed.is_empty() || listed.len() > 64 {
            return Err(refuse("`tools` must name from 1 to 64 tools"));
        }
        let mut tools: Vec<ToolName> = Vec::new();
        for tool in listed {
            let tool = tool
                .as_str()
                .and_then(ToolName::new)
                .ok_or_else(|| refuse("each of `tools` must be a tool's name"))?;
            if tools.contains(&tool) {
                return Err(refuse(format!("`tools` names `{}` twice", tool.as_str())));
            }
            tools.push(tool);
        }
        Ok(Definition {
            name: name.to_owned(),
            instructions_file: instructions_file.to_owned(),
            model: model.to_owned(),
            image: image.to_owned(),
            max_turns,
            max_budget_usd: max_budget_usd.to_owned(),
            max_reply_tokens,
            policy,
            lifetime_seconds,
            tools,
        })
    }
}

/// Reads the bytes of a file of instructions as text the harness can be
/// given: UTF-8, not empty, and with no character below a space but the
/// tab, the line feed and the carriage return.
pub fn instructions_from(bytes: &[u8]) -> Result<String, NotAccepted> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| refuse("the instructions are not UTF-8 text"))?;
    // A byte order mark counts as space here, as the adapter's own reading
    // counts it, so that what is refused here is what it refuses.
    if text
        .trim_matches(|character: char| character.is_whitespace() || character == '\u{feff}')
        .is_empty()
    {
        return Err(refuse("the instructions are empty"));
    }
    if text
        .chars()
        .any(|character| character < ' ' && !matches!(character, '\t' | '\n' | '\r'))
    {
        return Err(refuse(
            "the instructions hold a character below a space that is not a tab, a line feed \
             or a carriage return",
        ));
    }
    Ok(text.to_owned())
}

/// The agent version a definition and its instructions write down. The hash
/// is taken of the definition in canonical form, with the instructions'
/// text in the place of their file's name; so the file's spacing and the
/// order of its members do not count.
pub fn version_of(
    declared: &Json,
    definition: &Definition,
    instructions: &str,
) -> Result<Version, NotAccepted> {
    let mut members = declared
        .as_object()
        .ok_or_else(|| refuse("a definition is one JSON object"))?
        .clone();
    members.insert("instructions".to_owned(), Json::string(instructions));
    let canonical = Json::Object(members)
        .to_canonical()
        .map_err(|_| refuse("the definition holds a number that has no canonical form"))?;
    let sha256: [u8; 32] = Sha256::digest(canonical.as_bytes()).into();
    let digits = hex::encode(&sha256);
    let first = digits
        .get(..12)
        .ok_or_else(|| refuse("the hash is shorter than twelve digits"))?;
    Ok(Version {
        name: format!("{}-{first}", definition.name),
        sha256,
    })
}

pub fn is_an_agents_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase())
        && name.len() <= 40
        && characters.all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
}

fn is_a_files_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name.len() <= 64
        && characters.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '-' | '_' | '.')
        })
}

pub(crate) fn is_a_session_image(image: &str) -> bool {
    image.strip_prefix(IMAGE_BEGINS).is_some_and(|tag| {
        tag.len() == 12
            && tag
                .chars()
                .all(|character| character.is_ascii_digit() || matches!(character, 'a'..='f'))
    })
}

/// As the adapter's command line takes `--max-budget-usd`.
fn is_an_amount(text: &str) -> bool {
    let (whole, cents) = match text.split_once('.') {
        Some((whole, cents)) => (whole, Some(cents)),
        None => (text, None),
    };
    let digits = |part: &str, most: usize| {
        !part.is_empty() && part.len() <= most && part.chars().all(|c| c.is_ascii_digit())
    };
    digits(whole, 4)
        && cents.is_none_or(|cents| digits(cents, 2))
        && text.chars().any(|character| matches!(character, '1'..='9'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../../contracts/agent-project/agent.json");
    const EXAMPLE_INSTRUCTIONS: &str =
        include_str!("../../../contracts/agent-project/instructions.md");

    fn example() -> Json {
        Json::parse(EXAMPLE.as_bytes()).unwrap_or(Json::Null)
    }

    fn with(member: &str, value: Json) -> Json {
        let mut declared = example();
        if let Json::Object(members) = &mut declared {
            members.insert(member.to_owned(), value);
        }
        declared
    }

    fn without(member: &str) -> Json {
        let mut declared = example();
        if let Json::Object(members) = &mut declared {
            members.remove(member);
        }
        declared
    }

    #[test]
    fn the_example_is_read() -> Result<(), NotAccepted> {
        let definition = Definition::from_json(&example())?;
        assert_eq!(definition.name, "orders");
        assert_eq!(definition.instructions_file, "instructions.md");
        assert_eq!(definition.max_budget_usd, "0.50");
        assert_eq!(definition.policy.as_str(), "orders");
        assert_eq!(
            definition
                .tools
                .iter()
                .map(ToolName::as_str)
                .collect::<Vec<_>>(),
            ["look_up_order", "pay_order"]
        );
        instructions_from(EXAMPLE_INSTRUCTIONS.as_bytes())?;
        Ok(())
    }

    #[test]
    fn every_member_must_be_there_and_no_other() {
        for member in MEMBERS {
            assert!(Definition::from_json(&without(member)).is_err(), "{member}");
        }
        assert!(Definition::from_json(&with("credential", Json::string("payments"))).is_err());
        assert!(
            Definition::from_json(&with("tool_rules", Json::Object(Default::default()))).is_err()
        );
    }

    #[test]
    fn a_value_out_of_its_bounds_is_refused() {
        // Each case below is the example with one member changed: the
        // example itself is taken.
        assert!(Definition::from_json(&example()).is_ok());
        for (member, value) in [
            ("agent_definition_version", Json::Integer(2)),
            ("name", Json::string("Orders")),
            ("name", Json::string("-orders")),
            ("name", Json::string(&"a".repeat(41))),
            ("instructions", Json::string("../instructions.md")),
            ("instructions", Json::string("/etc/passwd")),
            ("instructions", Json::string(".hidden")),
            ("instructions", Json::string("agent.json")),
            ("model", Json::string("")),
            ("model", Json::string("claude opus")),
            ("image", Json::string("platform-session:9ab6367a1db1")),
            (
                "image",
                Json::string("localhost/platform-session:9AB6367A1DB1"),
            ),
            (
                "image",
                Json::string("localhost/platform-session:9ab6367a1db"),
            ),
            ("max_turns", Json::Integer(0)),
            ("max_turns", Json::Integer(1001)),
            ("max_budget_usd", Json::string("0")),
            ("max_budget_usd", Json::string("0.00")),
            ("max_budget_usd", Json::string("0.505")),
            ("max_budget_usd", Json::string("10000")),
            ("max_budget_usd", Json::string("1e3")),
            ("max_budget_usd", Json::Integer(1)),
            ("max_reply_tokens", Json::Integer(0)),
            ("max_reply_tokens", Json::Integer(1_000_001)),
            ("policy", Json::string("Orders policy")),
            ("lifetime_seconds", Json::Integer(9)),
            ("lifetime_seconds", Json::Integer(86_401)),
            ("tools", Json::Array(Vec::new())),
            (
                "tools",
                Json::Array(vec![Json::string("pay_order"), Json::string("pay_order")]),
            ),
            ("tools", Json::Array(vec![Json::string("Pay-Order")])),
            ("tools", Json::string("pay_order")),
        ] {
            assert!(
                Definition::from_json(&with(member, value.clone())).is_err(),
                "{member}: {value:?}"
            );
        }
    }

    #[test]
    fn instructions_must_be_text_a_harness_can_be_given() {
        assert!(instructions_from(b"Look an order up before you pay it.\n").is_ok());
        assert!(instructions_from(b"\tTabs,\r\nand line breaks.").is_ok());
        assert!(instructions_from(b"").is_err());
        assert!(instructions_from(b" \n").is_err());
        assert!(instructions_from(&[0xff, 0xfe]).is_err());
        assert!(instructions_from(b"a bell\x07").is_err());
        assert!(instructions_from(b"an escape\x1b[2J").is_err());
        assert!(instructions_from("\u{feff}".as_bytes()).is_err());
        assert!(instructions_from("\u{feff} \n".as_bytes()).is_err());
        assert!(instructions_from("\u{feff}Pay what is asked.".as_bytes()).is_ok());
    }

    #[test]
    fn a_version_is_the_agents_name_and_twelve_digits_of_its_hash() -> Result<(), NotAccepted> {
        let declared = example();
        let definition = Definition::from_json(&declared)?;
        let version = version_of(&declared, &definition, EXAMPLE_INSTRUCTIONS)?;
        let (name, digits) = version
            .name
            .split_once('-')
            .ok_or_else(|| refuse("no dash"))?;
        assert_eq!(name, "orders");
        assert_eq!(digits.len(), 12);
        assert!(hex::encode(&version.sha256).starts_with(digits));
        Ok(())
    }

    #[test]
    fn spacing_and_order_do_not_change_a_version_and_a_byte_does() -> Result<(), NotAccepted> {
        let declared = example();
        let definition = Definition::from_json(&declared)?;
        let first = version_of(&declared, &definition, EXAMPLE_INSTRUCTIONS)?;

        // The same members in another order and spacing; the image is the
        // example's, whichever that is.
        let rewritten = Json::parse(
            r#"{"tools":["look_up_order","pay_order"],"lifetime_seconds":600,"policy":"orders",
                "max_reply_tokens":4096,"max_budget_usd":"0.50","max_turns":12,
                "image":"IMAGE","model":"claude-opus-5-5",
                "instructions":"instructions.md","name":"orders","agent_definition_version":1}"#
                .replace("IMAGE", &definition.image)
                .as_bytes(),
        )
        .map_err(|_| refuse("not JSON"))?;
        assert_eq!(
            version_of(
                &rewritten,
                &Definition::from_json(&rewritten)?,
                EXAMPLE_INSTRUCTIONS
            )?,
            first
        );

        let one_more_space = format!("{EXAMPLE_INSTRUCTIONS} ");
        assert_ne!(version_of(&declared, &definition, &one_more_space)?, first);
        let more_turns = with("max_turns", Json::Integer(13));
        assert_ne!(
            version_of(
                &more_turns,
                &Definition::from_json(&more_turns)?,
                EXAMPLE_INSTRUCTIONS
            )?,
            first
        );
        // The file's name is not in the hash, only what it holds.
        let renamed = with("instructions", Json::string("prompt.txt"));
        assert_eq!(
            version_of(
                &renamed,
                &Definition::from_json(&renamed)?,
                EXAMPLE_INSTRUCTIONS
            )?,
            first
        );
        Ok(())
    }
}
