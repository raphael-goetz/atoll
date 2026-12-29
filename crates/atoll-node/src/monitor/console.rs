//! The agent spools accepted console lines into the generation directory's
//! `console/` as `<sequence>.cmd`. The monitor offers them, oldest first, to a
//! runtime that announces the console capability, then removes each file
//! that reached it. A line is never offered twice by the same monitor.

use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use atoll_types::instances::console_command;

use crate::runtime::CONSOLE_BATCH;

/// Up to one batch of valid lines after `after`, oldest first. Files with an
/// invalid line are removed without delivery.
pub(super) fn pending(directory: &Path, after: Option<&Path>) -> Vec<(PathBuf, String)> {
    pending_with(directory, after, |path| fs::read(path))
}

fn pending_with(
    directory: &Path,
    after: Option<&Path>,
    read: impl Fn(&Path) -> std::io::Result<Vec<u8>>,
) -> Vec<(PathBuf, String)> {
    let Ok(files) =
        atoll_control::server_privacy::pending_commands(directory, SystemTime::now(), false)
    else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for path in files {
        if after.is_some_and(|last| path.as_path() <= last) {
            continue;
        }
        if lines.len() == CONSOLE_BATCH {
            break;
        }
        // Offering a later file advances the cursor past this one forever.
        let bytes = match read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => break,
        };
        let text = std::str::from_utf8(&bytes).unwrap_or_default();
        let line = text.trim_end_matches('\n');
        if console_command(line).is_ok_and(|normalized| normalized == line) {
            lines.push((path, line.to_owned()));
        } else if fs::remove_file(&path).is_err() {
            tracing::warn!("could not remove an invalid console line");
        }
    }
    lines
}

/// Remove the files whose lines reached the runtime. Returns the newest one,
/// which the caller keeps so a file that cannot be removed is not resent.
pub(super) fn delivered(lines: &[(PathBuf, String)]) -> Option<PathBuf> {
    for (path, _) in lines {
        if fs::remove_file(path).is_err() {
            tracing::warn!("could not remove a delivered console line");
        }
    }
    lines.last().map(|(path, _)| path.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_console_files_are_removed_without_delivery() -> std::io::Result<()> {
        use crate::access::{console_after, spool};
        use atoll_control::server_privacy::pending_commands;
        use atoll_types::Timestamp;
        let dir = tempfile::tempdir()?;
        let now = Timestamp::now();
        spool(dir.path(), 1, "say earlier", now)?;
        let old = dir.path().join("console/00000000000000000001.cmd");
        fs::File::open(&old)?.set_modified(std::time::SystemTime::UNIX_EPOCH)?;
        assert!(pending(dir.path(), None).is_empty());
        assert!(!old.exists());
        let expired = now
            .checked_sub(atoll_control::CONSOLE_TTL)
            .ok_or_else(|| std::io::Error::other("time"))?;
        spool(dir.path(), 2, "say late", expired)?;
        assert!(!dir.path().join("console/00000000000000000002.cmd").exists());
        assert_eq!(console_after(dir.path()), 2);
        spool(dir.path(), 3, "list", now)?;
        assert_eq!(pending(dir.path(), None).len(), 1);
        assert!(pending_commands(dir.path(), SystemTime::now(), true)?.is_empty());
        assert!(pending(dir.path(), None).is_empty());
        assert_eq!(console_after(dir.path()), 3);
        Ok(())
    }

    #[test]
    fn transient_read_keeps_later_lines_behind_the_first() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let now = atoll_types::Timestamp::now();
        crate::access::spool(dir.path(), 1, "say first", now)?;
        crate::access::spool(dir.path(), 2, "list", now)?;
        let first = dir.path().join("console/00000000000000000001.cmd");
        let lines = pending_with(dir.path(), None, |path| {
            if path == first.as_path() {
                Err(std::io::Error::other("temporary read failure"))
            } else {
                fs::read(path)
            }
        });
        assert!(lines.is_empty());
        let next = pending(dir.path(), None);
        let texts: Vec<_> = next.iter().map(|(_, line)| line.as_str()).collect();
        assert_eq!(texts, ["say first", "list"]);
        Ok(())
    }

    #[test]
    fn spooled_lines_are_offered_in_order_once() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let spool = dir.path().join("console");
        fs::create_dir(&spool)?;
        for (sequence, line) in [(2, "list"), (1, "say hi"), (3, "bad\u{7}line")] {
            fs::write(
                spool.join(format!("{sequence:020}.cmd")),
                format!("{line}\n"),
            )?;
        }
        fs::write(spool.join("last"), "3")?;
        let lines = pending(dir.path(), None);
        let texts: Vec<_> = lines.iter().map(|(_, line)| line.as_str()).collect();
        assert_eq!(texts, ["say hi", "list"]);
        // The invalid line is discarded, the delivered ones are removed.
        assert!(!spool.join(format!("{:020}.cmd", 3)).exists());
        let last = delivered(&lines[..1]);
        assert_eq!(pending(dir.path(), last.as_deref()).len(), 1);
        assert!(pending(dir.path(), Some(&spool.join(format!("{:020}.cmd", 2)))).is_empty());
        Ok(())
    }
}
