//! A value that must never be written out: a credential for an outside
//! system, or a session token (invariant 10).
//!
//! The type has no way to be printed. Formatting it for a log or an error
//! shows `[secret]`. The only way to the value is [`Secret::expose`], and
//! `./check` fails if that is called anywhere outside the short list of files
//! that send a secret where it is meant to go or hash it.

use std::fmt;

pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Secret {
        Secret(value)
    }

    /// The value itself. Call this only to send the secret to the one place
    /// it belongs, or to hash it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("[secret]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printing_a_secret_shows_nothing_of_it() {
        let secret = Secret::new("fake_cred_for_this_test".to_owned());
        assert_eq!(format!("{secret:?}"), "[secret]");
        assert_eq!(format!("{:?}", Some(&secret)), "Some([secret])");
        assert_eq!(secret.expose(), "fake_cred_for_this_test");
    }
}
