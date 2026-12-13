//! Which filesystems the store may live on.
//!
//! SQLite keeps its promises only where the filesystem keeps its own: locks
//! that work, and a flush that really reaches a disk. The store is accepted
//! on a short list of ordinary Linux disk filesystems and refused everywhere
//! else. That leaves out network filesystems and the Windows drives mounted
//! into WSL 2, where a flush may not reach the disk, and filesystems that
//! live in memory, where a ledger would be gone after a restart and every
//! operation in it could be sent again (`docs/decisions/0014`).

use std::path::Path;

/// The filesystem types the store may live on. Everything else is refused.
const ALLOWED: [&str; 3] = ["ext4", "xfs", "btrfs"];

/// Says why `folder` may not hold the store, or `None` if it may.
///
/// `mount_table` is the text of `/proc/self/mountinfo`. If the folder's
/// filesystem cannot be worked out from it, the folder is refused.
pub fn why_refused(folder: &Path, mount_table: &str) -> Option<String> {
    let mut longest: Option<(usize, &str)> = None;
    for line in mount_table.lines() {
        let Some((mount_point, kind)) = mount_point_and_type(line) else {
            continue;
        };
        let mount_point = unescaped(mount_point);
        if folder.starts_with(&mount_point)
            && longest.is_none_or(|(length, _)| mount_point.len() >= length)
        {
            longest = Some((mount_point.len(), kind));
        }
    }
    match longest {
        None => Some("its filesystem could not be worked out".to_owned()),
        Some((_, kind)) if ALLOWED.contains(&kind) => None,
        Some((_, kind)) => Some(format!(
            "it is on a `{kind}` filesystem. The store must be on one of {}: elsewhere a write reported as durable may not be, or may not outlast a restart",
            ALLOWED.join(", ")
        )),
    }
}

/// The mount table writes a space, a tab, a line feed and a backslash in a
/// path as a backslash and three octal digits. This turns them back.
fn unescaped(path: &str) -> String {
    let mut plain = String::with_capacity(path.len());
    let mut rest = path;
    while let Some((before, after)) = rest.split_once('\\') {
        plain.push_str(before);
        let code = after
            .get(..3)
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        match code {
            Some(code) => {
                plain.push(char::from(code));
                rest = after.get(3..).unwrap_or_default();
            }
            None => {
                plain.push('\\');
                rest = after;
            }
        }
    }
    plain.push_str(rest);
    plain
}

/// One line of the mount table gives a mount point (the fifth field) and,
/// after a lone `-`, the filesystem's type.
fn mount_point_and_type(line: &str) -> Option<(&str, &str)> {
    let (before, after) = line.split_once(" - ")?;
    let mount_point = before.split(' ').nth(4)?;
    let kind = after.split(' ').next()?;
    Some((mount_point, kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "\
70 60 8:48 / / rw,relatime - ext4 /dev/sdd rw,discard
95 70 0:47 / /mnt/c rw,noatime - 9p C:\\134 rw,dirsync,aname=drvfs
96 70 0:48 / /mnt/shared\\040drive rw - cifs //server/share rw
97 70 0:49 / /home/user/cloud rw - fuse.rclone remote: rw
98 70 0:50 / /tmp rw - tmpfs tmpfs rw";

    #[test]
    fn a_linux_disk_is_accepted() {
        assert_eq!(why_refused(Path::new("/home/user/data"), TABLE), None);
        // A folder that only shares a prefix with a mount point is not on it.
        assert_eq!(why_refused(Path::new("/mnt/cache"), TABLE), None);
    }

    #[test]
    fn a_filesystem_in_memory_is_refused() {
        assert!(why_refused(Path::new("/tmp/test"), TABLE).is_some());
    }

    #[test]
    fn a_mount_point_with_an_escaped_character_is_still_found() {
        // A memory filesystem mounted at a folder whose name holds a tab,
        // and one whose name holds a space, on an ext4 disk.
        let table = "70 60 8:48 / / rw,relatime - ext4 /dev/sdd rw\n\
                     71 70 0:40 / /data/a\\011b rw - tmpfs tmpfs rw\n\
                     72 70 0:41 / /data/c\\040d rw - tmpfs tmpfs rw";
        assert_eq!(why_refused(Path::new("/data/store"), table), None);
        assert!(why_refused(Path::new("/data/a\tb/store"), table).is_some());
        assert!(why_refused(Path::new("/data/c d/store"), table).is_some());
    }

    #[test]
    fn a_filesystem_not_on_the_list_is_refused() {
        let table = "70 60 8:48 / / rw,relatime - overlay overlay rw";
        assert!(why_refused(Path::new("/home/user/data"), table).is_some());
    }

    #[test]
    fn windows_drives_network_shares_and_synchronised_folders_are_refused() {
        assert!(why_refused(Path::new("/mnt/c/data/store"), TABLE).is_some());
        assert!(why_refused(Path::new("/mnt/shared drive/data"), TABLE).is_some());
        assert!(why_refused(Path::new("/home/user/cloud/data"), TABLE).is_some());
    }

    #[test]
    fn a_folder_whose_filesystem_is_unknown_is_refused() {
        assert!(why_refused(Path::new("/home/user/data"), "").is_some());
        assert!(why_refused(Path::new("/home/user/data"), "not a mount table").is_some());
    }
}
