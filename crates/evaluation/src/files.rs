//! What the three evaluation files have in common: their names, and how
//! an object is read that may have only the members its format gives it.
//!
//! The formats are in `contracts/evaluation.md`.

use platform_core::json::Json;
use std::collections::BTreeMap;

/// The name of an evaluation set, a task or a fault: a lowercase letter,
/// then up to 63 lowercase letters, digits or `_`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Name(String);

impl Name {
    pub fn new(text: &str) -> Option<Name> {
        let mut characters = text.chars();
        let first = characters.next()?;
        let rest_is_plain =
            characters.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        (first.is_ascii_lowercase() && rest_is_plain && text.len() <= 64)
            .then(|| Name(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The name of an agent version: a letter or a digit, then up to 63
/// letters, digits, `-`, `.` or `_`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AgentVersion(String);

impl AgentVersion {
    pub fn new(text: &str) -> Option<AgentVersion> {
        let mut characters = text.chars();
        let first = characters.next()?;
        let rest_is_plain =
            characters.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_');
        (first.is_ascii_alphanumeric() && rest_is_plain && text.len() <= 64)
            .then(|| AgentVersion(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The members of an object that may have only the listed keys and must
/// have the required ones. The error says what is wrong, to follow words
/// such as "the evaluation set".
pub(crate) fn members<'a>(
    value: &'a Json,
    required: &[&str],
    optional: &[&str],
) -> Result<&'a BTreeMap<String, Json>, String> {
    let members = value.as_object().ok_or("must be an object")?;
    if let Some(unknown) = members
        .keys()
        .find(|key| !required.contains(&key.as_str()) && !optional.contains(&key.as_str()))
    {
        // The name is repeated only if it is plain: what a file holds is
        // not printed back as it stands.
        let plain = unknown.len() <= 64
            && unknown
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
        return Err(if plain {
            format!("has a member that is not part of the format: `{unknown}`")
        } else {
            "has a member that is not part of the format".to_owned()
        });
    }
    if let Some(absent) = required.iter().find(|key| !members.contains_key(**key)) {
        return Err(format!("has no `{absent}`"));
    }
    Ok(members)
}

/// The member `key` as a whole number from `from` to `to`, both included.
pub(crate) fn whole_number(
    members: &BTreeMap<String, Json>,
    key: &str,
    from: u32,
    to: u32,
) -> Result<u32, String> {
    members
        .get(key)
        .and_then(Json::as_whole_number)
        .and_then(|number| u32::try_from(number).ok())
        .filter(|number| (from..=to).contains(number))
        .ok_or_else(|| format!("`{key}` must be a whole number from {from} to {to}"))
}

/// The member `key` as a list.
pub(crate) fn list<'a>(
    members: &'a BTreeMap<String, Json>,
    key: &str,
) -> Result<&'a [Json], String> {
    match members.get(key) {
        Some(Json::Array(items)) => Ok(items),
        _ => Err(format!("`{key}` must be a list")),
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentVersion, Name};

    #[test]
    fn a_name_is_plain_and_short() {
        for good in ["a", "orders", "pay_one_order", "t1", "none"] {
            assert!(Name::new(good).is_some(), "{good}");
        }
        let long = "a".repeat(64);
        assert!(Name::new(&long).is_some());
        let too_long = "a".repeat(65);
        for bad in [
            "", "1a", "_a", "A", "pay-one", "pay one", "pay\n", "é", &too_long,
        ] {
            assert!(Name::new(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn an_agent_version_has_a_plain_name_too() {
        for good in ["a", "7", "orders-agent-41", "Orders.Agent_v2", "claude-x.1"] {
            assert!(AgentVersion::new(good).is_some(), "{good}");
        }
        let too_long = "a".repeat(65);
        for bad in ["", "-a", ".a", "_a", "a b", "a/b", "a\n", "é", &too_long] {
            assert!(AgentVersion::new(bad).is_none(), "{bad:?}");
        }
    }
}
