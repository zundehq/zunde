//! Bytes written as lowercase hexadecimal text, and read back.
//!
//! Hashes and keys are shown this way wherever a person or another program
//! sees them: in events, in commands, in the store.

use std::fmt::Write as _;

/// Writes bytes as lowercase hexadecimal, two characters for each byte.
pub fn encode(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes {
        // Writing to a String cannot fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Reads exactly 32 bytes from 64 lowercase hexadecimal characters.
/// Anything else, an uppercase letter included, gives `None`.
pub fn decode_32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(is_lowercase_hex) {
        return None;
    }
    let mut bytes = [0u8; 32];
    let (pairs, _) = text.as_bytes().as_chunks::<2>();
    for (byte, pair) in bytes.iter_mut().zip(pairs) {
        let pair = std::str::from_utf8(pair).ok()?;
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(bytes)
}

fn is_lowercase_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_survive_being_written_and_read() {
        let bytes: [u8; 32] =
            std::array::from_fn(|position| u8::try_from(position * 8).unwrap_or(0));
        assert_eq!(decode_32(&encode(&bytes)), Some(bytes));
        assert_eq!(encode(&[0x00, 0x0f, 0xff]), "000fff");
    }

    #[test]
    fn only_64_lowercase_characters_are_read() {
        assert_eq!(decode_32(""), None);
        assert_eq!(decode_32(&"0".repeat(63)), None);
        assert_eq!(decode_32(&"0".repeat(65)), None);
        assert_eq!(decode_32(&"A".repeat(64)), None);
        assert_eq!(decode_32(&"g".repeat(64)), None);
        assert_eq!(decode_32(&format!("+{}", "0".repeat(63))), None);
        assert_eq!(decode_32(&"0".repeat(64)), Some([0u8; 32]));
    }
}
