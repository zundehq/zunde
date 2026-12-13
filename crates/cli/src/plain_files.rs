//! Reading and writing the files `agent` uses, as plain files of a bounded
//! size, and keeping what it writes to its own account.
//!
//! A project's own files are read only if they are no links and only the
//! developer's account can change them, in a folder that no other account
//! can change or move away, nor any folder above it: what they say becomes
//! an agent's instructions, and what is deployed. What `agent` writes, in
//! the project's `.agent/` and in the folder of a run, is kept so that only
//! its owner can read or change it, and is refused if another account
//! could change it: the journal of deployments says which version new
//! sessions start from.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Reads a whole plain file of at most `largest` bytes. A device, a pipe
/// or a folder is refused before it is opened, so that nothing waits on
/// one, and again once it is open.
///
/// The look and the opening are two steps. Whoever can write to the folder
/// can give the name to a pipe between them, and the opening then waits;
/// as `evaluate` and the dashboard, `agent` does not prevent that.
pub fn read(path: &Path, largest: u64) -> Result<Vec<u8>, String> {
    let cannot = |error: std::io::Error| format!("{} could not be read: {error}", path.display());
    let not_plain = || format!("{} is not a plain file", path.display());
    if !fs::metadata(path).map_err(cannot)?.is_file() {
        return Err(not_plain());
    }
    let mut file = File::open(path).map_err(cannot)?;
    if !file.metadata().map_err(cannot)?.is_file() {
        return Err(not_plain());
    }
    read_whole(&mut file, path, largest)
}

/// Reads a whole file of at most `largest` bytes that is no link and that
/// only this account can change, as `open_kept` opens it: a project's own
/// files are read so.
pub fn read_kept(path: &Path, largest: u64) -> Result<Vec<u8>, String> {
    let mut file = open_kept(path)?;
    read_whole(&mut file, path, largest)
}

/// Reads all of an open file of at most `largest` bytes.
fn read_whole(file: &mut File, path: &Path, largest: u64) -> Result<Vec<u8>, String> {
    let cannot = |error: std::io::Error| format!("{} could not be read: {error}", path.display());
    if file.metadata().map_err(cannot)?.len() > largest {
        return Err(format!("{} is larger than {largest} bytes", path.display()));
    }
    let mut bytes = Vec::new();
    // One byte more than allowed is read at the most, in case the file
    // grew after it was measured.
    Read::by_ref(file)
        .take(largest.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(cannot)?;
    if u64::try_from(bytes.len()).map_or(true, |length| length > largest) {
        return Err(format!("{} is larger than {largest} bytes", path.display()));
    }
    Ok(bytes)
}

/// The account this program acts as: its effective user number, as the
/// kernel tells it.
pub fn this_account() -> Result<u32, String> {
    const WHERE: &str = "/proc/self/status";
    let status =
        fs::read_to_string(WHERE).map_err(|error| format!("{WHERE} could not be read: {error}"))?;
    // The line is "Uid:" and four numbers: real, effective, saved, and the
    // one used for files.
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|numbers| numbers.split_whitespace().nth(1))
        .and_then(|effective| effective.parse().ok())
        .ok_or_else(|| format!("{WHERE} does not say which account this is"))
}

/// Refuses a file or a folder of `agent`'s own that is a link, that
/// belongs to another account, or that another account can write to.
pub fn is_kept_to_this_account(path: &Path) -> Result<(), String> {
    let found = fs::symlink_metadata(path)
        .map_err(|error| format!("{} could not be looked at: {error}", path.display()))?;
    if found.file_type().is_symlink() {
        return Err(format!(
            "{} is a link; `agent` follows no link among its own files",
            path.display()
        ));
    }
    if found.uid() != this_account()? {
        return Err(format!(
            "{} belongs to another account; only its own account may use it",
            path.display()
        ));
    }
    if found.permissions().mode() & 0o022 != 0 {
        return Err(format!(
            "{} can be written to by other accounts; only its own account may (run: chmod \
             go-w {}). Some Linux systems make every new file and folder so, with a umask of \
             0002. On a file system that does not keep Linux's permissions, such as Windows' \
             own drives as WSL shows them, keep the project somewhere else",
            path.display(),
            path.display()
        ));
    }
    Ok(())
}

