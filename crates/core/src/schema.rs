//! The small part of JSON Schema the platform enforces.
//!
//! A tool contract describes its arguments with a schema. Only the keywords
//! below are accepted, and each is enforced in full. A schema that uses any
//! other keyword is refused when the contract is loaded: a keyword that was
//! silently ignored would be a check the contract's author believed in and
//! nobody ran.
//!
//! | Type | Keywords |
//! |---|---|
//! | every type | `type` (required), `description` |
//! | `object` | `properties` (required), `required`, `additionalProperties` (required, and `false`) |
//! | `string` | either `enum`, or `maxLength` (required) with optional `minLength` and `pattern` |
//! | `integer` | `minimum` and `maximum` (both required, both within 9007199254740991 of zero) |
//! | `boolean` | none |
//!
//! A `pattern` must have the form `^[...]*$`: a list of allowed characters.
//! That is enough to give a value one spelling, which is what invariant 8
//! needs, and it needs no regular-expression library.

use std::collections::{BTreeMap, BTreeSet};

use crate::json::Json;

/// What one value must look like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Schema {
    Object(ObjectSchema),
    String(StringSchema),
    /// A whole number from `minimum` to `maximum`, both included.
    Integer {
        minimum: i64,
        maximum: i64,
    },
    Boolean,
}

/// An object with a fixed set of properties. A property that is not listed
/// is never accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectSchema {
    properties: BTreeMap<String, Schema>,
    required: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StringSchema {
    /// One of a fixed list of values.
    OneOf(BTreeSet<String>),
    /// Text of a bounded length, counted in characters. If `characters` is
    /// given, every character must be in it.
    Text {
        min_length: usize,
        max_length: usize,
        characters: Option<CharacterSet>,
    },
}

/// The characters a string may be made of, as ranges with both ends included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterSet {
    ranges: Vec<(char, char)>,
}

/// A schema uses something this package does not enforce, or is malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaNotAccepted {
    /// Where in the schema, for example `arguments.amount`.
    pub at: String,
    pub reason: String,
}

/// A value does not fit its schema. The reason never repeats the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoesNotFit {
    /// Where in the value, for example `arguments.amount`.
    pub at: String,
    pub reason: String,
}

/// The longest string a schema may allow, in characters.
const LONGEST_STRING: i64 = 65_536;
/// The largest whole number that every common JSON reader reads exactly:
/// 2 to the power 53, less one. Past it, a reader that keeps numbers as
/// floating point, as JavaScript does, reads a different number than the one
/// that was checked. An integer's bounds must stay within this of zero.
const LARGEST_EXACT_EVERYWHERE: i64 = 9_007_199_254_740_991;

impl Schema {
    /// Reads a schema written in JSON. `at` names the schema's place, for
    /// error messages.
    pub fn from_json(declared: &Json, at: &str) -> Result<Schema, SchemaNotAccepted> {
        let refuse = |reason: &str| SchemaNotAccepted {
            at: at.to_owned(),
            reason: reason.to_owned(),
        };
        let members = declared
            .as_object()
            .ok_or_else(|| refuse("a schema must be an object"))?;
        let kind = members
            .get("type")
            .and_then(Json::as_str)
            .ok_or_else(|| refuse("a schema must name its type"))?;
        let allowed_keywords: &[&str] = match kind {
            "object" => &[
                "type",
                "description",
                "properties",
                "required",
                "additionalProperties",
            ],
            "string" => &[
                "type",
                "description",
                "enum",
                "minLength",
                "maxLength",
                "pattern",
            ],
            "integer" => &["type", "description", "minimum", "maximum"],
            "boolean" => &["type", "description"],
            _ => {
                return Err(refuse(
                    "the type must be object, string, integer or boolean",
                ));
            }
        };
        if let Some(keyword) = members
            .keys()
            .find(|keyword| !allowed_keywords.contains(&keyword.as_str()))
        {
            return Err(refuse(&format!(
                "the keyword `{keyword}` is not enforced for this type, so a schema may not use it"
            )));
        }
        if !matches!(members.get("description"), None | Some(Json::String(_))) {
            return Err(refuse("a description must be a string"));
        }
        match kind {
            "object" => Ok(Schema::Object(ObjectSchema::from_members(members, at)?)),
            "string" => Ok(Schema::String(StringSchema::from_members(members, at)?)),
            "integer" => match (members.get("minimum"), members.get("maximum")) {
                (Some(Json::Integer(minimum)), Some(Json::Integer(maximum)))
                    if -LARGEST_EXACT_EVERYWHERE <= *minimum
                        && minimum <= maximum
                        && *maximum <= LARGEST_EXACT_EVERYWHERE =>
                {
                    Ok(Schema::Integer {
                        minimum: *minimum,
                        maximum: *maximum,
                    })
                }
                _ => Err(refuse(
                    "an integer needs a whole-number minimum and maximum, the minimum not above the maximum, \
                     and both within 9007199254740991 of zero",
                )),
            },
            _ => Ok(Schema::Boolean),
        }
    }

