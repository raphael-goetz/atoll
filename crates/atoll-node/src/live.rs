//! Hands the menu clicks of this node's servers to the control plane and
//! writes the network values it answers with for each server.

use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use atoll_control::{
    CLICKS_DIR, CLICKS_PER_EXCHANGE, LIVE_FILE, LiveExchange, LiveFile, LiveValues, MenuClick,
};
use atoll_ops::control::NODE_LIVE;
use atoll_types::{InstanceId, Timestamp};
use tracing::warn;

use crate::{Agent, artifacts, outbox, relay_enabled};

/// Pause between two exchanges without a click.
const PAUSE: Duration = Duration::from_secs(2);
/// Pause while a click is under way.
const SOON: Duration = Duration::from_millis(400);
/// How long an exchanged click is followed that closely.
const FOLLOW: Duration = Duration::from_secs(10);
/// Largest click file a server writes.
const FILE_BYTES: u64 = 4096;

/// When the next exchange is due.
#[derive(Default)]
pub(crate) struct Clock {
    last: Option<Instant>,
    click: Option<Instant>,
}

impl Clock {
    fn due(&self) -> bool {
        let pause = match self.click {
            Some(at) if at.elapsed() < FOLLOW => SOON,
            _ => PAUSE,
        };
        self.last.is_none_or(|at| at.elapsed() >= pause)
    }
}

struct Server {
    instance: InstanceId,
    generation: u64,
    data: PathBuf,
}

/// The clicks a server wrote, in their order. A file that is not a click of
/// this lifetime is deleted, so it cannot block the others.
fn clicks(server: &Server) -> Vec<(PathBuf, MenuClick)> {
    let Ok(files) = outbox::first_json(&server.data.join(CLICKS_DIR), CLICKS_PER_EXCHANGE) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for path in files {
        let Ok(bytes) = outbox::read_limited(&path, FILE_BYTES) else {
            continue;
        };
        let click = (bytes.len() as u64 <= FILE_BYTES)
            .then(|| serde_json::from_slice::<MenuClick>(&bytes).ok())
            .flatten()
            .filter(|c| c.instance_id == server.instance && c.generation == server.generation);
        match click {
            Some(click) => found.push((path, click)),
            None => remove(&path),
        }
    }
    found
}

/// One click of each server after the other until the exchange is full. A
/// crowd on one server then never holds up the players of the others.
fn in_turns<T>(servers: Vec<Vec<T>>, room: usize) -> Vec<T> {
    let mut servers: Vec<_> = servers.into_iter().map(Vec::into_iter).collect();
    let mut chosen = Vec::new();
    while !servers.is_empty() {
        servers.retain_mut(|clicks| {
            let next = clicks.next().filter(|_| chosen.len() < room);
            let more = next.is_some();
            chosen.extend(next);
            more
        });
    }
    chosen
}

fn remove(path: &Path) {
    if let Err(error) = outbox::remove(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        warn!(%error, "menu click file not removed");
    }
}

fn store(data: &Path, file: &LiveFile) -> io::Result<()> {
    outbox::in_directory(data, |dir| {
        let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
        temporary.write_all(&serde_json::to_vec(file)?)?;
        temporary.persist(dir.join(LIVE_FILE))?;
        Ok(())
    })
}

// Do not rely on the current page count. A failed publication can leave
// higher-numbered pages from an older generation in the shared directory.
pub(crate) fn retire_reports(
    data: &Path,
    key: (InstanceId, u64),
    previous: bool,
) -> io::Result<()> {
    #[derive(serde::Deserialize)]
    struct Lifetime {
        instance_id: InstanceId,
        generation: u64,
    }

    if !data.try_exists()? || !fs::symlink_metadata(data)?.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(data)? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_str()
            .is_some_and(atoll_control::server_privacy::live_report)
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        let path = entry.path();
        let file = match fs::File::open(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        use std::io::Read;
        if let Ok(report) = serde_json::from_reader::<_, Lifetime>(
            file.take(atoll_types::instances::MAX_FILE_BYTES),
        ) && report.instance_id == key.0
            && (if previous {
                report.generation < key.1
            } else {
                report.generation == key.1
            })
        {
            remove(&path);
        }
    }
    Ok(())
}

