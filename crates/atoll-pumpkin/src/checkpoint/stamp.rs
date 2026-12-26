//! Decide when a live copy may be reused at the save barrier.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
    time::SystemTime,
};

use super::{Pass, TIMESTAMP_SLACK, superseded};

/// A rename can preserve length and mtime. A write through an open file can
/// preserve both and the inode. On Unix the kernel also advances ctime when a
/// writer sets an old mtime, but two writes can land in the same clock tick.
pub(super) struct Stamp {
    len: u64,
    modified: SystemTime,
    copied: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

#[cfg(unix)]
fn identity(metadata: &fs::Metadata) -> (u64, u64, i64, i64) {
    use std::os::unix::fs::MetadataExt;
    (
        metadata.dev(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    )
}

impl Stamp {
    pub(super) fn new(source: &File) -> io::Result<Self> {
        // A slow metadata lookup must not make a recent change look old.
        let copied = SystemTime::now();
        let metadata = source.metadata()?;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
            copied,
            #[cfg(unix)]
            identity: identity(&metadata),
        })
    }

    pub(super) fn matches(&self, metadata: &fs::Metadata) -> io::Result<bool> {
        #[cfg(unix)]
        if self.identity != identity(metadata) {
            return Ok(false);
        }
        Ok(metadata.is_file()
            && self.len == metadata.len()
            && self.modified == metadata.modified()?)
    }

    pub(super) fn current(
        &self,
        metadata: &fs::Metadata,
        source: &Path,
        staged: &Path,
        pass: Pass<'_>,
    ) -> io::Result<bool> {
        if !self.matches(metadata)?
            || !self
                .copied
                .duration_since(self.modified)
                .is_ok_and(|age| age > TIMESTAMP_SLACK)
        {
            return Ok(false);
        }
        #[cfg(unix)]
        if self.copied <= SystemTime::now()
            && let Ok(seconds) = u64::try_from(self.identity.2)
            && let Ok(nanos) = u32::try_from(self.identity.3)
            && let Some(changed) =
                SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::new(seconds, nanos))
            && self
                .copied
                .duration_since(changed)
                .is_ok_and(|age| age > TIMESTAMP_SLACK)
        {
            return Ok(true);
        }
        // A recent status change, a clock correction or a filesystem without
        // a change stamp needs a byte comparison under the save barrier.
        // A live pass can simply copy the file again.
        if pass.live {
            return Ok(false);
        }
        let mut input = File::open(source)?;
        let mut staged = File::open(staged)?;
        if staged.metadata()?.len() != self.len {
            return Ok(false);
        }
        let mut left = self.len;
        let mut original = [0; 32 * 1024];
        let mut copy = [0; 32 * 1024];
        while left > 0 {
            if (pass.stop)() {
                return Err(superseded());
            }
            let count = left.min(original.len() as u64) as usize;
            input.read_exact(&mut original[..count])?;
            staged.read_exact(&mut copy[..count])?;
            if original[..count] != copy[..count] {
                return Ok(false);
            }
            left -= count as u64;
        }
        Ok(self.matches(&input.metadata()?)? && self.matches(&fs::symlink_metadata(source)?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_uncertain_stamp_needs_matching_bytes_and_time_to_compare_them() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("region");
        let staged = directory.path().join("draft");
        fs::write(&source, b"live")?;
        fs::write(&staged, b"past")?;
        let input = File::options().read(true).write(true).open(&source)?;
        input.set_modified(SystemTime::UNIX_EPOCH)?;
        let metadata = input.metadata()?;
        let mut stamp = Stamp::new(&input)?;
        // Model a clock correction after copying. Metadata agrees, but its
        // timestamps no longer establish that these are the original bytes.
        stamp.copied += std::time::Duration::from_secs(3600);
        let pass = Pass {
            live: false,
            stop: &|| false,
        };
        assert!(!stamp.current(&metadata, &source, &staged, pass)?);
        fs::write(&staged, b"live")?;
        assert!(stamp.current(&metadata, &source, &staged, pass)?);
        let expired = Pass {
            live: false,
            stop: &|| true,
        };
        assert!(stamp.current(&metadata, &source, &staged, expired).is_err());
        Ok(())
    }
}
