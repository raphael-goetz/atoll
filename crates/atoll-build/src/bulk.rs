//! Bulk edits of a live build world: connects the pure edit core and the
//! journal to the engine. A world runs one of these at a time.

use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use atoll_pumpkin::{
    BlockWrite, BuildChunk, DisplayWrite, EditBatch, EditBlock, EditDisplay, EditOptions,
    EditSkipped, EditWriteError, RunningEngine, block_of_state, canonical_entity, import_display,
    same_block, state_from_name, turn_state,
};
use atoll_store::edits::EditRow;
use atoll_world::{DATA_VERSION, chunk::schematic::Schematic};
use tokio::{
    runtime::Handle,
    sync::{Mutex as AsyncMutex, OwnedMutexGuard},
    task::spawn_blocking,
};

use crate::{
    Access, Edit, Error, Result,
    apply::{self, Authority, Outcome, Progress, Recovered, Target},
    edit::{
        self, Bounds, Cell, Changes, Clipboard, Conflict, Display, DisplayChange, Extra, Limits,
        Mask, PhysicsPolicy, Plan, Pos, Prepared, Revision, Selection, States, Transform, View,
    },
    journal::Journal,
};

/// Time an edit may take from one tick of 50 ms.
const TICK_BUDGET: Duration = Duration::from_millis(8);

/// What the visits of one loaded world share. Holds no engine, so that it does
/// not keep the world alive.
pub(crate) struct Bulk {
    journal: Journal,
    limits: Limits,
    running: Arc<AsyncMutex<()>>,
    /// What repairs left alone, until an outcome tells somebody.
    repaired: Mutex<Vec<Conflict>>,
}

/// Places a log line names before it only counts them.
const LOGGED: usize = 100;

/// Keeps bulk edits of one world waiting.
pub(crate) type Pause = OwnedMutexGuard<()>;

impl Bulk {
    /// Wait for a running bulk edit and hold back the next one.
    pub(crate) async fn pause(&self) -> Pause {
        self.running.clone().lock_owned().await
    }

    /// [`Self::pause`], unless an edit runs.
    pub(crate) fn try_pause(&self) -> Option<Pause> {
        self.running.clone().try_lock_owned().ok()
    }

    pub(crate) fn new(journal: Journal, limits: Limits) -> Self {
        Self {
            journal,
            limits,
            running: Arc::default(),
            repaired: Mutex::default(),
        }
    }

    /// Bring index and world in line when a world is opened. Blocks: call it
    /// from a blocking worker, before the first visit.
    pub(crate) fn open(&self, engine: Arc<RunningEngine>) -> Result<Option<Recovered>> {
        apply::recover(&self.journal, &mut Live::new(engine, None))
    }

    /// Take back an edit whose own rollback failed. Costs nothing if there is
    /// none. Blocks, and expects that no bulk step runs.
    pub(crate) fn repair(&self, engine: Arc<RunningEngine>) -> Result<()> {
        if !self.journal.is_marked()? {
            return Ok(());
        }
        match apply::recover(&self.journal, &mut Live::new(engine, None)) {
            Ok(edit) => {
                if let Some(edit) = edit {
                    tracing::warn!(
                        edit = edit.number,
                        restored = edit.restored,
                        places = ?&edit.conflicts[..edit.conflicts.len().min(LOGGED)],
                        more = edit.conflicts.len().saturating_sub(LOGGED),
                        "took back an edit after its own rollback had failed"
                    );
                    self.repaired
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .extend(edit.conflicts);
                }
                Ok(())
            }
            Err(error) => {
                tracing::error!(%error, "an unfinished edit is still in the world");
                Err(Error::Recovery)
            }
        }
    }
}

#[cfg(test)]
impl Bulk {
    /// Write an edit but never close it, as if its rollback had failed.
    pub(crate) async fn leave_unfinished(
        self: &Arc<Self>,
        engine: Arc<RunningEngine>,
        prepared: Prepared,
    ) -> Result<()> {
        let bulk = self.clone();
        spawn_blocking(move || {
            let intent = crate::journal::Intent {
                actor: "builder",
                kind: atoll_store::edits::EditKind::Edit,
                plan: serde_json::Value::Null,
            };
            let mut live = Live::new(engine, None);
            live.hold(&prepared.preview().chunks, Authority::Recovery)?;
            let batches = edit::batches(prepared.changes);
            let entry = bulk.journal.begin(intent, batches.len() as u32)?;
            for batch in &batches {
                let writes = bulk.journal.record(&entry, batch)?;
                live.write(
                    &batch.changes,
                    PhysicsPolicy::Quiet,
                    Authority::Recovery,
                    Some(writes),
                )?;
            }
            Ok(())
        })
        .await?
    }
}