// A terminal instance might never have a next generation to clear its menu
// spool. A delayed exit report must leave a successor's files alone.
pub(crate) fn retire(data: &Path, key: (InstanceId, u64)) -> io::Result<()> {
    retire_reports(data, key, false)?;
    let read = |path: &Path, max: u64| -> io::Result<Option<Vec<u8>>> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && meta.len() <= max => match fs::read(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                result => result.map(Some),
            },
            Ok(_) => Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    };
    if !data.try_exists()? || !fs::symlink_metadata(data)?.is_dir() {
        return Ok(());
    }
    let path = data.join(LIVE_FILE);
    if let Some(bytes) = read(&path, 2 * 1024 * 1024)?
        && let Ok(file) = serde_json::from_slice::<LiveFile>(&bytes)
        && (file.values.instance_id, file.values.generation) == key
    {
        remove(&path);
    }
    let dir = data.join(CLICKS_DIR);
    if dir.try_exists()? && fs::symlink_metadata(&dir)?.is_dir() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "json")
                && let Some(bytes) = read(&path, FILE_BYTES)?
                && let Ok(click) = serde_json::from_slice::<MenuClick>(&bytes)
                && (click.instance_id, click.generation) == key
            {
                remove(&path);
            }
        }
    }
    Ok(())
}

impl Agent {
    /// The running servers with a content release. Others have no menus.
    fn menu_servers(&self) -> Vec<Server> {
        self.snapshot
            .iter()
            .flat_map(|snapshot| &snapshot.assignments)
            .filter(|w| relay_enabled(w) && w.manifest.content_release.is_some())
            .map(|w| Server {
                instance: w.assignment.id,
                generation: w.assignment.generation,
                data: artifacts::data_dir(&self.processes.directory(w)),
            })
            .filter(|server| outbox::in_directory(&server.data, |_| Ok(())).is_ok())
            .collect()
    }

    /// Whether an exchange should not wait for the next full pass.
    pub(crate) fn clicks_waiting(&self) -> bool {
        if !self.live.due() {
            return false;
        }
        self.live.click.is_some_and(|at| at.elapsed() < FOLLOW)
            || self.menu_servers().iter().any(|server| {
                outbox::in_directory(&server.data.join(CLICKS_DIR), |dir| {
                    Ok(fs::read_dir(dir)?.next().is_some())
                })
                .unwrap_or(false)
            })
    }

