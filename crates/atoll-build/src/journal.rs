//! The durable side of an edit. Two places hold it, for two purposes:
//!
//! - The folder [`FOLDER`] inside the world holds the running edit. It
//!   travels with every copy of the world, so a copy taken in the middle of
//!   an edit can be brought back without anything else.
//! - The index in the store with its blobs holds the history, for undo.
//!
//! See `docs/architecture/build-edits.md` for the order of the steps, what an
//! interruption leaves behind and which recovery is not built yet.

use std::{
    fs,
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

use atoll_store::{
    BlobId, Storage, Store,
    edits::{self, EditBranch, EditHistory, EditKind, EditRow, EditState},
};
use atoll_types::{OperationId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Error, Result,
    edit::{Batch, Conflict, Revision},
};

/// Name of the running edit's folder in the world. Its presence means that
/// the world may hold a part of an edit.
pub const FOLDER: &str = "atoll-edit";

const HEADER: &str = "edit.json";
/// A record is a batch of at most 16 MiB plus one oversized item and the
/// fixed part of its changes.
const MAX_RECORD: u64 = 256 * 1024 * 1024;

/// Journal of one open branch.
pub struct Journal {
    store: Store,
    branch: EditBranch,
    head: BlobId,
    generation: u64,
    world: PathBuf,
    staging: PathBuf,
    history: EditHistory,
    /// Edits in this world that the index could not record.
    unrecorded: AtomicU64,
    // Preserve the last slice for a retry if the journal write itself failed.
    pending: Arc<Mutex<Option<PendingSlice>>>,
}

struct PendingSlice {
    path: PathBuf,
    offset: u64,
    bytes: Vec<u8>,
}

/// One byte per change in a running batch. Space is reserved and flushed
/// before the first tick. A zero is an unattempted change.
pub struct BatchWrites {
    file: Mutex<(fs::File, u64)>,
    path: PathBuf,
    pending: Arc<Mutex<Option<PendingSlice>>>,
}

const WRITTEN: u8 = 1;
const SKIPPED: u8 = 2;

impl BatchWrites {
    /// Record one tick in order, before a checkpoint can copy the world.
    pub fn advance(&self, results: &[bool]) -> io::Result<()> {
        let bytes: Vec<_> = results
            .iter()
            .map(|&ok| if ok { WRITTEN } else { SKIPPED })
            .collect();
        let mut cursor = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let (file, offset) = &mut *cursor;
        if let Err(error) = file.write_all(&bytes) {
            *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = Some(PendingSlice {
                path: self.path.clone(),
                offset: *offset,
                bytes,
            });
            return Err(error);
        }
        *offset += bytes.len() as u64;
        Ok(())
    }

    pub(crate) fn sync(&self) -> io::Result<()> {
        self.file
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .sync_data()
    }
}

/// A running edit.
#[derive(Debug)]
pub struct Entry {
    number: u64,
}

impl Entry {
    /// Number of the edit in its branch.
    pub fn number(&self) -> u64 {
        self.number
    }
}

/// Who edits, and what the index should remember about it.
pub struct Intent<'a> {
    /// Subject ID of the builder.
    pub actor: &'a str,
    /// New edit, undo or redo.
    pub kind: EditKind,
    /// Summary of the plan, without anything a person wrote.
    pub plan: Value,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    id: OperationId,
    number: u64,
    kind: EditKind,
}

/// An edit that a world holds a part of.
#[derive(Debug)]
pub struct Unfinished {
    header: Header,
    batches: u32,
}

impl Unfinished {
    /// Number of the edit in its branch.
    pub fn number(&self) -> u64 {
        self.header.number
    }

    /// Batches that may have been written.
    pub fn batches(&self) -> u32 {
        self.batches
    }
}

