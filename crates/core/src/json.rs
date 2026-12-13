//! JSON as the platform accepts it: strict to read, and with one way to write.
//!
//! Reading is strict because two programs that read the same bytes
//! differently can be played against each other. An object with the same key
//! twice is the classic case: one reader takes the first value, another the
//! last. Here it is an error (invariant 8).
//!
//! Writing has one form, the canonical form: the same value always gives the
//! same bytes. The operation key is a hash of those bytes
//! (`docs/decisions/0009`).

use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;

use serde::de::{Deserialize, Deserializer, Error as _, MapAccess, SeqAccess, Visitor};

/// One JSON value.
///
/// An object keeps its members sorted by key, so two objects with the same
/// members are equal whatever order they were written in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Json {
    Null,
    Bool(bool),
    /// A whole number that fits in 64 bits.
    Integer(i64),
    /// Any other number: one written with a fraction or an exponent, or a
    /// whole number too large for 64 bits. It has no canonical form, so it
    /// can be read but never written, and no schema accepts it. The value is
    /// not kept, because nothing may be done with it.
    UnsupportedNumber,
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

/// Why some bytes were not accepted as JSON. The reason names a place in the
/// text and never repeats the text itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotJson {
    pub reason: String,
}

/// A value holds a number that has no canonical form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HasUnsupportedNumber;

impl Json {
    /// Reads one JSON value from `bytes`.
    ///
    /// Refused: anything after the value, text that is not UTF-8, an object
    /// with the same key twice, and nesting deeper than 128 levels.
    pub fn parse(bytes: &[u8]) -> Result<Json, NotJson> {
        serde_json::from_slice(bytes).map_err(|error| NotJson {
            reason: error.to_string(),
        })
    }

    /// Writes the value in canonical form: object keys in byte order, no
    /// spaces, whole numbers in plain decimal, and strings with only the
    /// escapes JSON requires.
    pub fn to_canonical(&self) -> Result<String, HasUnsupportedNumber> {
        let mut text = String::new();
        self.write_canonical(&mut text)?;
        Ok(text)
    }

    fn write_canonical(&self, text: &mut String) -> Result<(), HasUnsupportedNumber> {
        match self {
            Json::Null => text.push_str("null"),
            Json::Bool(true) => text.push_str("true"),
            Json::Bool(false) => text.push_str("false"),
            Json::Integer(number) => text.push_str(&number.to_string()),
            Json::UnsupportedNumber => return Err(HasUnsupportedNumber),
            Json::String(string) => write_string(string, text),
            Json::Array(items) => {
                text.push('[');
                for (position, item) in items.iter().enumerate() {
                    if position > 0 {
                        text.push(',');
                    }
                    item.write_canonical(text)?;
                }
                text.push(']');
            }
            Json::Object(members) => {
                text.push('{');
                for (position, (key, value)) in members.iter().enumerate() {
                    if position > 0 {
                        text.push(',');
                    }
                    write_string(key, text);
                    text.push(':');
                    value.write_canonical(text)?;
                }
                text.push('}');
            }
        }
        Ok(())
    }

    /// Builds an object from a fixed list of members. For replies and events
    /// the platform writes itself.
    pub fn object<const N: usize>(members: [(&str, Json); N]) -> Json {
        Json::Object(
            members
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
        )
    }

    /// Builds a string value.
    pub fn string(text: &str) -> Json {
        Json::String(text.to_owned())
    }

