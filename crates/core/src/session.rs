//! Who is calling (step 1 of handling a tool call; invariants 1 and 2).
//!
//! To the gateway the session is the caller. A request carries a session
//! token; the gateway keeps only the token's hash. A request whose token does
//! not belong to a session that is still running is not a tool call.
//!
//! A session stops running when its time runs out, or earlier if the
//! operator ends it.

use sha2::{Digest, Sha256};

use crate::hex;
use crate::policy::PolicyName;
use crate::secret::Secret;
use crate::storage::{SessionStorage, StorageError};
use crate::time::Timestamp;

/// The owner of a set of agents and their data. Every record carries one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tenant(String);

impl Tenant {
    /// A lowercase letter or digit, then up to 63 more of those, `_` or `-`.
    pub fn new(name: &str) -> Option<Tenant> {
        let mut characters = name.chars();
        let first = characters.next()?;
        let plain = |character: char| character.is_ascii_lowercase() || character.is_ascii_digit();
        let fits = plain(first)
            && characters.all(|character| plain(character) || character == '_' || character == '-')
            && name.len() <= 64;
        fits.then(|| Tenant(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The name of one session: 32 lowercase hexadecimal characters. It is not a
/// secret and appears in the ledger and in events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionId(String);

impl SessionId {
    pub fn new(id: &str) -> Option<SessionId> {
        let fits = id.len() == 32
            && id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        fits.then(|| SessionId(id.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One run of one agent in one sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: SessionId,
    pub tenant: Tenant,
    /// Which of the operator's policies says what this session may do.
    pub policy: PolicyName,
    /// From this moment on, the session's token is no longer valid.
    pub expires_at: Timestamp,
    /// The operator ended the session before its time ran out.
    pub ended: bool,
    /// The session was handed untrusted content: the answer of a tool whose
    /// contract says its answers are that (invariant 17, `content_gate.rs`).
    /// A session that was flagged stays flagged.
    pub flagged: bool,
}

impl Session {
    /// Whether the session may still act: not ended, and its time not run out.
    pub fn is_running(&self, now: Timestamp) -> bool {
        !self.ended && now < self.expires_at
    }

    /// How much of its time the session has left, in milliseconds. `None`
    /// if it is no longer running.
    pub fn time_left(&self, now: Timestamp) -> Option<u64> {
        if !self.is_running(now) {
            return None;
        }
        let left = self.expires_at.millis().checked_sub(now.millis())?;
        u64::try_from(left).ok()
    }
}

/// The SHA-256 hash of a session token. This is all the gateway stores of a token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenHash([u8; 32]);

impl TokenHash {
    /// The hash of a token, or `None` if the text is not shaped like one:
    /// 64 lowercase hexadecimal characters, which is 256 bits.
    pub fn of(token: &Secret) -> Option<TokenHash> {
        hex::decode_32(token.expose())?;
        Some(TokenHash(Sha256::digest(token.expose().as_bytes()).into()))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> TokenHash {
        TokenHash(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// Finds the session a token belongs to.
///
/// `Ok(None)` means there is no valid session: the text is not shaped like a
/// token, no session has it, the session has expired, or the operator ended
/// it. They are not told apart, so a caller learns nothing by trying.
pub fn identify(
    storage: &mut dyn SessionStorage,
    token: &Secret,
    now: Timestamp,
) -> Result<Option<Session>, StorageError> {
    let Some(hash) = TokenHash::of(token) else {
        return Ok(None);
    };
    let Some(session) = storage.session_with_token_hash(&hash)? else {
        return Ok(None);
    };
    Ok(session.is_running(now).then_some(session))
}

/// Whether a session that was identified a moment ago is still running.
/// Asked again just before a call's intent is written, so that a session
/// the operator has ended, or whose time ran out while the call waited,
/// sends nothing more.
pub fn still_running(
    storage: &mut dyn SessionStorage,
    session: &SessionId,
    now: Timestamp,
) -> Result<bool, StorageError> {
    Ok(storage
        .session_named(session)?
        .is_some_and(|session| session.is_running(now)))
}

/// How much of its time a session has left, in milliseconds, asked in the
/// same use of the store that writes a call's intent or counts a read.
/// `None` if the session is no longer running.
///
/// Nothing is sent for a session that has less time left than the gateway
/// waits for an outside system's answer (invariant 16): a call is not begun
/// that the session could not see the end of.
pub fn time_left(
    storage: &mut dyn SessionStorage,
    session: &SessionId,
    now: Timestamp,
) -> Result<Option<u64>, StorageError> {
    Ok(storage
        .session_named(session)?
        .and_then(|session| session.time_left(now)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Storage that holds one session, or fails on request.
    struct OneSession {
        hash: TokenHash,
        session: Session,
        broken: bool,
    }

    impl SessionStorage for OneSession {
        fn session_with_token_hash(
            &mut self,
            hash: &TokenHash,
        ) -> Result<Option<Session>, StorageError> {
            if self.broken {
                return Err(StorageError {
                    what: "broken for this test".to_owned(),
                });
            }
            Ok((*hash == self.hash).then(|| self.session.clone()))
        }

        fn session_named(&mut self, id: &SessionId) -> Result<Option<Session>, StorageError> {
            if self.broken {
                return Err(StorageError {
                    what: "broken for this test".to_owned(),
                });
            }
            Ok((*id == self.session.id).then(|| self.session.clone()))
        }
    }

    fn token(character: &str) -> Secret {
        Secret::new(character.repeat(64))
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn storage_with(token: &Secret, expires_at: i64) -> Result<OneSession, &'static str> {
        Ok(OneSession {
            hash: TokenHash::of(token).ok_or("the test's token is not shaped like one")?,
            session: Session {
                id: SessionId::new(&"1".repeat(32)).ok_or("bad session id")?,
                tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
                policy: PolicyName::new("clerk").ok_or("bad policy name")?,
                expires_at: Timestamp::from_millis(expires_at),
                ended: false,
                flagged: false,
            },
            broken: false,
        })
    }

    #[test]
    fn the_right_token_finds_its_session_until_it_expires() -> TestResult {
        let mut storage = storage_with(&token("a"), 1_000)?;
        let at = |millis| Timestamp::from_millis(millis);
        assert!(matches!(
            identify(&mut storage, &token("a"), at(999)),
            Ok(Some(_))
        ));
        assert_eq!(identify(&mut storage, &token("a"), at(1_000)), Ok(None));
        assert_eq!(identify(&mut storage, &token("a"), at(5_000)), Ok(None));
        Ok(())
    }

    #[test]
    fn a_session_the_operator_ended_is_found_by_nobody() -> TestResult {
        let mut storage = storage_with(&token("a"), 1_000)?;
        let name = storage.session.id.clone();
        let early = Timestamp::from_millis(10);
        assert_eq!(still_running(&mut storage, &name, early), Ok(true));
        storage.session.ended = true;
        assert_eq!(identify(&mut storage, &token("a"), early), Ok(None));
        assert_eq!(still_running(&mut storage, &name, early), Ok(false));
        Ok(())
    }

    #[test]
    fn a_session_is_no_longer_running_once_its_time_is_out_or_it_is_unknown() -> TestResult {
        let mut storage = storage_with(&token("a"), 1_000)?;
        let name = storage.session.id.clone();
        let at = |millis| Timestamp::from_millis(millis);
        assert_eq!(still_running(&mut storage, &name, at(999)), Ok(true));
        assert_eq!(still_running(&mut storage, &name, at(1_000)), Ok(false));
        let unknown = SessionId::new(&"2".repeat(32)).ok_or("bad session id")?;
        assert_eq!(still_running(&mut storage, &unknown, at(0)), Ok(false));
        storage.broken = true;
        assert!(still_running(&mut storage, &name, at(0)).is_err());
        Ok(())
    }

    #[test]
    fn a_session_has_time_left_until_it_runs_out_or_is_ended() -> TestResult {
        let mut storage = storage_with(&token("a"), 1_000)?;
        let name = storage.session.id.clone();
        let at = |millis| Timestamp::from_millis(millis);
        assert_eq!(time_left(&mut storage, &name, at(0)), Ok(Some(1_000)));
        assert_eq!(time_left(&mut storage, &name, at(999)), Ok(Some(1)));
        assert_eq!(time_left(&mut storage, &name, at(1_000)), Ok(None));
        assert_eq!(time_left(&mut storage, &name, at(5_000)), Ok(None));
        // A clock that reads before 1970 gives no time that could be counted.
        assert_eq!(
            time_left(&mut storage, &name, at(i64::MIN)),
            Ok(None),
            "a span too long to count is no time left"
        );
        let unknown = SessionId::new(&"2".repeat(32)).ok_or("bad session id")?;
        assert_eq!(time_left(&mut storage, &unknown, at(0)), Ok(None));
        storage.session.ended = true;
        assert_eq!(time_left(&mut storage, &name, at(0)), Ok(None));
        storage.broken = true;
        assert!(time_left(&mut storage, &name, at(0)).is_err());
        Ok(())
    }

    #[test]
    fn any_other_token_finds_nothing() -> TestResult {
        let mut storage = storage_with(&token("a"), 1_000)?;
        let now = Timestamp::from_millis(0);
        for wrong in [
            token("b"),
            Secret::new(String::new()),
            Secret::new("a".repeat(63)),
            Secret::new("A".repeat(64)),
        ] {
            assert_eq!(identify(&mut storage, &wrong, now), Ok(None));
        }
        Ok(())
    }

    #[test]
    fn a_storage_failure_is_an_error_and_not_a_missing_session() -> TestResult {
        let mut storage = storage_with(&token("a"), 1_000)?;
        storage.broken = true;
        assert!(identify(&mut storage, &token("a"), Timestamp::from_millis(0)).is_err());
        Ok(())
    }

    #[test]
    fn names_have_one_shape() {
        assert!(Tenant::new("tenant-a").is_some());
        assert!(Tenant::new("").is_none());
        assert!(Tenant::new("Tenant").is_none());
        assert!(Tenant::new("-tenant").is_none());
        assert!(Tenant::new(&"a".repeat(65)).is_none());
        assert!(SessionId::new(&"0".repeat(32)).is_some());
        assert!(SessionId::new(&"0".repeat(31)).is_none());
        assert!(SessionId::new(&"G".repeat(32)).is_none());
    }
}