    /// Whether this schema describes an object in which the property
    /// `name` is a whole number and is required.
    pub fn requires_whole_number(&self, name: &str) -> bool {
        match self {
            Schema::Object(object) => {
                object.required.contains(name)
                    && matches!(object.properties.get(name), Some(Schema::Integer { .. }))
            }
            Schema::String(_) | Schema::Integer { .. } | Schema::Boolean => false,
        }
    }

    /// Whether this schema describes an object in which the property
    /// `name` is a string, is required, and is never the empty string.
    pub fn requires_string_that_is_not_empty(&self, name: &str) -> bool {
        match self {
            Schema::Object(object) => {
                object.required.contains(name)
                    && match object.properties.get(name) {
                        Some(Schema::String(StringSchema::Text { min_length, .. })) => {
                            *min_length >= 1
                        }
                        Some(Schema::String(StringSchema::OneOf(values))) => {
                            values.iter().all(|value| !value.is_empty())
                        }
                        Some(Schema::Object(_) | Schema::Integer { .. } | Schema::Boolean)
                        | None => false,
                    }
            }
            Schema::String(_) | Schema::Integer { .. } | Schema::Boolean => false,
        }
    }

    /// Whether this schema describes an object in which the property
    /// `name` is a whole number, is required, and is never below zero.
    pub fn requires_whole_number_from_zero(&self, name: &str) -> bool {
        match self {
            Schema::Object(object) => {
                object.required.contains(name)
                    && matches!(
                        object.properties.get(name),
                        Some(Schema::Integer { minimum, .. }) if *minimum >= 0
                    )
            }
            Schema::String(_) | Schema::Integer { .. } | Schema::Boolean => false,
        }
    }

    /// Checks one value against the schema. `at` names the value's place,
    /// for the message.
    pub fn check(&self, value: &Json, at: &str) -> Result<(), DoesNotFit> {
        let refuse = |reason: &str| DoesNotFit {
            at: at.to_owned(),
            reason: reason.to_owned(),
        };
        match self {
            Schema::Object(object) => object.check(value, at),
            Schema::String(string) => {
                let text = value.as_str().ok_or_else(|| refuse("must be a string"))?;
                string.check(text).map_err(refuse)
            }
            Schema::Integer { minimum, maximum } => match value {
                Json::Integer(number) if number < minimum => {
                    Err(refuse(&format!("must not be below {minimum}")))
                }
                Json::Integer(number) if number > maximum => {
                    Err(refuse(&format!("must not be above {maximum}")))
                }
                Json::Integer(_) => Ok(()),
                Json::UnsupportedNumber => Err(refuse(
                    "must be a whole number written in plain digits, with no fraction and no exponent",
                )),
                Json::Null | Json::Bool(_) | Json::String(_) | Json::Array(_) | Json::Object(_) => {
                    Err(refuse("must be a whole number"))
                }
            },
            Schema::Boolean => match value {
                Json::Bool(_) => Ok(()),
                Json::Null
                | Json::Integer(_)
                | Json::UnsupportedNumber
                | Json::String(_)
                | Json::Array(_)
                | Json::Object(_) => Err(refuse("must be true or false")),
            },
        }
    }
}

impl ObjectSchema {
    fn from_members(
        members: &BTreeMap<String, Json>,
        at: &str,
    ) -> Result<ObjectSchema, SchemaNotAccepted> {
        let refuse = |reason: &str| SchemaNotAccepted {
            at: at.to_owned(),
            reason: reason.to_owned(),
        };
        if members.get("additionalProperties") != Some(&Json::Bool(false)) {
            return Err(refuse("an object must set additionalProperties to false"));
        }
        let declared = members
            .get("properties")
            .and_then(Json::as_object)
            .ok_or_else(|| refuse("an object must list its properties"))?;
        let mut properties = BTreeMap::new();
        for (name, schema) in declared {
            properties.insert(
                name.clone(),
                Schema::from_json(schema, &format!("{at}.{name}"))?,
            );
        }
        let mut required = BTreeSet::new();
        match members.get("required") {
            None => {}
            Some(Json::Array(names)) => {
                for name in names {
                    let name = name
                        .as_str()
                        .ok_or_else(|| refuse("required must list property names"))?;
                    if !properties.contains_key(name) {
                        return Err(refuse("required names a property that is not listed"));
                    }
                    if !required.insert(name.to_owned()) {
                        return Err(refuse("required names a property twice"));
                    }
                }
            }
            Some(_) => return Err(refuse("required must be a list of property names")),
        }
        Ok(ObjectSchema {
            properties,
            required,
        })
    }

