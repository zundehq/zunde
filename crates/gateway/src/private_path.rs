//! Whether anyone but the gateway's own account could change what is at a
//! path, or put something else in its place (invariant 5).
//!
//! A file's own permissions are half of that. The other half is every
//! folder above it: whoever can write to a folder can move aside what is in
//! it and put something else under the same name. So this check walks from
//! the path up to the root.
//!
//! It is asked of every path the gateway is given when it starts
//! (`serve.rs`; the operator door asks it of its own path), and of the
//! store a command reads. Whether others may *read* a file is a separate
//! question, answered where each file is opened.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

/// The user number of root, who can change anything whatever this says.
const ROOT: u32 = 0;

/// Refuses `path` unless only this account, or root, can change what is
/// there or put something else in its place.
///
/// - The path itself must not be a link. Links in the folders above it are
///   followed, and it is the real folders that are judged.
/// - What is at the path, and every folder above it up to the root, must
///   belong to this account or to root.
/// - None of them may be writable by anyone else. One exception: a folder
///   further up than the path's own may be writable by all if it is
///   "sticky", as the temporary folder is. There nobody can rename or
///   remove what belongs to someone else.
///
/// A path where nothing is yet is judged by its folders alone: the gateway
/// is about to make a file there.
pub fn only_this_account_can_change(path: &Path) -> Result<(), String> {
    judge(path, this_account()?)
}

/// The account this process acts as: its effective user number.
fn this_account() -> Result<u32, String> {
    const WHERE: &str = "/proc/self/status";
    let status = fs::read_to_string(WHERE).map_err(|error| {
        format!(
            "{WHERE} cannot be read, so the gateway cannot tell which account it runs as: {error}"
        )
    })?;
    // The line is "Uid:" and four numbers: real, effective, saved, and the
    // one used for files.
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|numbers| numbers.split_whitespace().nth(1))
        .and_then(|effective| effective.parse().ok())
        .ok_or_else(|| format!("{WHERE} does not say which account the gateway runs as"))
}

fn judge(path: &Path, account: u32) -> Result<(), String> {
    let place = path.display();
    let name = path
        .file_name()
        .ok_or_else(|| format!("{place} does not name a file or a folder"))?;
    let folder = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let folder = fs::canonicalize(folder)
        .map_err(|error| format!("the folder of {place} cannot be found: {error}"))?;

    let real = folder.join(name);
    match fs::symlink_metadata(&real) {
        Ok(found) if found.file_type().is_symlink() => {
            return Err(format!(
                "{place} is a link; give the path of the file or folder itself"
            ));
        }
        Ok(found) => belongs_and_is_closed(&real, &found, account, Sticky::NotAccepted)?,
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("{place} cannot be read: {error}")),
    }

    let mut sticky = Sticky::NotAccepted;
    for above in folder.ancestors() {
        let found = fs::metadata(above)
            .map_err(|error| format!("{} cannot be read: {error}", above.display()))?;
        belongs_and_is_closed(above, &found, account, sticky)?;
        sticky = Sticky::Accepted;
    }
    Ok(())
}

/// Whether a folder that all can write to is accepted when it is sticky.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sticky {
    Accepted,
    NotAccepted,
}