/// Opens a plain file that is no link and that only this account can
/// change, and judges the file that was opened as well as its name, so
/// that what is read is what was judged, whatever is given that name
/// between the two.
pub fn open_kept(path: &Path) -> Result<File, String> {
    is_kept_to_this_account(path)?;
    let cannot = |error: std::io::Error| format!("{} could not be read: {error}", path.display());
    let file = File::open(path).map_err(cannot)?;
    let found = file.metadata().map_err(cannot)?;
    if !found.is_file() {
        return Err(format!("{} is not a plain file", path.display()));
    }
    if found.uid() != this_account()? {
        return Err(format!(
            "{} belongs to another account; only its own account may use it",
            path.display()
        ));
    }
    if found.permissions().mode() & 0o022 != 0 {
        return Err(format!(
            "{} can be written to by other accounts; only its own account may",
            path.display()
        ));
    }
    Ok(file)
}

/// Refuses a project's folder that another account could change, or that
/// sits in a folder from which another account could move it away or put
/// another in its place. The folder must be this account's and kept to it;
/// each folder above it must be this account's or the system's, and be one
/// that no other account can write to, unless only the owner of what is in
/// it may rename that.
pub fn is_project_folder_kept(folder: &Path) -> Result<(), String> {
    is_kept_to_this_account(folder)?;
    let whole = fs::canonicalize(folder)
        .map_err(|error| format!("{} could not be looked at: {error}", folder.display()))?;
    let this = this_account()?;
    for above in whole.ancestors().skip(1) {
        let found = fs::metadata(above)
            .map_err(|error| format!("{} could not be looked at: {error}", above.display()))?;
        let mode = found.permissions().mode();
        let owned_so = found.uid() == this || found.uid() == 0;
        let others_may_rename = mode & 0o022 != 0 && mode & 0o1000 == 0;
        if !owned_so || others_may_rename {
            // Only a folder of this account's can be mended by this account.
            let mend = if found.uid() == this {
                format!(" (run: chmod go-w {})", above.display())
            } else {
                String::new()
            };
            return Err(format!(
                "{} is a folder that another account can change, so the project in {} could be \
                 moved away or replaced; keep the project in folders only your account can \
                 change{mend}",
                above.display(),
                folder.display()
            ));
        }
    }
    Ok(())
}

/// Makes a folder that only this account can open, or takes one that is
/// already there and kept to this account.
pub fn private_folder(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(_) => is_kept_to_this_account(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(path)
                .map_err(|error| format!("{} could not be made: {error}", path.display()))?;
            is_kept_to_this_account(path)
        }
        Err(error) => Err(format!(
            "{} could not be looked at: {error}",
            path.display()
        )),
    }
}

/// The folder of what `agent` keeps in a project, `.agent/`, made if it is
/// not there, and refused if another account could change it.
pub fn agent_folder(project_folder: &Path) -> Result<std::path::PathBuf, String> {
    let folder = project_folder.join(".agent");
    private_folder(&folder)?;
    Ok(folder)
}

/// Writes a new file that only this account can read, and that must not
/// be there yet. It is on disk when this returns.
pub fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| format!("{} could not be made: {error}", path.display()))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("{} could not be written: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_folder(name: &str) -> Result<std::path::PathBuf, String> {
        let folder =
            std::env::temp_dir().join(format!("agent-plain-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        private_folder(&folder)?;
        Ok(folder)
    }

    #[test]
    fn a_file_larger_than_allowed_is_refused() -> Result<(), String> {
        let folder = a_folder("large")?;
        let path = folder.join("file");
        write_new(&path, b"0123456789")?;
        assert_eq!(read(&path, 10)?, b"0123456789");
        assert!(read(&path, 9).is_err());
        assert!(read(&folder, 1000).is_err(), "a folder is no plain file");
        fs::remove_dir_all(&folder).map_err(|error| error.to_string())
    }

    #[test]
    fn a_file_written_is_kept_to_this_account_and_not_written_twice() -> Result<(), String> {
        let folder = a_folder("kept")?;
        let path = folder.join("file");
        write_new(&path, b"first")?;
        is_kept_to_this_account(&path)?;
        assert!(write_new(&path, b"second").is_err());
        assert_eq!(read(&path, 100)?, b"first");
        fs::remove_dir_all(&folder).map_err(|error| error.to_string())
    }

    #[test]
    fn a_file_others_can_write_to_or_a_link_is_refused() -> Result<(), String> {
        let folder = a_folder("refused")?;
        let path = folder.join("file");
        write_new(&path, b"x")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o620))
            .map_err(|error| error.to_string())?;
        assert!(is_kept_to_this_account(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o602))
            .map_err(|error| error.to_string())?;
        assert!(is_kept_to_this_account(&path).is_err());
        let link = folder.join("link");
        std::os::unix::fs::symlink(&path, &link).map_err(|error| error.to_string())?;
        assert!(is_kept_to_this_account(&link).is_err());
        fs::remove_dir_all(&folder).map_err(|error| error.to_string())
    }
}