    fn check(&self, value: &Json, at: &str) -> Result<(), DoesNotFit> {
        let refuse = |reason: &str| DoesNotFit {
            at: at.to_owned(),
            reason: reason.to_owned(),
        };
        let members = value
            .as_object()
            .ok_or_else(|| refuse("must be an object"))?;
        if members
            .keys()
            .any(|name| !self.properties.contains_key(name))
        {
            // The unknown name is not repeated: it came from the caller.
            return Err(refuse("has a property that is not listed for it"));
        }
        if let Some(missing) = self
            .required
            .iter()
            .find(|name| !members.contains_key(*name))
        {
            return Err(refuse(&format!(
                "is missing the required property `{missing}`"
            )));
        }
        for (name, schema) in &self.properties {
            if let Some(member) = members.get(name) {
                schema.check(member, &format!("{at}.{name}"))?;
            }
        }
        Ok(())
    }
}

impl StringSchema {
    fn from_members(
        members: &BTreeMap<String, Json>,
        at: &str,
    ) -> Result<StringSchema, SchemaNotAccepted> {
        let refuse = |reason: &str| SchemaNotAccepted {
            at: at.to_owned(),
            reason: reason.to_owned(),
        };
        if let Some(listed) = members.get("enum") {
            if ["minLength", "maxLength", "pattern"]
                .iter()
                .any(|keyword| members.contains_key(*keyword))
            {
                return Err(refuse("a string with enum takes no other limit"));
            }
            let Json::Array(values) = listed else {
                return Err(refuse("enum must be a list of strings"));
            };
            let mut allowed = BTreeSet::new();
            for value in values {
                let value = value
                    .as_str()
                    .ok_or_else(|| refuse("enum must be a list of strings"))?;
                if !allowed.insert(value.to_owned()) {
                    return Err(refuse("enum lists a value twice"));
                }
            }
            if allowed.is_empty() {
                return Err(refuse("enum must list at least one value"));
            }
            return Ok(StringSchema::OneOf(allowed));
        }
        let length = |keyword: &str| match members.get(keyword) {
            None => Ok(None),
            Some(Json::Integer(length)) if (0..=LONGEST_STRING).contains(length) => {
                Ok(usize::try_from(*length).ok())
            }
            Some(_) => Err(refuse(&format!(
                "{keyword} must be a whole number from 0 to {LONGEST_STRING}"
            ))),
        };
        let max_length = length("maxLength")?
            .ok_or_else(|| refuse("a string must set maxLength, or use enum"))?;
        let min_length = length("minLength")?.unwrap_or(0);
        if min_length > max_length {
            return Err(refuse("minLength must not be above maxLength"));
        }
        let characters = match members.get("pattern") {
            None => None,
            Some(Json::String(pattern)) => Some(CharacterSet::from_pattern(pattern).ok_or_else(|| {
                refuse("a pattern must have the form ^[...]*$, listing letters, digits, ranges of them, and any of _ . : @ / + , space, with - last")
            })?),
            Some(_) => return Err(refuse("a pattern must be a string")),
        };
        Ok(StringSchema::Text {
            min_length,
            max_length,
            characters,
        })
    }

    fn check(&self, text: &str) -> Result<(), &'static str> {
        match self {
            StringSchema::OneOf(allowed) => {
                if allowed.contains(text) {
                    Ok(())
                } else {
                    Err("must be one of the values listed for it")
                }
            }
            StringSchema::Text {
                min_length,
                max_length,
                characters,
            } => {
                let length = text.chars().count();
                if length < *min_length {
                    return Err("is shorter than allowed");
                }
                if length > *max_length {
                    return Err("is longer than allowed");
                }
                match characters {
                    Some(set) if !text.chars().all(|character| set.contains(character)) => {
                        Err("has a character that is not allowed in it")
                    }
                    Some(_) | None => Ok(()),
                }
            }
        }
    }
}

