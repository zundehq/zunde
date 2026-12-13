//! Several pieces of data joined into one run of bytes, so that two
//! different lists can never give the same bytes.
//!
//! Each piece is written as its length, in eight bytes, and then its
//! content. Without the lengths, `("ab", "c")` and `("a", "bc")` would both
//! come out as `abc`, and a hash of the result could not tell them apart.

/// Joins the pieces, each behind its length.
pub fn join(pieces: &[&[u8]]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for piece in pieces {
        // A length always fits in 64 bits on the machines this runs on.
        let length = u64::try_from(piece.len()).unwrap_or(u64::MAX);
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.extend_from_slice(piece);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_a_boundary_changes_the_bytes() {
        assert_ne!(join(&[b"ab", b"c"]), join(&[b"a", b"bc"]));
        assert_ne!(join(&[b"abc"]), join(&[b"abc", b""]));
        assert_ne!(join(&[b"", b"abc"]), join(&[b"abc", b""]));
        assert_eq!(join(&[b"ab", b"c"]), join(&[b"ab", b"c"]));
    }
}
