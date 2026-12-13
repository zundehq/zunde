//! The memory service (invariant 19; `docs/decisions/0030`).
//!
//! A session can ask the gateway to remember a text for its tenant, under a
//! name and for a time, and any session of the tenant can ask for it back.
//! What is kept is a [`Memo`]. The two tools are the gateway's own,
//! `remember` and `recall`: nothing is asked of an outside system.
//!
//! The rule is about what is served, and **eligibility comes before
//! anything else** ([`recall`]). Of the memos under a name only the newest
//! is eligible, and only while it is fresh. So a memo past its time is
//! never served, and neither is one that was replaced: not even when the
//! memo that replaced it has run out and the older one would, by its own
//! time, still be fresh.
//!
//! Memos are only added. Remembering under a name that is taken adds a
//! memo and changes none, so what was remembered, by whom and when, can be
//! read afterwards.
//!
//! A call of either tool needs what a read needs: a consent, and to be
//! counted against the session's caps before it is answered. Both are in
//! the [`AnswerPermit`] that [`remember`] and [`recall`] take (`own_tools.rs`).
//!
//! What keeps untrusted content out of memory is not here. It is policy's
//! (`policy.rs`): a flagged session's `remember` needs the operator's
//! approval of the very text, or is denied.
//!
//! **A memo is untrusted content all the same.** A session that was never
//! flagged writes as it stands, and the program in its sandbox is taken to
//! be hostile like any other. So `recall`'s contract says that its answers
//! are untrusted content (`tool_contract.rs`), and the session a memo is
//! handed to is flagged before it gets it, as for any such tool.

use crate::json::Json;
use crate::own_tools::AnswerPermit;
use crate::session::{Session, SessionId, Tenant};
use crate::storage::{MemoStorage, StorageError};
use crate::time::Timestamp;

/// The longest text a memo holds, in characters.
pub const LONGEST_TEXT: usize = 4_096;
/// The longest a memo may stay fresh: thirty days.
pub const LONGEST_FRESH_FOR_SECONDS: i64 = 2_592_000;
/// How many names of one tenant may have a fresh memo at one time.
pub const MOST_FRESH_NAMES_OF_A_TENANT: u64 = 1_000;

/// The name a memo is kept under: 1 to 64 characters, each a small letter,
/// a digit, `_`, `.` or `-`. It is what the tools' schemas say of a name
/// (`own_tools.rs`), so a name that fits there fits here.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MemoName(String);

impl MemoName {
    pub fn new(name: &str) -> Option<MemoName> {
        let fits = |character: char| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '_' | '.' | '-')
        };
        (!name.is_empty() && name.len() <= 64 && name.chars().all(fits))
            .then(|| MemoName(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A text a session asked the gateway to remember for its tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Memo {
    pub tenant: Tenant,
    pub name: MemoName,
    pub text: String,
    /// The session that asked for it to be remembered.
    pub written_by: SessionId,
    pub written_at: Timestamp,
    /// From this moment on the memo is too old to be served.
    pub fresh_until: Timestamp,
}

impl Memo {
    /// Whether the memo may still be served at `now`: its time has not run
    /// out. A memo written after `now` is not fresh either. The machine's
    /// clock was set back since it was written, and how old it really is
    /// cannot be told.
    pub fn is_fresh(&self, now: Timestamp) -> bool {
        self.written_at <= now && now < self.fresh_until
    }
}

/// What a call of `remember` asks for, read from its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToRemember {
    pub name: MemoName,
    pub text: String,
    /// How long the memo is to stay fresh, from the moment it is written.
    pub fresh_for_seconds: i64,
}

impl ToRemember {
    /// Reads the arguments of a call of `remember`. The tool's schema has
    /// refused what does not fit before this is asked; whatever does not
    /// fit here all the same gives `None`, and nothing is remembered.
    pub fn from_arguments(arguments: &Json) -> Option<ToRemember> {
        let members = arguments.as_object()?;
        let name = MemoName::new(members.get("name")?.as_str()?)?;
        let text = members.get("text")?.as_str()?;
        let fresh_for_seconds = members.get("fresh_for_seconds")?.as_whole_number()?;
        let fits = !text.is_empty()
            && text.chars().count() <= LONGEST_TEXT
            && (1..=LONGEST_FRESH_FOR_SECONDS).contains(&fresh_for_seconds);
        fits.then(|| ToRemember {
            name,
            text: text.to_owned(),
            fresh_for_seconds,
        })
    }
}

/// The name a call of `recall` asks for, read from its arguments.
pub fn name_to_recall(arguments: &Json) -> Option<MemoName> {
    MemoName::new(arguments.as_object()?.get("name")?.as_str()?)
}

/// The tenant already has as many names with a fresh memo as it may have,
/// and this would be one more. Nothing fresh is dropped to make room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full;

/// Remembers a text for the session's tenant. Returns the moment until
/// which the memo is fresh, once the memo is durable.
///
/// Writing a name that has a fresh memo is always possible: the new memo
/// takes the old one's place, and the old one is never served again.
pub fn remember(
    storage: &mut dyn MemoStorage,
    permit: AnswerPermit,
    session: &Session,
    asked: ToRemember,
    now: Timestamp,
) -> Result<Result<Timestamp, Full>, StorageError> {
    permit.use_up();
    let fresh_until = asked
        .fresh_for_seconds
        .checked_mul(1_000)
        .and_then(|millis| now.millis().checked_add(millis))
        .map(Timestamp::from_millis)
        .ok_or_else(|| StorageError {
            what: "a memo's time cannot be worked out from this clock".to_owned(),
        })?;
    let takes_the_place_of_a_fresh_one = storage
        .newest_memo(&session.tenant, &asked.name)?
        .is_some_and(|newest| newest.is_fresh(now));
    if !takes_the_place_of_a_fresh_one
        && storage.names_with_a_fresh_memo(&session.tenant, now)? >= MOST_FRESH_NAMES_OF_A_TENANT
    {
        return Ok(Err(Full));
    }
    storage.add_memo(&Memo {
        tenant: session.tenant.clone(),
        name: asked.name,
        text: asked.text,
        written_by: session.id.clone(),
        written_at: now,
        fresh_until,
    })?;
    Ok(Ok(fresh_until))
}

/// What a call of `recall` is answered with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recalled {
    /// The newest memo under the name, which is fresh: its text.
    Fresh(String),
    /// The newest memo under the name is past its time, or is dated after
    /// now, which a clock set back can do. It is not served, and no older
    /// memo is served in its place.
    TooOld,
    /// The tenant has no memo under the name.
    Nothing,
}