impl CharacterSet {
    /// Reads a pattern of the form `^[...]*$`. Inside the brackets: letters
    /// and digits, ranges such as `a-z` or `0-9`, any of `_ . : @ / + ,` and
    /// the space, and `-` if it comes last. Anything else gives `None`.
    fn from_pattern(pattern: &str) -> Option<CharacterSet> {
        let listed: Vec<char> = pattern
            .strip_prefix("^[")?
            .strip_suffix("]*$")?
            .chars()
            .collect();
        let mut ranges = Vec::new();
        let mut rest = listed.as_slice();
        loop {
            rest = match rest {
                [] => break,
                ['-'] => {
                    ranges.push(('-', '-'));
                    &[]
                }
                [low, '-', high, after @ ..] => {
                    let same_kind = (low.is_ascii_digit() && high.is_ascii_digit())
                        || (low.is_ascii_lowercase() && high.is_ascii_lowercase())
                        || (low.is_ascii_uppercase() && high.is_ascii_uppercase());
                    if !same_kind || low > high {
                        return None;
                    }
                    ranges.push((*low, *high));
                    after
                }
                [single, after @ ..] => {
                    if !single.is_ascii_alphanumeric() && !"_.:@/+, ".contains(*single) {
                        return None;
                    }
                    ranges.push((*single, *single));
                    after
                }
            };
        }
        (!ranges.is_empty()).then_some(CharacterSet { ranges })
    }

    fn contains(&self, character: char) -> bool {
        self.ranges
            .iter()
            .any(|(low, high)| (*low..=*high).contains(&character))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn schema(text: &str) -> Result<Schema, Box<dyn std::error::Error>> {
        let declared = Json::parse(text.as_bytes()).map_err(|error| error.reason)?;
        Schema::from_json(&declared, "arguments")
            .map_err(|error| format!("{}: {}", error.at, error.reason).into())
    }

    fn fits(schema: &Schema, value: &str) -> bool {
        Json::parse(value.as_bytes()).is_ok_and(|value| schema.check(&value, "arguments").is_ok())
    }

    const PAYMENT: &str = r#"{
        "type": "object",
        "properties": {
            "order_id": {"type": "string", "minLength": 1, "maxLength": 20, "pattern": "^[A-Z0-9-]*$"},
            "amount_minor": {"type": "integer", "minimum": 1, "maximum": 1000000},
            "currency": {"type": "string", "enum": ["USD", "EUR"]},
            "express": {"type": "boolean"}
        },
        "required": ["order_id", "amount_minor", "currency"],
        "additionalProperties": false
    }"#;

    #[test]
    fn a_value_that_fits_is_accepted() -> TestResult {
        let payment = schema(PAYMENT)?;
        assert!(fits(
            &payment,
            r#"{"order_id":"A-1","amount_minor":2500,"currency":"USD"}"#
        ));
        assert!(fits(
            &payment,
            r#"{"order_id":"A-1","amount_minor":1,"currency":"EUR","express":true}"#
        ));
        Ok(())
    }

    #[test]
    fn each_way_of_not_fitting_is_caught() -> TestResult {
        let payment = schema(PAYMENT)?;
        for value in [
            r#"[]"#,
            r#""A-1""#,
            r#"{}"#,
            r#"{"order_id":"A-1","amount_minor":2500}"#,
            r#"{"order_id":"A-1","amount_minor":2500,"currency":"USD","extra":1}"#,
            r#"{"order_id":"","amount_minor":2500,"currency":"USD"}"#,
            r#"{"order_id":"AAAAAAAAAAAAAAAAAAAAA","amount_minor":2500,"currency":"USD"}"#,
            r#"{"order_id":"a-1","amount_minor":2500,"currency":"USD"}"#,
            r#"{"order_id":"A 1","amount_minor":2500,"currency":"USD"}"#,
            r#"{"order_id":"A-1 ","amount_minor":2500,"currency":"USD"}"#,
            r#"{"order_id":7,"amount_minor":2500,"currency":"USD"}"#,
            r#"{"order_id":"A-1","amount_minor":0,"currency":"USD"}"#,
            r#"{"order_id":"A-1","amount_minor":1000001,"currency":"USD"}"#,
            r#"{"order_id":"A-1","amount_minor":"2500","currency":"USD"}"#,
            r#"{"order_id":"A-1","amount_minor":25.0,"currency":"USD"}"#,
            r#"{"order_id":"A-1","amount_minor":2.5e3,"currency":"USD"}"#,
            r#"{"order_id":"A-1","amount_minor":null,"currency":"USD"}"#,
            r#"{"order_id":"A-1","amount_minor":2500,"currency":"usd"}"#,
            r#"{"order_id":"A-1","amount_minor":2500,"currency":"GBP"}"#,
            r#"{"order_id":"A-1","amount_minor":2500,"currency":"USD","express":"yes"}"#,
        ] {
            assert!(!fits(&payment, value), "accepted: {value}");
        }
        Ok(())
    }