    /// The members, if this is an object.
    pub fn as_object(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Json::Object(members) => Some(members),
            Json::Null
            | Json::Bool(_)
            | Json::Integer(_)
            | Json::UnsupportedNumber
            | Json::String(_)
            | Json::Array(_) => None,
        }
    }

    /// The number, if this is a whole number.
    pub fn as_whole_number(&self) -> Option<i64> {
        match self {
            Json::Integer(number) => Some(*number),
            Json::Null
            | Json::Bool(_)
            | Json::UnsupportedNumber
            | Json::String(_)
            | Json::Array(_)
            | Json::Object(_) => None,
        }
    }

    /// True or false, if this is one of the two.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(value) => Some(*value),
            Json::Null
            | Json::Integer(_)
            | Json::UnsupportedNumber
            | Json::String(_)
            | Json::Array(_)
            | Json::Object(_) => None,
        }
    }

    /// The text, if this is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(text) => Some(text),
            Json::Null
            | Json::Bool(_)
            | Json::Integer(_)
            | Json::UnsupportedNumber
            | Json::Array(_)
            | Json::Object(_) => None,
        }
    }
}

/// Writes a string between quotes. Only the quote, the backslash and the
/// control characters below U+0020 are escaped, each in one fixed way.
/// Everything else is written as it is.
fn write_string(string: &str, text: &mut String) {
    text.push('"');
    for character in string.chars() {
        match character {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            control if u32::from(control) < 0x20 => {
                // Writing to a String cannot fail.
                let _ = write!(text, "\\u{:04x}", u32::from(control));
            }
            other => text.push(other),
        }
    }
    text.push('"');
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Json, D::Error> {
        deserializer.deserialize_any(JsonVisitor)
    }
}

