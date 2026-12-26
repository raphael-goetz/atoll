//! File access of a running generation's monitor. A write to a busy disk can
//! wait for tens of seconds, also without an explicit flush, because creating
//! or renaming a file may wait for the journal of the filesystem. The thread
//! that answers the server therefore exchanges values with two others.
//!
//! One only reads, so a stop request still arrives while a write is stuck. The
//! other makes every change in order and writes only the newest status. The
//! caller writes the claim before the spawn and the receipt after the exit
//! itself, while these threads do not run.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::{Instant, SystemTime},
};

use super::{Launch, Status, TURN, console};
use crate::runtime::{Instructions, remove_acknowledged};

type Line = (PathBuf, String);

#[derive(Default)]
struct Shared {
    done: AtomicBool,
    stop: AtomicBool,
    instructions: Mutex<Instructions>,
    status: Mutex<Option<Status>>,
    lines: Mutex<Vec<Line>>,
    delivered: Mutex<Vec<Line>>,
    /// Start of the round of changes under way.
    changing: Mutex<Option<Instant>>,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Dropping it waits for the write under way and discards what is left.
pub(super) struct Disk {
    shared: Arc<Shared>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

impl Disk {
    pub(super) fn start(
        directory: &Path,
        launch: &Launch,
        write: impl FnMut(&Status) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        let mut disk = Self {
            shared: Arc::default(),
            reader: None,
            writer: None,
        };
        let (shared, path) = (disk.shared.clone(), directory.to_owned());
        disk.reader = Some(thread::Builder::new().spawn(move || read(&shared, &path))?);
        let (shared, path, launch) = (disk.shared.clone(), directory.to_owned(), launch.clone());
        disk.writer =
            Some(thread::Builder::new().spawn(move || change(&shared, &path, &launch, write))?);
        Ok(disk)
    }

    /// Whether a stop was requested. Fails when nobody could tell any more.
    pub(super) fn stop_requested(&self) -> io::Result<bool> {
        let ended = |thread: &Option<JoinHandle<()>>| {
            thread.as_ref().is_none_or(|thread| thread.is_finished())
        };
        if ended(&self.reader) || ended(&self.writer) {
            return Err(io::Error::other("cannot read the instance directory"));
        }
        Ok(self.shared.stop.load(Relaxed))
    }

    /// Since when the current round of changes has been waiting for the disk.
    pub(super) fn busy_since(&self) -> Option<Instant> {
        *lock(&self.shared.changing)
    }

    /// The instruction files as last read.
    pub(super) fn instructions(&self) -> Box<dyn Fn() -> Instructions + Send> {
        let shared = self.shared.clone();
        Box::new(move || lock(&shared.instructions).clone())
    }

    /// Console lines after `last`, oldest first. The list can still contain
    /// lines that were delivered since it was read.
    pub(super) fn lines(&self, last: Option<&Path>) -> Vec<Line> {
        lock(&self.shared.lines)
            .iter()
            .filter(|(path, _)| last.is_none_or(|last| path.as_path() > last))
            .cloned()
            .collect()
    }

    /// Remove the files of lines that reached the server.
    pub(super) fn delivered(&self, lines: &[Line]) {
        lock(&self.shared.delivered).extend_from_slice(lines);
    }

    /// Write this status next. It replaces one that is still waiting.
    pub(super) fn publish(&self, status: &Status) {
        *lock(&self.shared.status) = Some(status.clone());
        if let Some(writer) = &self.writer {
            writer.thread().unpark();
        }
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        self.shared.done.store(true, Relaxed);
        for thread in [self.reader.take(), self.writer.take()]
            .into_iter()
            .flatten()
        {
            thread.thread().unpark();
            if thread.join().is_err() {
                tracing::warn!("a disk thread of the monitor failed");
            }
        }
    }
}

fn read(shared: &Shared, directory: &Path) {
    while !shared.done.load(Relaxed) {
        // A directory that cannot be read hides a stop. End the monitor.
        match directory.join("stop").try_exists() {
            Ok(stop) => shared.stop.fetch_or(stop, Relaxed),
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), "could not look for a stop request");
                return;
            }
        };
        let next = Instructions::read(directory);
        *lock(&shared.instructions) = next;
        thread::park_timeout(TURN);
    }
}

fn change(
    shared: &Shared,
    directory: &Path,
    launch: &Launch,
    mut write: impl FnMut(&Status) -> io::Result<()>,
) {
    let mut last = None;
    while !shared.done.load(Relaxed) {
        *lock(&shared.changing) = Some(Instant::now());
        let status = lock(&shared.status).take();
        if let Some(status) = status {
            // A detached monitor can outlive its agent or supervise a
            // runtime which never advertises console support.
            if atoll_control::server_privacy::pending_commands(directory, SystemTime::now(), false)
                .is_err()
            {
                tracing::warn!("could not expire pending console lines");
            }
            if let Some(report) = &status.runtime {
                remove_acknowledged(directory, launch, report);
            }
            // A transient status-write failure must not stop a working server.
            if write(&status).is_err() {
                tracing::warn!(instance = %launch.instance, "could not publish process sample");
            }
        }
        let delivered = std::mem::take(&mut *lock(&shared.delivered));
        last = console::delivered(&delivered).or(last);
        let next = console::pending(directory, last.as_deref());
        *lock(&shared.lines) = next;
        *lock(&shared.changing) = None;
        thread::park_timeout(TURN);
    }
}