    #[test]
    fn a_refusal_names_the_place_and_not_the_value() -> TestResult {
        let payment = schema(PAYMENT)?;
        let value = Json::parse(br#"{"order_id":"fake_cred_x","amount_minor":1,"currency":"USD"}"#)
            .map_err(|error| error.reason)?;
        let refusal = payment
            .check(&value, "arguments")
            .err()
            .ok_or("it was accepted")?;
        assert_eq!(refusal.at, "arguments.order_id");
        assert!(!refusal.reason.contains("fake_cred"));
        Ok(())
    }

    #[test]
    fn a_schema_with_a_keyword_that_is_not_enforced_is_refused() {
        for declared in [
            r#"{"type":"string","maxLength":5,"format":"email"}"#,
            r#"{"type":"integer","minimum":1,"maximum":5,"multipleOf":2}"#,
            r#"{"type":"object","properties":{},"additionalProperties":false,"patternProperties":{}}"#,
            r#"{"type":"object","properties":{},"additionalProperties":false,"minimum":1}"#,
            r#"{"type":"array","items":{"type":"boolean"}}"#,
            r#"{"type":"number","minimum":0,"maximum":1}"#,
            r#"{"anyOf":[{"type":"boolean"}]}"#,
        ] {
            assert!(schema(declared).is_err(), "accepted: {declared}");
        }
    }

    #[test]
    fn a_schema_that_leaves_a_limit_open_is_refused() {
        for declared in [
            r#"{"type":"object","properties":{}}"#,
            r#"{"type":"object","properties":{},"additionalProperties":true}"#,
            r#"{"type":"object","additionalProperties":false}"#,
            r#"{"type":"object","properties":{},"required":["missing"],"additionalProperties":false}"#,
            r#"{"type":"string"}"#,
            r#"{"type":"string","minLength":1}"#,
            r#"{"type":"string","minLength":9,"maxLength":3}"#,
            r#"{"type":"string","maxLength":99999999}"#,
            r#"{"type":"string","enum":[]}"#,
            r#"{"type":"string","enum":["a","a"]}"#,
            r#"{"type":"string","enum":["a"],"maxLength":3}"#,
            r#"{"type":"integer"}"#,
            r#"{"type":"integer","minimum":1}"#,
            r#"{"type":"integer","minimum":5,"maximum":1}"#,
            r#"{"type":"integer","minimum":0,"maximum":9007199254740992}"#,
            r#"{"type":"integer","minimum":-9007199254740992,"maximum":0}"#,
            r#"{"type":"integer","minimum":0.5,"maximum":1}"#,
        ] {
            assert!(schema(declared).is_err(), "accepted: {declared}");
        }
    }

    #[test]
    fn a_pattern_is_a_list_of_allowed_characters_and_nothing_else() {
        let text =
            |pattern: &str| format!(r#"{{"type":"string","maxLength":9,"pattern":"{pattern}"}}"#);
        for accepted in [
            "^[a-z]*$",
            "^[a-zA-Z0-9]*$",
            "^[A-Z0-9_.-]*$",
            "^[x]*$",
            "^[-]*$",
            "^[a-]*$",
        ] {
            assert!(schema(&text(accepted)).is_ok(), "refused: {accepted}");
        }
        for refused in [
            "[a-z]*",
            "^[a-z]+$",
            "^[a-z]*",
            "^[]*$",
            "^[^a]*$",
            "^[A-z]*$",
            "^[z-a]*$",
            "^[-a]*$",
            "^[a-z]{3}$",
            "^[a\\\\d]*$",
            "^(a|b)*$",
            ".*",
            "^[a-z]*$|.*",
            "^[é]*$",
        ] {
            assert!(schema(&text(refused)).is_err(), "accepted: {refused}");
        }
    }

    #[test]
    fn a_dash_listed_last_is_an_ordinary_character() -> TestResult {
        let with_dash = schema(r#"{"type":"string","maxLength":9,"pattern":"^[a-c-]*$"}"#)?;
        assert!(fits(&with_dash, r#""a-b-c""#));
        assert!(!fits(&with_dash, r#""a-d""#));
        Ok(())
    }

    #[test]
    fn length_is_counted_in_characters() -> TestResult {
        let short = schema(r#"{"type":"string","maxLength":2}"#)?;
        assert!(fits(&short, "\"\u{e9}\u{e9}\""));
        assert!(!fits(&short, r#""abc""#));
        Ok(())
    }
}