/// Who edits, and how far. Absent while the host recovers a world.
struct Session {
    access: Arc<Access>,
    progress: Arc<Progress>,
}

/// The engine as the edit core sees it. Dropping it releases every chunk.
struct Live {
    engine: Arc<RunningEngine>,
    session: Option<Session>,
    held: HashMap<[i32; 2], BuildChunk>,
    handle: Handle,
}

impl Live {
    /// Needs a Tokio context, which blocking workers have.
    fn new(engine: Arc<RunningEngine>, session: Option<Session>) -> Self {
        Self {
            engine,
            session,
            held: HashMap::new(),
            handle: Handle::current(),
        }
    }
}

fn cell(block: EditBlock) -> Cell {
    let EditBlock {
        state,
        entity,
        custom,
    } = block;
    Cell::new(state, Extra { entity, custom })
}

fn block(cell: &Cell) -> EditBlock {
    let extra = cell.extra.as_deref();
    EditBlock {
        state: cell.state,
        entity: extra.and_then(|extra| extra.entity.clone()),
        custom: extra.and_then(|extra| extra.custom.clone()),
    }
}

fn display(display: EditDisplay) -> Display {
    Display {
        id: display.id,
        position: display.position,
        yaw: display.rotation[0],
        pitch: display.rotation[1],
        data: Arc::from(display.nbt),
        mirrors: display.untransformed,
        stacked: display.stacked,
    }
}

fn engine_display(display: &Display) -> EditDisplay {
    EditDisplay {
        id: display.id,
        position: display.position,
        rotation: [display.yaw, display.pitch],
        nbt: display.data.to_vec(),
        untransformed: display.mirrors,
        stacked: display.stacked,
    }
}

impl View for Live {
    fn cell(&self, pos: Pos) -> Option<Cell> {
        self.engine.edit_block(pos).map(cell)
    }

    fn displays(&self, area: &Selection) -> Vec<Display> {
        self.engine
            .edit_displays(area.min(), area.max())
            .into_iter()
            .map(display)
            .collect()
    }

    fn same(&self, now: &Cell, recorded: &Cell) -> bool {
        now == recorded || same_block(&block(now), &block(recorded))
    }
}

/// The world as a copy sees it. A copy holds no pieces of furniture, so it must
/// not hold the barriers that make them solid either.
struct WithoutFurniture<'a> {
    live: &'a Live,
    cells: HashSet<Pos>,
}

impl View for WithoutFurniture<'_> {
    fn cell(&self, pos: Pos) -> Option<Cell> {
        let cell = self.live.cell(pos)?;
        if self.cells.contains(&pos) {
            Some(Cell::new(0, Extra::default()))
        } else {
            Some(cell)
        }
    }

    fn displays(&self, area: &Selection) -> Vec<Display> {
        self.live.displays(area)
    }
}

impl States for Live {
    fn block(&self, state: u16) -> Option<u16> {
        block_of_state(state)
    }

    fn oriented(&self, state: u16, transform: Transform) -> Option<u16> {
        turn_state(state, transform.is_mirrored(), transform.turns())
    }

    fn canonical(&self, state: u16, extra: &Extra) -> Option<Extra> {
        if extra.custom.is_some() {
            // The block runtime writes the carrier without a block entity.
            return extra.entity.is_none().then(|| extra.clone());
        }
        Some(Extra {
            entity: canonical_entity(state, extra.entity.as_deref())?,
            custom: None,
        })
    }

    fn canonical_display(&self, source: &Display) -> Option<Display> {
        self.engine
            .canonical_display(&engine_display(source))
            .map(display)
    }
}