/// Turns what the JSON reader finds into a [`Json`] value. The reader calls
/// one of these methods for each value it meets.
struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = Json;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Json, E> {
        Ok(Json::Bool(value))
    }

    fn visit_i64<E>(self, number: i64) -> Result<Json, E> {
        Ok(Json::Integer(number))
    }

    fn visit_u64<E>(self, number: u64) -> Result<Json, E> {
        Ok(i64::try_from(number).map_or(Json::UnsupportedNumber, Json::Integer))
    }

    fn visit_f64<E>(self, _number: f64) -> Result<Json, E> {
        Ok(Json::UnsupportedNumber)
    }

    fn visit_str<E>(self, text: &str) -> Result<Json, E> {
        Ok(Json::String(text.to_owned()))
    }

    fn visit_string<E>(self, text: String) -> Result<Json, E> {
        Ok(Json::String(text))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut reader: A) -> Result<Json, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = reader.next_element()? {
            items.push(item);
        }
        Ok(Json::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut reader: A) -> Result<Json, A::Error> {
        let mut members = BTreeMap::new();
        while let Some(key) = reader.next_key::<String>()? {
            let value = reader.next_value()?;
            if members.insert(key, value).is_some() {
                // The key is not repeated in the message: it came from the caller.
                return Err(A::Error::custom("an object has the same key twice"));
            }
        }
        Ok(Json::Object(members))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical(text: &str) -> Option<String> {
        Json::parse(text.as_bytes()).ok()?.to_canonical().ok()
    }

    #[test]
    fn the_same_value_gives_the_same_bytes_however_it_is_laid_out() {
        let compact = canonical(r#"{"amount":2500,"order":"A-1"}"#);
        assert_eq!(compact.as_deref(), Some(r#"{"amount":2500,"order":"A-1"}"#));
        assert_eq!(canonical(r#"{"order":"A-1","amount":2500}"#), compact);
        assert_eq!(
            canonical("{ \"order\" : \"A-1\" ,\n\t\"amount\" : 2500 }"),
            compact
        );
        assert_eq!(canonical(r#"{"order":"A\u002d1","amount":2500}"#), compact);
    }

    #[test]
    fn values_that_differ_give_different_bytes() {
        assert_ne!(canonical(r#"{"a":1}"#), canonical(r#"{"a":2}"#));
        assert_ne!(canonical(r#"{"a":"1"}"#), canonical(r#"{"a":1}"#));
        assert_ne!(canonical(r#"{"a":[1,2]}"#), canonical(r#"{"a":[2,1]}"#));
        assert_ne!(canonical(r#"{"a":null}"#), canonical(r#"{}"#));
    }

    #[test]
    fn an_object_with_the_same_key_twice_is_refused() {
        assert!(Json::parse(br#"{"a":1,"a":2}"#).is_err());
        assert!(Json::parse(br#"{"a":1,"a":1}"#).is_err());
        assert!(Json::parse(br#"{"outer":{"a":1,"b":2,"a":3}}"#).is_err());
        assert!(Json::parse(br#"[{"a":1,"a":2}]"#).is_err());
        // The same key written with an escape is still the same key.
        assert!(Json::parse(br#"{"a":1,"\u0061":2}"#).is_err());
    }

    #[test]
    fn the_refusal_does_not_repeat_what_was_sent() {
        let refusal = Json::parse(br#"{"fake_cred_in_a_key":1,"fake_cred_in_a_key":2}"#);
        assert!(matches!(refusal, Err(NotJson { reason }) if !reason.contains("fake_cred")));
    }

    #[test]
    fn text_that_is_not_one_json_value_is_refused() {
        for text in [
            &b""[..],
            b"   ",
            b"{",
            b"{}{}",
            b"{} x",
            b"{'a':1}",
            b"{\"a\":1,}",
            b"[1,]",
            b"NaN",
            b"Infinity",
            b"01",
            b"\"\\ud800\"",
            b"\"\xff\"",
            b"\xef\xbb\xbf{}",
            b"{\"a\":\"\x01\"}",
        ] {
            assert!(Json::parse(text).is_err(), "accepted: {text:?}");
        }
    }

    #[test]
    fn nesting_has_a_limit() {
        assert!(Json::parse("[".repeat(100).as_bytes()).is_err());
        let shallow = format!("{}{}", "[".repeat(100), "]".repeat(100));
        assert!(Json::parse(shallow.as_bytes()).is_ok());
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        assert!(Json::parse(deep.as_bytes()).is_err());
    }

    #[test]
    fn whole_numbers_are_kept_exactly() {
        assert_eq!(
            canonical("9223372036854775807").as_deref(),
            Some("9223372036854775807")
        );
        assert_eq!(
            canonical("-9223372036854775808").as_deref(),
            Some("-9223372036854775808")
        );
        assert_eq!(canonical("0").as_deref(), Some("0"));
    }

    #[test]
    fn other_numbers_are_read_but_have_no_canonical_form() {
        for text in [
            "25.0",
            "2.5e1",
            "1e2",
            "-0",
            "0.1",
            "9223372036854775808",
            "1e400",
        ] {
            match Json::parse(text.as_bytes()) {
                Ok(value) => assert_eq!(value, Json::UnsupportedNumber, "{text}"),
                // A number too large for the reader is refused outright.
                Err(_) => assert_eq!(text, "1e400"),
            }
        }
        assert_eq!(canonical(r#"{"amount":25.0}"#), None);
    }

    #[test]
    fn strings_are_escaped_in_one_way() {
        assert_eq!(canonical(r#""a\"b\\c""#).as_deref(), Some(r#""a\"b\\c""#));
        assert_eq!(
            canonical(r#""line\nbreak""#).as_deref(),
            Some(r#""line\u000abreak""#)
        );
        assert_eq!(canonical(r#""\u00e9""#).as_deref(), Some("\"\u{e9}\""));
        assert_eq!(
            canonical(r#""\ud83d\ude00""#).as_deref(),
            Some("\"\u{1f600}\"")
        );
        assert_eq!(canonical(r#""\/""#).as_deref(), Some(r#""/""#));
    }

    #[test]
    fn canonical_text_reads_back_as_the_same_value() {
        let text = r#"{"a":[1,"two",null,true,{"b":"\u0000"}],"c":-7}"#;
        let first = Json::parse(text.as_bytes()).ok();
        let again = first
            .as_ref()
            .and_then(|value| value.to_canonical().ok())
            .and_then(|written| Json::parse(written.as_bytes()).ok());
        assert!(first.is_some());
        assert_eq!(first, again);
    }
}