/// Looks for what the session's tenant has remembered under a name.
/// `now` must be read with the storage in hand: a memo that was fresh when
/// the call arrived and is not when it is answered is not served.
///
/// Only the newest memo under the name is eligible, and only if it is
/// fresh (invariant 19).
pub fn recall(
    storage: &mut dyn MemoStorage,
    permit: AnswerPermit,
    session: &Session,
    name: &MemoName,
    now: Timestamp,
) -> Result<Recalled, StorageError> {
    permit.use_up();
    let Some(newest) = storage.newest_memo(&session.tenant, name)? else {
        return Ok(Recalled::Nothing);
    };
    // Storage is believed about what it holds, not about whose it is.
    if newest.tenant != session.tenant || newest.name != *name {
        return Err(StorageError {
            what: "storage handed back a memo that was not asked for".to_owned(),
        });
    }
    Ok(if newest.is_fresh(now) {
        Recalled::Fresh(newest.text)
    } else {
        Recalled::TooOld
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::PolicyName;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Storage that keeps memos in the order they were added.
    #[derive(Default)]
    struct Memos(Vec<Memo>);

    impl MemoStorage for Memos {
        fn add_memo(&mut self, memo: &Memo) -> Result<(), StorageError> {
            self.0.push(memo.clone());
            Ok(())
        }

        fn newest_memo(
            &mut self,
            tenant: &Tenant,
            name: &MemoName,
        ) -> Result<Option<Memo>, StorageError> {
            Ok(self
                .0
                .iter()
                .rev()
                .find(|memo| memo.tenant == *tenant && memo.name == *name)
                .cloned())
        }

        fn names_with_a_fresh_memo(
            &mut self,
            tenant: &Tenant,
            now: Timestamp,
        ) -> Result<u64, StorageError> {
            let mut names = std::collections::BTreeSet::new();
            let mut fresh = 0_u64;
            for memo in self.0.iter().rev().filter(|memo| memo.tenant == *tenant) {
                // The first one met under a name is its newest.
                if names.insert(&memo.name) && memo.is_fresh(now) {
                    fresh = fresh.saturating_add(1);
                }
            }
            Ok(fresh)
        }
    }

    fn session(tenant: &str) -> Result<Session, &'static str> {
        Ok(Session {
            id: SessionId::new(&"1".repeat(32)).ok_or("bad session id")?,
            tenant: Tenant::new(tenant).ok_or("bad tenant")?,
            policy: PolicyName::new("clerk").ok_or("bad policy name")?,
            expires_at: Timestamp::from_millis(i64::MAX),
            ended: false,
            flagged: false,
        })
    }

    fn asked(name: &str, text: &str, fresh_for_seconds: i64) -> Result<ToRemember, &'static str> {
        Ok(ToRemember {
            name: MemoName::new(name).ok_or("bad name")?,
            text: text.to_owned(),
            fresh_for_seconds,
        })
    }

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_millis(seconds.saturating_mul(1_000))
    }

    fn recalled(
        memos: &mut Memos,
        session: &Session,
        name: &str,
        now: Timestamp,
    ) -> Result<Recalled, Box<dyn std::error::Error>> {
        let name = MemoName::new(name).ok_or("bad name")?;
        recall(memos, AnswerPermit::for_a_test(), session, &name, now)
            .map_err(|error| error.what.into())
    }

    #[test]
    fn a_memo_is_served_until_its_time_is_up_and_never_after() -> TestResult {
        let (mut memos, session) = (Memos::default(), session("tenant-a")?);
        let fresh_until = remember(
            &mut memos,
            AnswerPermit::for_a_test(),
            &session,
            asked("plan", "ship on friday", 60)?,
            at(100),
        )
        .map_err(|error| error.what)?;
        assert_eq!(fresh_until, Ok(at(160)));
        let served = Recalled::Fresh("ship on friday".to_owned());
        assert_eq!(recalled(&mut memos, &session, "plan", at(100))?, served);
        assert_eq!(recalled(&mut memos, &session, "plan", at(159))?, served);
        // The moment its time is up counts as after.
        assert_eq!(
            recalled(&mut memos, &session, "plan", at(160))?,
            Recalled::TooOld
        );
        assert_eq!(
            recalled(&mut memos, &session, "plan", at(100_000))?,
            Recalled::TooOld
        );
        assert_eq!(
            recalled(&mut memos, &session, "other", at(100))?,
            Recalled::Nothing
        );
        Ok(())
    }

    #[test]
    fn a_memo_that_was_replaced_is_never_served_again() -> TestResult {
        let (mut memos, session) = (Memos::default(), session("tenant-a")?);
        // The first would be fresh for an hour. The second takes its place
        // and runs out after a minute.
        for (text, fresh_for, now) in [
            ("the old plan", 3_600, at(100)),
            ("the new plan", 60, at(200)),
        ] {
            let written = remember(
                &mut memos,
                AnswerPermit::for_a_test(),
                &session,
                asked("plan", text, fresh_for)?,
                now,
            );
            assert!(matches!(written, Ok(Ok(_))));
        }
        assert_eq!(
            recalled(&mut memos, &session, "plan", at(210))?,
            Recalled::Fresh("the new plan".to_owned())
        );
        // The new one is past its time. The old one, by its own time, would
        // still be fresh, and it is not served.
        assert_eq!(
            recalled(&mut memos, &session, "plan", at(300))?,
            Recalled::TooOld
        );
        Ok(())
    }

    #[test]
    fn a_memo_from_after_now_is_not_fresh() -> TestResult {
        let (mut memos, session) = (Memos::default(), session("tenant-a")?);
        let written = remember(
            &mut memos,
            AnswerPermit::for_a_test(),
            &session,
            asked("plan", "text", 60)?,
            at(1_000),
        );
        assert!(matches!(written, Ok(Ok(_))));
        // The clock was set back: the memo cannot be said to be fresh.
        assert_eq!(
            recalled(&mut memos, &session, "plan", at(999))?,
            Recalled::TooOld
        );
        Ok(())
    }

    #[test]
    fn a_tenant_is_served_only_its_own_memos() -> TestResult {
        let (mut memos, ours, theirs) =
            (Memos::default(), session("tenant-a")?, session("tenant-b")?);
        let written = remember(
            &mut memos,
            AnswerPermit::for_a_test(),
            &ours,
            asked("plan", "ours", 60)?,
            at(100),
        );
        assert!(matches!(written, Ok(Ok(_))));
        assert_eq!(
            recalled(&mut memos, &theirs, "plan", at(110))?,
            Recalled::Nothing
        );
        Ok(())
    }

    /// Storage that hands back the same memo whatever is asked for.
    struct Careless(Memo);

    impl MemoStorage for Careless {
        fn add_memo(&mut self, _: &Memo) -> Result<(), StorageError> {
            Ok(())
        }

        fn newest_memo(&mut self, _: &Tenant, _: &MemoName) -> Result<Option<Memo>, StorageError> {
            Ok(Some(self.0.clone()))
        }

        fn names_with_a_fresh_memo(
            &mut self,
            _: &Tenant,
            _: Timestamp,
        ) -> Result<u64, StorageError> {
            Ok(0)
        }
    }

    #[test]
    fn a_memo_that_storage_hands_back_for_another_tenant_or_name_is_not_served() -> TestResult {
        let (ours, theirs) = (session("tenant-a")?, session("tenant-b")?);
        let mut careless = Careless(Memo {
            tenant: theirs.tenant.clone(),
            name: MemoName::new("plan").ok_or("bad name")?,
            text: "theirs".to_owned(),
            written_by: theirs.id.clone(),
            written_at: at(100),
            fresh_until: at(200),
        });
        let plan = MemoName::new("plan").ok_or("bad name")?;
        let other = MemoName::new("other").ok_or("bad name")?;
        assert!(
            recall(
                &mut careless,
                AnswerPermit::for_a_test(),
                &ours,
                &plan,
                at(110)
            )
            .is_err()
        );
        assert!(
            recall(
                &mut careless,
                AnswerPermit::for_a_test(),
                &theirs,
                &other,
                at(110)
            )
            .is_err()
        );
        assert_eq!(
            recall(
                &mut careless,
                AnswerPermit::for_a_test(),
                &theirs,
                &plan,
                at(110)
            ),
            Ok(Recalled::Fresh("theirs".to_owned()))
        );
        Ok(())
    }

    #[test]
    fn nothing_fresh_is_dropped_to_make_room() -> TestResult {
        let (mut memos, session) = (Memos::default(), session("tenant-a")?);
        for number in 0..MOST_FRESH_NAMES_OF_A_TENANT {
            let written = remember(
                &mut memos,
                AnswerPermit::for_a_test(),
                &session,
                asked(&format!("name-{number}"), "text", 600)?,
                at(100),
            );
            assert!(matches!(written, Ok(Ok(_))), "name-{number}");
        }
        // One more name is refused. A name that is taken can be written again.
        let one_more = |memos: &mut Memos, name: &str, now| -> Result<_, &'static str> {
            Ok(remember(
                memos,
                AnswerPermit::for_a_test(),
                &session,
                asked(name, "text", 600)?,
                now,
            ))
        };
        assert_eq!(one_more(&mut memos, "one-more", at(110))?, Ok(Err(Full)));
        assert!(matches!(
            one_more(&mut memos, "name-7", at(110))?,
            Ok(Ok(_))
        ));
        // Every memo is still served.
        assert_eq!(
            recalled(&mut memos, &session, "name-0", at(120))?,
            Recalled::Fresh("text".to_owned())
        );
        // Another tenant's names do not count.
        let other = self::session("tenant-b")?;
        let theirs = remember(
            &mut memos,
            AnswerPermit::for_a_test(),
            &other,
            asked("one-more", "text", 600)?,
            at(110),
        );
        assert!(matches!(theirs, Ok(Ok(_))));
        // Once the first memos have run out, their names make room: all
        // but `name-7`, which was written again later.
        assert!(matches!(
            one_more(&mut memos, "one-more", at(700))?,
            Ok(Ok(_))
        ));
        Ok(())
    }

    #[test]
    fn what_is_to_be_remembered_is_read_strictly() -> TestResult {
        let read = |text: &str| -> Result<Option<ToRemember>, Box<dyn std::error::Error>> {
            let arguments = Json::parse(text.as_bytes()).map_err(|error| error.reason)?;
            Ok(ToRemember::from_arguments(&arguments))
        };
        assert_eq!(
            read(r#"{"name":"plan","text":"ship on friday","fresh_for_seconds":60}"#)?,
            Some(asked("plan", "ship on friday", 60)?)
        );
        for not_fitting in [
            r#"{"name":"Plan","text":"t","fresh_for_seconds":60}"#,
            r#"{"name":"","text":"t","fresh_for_seconds":60}"#,
            r#"{"name":"pl/an","text":"t","fresh_for_seconds":60}"#,
            r#"{"name":"a b","text":"t","fresh_for_seconds":60}"#,
            r#"{"name":"plan","text":"","fresh_for_seconds":60}"#,
            r#"{"name":"plan","text":"t","fresh_for_seconds":0}"#,
            r#"{"name":"plan","text":"t","fresh_for_seconds":-5}"#,
            r#"{"name":"plan","text":"t","fresh_for_seconds":2592001}"#,
            r#"{"name":"plan","text":"t","fresh_for_seconds":"60"}"#,
            r#"{"name":"plan","text":"t"}"#,
            r#"{"name":"plan","fresh_for_seconds":60}"#,
            r#"{"text":"t","fresh_for_seconds":60}"#,
            r#"[]"#,
        ] {
            assert_eq!(read(not_fitting)?, None, "{not_fitting}");
        }
        let long_name = format!(
            r#"{{"name":"{}","text":"t","fresh_for_seconds":60}}"#,
            "a".repeat(65)
        );
        assert_eq!(read(&long_name)?, None);
        let long_text = format!(
            r#"{{"name":"plan","text":"{}","fresh_for_seconds":60}}"#,
            "a".repeat(LONGEST_TEXT.saturating_add(1))
        );
        assert_eq!(read(&long_text)?, None);
        Ok(())
    }
}