impl Target for Live {
    fn permits(&self, changes: &Changes) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        let access = &session.access;
        // Nearly everybody may build everywhere, so ask for the world first.
        access.edit().is_ok()
            && (access.grant.editor()
                || changes
                    .blocks
                    .iter()
                    .map(|change| change.pos)
                    .chain(changes.displays.iter().map(|change| {
                        let position = change.display().position;
                        position.map(|n| n.floor() as i32)
                    }))
                    .all(|pos| access.reaches(pos, pos)))
    }

    fn hold(&mut self, chunks: &[[i32; 2]], authority: Authority) -> Result<()> {
        self.held.retain(|chunk, _| chunks.contains(chunk));
        for &[x, z] in chunks {
            if authority == Authority::Builder
                && let Some(session) = &self.session
                && session.progress.is_cancelled()
            {
                return Err(Error::Cancelled);
            }
            if !self.held.contains_key(&[x, z]) {
                // Any height inside the world names the whole column.
                let position = [x << 4, 0, z << 4];
                let chunk = self
                    .handle
                    .block_on(self.engine.hold_build_chunk(position))?;
                // Without a player nearby the engine leaves saved displays on
                // disk, where no edit could see them.
                self.handle
                    .block_on(self.engine.load_edit_displays([x, z]))?;
                self.held.insert([x, z], chunk);
            }
        }
        Ok(())
    }

    fn write(
        &mut self,
        changes: &Changes,
        physics: PhysicsPolicy,
        authority: Authority,
        writes: Option<Arc<crate::journal::BatchWrites>>,
    ) -> Result<Vec<Conflict>> {
        let batch = EditBatch {
            blocks: changes
                .blocks
                .iter()
                .map(|change| BlockWrite {
                    position: change.pos,
                    old: block(&change.old),
                    new: block(&change.new),
                })
                .collect(),
            displays: changes
                .displays
                .iter()
                .map(|change| match change {
                    DisplayChange::Added(display) => DisplayWrite::Add(engine_display(display)),
                    DisplayChange::Removed(display) => {
                        DisplayWrite::Remove(engine_display(display))
                    }
                })
                .collect(),
        };
        let progress = self
            .session
            .as_ref()
            .filter(|_| authority == Authority::Builder)
            .map(|session| session.progress.clone());
        let mut options = EditOptions {
            budget: TICK_BUDGET,
            neighbors: physics == PhysicsPolicy::Neighbors,
            allowed: Arc::new(|| true),
            written: Arc::new(move |results| {
                if let Some(writes) = &writes {
                    writes.advance(results)?;
                }
                if let Some(progress) = &progress {
                    progress.advance(results.len() as u64);
                }
                Ok(())
            }),
        };
        let mut cancelled = None;
        if authority == Authority::Builder {
            let session = self.session.as_ref().ok_or(Error::Forbidden)?;
            let (access, progress) = (session.access.clone(), session.progress.clone());
            // Asked in the tick itself, right before each slice.
            options.allowed = Arc::new(move || !progress.is_cancelled() && access.edit().is_ok());
            cancelled = Some(session.progress.clone());
        }
        let EditSkipped { blocks, displays } = self
            .handle
            .block_on(self.engine.write_edit(Arc::new(batch), options))
            .map_err(|error| match error {
                EditWriteError::Denied if cancelled.as_ref().is_some_and(|p| p.is_cancelled()) => {
                    Error::Cancelled
                }
                EditWriteError::Denied => Error::Forbidden,
                EditWriteError::Engine(error) => error.into(),
            })?;
        Ok(blocks
            .into_iter()
            .map(Conflict::Block)
            .chain(displays.into_iter().map(Conflict::Display))
            .collect())
    }

    fn save_then(
        &mut self,
        step: Box<dyn FnOnce() -> io::Result<()> + Send + 'static>,
    ) -> Result<()> {
        Ok(self.handle.block_on(self.engine.save_edit(step))?)
    }
}

/// Whether the builder may change everything in a volume. One block of it in
/// a region that bars them refuses the whole volume, so that nothing of the
/// edit is written.
fn permits(access: &Access, area: &Selection) -> bool {
    access.edit().is_ok() && access.reaches(area.min(), area.max())
}

