//! A lock that says "one gateway only": for a store, and for an operator door.
//!
//! The lock is an empty file that this process holds locked. The operating
//! system releases it when the process ends, however it ends, so a gateway
//! that was killed leaves nothing to clean up.
//!
//! The file is private to its owner. Otherwise another account on the
//! machine could hold the lock itself and keep the gateway from starting.
//! And it is a file, never a link: a link would have the gateway create or
//! lock a file somewhere else. Both callers have already made sure that
//! nobody else can put anything into the lock's folder (`private_path.rs`).

use std::fs::{self, File, OpenOptions, TryLockError};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Why the lock was not taken.
pub enum NotLocked {
    /// Another process holds it.
    HeldByAnother,
    /// The file cannot be used as a lock. The sentence is for the operator.
    Unusable(String),
}

/// Takes the lock at `path`, creating the file if it is not there. The lock
/// is held for as long as the returned file is kept.
pub fn take(path: &Path) -> Result<File, NotLocked> {
    let place = path.display();
    let unusable = |doing: &str, error: std::io::Error| {
        NotLocked::Unusable(format!("the lock file {place} cannot be {doing}: {error}"))
    };
    if fs::symlink_metadata(path).is_ok_and(|found| found.file_type().is_symlink()) {
        return Err(NotLocked::Unusable(format!(
            "the lock file {place} is a link; remove the link"
        )));
    }
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(|error| unusable("created", error))?;
    // A file that was already there keeps the permissions it had.
    let mode = file
        .metadata()
        .map_err(|error| unusable("read", error))?
        .permissions()
        .mode();
    if mode & 0o077 != 0 {
        return Err(NotLocked::Unusable(format!(
            "the lock file {place} can be read or written by others on this machine; run: chmod 600 {place}"
        )));
    }
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(NotLocked::HeldByAnother),
        Err(TryLockError::Error(error)) => Err(unusable("locked", error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn scratch_file(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "platform-lock-test-{}-{name}.lock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn one_holder_at_a_time_and_the_lock_is_private() -> TestResult {
        let path = scratch_file("one-holder");
        let held = take(&path).map_err(|_| "the first lock was not taken")?;
        assert_eq!(held.metadata()?.permissions().mode() & 0o777, 0o600);
        assert!(matches!(take(&path), Err(NotLocked::HeldByAnother)));
        drop(held);
        assert!(take(&path).is_ok());
        std::fs::remove_file(&path)?;
        Ok(())
    }

    #[test]
    fn a_lock_file_that_others_could_hold_is_refused() -> TestResult {
        let path = scratch_file("open-to-others");
        drop(take(&path).map_err(|_| "the lock was not taken")?);
        for mode in [0o644, 0o660, 0o604] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
            assert!(
                matches!(take(&path), Err(NotLocked::Unusable(why)) if why.contains("chmod 600")),
                "taken with mode {mode:o}"
            );
        }
        std::fs::remove_file(&path)?;
        Ok(())
    }

    #[test]
    fn a_link_where_the_lock_should_be_is_refused_and_not_followed() -> TestResult {
        let elsewhere = scratch_file("elsewhere");
        let link = scratch_file("link");
        std::os::unix::fs::symlink(&elsewhere, &link)?;
        assert!(matches!(take(&link), Err(NotLocked::Unusable(why)) if why.contains("is a link")));
        // Nothing was made where the link points.
        assert!(!elsewhere.exists());
        std::fs::remove_file(&link)?;
        Ok(())
    }
}
