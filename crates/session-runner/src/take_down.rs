//! Taking a sealed session down.
//!
//! One list of what is removed, in one order. It is used in two places: by
//! the runner when a session is over (`sealed_session.rs`), and by the
//! stand-by when the runner ended without doing it (`stand_by.rs`).
//!
//! Everything here can be done twice, and can be done before the thing it
//! removes was made. So nobody has to know how far a session got.

use std::path::{Path, PathBuf};

use crate::operator_door::{self, NotDone};
use crate::sandbox_runtime::{self, Thing};

/// How the gateway's answer begins when it is asked to end a session that
/// is not there or was ended before (`contracts/operator-door.md`). When a
/// session is being taken down, that answer is as good as a yes.
const NOT_THERE_TO_END: &str = "no session of that name is there to end";

/// The parts of one sealed session, by name. All of them follow from the
/// session's own name, so the runner and its stand-by agree on them without
/// passing a list.
pub struct Parts {
    /// The gateway's operator door, where the session is ended.
    pub operator_door: PathBuf,
    /// The session's name at the gateway.
    pub session: String,
    /// The sandbox, and the provider that opens its gateway exit. The
    /// sandbox runtime keeps the two kinds of name apart.
    pub sandbox_and_provider: String,
    /// The provider profile that names the gateway's agent door.
    pub profile: String,
    /// The provider that opens the sandbox's model exit. Like the other
    /// provider, it holds the session's token.
    pub model_exit: String,
    /// The provider profile that names the gateway's model door.
    pub model_exit_profile: String,
    /// A folder only this account can read, for the three files the
    /// sandbox runtime is handed.
    pub folder: PathBuf,
}

impl Parts {
    /// The parts of the session with this name. `None` if the name is not a
    /// session's name: 32 hexadecimal characters.
    pub fn of(operator_door: &Path, session: &str) -> Option<Parts> {
        let is_a_name = session.len() == 32
            && session
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        // Twelve characters keep the names short, and are plenty to tell
        // one machine's sessions apart. The sandbox runtime accepts names
        // of this length; the longest it accepts was not looked up
        // (docs/facts.md). A session's name is not a secret.
        let short = session.get(..12).filter(|_| is_a_name)?;
        Some(Parts {
            operator_door: operator_door.to_owned(),
            session: session.to_owned(),
            sandbox_and_provider: format!("ps-{short}"),
            profile: format!("platform-session-{short}"),
            model_exit: format!("pm-{short}"),
            model_exit_profile: format!("platform-model-{short}"),
            folder: std::env::temp_dir().join(format!("platform-session-{short}")),
        })
    }
}

/// Takes a sealed session down. Every step is tried, whatever became of the
/// one before it. Returns what could not be done, in words for the
/// operator; an empty list means nothing of the session is left.
pub fn take_down(parts: &Parts) -> Vec<String> {
    let mut left = Vec::new();

    // 1. The sandbox. This ends whatever runs in it and closes both exits.
    if let Err(why) = sandbox_runtime::remove(&Thing::Sandbox, &parts.sandbox_and_provider) {
        left.push(why);
    }

    // 2. The session. From here its token is worth nothing.
    match operator_door::end_session(&parts.operator_door, &parts.session) {
        Ok(()) => {}
        Err(NotDone::Refused(why)) if why.starts_with(NOT_THERE_TO_END) => {}
        Err(not_done) => left.push(format!(
            "the session {} could not be ended at the gateway: {}. It runs until its time is up. \
             Once the gateway answers, end it with: gateway end-session --operator-door {} --session {}",
            parts.session,
            not_done.in_words(),
            parts.operator_door.display(),
            parts.session
        )),
    }

    // 3. The token, which is stored twice, once for each exit, and then
    //    the profiles it was stored under. The sandbox runtime refuses all
    //    four while the sandbox is still there.
    if let Err(why) = sandbox_runtime::remove(&Thing::Provider, &parts.sandbox_and_provider) {
        left.push(why);
    }
    if let Err(why) = sandbox_runtime::remove(&Thing::Provider, &parts.model_exit) {
        left.push(why);
    }
    if let Err(why) = sandbox_runtime::remove(&Thing::Profile, &parts.profile) {
        left.push(why);
    }
    if let Err(why) = sandbox_runtime::remove(&Thing::Profile, &parts.model_exit_profile) {
        left.push(why);
    }

    // 4. The three files the sandbox runtime was handed. None is a secret.
    match std::fs::remove_dir_all(&parts.folder) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => left.push(format!(
            "the folder {} could not be removed: {error}",
            parts.folder.display()
        )),
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_are_named_after_the_session() -> Result<(), String> {
        let door = Path::new("/run/gateway/operator.sock");
        let parts = Parts::of(door, "0123456789abcdef0123456789abcdef").ok_or("no parts")?;
        assert_eq!(parts.sandbox_and_provider, "ps-0123456789ab");
        assert_eq!(parts.profile, "platform-session-0123456789ab");
        assert_eq!(parts.model_exit, "pm-0123456789ab");
        assert_eq!(parts.model_exit_profile, "platform-model-0123456789ab");
        assert!(parts.folder.ends_with("platform-session-0123456789ab"));
        assert_eq!(parts.session, "0123456789abcdef0123456789abcdef");
        Ok(())
    }

    #[test]
    fn nothing_is_named_after_what_is_not_a_sessions_name() {
        let door = Path::new("/run/gateway/operator.sock");
        for not_a_name in [
            "",
            "0123456789ab",
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef0123456789abcdeg",
            "0123456789abcdef0123456789abcdef0",
            "../../../../etc/0123456789abcdef",
            "--all 6789abcdef0123456789abcdef",
        ] {
            assert!(Parts::of(door, not_a_name).is_none(), "{not_a_name}");
        }
    }
}