    /// Exchange clicks and values if it is time. A failure only delays them:
    /// the click files stay, and values that get too old are not shown.
    pub(crate) async fn exchange_live(&mut self) {
        let servers = self.menu_servers();
        if servers.is_empty() || !self.live.due() {
            return;
        }
        self.live.last = Some(Instant::now());
        let waiting = servers.iter().map(clicks).collect();
        let chosen = in_turns(waiting, CLICKS_PER_EXCHANGE);
        let (files, clicks): (Vec<_>, Vec<_>) = chosen.into_iter().unzip();
        if !clicks.is_empty() {
            self.live.click = self.live.last;
        }
        let request = LiveExchange {
            network_id: self.config.network_id,
            node_id: self.config.node_id,
            sent_at: Timestamp::now(),
            clicks,
            commands: true,
        };
        let answer = self
            .client
            .read::<Vec<LiveValues>>(NODE_LIVE, &request)
            .await;
        let answer = match answer {
            Ok(answer) => answer.output,
            Err(error) => {
                warn!(code = %error.code, "network values not read");
                return;
            }
        };
        // A click can arrive ahead of the first heartbeat on its release.
        // Leave that exact file in the spool, including its original age.
        for (path, click) in files.iter().zip(&request.clicks) {
            if !answer.iter().any(|server| {
                server.instance_id == click.instance_id
                    && server.generation == click.generation
                    && server.deferred.contains(&click.sequence)
            }) {
                remove(path);
            }
        }
        let at = Timestamp::now();
        for values in answer {
            let Some(server) = servers
                .iter()
                .find(|s| s.instance == values.instance_id && s.generation == values.generation)
            else {
                continue;
            };
            if let Err(error) = store(&server.data, &LiveFile { at, values }) {
                warn!(%error, "network values not written");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crowd_on_one_server_leaves_room_for_the_others() {
        let crowd: Vec<_> = (0..100).map(|n| ("lobby", n)).collect();
        let few = vec![("arena", 0), ("arena", 1)];
        let chosen = in_turns(vec![crowd, few, Vec::new()], 6);
        let turns = [
            ("lobby", 0),
            ("arena", 0),
            ("lobby", 1),
            ("arena", 1),
            ("lobby", 2),
            ("lobby", 3),
        ];
        assert_eq!(chosen, turns);
        assert_eq!(in_turns(vec![vec![1], vec![2]], 6), [1, 2]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_cannot_redirect_click_cleanup_or_network_values() -> io::Result<()> {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let server = Server {
            instance: InstanceId::generate(),
            generation: 1,
            data: root.join("dev"),
        };
        let other = root.join("production");
        fs::create_dir(&other)?;
        fs::create_dir(&server.data)?;
        fs::write(other.join("private.json"), b"private")?;
        symlink(&other, server.data.join(CLICKS_DIR))?;
        assert!(clicks(&server).is_empty());
        assert_eq!(fs::read(other.join("private.json"))?, b"private");
        let file = LiveFile {
            at: Timestamp::now(),
            values: LiveValues {
                instance_id: server.instance,
                generation: server.generation,
                server: "dev-1".into(),
                group: "dev".into(),
                online: 0,
                group_online: 0,
                destination_online: Default::default(),
                reload: None,
                queue: Default::default(),
                answers: Vec::new(),
                lists: Vec::new(),
                commands: Default::default(),
                figures: Default::default(),
                deferred: Vec::new(),
            },
        };
        store(&server.data, &file)?;
        assert!(server.data.join(LIVE_FILE).is_file());
        fs::rename(&server.data, root.join("previous"))?;
        symlink(&other, &server.data)?;
        assert!(store(&server.data, &file).is_err());
        assert!(!other.join(LIVE_FILE).exists());
        Ok(())
    }

    #[test]
    fn retiring_a_generation_removes_stale_tail_pages_and_keeps_its_successor() -> io::Result<()> {
        use atoll_ops::{furniture_live::page_file, item_delivery::RECEIPTS};
        let dir = tempfile::tempdir()?;
        let data = &dir.path().canonicalize()?;
        let id = InstanceId::generate();
        let write = |name: &str, generation: u64| {
            fs::write(
                data.join(name),
                serde_json::json!({
                    "instance_id":id, "generation":generation, "pieces":[], "pages":1,
                })
                .to_string(),
            )
        };
        write(&page_file(0), 2)?;
        write(&page_file(80), 1)?;
        write(RECEIPTS, 2)?;
        retire(data, (id, 1))?;
        assert!(data.join(page_file(0)).is_file());
        assert!(data.join(RECEIPTS).is_file());
        assert!(!data.join(page_file(80)).exists());
        write(&page_file(70), 1)?;
        retire_reports(data, (id, 3), true)?;
        assert_eq!(fs::read_dir(data)?.count(), 0);
        Ok(())
    }

    #[test]
    fn clicks_keep_their_order_and_foreign_files_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let server = Server {
            instance: InstanceId::generate(),
            generation: 3,
            data: dir.path().canonicalize().unwrap(),
        };
        let spool = dir.path().join(CLICKS_DIR);
        fs::create_dir(&spool).unwrap();
        let click = |sequence, generation| MenuClick {
            arrival: Some(atoll_types::players::SessionEpoch::generate()),
            release: None,
            instance_id: server.instance,
            generation,
            sequence,
            player: atoll_types::PlayerId(Default::default()),
            menu: Some(atoll_types::ContentId::generate()),
            list: None,
            page: 0,
            slot: 4,
            at: Timestamp::now(),
        };
        for (sequence, generation) in [(12, 3), (2, 3), (5, 2)] {
            let bytes = serde_json::to_vec(&click(sequence, generation)).unwrap();
            fs::write(spool.join(format!("{sequence:020}.json")), bytes).unwrap();
        }
        fs::write(spool.join("broken.json"), b"{").unwrap();
        let found: Vec<_> = clicks(&server).iter().map(|(_, c)| c.sequence).collect();
        assert_eq!(found, [2, 12]);
        assert_eq!(fs::read_dir(&spool).unwrap().count(), 2);
        let next = spool.join("next.json");
        fs::write(&next, serde_json::to_vec(&click(21, 4)).unwrap()).unwrap();
        retire(&server.data, (server.instance, 3)).unwrap();
        assert_eq!(fs::read_dir(&spool).unwrap().count(), 1);
        assert!(next.is_file());
    }
}
