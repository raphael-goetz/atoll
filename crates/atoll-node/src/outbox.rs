//! Sealed game rounds on their way from an arena's `data/results` to control.
//!
//! Each file is one record. A report takes files in name order up to the
//! record and byte limits, and a file goes once control stored it. A record
//! that control refuses as invalid would be refused again on every tick, so it
//! moves to `data/refused`, where an operator can read it.

use std::{
    collections::BinaryHeap,
    fs, io,
    io::Read,
    path::{Path, PathBuf},
};

use atoll_control::{GameRecord, RESULTS_PER_REPORT, RESULTS_REPORT_BYTES, ResultsReceipt};
use atoll_types::{ApiError, ErrorCode, InstanceId};
use tracing::{error, info, warn};

/// Sibling of the outbox for records control will never accept.
const REFUSED: &str = "refused";

// The game and menu outboxes are written by the child. In particular, never
// follow a replaced parent when removing a file after a control round trip.
pub(crate) fn in_directory<T>(
    path: &Path,
    action: impl FnOnce(&Path) -> io::Result<T>,
) -> io::Result<T> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let directory = crate::access::open_pinned(path)?;
        if !directory.metadata()?.is_dir() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        action(&PathBuf::from(format!(
            "/proc/self/fd/{}",
            directory.as_raw_fd()
        )))
    }
    #[cfg(not(target_os = "linux"))]
    {
        if path.canonicalize()? != path {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        action(path)
    }
}

/// Keep only the earliest names. A backlog must not grow the relay in memory.
pub(crate) fn first_json(dir: &Path, limit: usize) -> io::Result<Vec<PathBuf>> {
    in_directory(dir, |pinned| {
        let mut files = BinaryHeap::new();
        for entry in fs::read_dir(pinned)?.flatten() {
            let path = dir.join(entry.file_name());
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            #[cfg(unix)]
            if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
                continue;
            }
            files.push(path);
            if files.len() > limit {
                files.pop();
            }
        }
        Ok(files.into_sorted_vec())
    })
}

