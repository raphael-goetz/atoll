//! Commands are owned by one generation. All writers preserve the control
//! acceptance time as mtime. The sequence cursor survives the removal of text.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use atoll_store::BlobId;
use atoll_types::{NetworkId, Timestamp, instances::MAX_COMMAND};
use serde_json::json;

use super::{Erasure, Scan, exists, invalid, read, remove};
use crate::{
    CONSOLE_TTL,
    console_privacy::{Subject, mentions},
};

fn label(network: NetworkId, token: &str) -> BlobId {
    BlobId::digest(format!("console-v1/{network}/{}", token.to_ascii_lowercase()).as_bytes())
}

impl Erasure {
    /// Include non-UUID arguments until delivery to this installation's command queues.
    pub fn for_profile(subject: &Subject<'_>) -> Self {
        let mut job = Self::new(subject.network, subject.player);
        let mut remember = |text: &str| job.arguments.push(label(subject.network, text));
        remember(&subject.reference.to_string());
        if let Some(id) = subject.account {
            remember(&id.to_string());
        }
        for name in subject.names {
            remember(name);
        }
        job
    }

    fn mentioned(&self, command: &str) -> bool {
        mentions(command, |s| {
            self.who.matches(s) || self.arguments.contains(&label(self.network, s))
        })
    }
}

fn visit(
    directory: &Path,
    now: SystemTime,
    mut handle: impl FnMut(PathBuf, bool, bool) -> io::Result<()>,
) -> io::Result<()> {
    let dir = directory.join("console");
    if !exists(&dir, true)? {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let published = path.extension().is_some_and(|ext| ext == "cmd");
        if !published && !entry.file_name().to_string_lossy().starts_with(".tmp") {
            continue;
        }
        if !exists(&path, false)? {
            continue;
        }
        let info = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        let due = info.len() > MAX_COMMAND as u64 + 1
            || now
                .duration_since(info.modified()?)
                .is_ok_and(|age| age >= CONSOLE_TTL);
        handle(path, published, due)?;
    }
    Ok(())
}

/// Remove expired and abandoned bodies. Return only live files in delivery order.
/// A terminal lifetime will never accept another command.
pub fn pending_commands(
    directory: &Path,
    now: SystemTime,
    terminal: bool,
) -> io::Result<Vec<PathBuf>> {
    let mut pending = Vec::new();
    visit(directory, now, |path, published, due| {
        if terminal || due {
            remove(&path)?;
        } else if published {
            pending.push(path);
        }
        Ok(())
    })?;
    pending.sort_unstable();
    Ok(pending)
}

impl Scan {
    pub(super) fn commands(
        &mut self,
        directory: &Path,
        now: Timestamp,
        subject: Option<&Subject<'_>>,
        purge: Option<&[&Erasure]>,
    ) -> io::Result<()> {
        if directory
            .file_name()
            .and_then(|s| s.to_str())
            .is_none_or(|s| s.parse::<u64>().is_err())
        {
            return Ok(());
        }
        let now = SystemTime::try_from(now.into_jiff()).map_err(|_| invalid())?;
        visit(directory, now, |path, published, due| {
            let due = due && !self.erasure_only;
            self.expired += usize::from(due);
            if due && purge.is_some() {
                return remove(&path);
            }
            if !published || (subject.is_none() && purge.is_none_or(|p| p.is_empty())) {
                return Ok(());
            }
            let bytes = match read(&path, MAX_COMMAND + 1) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                result => result?,
            };
            let Ok(command) = str::from_utf8(&bytes) else {
                if purge.is_some() {
                    remove(&path)?;
                }
                return Ok(());
            };
            if subject.is_some_and(|s| s.mentioned(command)) {
                self.found = true;
                if !due {
                    self.rows.push(json!({"console_pending":true}));
                }
            }
            if purge.is_some_and(|jobs| jobs.iter().any(|job| job.mentioned(command))) {
                remove(&path)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::{AccountId, players::PlayerRef};

    #[test]
    fn console_expiry_and_erasure_keep_the_cursor_and_unrelated_pending_lines() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("1");
        let commands = dir.join("console");
        fs::create_dir_all(&commands)?;
        let subject = Subject {
            network: NetworkId::generate(),
            player: "00000000-0000-0000-0000-000000000001".parse().unwrap(),
            reference: PlayerRef::generate(),
            account: Some(AccountId::generate()),
            names: &["Example".into(), "day".into(), "stone".into()],
        };
        let now = Timestamp::now();
        let at = SystemTime::try_from(now.into_jiff()).unwrap();
        let path = |id| commands.join(format!("{id}.cmd"));
        let cursor = commands.join("last");
        fs::write(&cursor, b"4")?;
        fs::write(
            path(1),
            format!(
                "atoll-item-v1 request release manifest {} item 1\n",
                subject.player
            ),
        )?;
        fs::write(path(2), "say @a[name=example]")?;
        fs::write(path(3), "say example2")?;
        fs::write(path(4), "say stale")?;
        fs::write(path(5), "time set day")?;
        fs::write(path(6), "give SubjectTwo minecraft:stone")?;
        for (id, viewer) in [
            (7, subject.player.to_string()),
            (8, "00000000-0000-0000-0000-000000000002".into()),
        ] {
            let scene = json!({"play": {"scene": "opening", "viewers": [viewer]}});
            fs::write(path(id), format!("atoll:scene {scene}"))?;
        }
        fs::File::options()
            .write(true)
            .open(path(4))?
            .set_modified(at - CONSOLE_TTL)?;
        let mut scan = Scan::default();
        scan.commands(&dir, now, Some(&subject), None)?;
        assert!(scan.found);
        assert_eq!(scan.expired, 1);
        assert_eq!(scan.rows, vec![json!({"console_pending":true}); 3]);
        let request = Erasure::for_profile(&subject);
        scan.commands(&dir, now, None, Some(&[&request]))?;
        assert_eq!(
            pending_commands(&dir, at, false)?,
            [path(3), path(5), path(6), path(8)]
        );
        assert!(pending_commands(&dir, at, true)?.is_empty());
        assert_eq!(fs::read_to_string(cursor)?, "4");
        assert_eq!(fs::read_dir(commands)?.count(), 1);
        Ok(())
    }
}