fn sync(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

impl Journal {
    /// Open the journal of a world. `staging` is a private directory on the
    /// same disk, outside the world: files appear in the world complete or
    /// not at all.
    pub fn new(
        store: Store,
        branch: EditBranch,
        head: BlobId,
        generation: u64,
        world: PathBuf,
        staging: PathBuf,
        history: EditHistory,
    ) -> Self {
        Self {
            store,
            branch,
            head,
            generation,
            world,
            staging,
            history,
            unrecorded: AtomicU64::new(0),
            pending: Arc::default(),
        }
    }

    fn folder(&self) -> PathBuf {
        self.world.join(FOLDER)
    }

    /// The state of the open world, for a new plan.
    pub fn revision(&self) -> Result<Revision> {
        let counter = self
            .store
            .read(|tx| edits::counter(tx, &self.branch, self.head))?;
        Ok(Revision {
            head: self.head.to_string(),
            counter: counter + self.unrecorded.load(Relaxed),
        })
    }

    /// Announce an edit of `total` batches. Afterwards the world is marked,
    /// but not changed. After an error it is not marked either.
    pub fn begin(&self, intent: Intent<'_>, total: u32) -> Result<Entry> {
        if self.is_marked()? {
            return Err(Error::Recovery);
        }
        let id = OperationId::generate();
        let row = EditRow {
            id,
            actor: intent.actor.to_owned(),
            at: Timestamp::now(),
            generation: self.generation,
            published: false,
            switched: None,
            kind: intent.kind,
            state: EditState::Started,
            plan: intent.plan,
            total,
            batches: Vec::new(),
            skipped: None,
            bytes: 0,
        };
        let number = self
            .store
            .write(|tx| edits::start(tx, &self.branch, self.head, &row))?;
        let header = Header {
            id,
            number,
            kind: intent.kind,
        };
        self.mark(header).inspect_err(|_| {
            // Nothing was written yet. A folder that stayed would make every
            // later edit wait for a recovery. What fails here is left to that.
            if self.is_marked().unwrap_or(false) {
                let _ = self.close()();
            }
            let _ = self.discard(number);
        })?;
        Ok(Entry { number })
    }

    fn mark(&self, header: Header) -> Result<()> {
        let Header { id, number, .. } = header;
        let staged = self.staging.join(id.to_string());
        fs::create_dir_all(&staged)?;
        self.publish(
            &serde_json::to_vec(&header).map_err(io::Error::from)?,
            &staged.join(HEADER),
        )?;
        fs::rename(&staged, self.folder())?;
        sync(&self.world)?;
        self.store.write(|tx| {
            edits::update(tx, &self.branch, number, |row| {
                row.state = EditState::Writing;
            })
        })?;
        Ok(())
    }

    /// Make a batch durable. Only then may its first block be written.
    pub fn record(&self, entry: &Entry, batch: &Batch) -> Result<Arc<BatchWrites>> {
        let mut bytes = batch.encode();
        let count = batch.changes.blocks.len() + batch.changes.displays.len();
        if (bytes.len() + count + 4) as u64 > MAX_RECORD {
            return Err(Error::Edit(crate::edit::EditError::TooMuchMemory {
                limit: MAX_RECORD,
            }));
        }
        let blob = self.store.blobs().put(&bytes)?;
        self.store.write(|tx| {
            edits::update(tx, &self.branch, entry.number, |row| {
                row.batches.push(blob);
                row.bytes += bytes.len() as u64;
            })
        })?;
        // History blobs retain their existing encoding. Only the running
        // journal needs the results of individual writes.
        let offset = bytes.len() as u64;
        bytes.resize(bytes.len() + count, 0);
        bytes.extend_from_slice(&(count as u32).to_le_bytes());
        let path = self.folder().join(format!("{}.batch", batch.number));
        self.publish(&bytes, &path)?;
        let mut file = fs::OpenOptions::new().write(true).open(&path)?;
        file.seek(SeekFrom::Start(offset))?;
        Ok(Arc::new(BatchWrites {
            file: Mutex::new((file, offset)),
            path,
            pending: self.pending.clone(),
        }))
    }

    fn publish(&self, bytes: &[u8], target: &Path) -> Result<()> {
        fs::create_dir_all(&self.staging)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.staging)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        file.persist(target).map_err(|error| error.error)?;
        if let Some(parent) = target.parent() {
            sync(parent)?;
        }
        Ok(())
    }

    /// The step that ends an edit, forwards or backwards: move its folder out
    /// of the world. Run it at a tick boundary, right after everything the
    /// edit wrote was saved. Until it has run, a recovery rolls the edit back.
    pub fn close(&self) -> impl FnOnce() -> io::Result<()> + Send + 'static + use<> {
        let (folder, world, staging) = (self.folder(), self.world.clone(), self.staging.clone());
        move || {
            fs::create_dir_all(&staging)?;
            // A unique name: an older one may not be deleted yet.
            let closed = staging.join(format!("closed-{}", OperationId::generate()));
            fs::rename(folder, closed)?;
            sync(&world)
        }
    }

    fn skipped_blob(&self, skipped: &[Conflict]) -> Result<Option<BlobId>> {
        if skipped.is_empty() {
            return Ok(None);
        }
        let bytes = serde_json::to_vec(skipped).map_err(io::Error::from)?;
        Ok(Some(self.store.blobs().put(&bytes)?))
    }

    /// Keep exclusions on the running row before closing the folder. If
    /// the process stops after close, settle can still finish the same edit.
    pub(crate) fn record_skipped(&self, entry: &Entry, skipped: &[Conflict]) -> Result<()> {
        if let Some(blob) = self.skipped_blob(skipped)? {
            self.store.write(|tx| {
                edits::update(tx, &self.branch, entry.number, |row| {
                    row.skipped = Some(blob)
                })
            })?;
        }
        Ok(())
    }

    /// Enter a closed edit into the history and raise the revision. An empty
    /// list keeps any exclusions already recorded on the running row. If that
    /// fails with [`Error::Unrecorded`], the revision rises all the same:
    /// plans from before the edit are stale.
    pub fn commit(&self, entry: &Entry, skipped: &[Conflict]) -> Result<Revision> {
        self.enter(entry, skipped).map_err(|error| {
            self.unrecorded.fetch_add(1, Relaxed);
            Error::Unrecorded(Box::new(error))
        })
    }

    fn enter(&self, entry: &Entry, skipped: &[Conflict]) -> Result<Revision> {
        let skipped = self.skipped_blob(skipped)?;
        let counter = self.store.write(|tx| {
            let counter = edits::commit(tx, &self.branch, self.head, entry.number, skipped)?;
            edits::prune(tx, &self.branch, self.history)?;
            Ok(counter)
        })?;
        self.sweep();
        Ok(Revision {
            head: self.head.to_string(),
            counter: counter + self.unrecorded.load(Relaxed),
        })
    }

    /// Note that an edit will be rolled back, so that a crash after its folder
    /// was closed cannot pass it off as complete.
    pub fn abandon(&self, number: u64) -> Result<()> {
        self.store.write(|tx| {
            edits::update(tx, &self.branch, number, |row| {
                row.state = EditState::Started;
            })
        })?;
        Ok(())
    }

    /// Forget an edit that did not happen or was rolled back completely.
    pub fn discard(&self, number: u64) -> Result<()> {
        self.store
            .write(|tx| edits::discard(tx, &self.branch, number))?;
        self.sweep();
        Ok(())
    }

    /// Delete leftovers outside the world. They mean nothing to anyone, so a
    /// failure only costs space until the next attempt.
    fn sweep(&self) {
        let _ = fs::remove_dir_all(&self.staging);
    }

    /// Whether this world may hold a part of an edit.
    pub fn is_marked(&self) -> Result<bool> {
        Ok(is_unfinished(&self.world)?)
    }

    /// Whether this world is close to the largest size that can be saved.
    pub fn is_nearly_full(&self) -> Result<bool> {
        Ok(atoll_world::nearly_full(&self.world)?)
    }

    /// The edit this world holds a part of, if any.
    pub fn unfinished(&self) -> Result<Option<Unfinished>> {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slice) = pending.as_ref() {
            let mut file = fs::OpenOptions::new().write(true).open(&slice.path)?;
            file.seek(SeekFrom::Start(slice.offset))?;
            file.write_all(&slice.bytes)?;
            file.sync_data()?;
            *pending = None;
        }
        drop(pending);
        let folder = self.folder();
        if !folder.try_exists()? {
            return Ok(None);
        }
        let header: Header = serde_json::from_slice(&read(&folder.join(HEADER), 4096)?)
            .map_err(|_| Error::Recovery)?;
        let mut batches = 0;
        while folder.join(format!("{batches}.batch")).try_exists()? {
            batches += 1;
        }
        // One file is the header. A gap means that a batch is missing.
        if fs::read_dir(&folder)?.count() != batches as usize + 1 {
            return Err(Error::Recovery);
        }
        Ok(Some(Unfinished { header, batches }))
    }

    /// Read only writes this edit completed, and report its skipped positions.
    pub fn batch(&self, number: u32) -> Result<(Batch, Vec<Conflict>)> {
        let bytes = read(&self.folder().join(format!("{number}.batch")), MAX_RECORD)?;
        let (data, count) = bytes.split_last_chunk::<4>().ok_or(Error::Recovery)?;
        let count = u32::from_le_bytes(*count) as usize;
        let (record, marks) = data.split_at(data.len().checked_sub(count).ok_or(Error::Recovery)?);
        let mut batch = Batch::decode(record)?;
        if batch.number != number
            || count != batch.changes.blocks.len() + batch.changes.displays.len()
            || marks.iter().any(|&v| v > SKIPPED)
            || marks.windows(2).any(|pair| pair[0] == 0 && pair[1] != 0)
        {
            return Err(Error::Recovery);
        }
        let mut skipped = Vec::new();
        let mut marks = marks.iter();
        let mut keep = |place| match marks.next() {
            Some(&WRITTEN) => true,
            Some(&SKIPPED) => {
                skipped.push(place);
                false
            }
            _ => false,
        };
        batch
            .changes
            .blocks
            .retain(|c| keep(Conflict::Block(c.pos)));
        batch
            .changes
            .displays
            .retain(|c| keep(Conflict::Display(c.display().id)));
        Ok((batch, skipped))
    }

    /// Bring the index in line with a world whose unfinished edit was rolled
    /// back and closed. The index can be ahead of the world: this may be an
    /// older copy of it.
    pub fn rolled_back(&self, edit: &Unfinished) -> Result<()> {
        let Header { number, kind, .. } = edit.header;
        self.store.write(|tx| {
            edits::discard(tx, &self.branch, number)?;
            match kind {
                EditKind::Edit => {}
                EditKind::Undo(of) => {
                    edits::update(tx, &self.branch, of, |row| row.state = EditState::Done)?;
                }
                EditKind::Redo(of) => {
                    edits::update(tx, &self.branch, of, |row| row.state = EditState::Undone)?;
                }
            }
            Ok(())
        })?;
        self.sweep();
        Ok(())
    }

    /// Bring the index in line with a world without a running edit when it is
    /// opened. An unfinished edit of this writer generation that was writing
    /// was closed, so it is complete. One that had not begun to write, or was
    /// being rolled back, is not in the world.
    ///
    /// Every session starts from the branch head in a new directory. What an
    /// older generation left unfinished, or finished without the mark of
    /// [`edits::publish`], was lost with its directory.
    pub fn settle(&self) -> Result<()> {
        self.store.write(|tx| {
            for (number, row) in edits::list(tx, &self.branch)? {
                match row.state {
                    EditState::Writing
                        if row.generation == self.generation
                            && row.batches.len() == row.total as usize =>
                    {
                        edits::commit(tx, &self.branch, self.head, number, None)?;
                    }
                    EditState::Started | EditState::Writing => {
                        edits::discard(tx, &self.branch, number)?;
                    }
                    EditState::Done | EditState::Undone => {}
                }
            }
            edits::drop_lost(tx, &self.branch, self.generation)?;
            Ok(())
        })?;
        self.sweep();
        Ok(())
    }

    /// History of the branch, oldest first.
    pub fn history(&self) -> Result<Vec<(u64, EditRow)>> {
        Ok(self.store.read(|tx| edits::list(tx, &self.branch))?)
    }

    /// One entry of the history with all its batches and what it skipped.
    pub fn load(&self, number: u64) -> Result<(EditRow, Vec<Batch>, Vec<Conflict>)> {
        let row = self
            .store
            .read(|tx| edits::get(tx, &self.branch, number))?
            .ok_or(Error::NoSuchEdit)?;
        let blobs = self.store.blobs();
        let batches = row
            .batches
            .iter()
            .map(|blob| Ok(Batch::decode(&blobs.get(*blob)?)?))
            .collect::<Result<Vec<_>>>()?;
        let pending = row.switched.and_then(|last| last.pending_skipped);
        let skipped = match pending.or(row.skipped) {
            None => Vec::new(),
            Some(blob) => serde_json::from_slice(&blobs.get(blob)?).map_err(|_| Error::Recovery)?,
        };
        Ok((row, batches, skipped))
    }
}

/// Whether a world holds a part of an edit and must not be published.
pub(crate) fn is_unfinished(world: &Path) -> io::Result<bool> {
    world.join(FOLDER).try_exists()
}

fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    if fs::symlink_metadata(path)?.len() > limit {
        return Err(Error::Recovery);
    }
    Ok(fs::read(path)?)
}