// Read one extra byte to detect a growing or oversized file without loading it.
pub(crate) fn read_limited(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    crate::access::regular_file(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn remove(path: &Path) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    in_directory(parent, |dir| fs::remove_file(dir.join(name)))
}

/// The result files of one assigned arena.
pub(crate) struct Outbox {
    pub instance: InstanceId,
    pub generation: Option<u64>,
    pub dir: PathBuf,
}

/// Submit one report per outbox. An error keeps that outbox's files for the
/// next call and does not hold back the others. Returns the first error.
pub(crate) async fn drain<F, Fut>(outboxes: &[Outbox], mut submit: F) -> Result<(), ApiError>
where
    F: FnMut(InstanceId, u64, Vec<GameRecord>) -> Fut,
    Fut: Future<Output = Result<ResultsReceipt, ApiError>>,
{
    let mut first = None;
    for outbox in outboxes {
        if let Err(error) = outbox.report(&mut submit).await {
            warn!(instance = %outbox.instance, code = %error.code, "game result submission failed");
            first.get_or_insert(error);
        }
    }
    first.map_or(Ok(()), Err)
}

impl Outbox {
    async fn report<F, Fut>(&self, submit: &mut F) -> Result<(), ApiError>
    where
        F: FnMut(InstanceId, u64, Vec<GameRecord>) -> Fut,
        Fut: Future<Output = Result<ResultsReceipt, ApiError>>,
    {
        let batch = self.batch();
        let Some((_, first)) = batch.first() else {
            return Ok(());
        };
        // Without a launch, use the seal. Control still checks every key.
        let generation = |record: &GameRecord| {
            self.generation
                .or_else(|| record.origin().map(|(_, g)| g))
                .unwrap_or_default()
        };
        let records = batch.iter().map(|(_, record)| record.clone()).collect();
        match submit(self.instance, generation(first), records).await {
            Ok(receipt) => {
                self.stored(&receipt, batch.iter().map(|(path, _)| path.as_path()));
                return Ok(());
            }
            Err(error) if error.code != ErrorCode::InvalidInput => return Err(error),
            Err(_) => {
                if let [(path, _)] = batch.as_slice() {
                    self.refuse(path, "invalid report");
                    return Ok(());
                }
            }
        }
        // One record spoils the report. Find it by submitting each alone.
        for (path, record) in batch {
            match submit(self.instance, generation(&record), vec![record]).await {
                Ok(receipt) => self.stored(&receipt, [path.as_path()]),
                Err(error) if error.code == ErrorCode::InvalidInput => {
                    self.refuse(&path, "invalid report");
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// The next records in name order, within the limits of one report.
    fn batch(&self) -> Vec<(PathBuf, GameRecord)> {
        let Ok(files) = first_json(&self.dir, RESULTS_PER_REPORT) else {
            return Vec::new();
        };
        let mut batch = Vec::new();
        let mut size = 0;
        for path in files {
            let bytes = match read_limited(&path, RESULTS_REPORT_BYTES as u64) {
                Ok(bytes) => bytes,
                Err(error) => {
                    warn!(instance = %self.instance, kind = ?error.kind(), "game result not read");
                    continue;
                }
            };
            if bytes.len() > RESULTS_REPORT_BYTES {
                self.refuse(&path, "larger than one report");
                continue;
            }
            // The arena writes the same compact JSON that the request carries,
            // plus one separator.
            if size + bytes.len() + 1 > RESULTS_REPORT_BYTES && !batch.is_empty() {
                break;
            }
            match serde_json::from_slice(&bytes) {
                Ok(record) => {
                    size += bytes.len() + 1;
                    batch.push((path, record));
                }
                Err(_) => self.refuse(&path, "invalid record"),
            }
        }
        batch
    }

    fn stored<'a>(&self, receipt: &ResultsReceipt, files: impl IntoIterator<Item = &'a Path>) {
        info!(instance = %self.instance, stored = receipt.stored,
            duplicates = receipt.duplicates, "game results submitted");
        for path in files {
            if let Err(error) = remove(path) {
                warn!(instance = %self.instance, kind = ?error.kind(), "submitted game result not removed");
            }
        }
    }

    /// Set a record aside that control will never accept.
    fn refuse(&self, path: &Path, reason: &'static str) {
        let aside = || -> io::Result<()> {
            let data = self.dir.parent().ok_or(io::ErrorKind::InvalidInput)?;
            let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            in_directory(data, |parent| match fs::create_dir(parent.join(REFUSED)) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
                result => result,
            })?;
            in_directory(&self.dir, |from| {
                in_directory(&data.join(REFUSED), |to| {
                    fs::rename(from.join(name), to.join(name))
                })
            })
        };
        match aside() {
            Ok(()) => {
                error!(instance = %self.instance, reason, "game result refused and set aside");
            }
            Err(error) => {
                error!(instance = %self.instance, reason, kind = ?error.kind(), "refused game result not set aside");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use atoll_control::{GameStat, RoundEnd};

    use super::*;

    fn outbox(root: &Path, name: &str) -> Outbox {
        let dir = root.canonicalize().unwrap().join(name).join("results");
        fs::create_dir_all(&dir).unwrap();
        Outbox {
            instance: InstanceId::generate(),
            generation: Some(1),
            dir,
        }
    }

    /// Write round `round` with `stats` statistic changes.
    fn write(outbox: &Outbox, round: u32, stats: usize) {
        let digest = "ab".repeat(32);
        let record = GameRecord {
            key: GameRecord::key_of(outbox.instance, 1, "ring", &digest, 1, round),
            match_id: 1,
            game: "ring".into(),
            version: "1".into(),
            digest,
            round,
            outcome: RoundEnd::Finished,
            winner: None,
            winner_player: None,
            result_at: None,
            sealed_at: None,
            summary: String::new(),
            placements: Vec::new(),
            stats: vec![
                GameStat {
                    since: None,
                    player: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(),
                    stat: "falls".into(),
                    delta: 1,
                };
                stats
            ],
        };
        fs::write(
            outbox.dir.join(format!("{round:04}.json")),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
    }

    fn files(dir: &Path) -> usize {
        fs::read_dir(dir).map_or(0, Iterator::count)
    }

    fn receipt(records: &[GameRecord]) -> ResultsReceipt {
        ResultsReceipt {
            stored: u32::try_from(records.len()).unwrap(),
            duplicates: 0,
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_relay_cannot_read_or_move_files_of_another_environment() -> io::Result<()> {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir()?;
        let dev = outbox(root.path(), "dev");
        let other = outbox(root.path(), "production");
        write(&other, 1, 0);
        let private = other.dir.join("0001.json");
        let original = fs::read(&private)?;
        fs::remove_dir(&dev.dir)?;
        symlink(&other.dir, &dev.dir)?;
        assert!(dev.batch().is_empty());
        fs::remove_file(&dev.dir)?;
        fs::create_dir(&dev.dir)?;
        symlink(&private, dev.dir.join("linked.json"))?;
        fs::hard_link(&private, dev.dir.join("hard.json"))?;
        assert!(dev.batch().is_empty());
        symlink(&other.dir, dev.dir.with_file_name(REFUSED))?;
        fs::write(dev.dir.join("0001.json"), b"broken")?;
        assert!(dev.batch().is_empty());
        assert_eq!(fs::read(&private)?, original);
        assert!(dev.dir.join("0001.json").exists());
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_directory_replaced_during_submission_cannot_redirect_cleanup() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let dev = outbox(root.path(), "dev");
        let other = outbox(root.path(), "production");
        write(&dev, 1, 0);
        write(&other, 1, 0);
        let dir = dev.dir.clone();
        drain(&[dev], |_, _, records| {
            fs::rename(&dir, dir.with_file_name("old")).unwrap();
            symlink(&other.dir, &dir).unwrap();
            let receipt = receipt(&records);
            async move { Ok(receipt) }
        })
        .await
        .unwrap();
        assert!(dir.is_symlink());
        assert_eq!(files(&other.dir), 1);
    }

    #[test]
    fn oversized_results_are_bounded_before_parsing() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dev = outbox(root.path(), "dev");
        let file = dev.dir.join("oversized.json");
        fs::File::create_new(&file)?.set_len(10 * RESULTS_REPORT_BYTES as u64)?;
        assert_eq!(
            read_limited(&file, RESULTS_REPORT_BYTES as u64)?.len(),
            RESULTS_REPORT_BYTES + 1
        );
        assert!(dev.batch().is_empty());
        assert!(
            dev.dir
                .with_file_name(REFUSED)
                .join("oversized.json")
                .is_file()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_backlog_larger_than_one_request_drains_over_several_calls() {
        let root = tempfile::tempdir().unwrap();
        let outbox = outbox(root.path(), "arena");
        for round in 1..=40 {
            write(&outbox, round, 200);
        }
        let outboxes = [outbox];
        let reports = RefCell::new(Vec::new());
        let mut left = 40;
        while left > 0 {
            drain(&outboxes, |_, _, records| {
                let size = serde_json::to_vec(&records).unwrap().len();
                assert!(size <= RESULTS_REPORT_BYTES + 2, "{size} bytes");
                let receipt = receipt(&records);
                reports
                    .borrow_mut()
                    .extend(records.iter().map(|record| record.round));
                async move { Ok(receipt) }
            })
            .await
            .unwrap();
            let now = files(&outboxes[0].dir);
            assert!(now < left, "no progress at {left}");
            assert!(now > 0 || left < 40, "the backlog needs several calls");
            left = now;
        }
        assert_eq!(*reports.borrow(), (1..=40).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn one_invalid_record_is_set_aside_and_the_others_are_stored() {
        let root = tempfile::tempdir().unwrap();
        let outbox = outbox(root.path(), "arena");
        for round in 1..=3 {
            write(&outbox, round, 1);
        }
        fs::write(outbox.dir.join("0000.json"), b"{").unwrap();
        let refused = root.path().join("arena/refused");
        let outboxes = [outbox];
        let stored = RefCell::new(Vec::new());
        drain(&outboxes, |_, _, records| {
            let result = if records.iter().any(|record| record.round == 2) {
                Err(ApiError::new(ErrorCode::InvalidInput, "refused"))
            } else {
                stored
                    .borrow_mut()
                    .extend(records.iter().map(|record| record.round));
                Ok(receipt(&records))
            };
            async move { result }
        })
        .await
        .unwrap();
        assert_eq!(*stored.borrow(), [1, 3]);
        assert_eq!(files(&outboxes[0].dir), 0);
        assert!(refused.join("0000.json").is_file());
        assert!(refused.join("0002.json").is_file());
        assert_eq!(files(&refused), 2);
    }

    #[tokio::test]
    async fn a_future_seal_only_sets_aside_its_own_round() {
        let root = tempfile::tempdir().unwrap();
        let outbox = outbox(root.path(), "arena");
        for round in 1..=3 {
            write(&outbox, round, 1);
        }
        let now = atoll_types::Timestamp::now();
        let bad = outbox.dir.join("0001.json");
        let mut record: GameRecord = serde_json::from_slice(&fs::read(&bad).unwrap()).unwrap();
        record.sealed_at = now.checked_add(std::time::Duration::from_secs(86400));
        fs::write(&bad, serde_json::to_vec(&record).unwrap()).unwrap();
        let mut stored = Vec::new();
        drain(std::slice::from_ref(&outbox), |_, _, records| {
            let accepted = records.iter().try_for_each(|record| record.check_seal(now));
            let result = accepted.map(|()| {
                stored.extend(records.iter().map(|record| record.round));
                receipt(&records)
            });
            async move { result }
        })
        .await
        .unwrap();
        assert_eq!(stored, [2, 3]);
        assert_eq!(files(&outbox.dir), 0);
        assert!(
            outbox
                .dir
                .with_file_name(REFUSED)
                .join("0001.json")
                .is_file()
        );
    }

    #[tokio::test]
    async fn an_error_for_one_arena_does_not_stop_the_next() {
        let root = tempfile::tempdir().unwrap();
        let outboxes = [outbox(root.path(), "first"), outbox(root.path(), "second")];
        for outbox in &outboxes {
            write(outbox, 1, 1);
        }
        let failing = outboxes[0].instance;
        let error = drain(&outboxes, |instance, _, records| {
            let result = if instance == failing {
                Err(ApiError::new(ErrorCode::Unavailable, "try later"))
            } else {
                Ok(receipt(&records))
            };
            async move { result }
        })
        .await
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        // The first keeps its file for the next tick.
        assert_eq!(files(&outboxes[0].dir), 1);
        assert_eq!(files(&outboxes[1].dir), 0);
    }
}