impl Edit {
    /// Run a step on a blocking worker while no other bulk step runs, after
    /// taking back what a failed one left. It goes on to its end if the
    /// caller stops waiting, unless `progress` is cancelled.
    async fn exclusive<T: Send + 'static>(
        &self,
        progress: Arc<Progress>,
        step: impl FnOnce(&Bulk, &mut Live, &Access) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let running = self.bulk.running.clone().lock_owned().await;
        let (engine, access, bulk) = (self.engine.clone(), self.access.clone(), self.bulk.clone());
        spawn_blocking(move || {
            let _running = running;
            access.edit()?;
            bulk.repair(engine.clone())?;
            let session = Session {
                access: access.clone(),
                progress,
            };
            step(&bulk, &mut Live::new(engine, Some(session)), &access)
        })
        .await?
    }

    /// Run a step that writes. Its outcome also names what repairs left alone
    /// since the last one.
    async fn writing(
        &self,
        progress: Arc<Progress>,
        step: impl FnOnce(&Bulk, &mut Live, &Access) -> Result<Outcome> + Send + 'static,
    ) -> Result<Outcome> {
        self.exclusive(progress, move |bulk, live, access| {
            let mut outcome = step(bulk, live, access)?;
            let mut repaired = bulk.repaired.lock().unwrap_or_else(PoisonError::into_inner);
            outcome.repaired = std::mem::take(&mut *repaired);
            Ok(outcome)
        })
        .await
    }

    /// The state of the world that a new [`Plan`] starts from.
    pub async fn revision(&self) -> Result<Revision> {
        self.access.edit()?;
        let bulk = self.bulk.clone();
        spawn_blocking(move || bulk.journal.revision()).await?
    }

    /// Check a plan and compute what it would change. Writes nothing. The
    /// result can be applied as long as no other bulk edit came first.
    /// Cancelling `progress` stops it while chunks load.
    pub async fn prepare(&self, plan: Plan, progress: Arc<Progress>) -> Result<Prepared> {
        self.exclusive(progress, move |bulk, live, access| {
            if bulk.journal.is_nearly_full()? {
                return Err(Error::WorldFull);
            }
            let current = bulk.journal.revision()?;
            let bounds = Bounds::default();
            // Load nothing before the limits and the permission are checked.
            let area = plan.check(&current, bulk.limits, bounds, |area| permits(access, area))?;
            live.hold(&area.chunks().collect::<Vec<_>>(), Authority::Builder)?;
            let live = &*live;
            Ok(
                plan.prepare(live, live, &current, bulk.limits, bounds, |area| {
                    permits(access, area)
                })?,
            )
        })
        .await
    }

    /// Write a prepared edit and enter it into the builder's history. Follow
    /// or cancel it through `progress`; pass a new one for every edit.
    pub async fn apply(&self, prepared: Prepared, progress: Arc<Progress>) -> Result<Outcome> {
        self.writing(progress.clone(), move |bulk, live, access| {
            live.hold(&prepared.preview().chunks, Authority::Builder)?;
            apply::apply(
                &bulk.journal,
                live,
                &access.principal.id,
                prepared,
                &progress,
            )
        })
        .await
    }

    /// Undo one of the builder's own edits, by its number in the history.
    pub async fn undo(&self, number: u64, progress: Arc<Progress>) -> Result<Outcome> {
        self.writing(progress.clone(), move |bulk, live, access| {
            apply::undo(&bulk.journal, live, &access.principal.id, number, &progress)
        })
        .await
    }

    /// Repeat one of the builder's own edits that was undone.
    pub async fn redo(&self, number: u64, progress: Arc<Progress>) -> Result<Outcome> {
        self.writing(progress.clone(), move |bulk, live, access| {
            apply::redo(&bulk.journal, live, &access.principal.id, number, &progress)
        })
        .await
    }

    /// The builder's own finished edits on this branch, oldest first.
    pub async fn history(&self) -> Result<Vec<(u64, EditRow)>> {
        self.access.edit()?;
        let (bulk, access) = (self.bulk.clone(), self.access.clone());
        spawn_blocking(move || {
            use atoll_store::edits::EditState::{Done, Undone};
            let mut rows = bulk.journal.history()?;
            rows.retain(|(_, row)| {
                row.actor == access.principal.id && matches!(row.state, Done | Undone)
            });
            Ok(rows)
        })
        .await?
    }

    /// Copy the selected blocks that match the mask, and the displays in the
    /// selection. `origin` is the block that a paste puts at its own origin.
    /// Cancelling `progress` stops it while chunks load.
    pub async fn copy(
        &self,
        selection: Selection,
        mask: Mask,
        origin: Pos,
        progress: Arc<Progress>,
    ) -> Result<Clipboard> {
        self.exclusive(progress, move |bulk, live, _| {
            // The same limits as an edit of this size, before loading.
            let (limit, chunks) = (bulk.limits.chunks, selection.chunk_count());
            if chunks > limit {
                return Err(edit::EditError::TooManyChunks { chunks, limit }.into());
            }
            if selection.volume() > bulk.limits.blocks {
                return Err(edit::EditError::TooManyBlocks {
                    limit: bulk.limits.blocks,
                }
                .into());
            }
            live.hold(&selection.chunks().collect::<Vec<_>>(), Authority::Builder)?;
            let live = &*live;
            let memory = bulk.limits.memory;
            let pieces = live.engine.placed_furniture();
            let view = WithoutFurniture {
                live,
                cells: pieces.into_iter().flat_map(|piece| piece.cells).collect(),
            };
            Ok(edit::copy(&view, live, &selection, &mask, origin, memory)?)
        })
        .await
    }

    /// Read a schematic into a clipboard for [`edit::Operation::Paste`]. What
    /// it leaves out is in [`Clipboard::omitted`], and from there in the
    /// preview and the outcome of the paste.
    pub async fn read_schematic(&self, schematic: Schematic) -> Result<Clipboard> {
        self.access.edit()?;
        spawn_blocking(move || {
            Ok(edit::clipboard_from_schematic(
                &schematic,
                DATA_VERSION,
                &state_from_name,
                &import_display,
            )?)
        })
        .await?
    }
}