fn belongs_and_is_closed(
    path: &Path,
    found: &fs::Metadata,
    account: u32,
    sticky: Sticky,
) -> Result<(), String> {
    let place = path.display();
    let owner = found.uid();
    if owner != account && owner != ROOT {
        return Err(format!(
            "{place} belongs to another account on this machine (user number {owner}), which could change it or put something else in its place"
        ));
    }
    let mode = found.permissions().mode();
    let others_can_write = mode & 0o022 != 0;
    let is_sticky_folder = found.is_dir() && mode & 0o1000 != 0;
    if others_can_write && !(sticky == Sticky::Accepted && is_sticky_folder) {
        return Err(format!(
            "{place} can be changed by others on this machine; run: chmod go-w {place}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A folder of this test's own, under the temporary folder, removed
    /// when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Result<Scratch, std::io::Error> {
            let folder = std::env::temp_dir().join(format!(
                "platform-private-path-{}-{name}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir(&folder)?;
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))?;
            Ok(Scratch(folder))
        }

        fn file(&self, name: &str, mode: u32) -> Result<PathBuf, std::io::Error> {
            let path = self.0.join(name);
            fs::write(&path, b"{}")?;
            fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
            Ok(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn refusal(judged: Result<(), String>) -> String {
        judged.err().unwrap_or_default()
    }

    #[test]
    fn a_file_of_this_accounts_in_folders_others_cannot_write_is_accepted() -> TestResult {
        let scratch = Scratch::new("accepted")?;
        let file = scratch.file("policy.json", 0o644)?;
        only_this_account_can_change(&file)?;
        // A path where nothing is yet is judged by its folders.
        only_this_account_can_change(&scratch.0.join("not-made-yet"))?;
        // A folder is judged like a file.
        let folder = scratch.0.join("contracts");
        fs::create_dir(&folder)?;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755))?;
        only_this_account_can_change(&folder)?;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o775))?;
        assert!(
            refusal(only_this_account_can_change(&folder)).contains("can be changed by others")
        );
        Ok(())
    }

    #[test]
    fn a_file_or_its_folder_that_others_can_write_is_refused() -> TestResult {
        let scratch = Scratch::new("writable")?;
        for mode in [0o664, 0o646, 0o666] {
            let file = scratch.file("policy.json", mode)?;
            assert!(
                refusal(only_this_account_can_change(&file)).contains("can be changed by others"),
                "mode {mode:o}"
            );
        }
        // The file is closed, and its folder is not: someone else could
        // move the file aside and put their own there.
        let file = scratch.file("policy.json", 0o600)?;
        for mode in [0o770, 0o707, 0o777, 0o1777] {
            fs::set_permissions(&scratch.0, fs::Permissions::from_mode(mode))?;
            let refused = refusal(only_this_account_can_change(&file));
            assert!(
                refused.contains("can be changed by others")
                    && refused.contains(&scratch.0.display().to_string()),
                "mode {mode:o}: {refused}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_folder_further_up_is_judged_too_and_only_a_sticky_one_may_be_open() -> TestResult {
        let scratch = Scratch::new("further-up")?;
        let inner = scratch.0.join("inner");
        fs::create_dir(&inner)?;
        fs::set_permissions(&inner, fs::Permissions::from_mode(0o700))?;
        let file = inner.join("policy.json");
        fs::write(&file, b"{}")?;

        fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o777))?;
        let refused = refusal(only_this_account_can_change(&file));
        assert!(refused.contains("can be changed by others"), "{refused}");

        // Sticky, as the temporary folder is: nobody else can rename or
        // remove `inner`, so the file below it is safe.
        fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o1777))?;
        only_this_account_can_change(&file)?;
        Ok(())
    }

    #[test]
    fn a_link_is_refused_and_links_in_the_folders_above_are_followed() -> TestResult {
        let scratch = Scratch::new("links")?;
        let file = scratch.file("policy.json", 0o600)?;
        let link = scratch.0.join("link.json");
        std::os::unix::fs::symlink(&file, &link)?;
        assert!(refusal(only_this_account_can_change(&link)).contains("is a link"));

        // A link to a folder, further up, leads to the real folder, and
        // that is the one judged.
        let open = scratch.0.join("open");
        fs::create_dir(&open)?;
        let inside = open.join("policy.json");
        fs::write(&inside, b"{}")?;
        fs::set_permissions(&open, fs::Permissions::from_mode(0o777))?;
        let way_in = scratch.0.join("way-in");
        std::os::unix::fs::symlink(&open, &way_in)?;
        let refused = refusal(only_this_account_can_change(&way_in.join("policy.json")));
        assert!(refused.contains("can be changed by others"), "{refused}");
        Ok(())
    }

    #[test]
    fn what_belongs_to_another_account_is_refused() -> TestResult {
        let scratch = Scratch::new("another-account")?;
        let file = scratch.file("policy.json", 0o600)?;
        let this_account = this_account()?;
        judge(&file, this_account)?;
        // No test here can make a file that belongs to someone else. So
        // the judge is told it runs as an account that owns none of this.
        let someone_else = this_account
            .checked_add(1)
            .ok_or("no other account number")?;
        if this_account != ROOT {
            let refused = refusal(judge(&file, someone_else));
            assert!(refused.contains("belongs to another account"), "{refused}");
        }
        Ok(())
    }
}
