//! Bulk edits of a live build world: connects the pure edit core and the
//! journal to the engine. A world runs one of these at a time.

use std::{collections::HashMap, io, sync::Arc, time::Duration};

use atoll_pumpkin::{
    BlockWrite, BuildChunk, DisplayWrite, EditBatch, EditBlock, EditDisplay, EditOptions,
    EditWriteError, RunningEngine, block_of_state, canonical_entity, state_from_name, turn_state,
};
use atoll_store::edits::EditRow;
use atoll_world::chunk::schematic::Schematic;
use tokio::{runtime::Handle, sync::Mutex as AsyncMutex, task::spawn_blocking};

use crate::{
    Access, Edit, Error, Result,
    apply::{self, Authority, Outcome, Progress, Recovered, Target},
    edit::{
        self, Bounds, Cell, Changes, Clipboard, Display, DisplayChange, Extra, Limits, Mask,
        PhysicsPolicy, Plan, Pos, Prepared, Revision, Selection, States, Transform, View,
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
}

impl Bulk {
    pub(crate) fn new(journal: Journal, limits: Limits) -> Self {
        Self {
            journal,
            limits,
            running: Arc::default(),
        }
    }

    /// Take back what a crash left in the world. Blocks: call it from a
    /// blocking worker, before the first visit.
    pub(crate) fn recover(&self, engine: Arc<RunningEngine>) -> Result<Option<Recovered>> {
        apply::recover(&self.journal, &mut Live::new(engine, None))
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
    }
}

fn engine_display(display: &Display) -> EditDisplay {
    EditDisplay {
        id: display.id,
        position: display.position,
        rotation: [display.yaw, display.pitch],
        nbt: display.data.to_vec(),
        untransformed: display.mirrors,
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
    fn hold(&mut self, chunks: &[[i32; 2]]) -> Result<()> {
        self.held.retain(|chunk, _| chunks.contains(chunk));
        for &[x, z] in chunks {
            if !self.held.contains_key(&[x, z]) {
                // Any height inside the world names the whole column.
                let position = [x << 4, 0, z << 4];
                let chunk = self
                    .handle
                    .block_on(self.engine.hold_build_chunk(position))?;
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
    ) -> Result<Vec<Pos>> {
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
                    DisplayChange::Removed(display) => DisplayWrite::Remove(display.id),
                })
                .collect(),
        };
        let mut options = EditOptions {
            budget: TICK_BUDGET,
            neighbors: physics == PhysicsPolicy::Neighbors,
            allowed: Arc::new(|| true),
            written: Arc::new(|_| {}),
        };
        let mut cancelled = None;
        if authority == Authority::Builder {
            let session = self.session.as_ref().ok_or(Error::Forbidden)?;
            let (access, progress) = (session.access.clone(), session.progress.clone());
            // Asked in the tick itself, right before each slice.
            options.allowed = Arc::new(move || !progress.is_cancelled() && access.edit().is_ok());
            let progress = session.progress.clone();
            options.written = Arc::new(move |changes| progress.advance(changes));
            cancelled = Some(session.progress.clone());
        }
        self.handle
            .block_on(self.engine.write_edit(Arc::new(batch), options))
            .map_err(|error| match error {
                EditWriteError::Denied if cancelled.as_ref().is_some_and(|p| p.is_cancelled()) => {
                    Error::Cancelled
                }
                EditWriteError::Denied => Error::Forbidden,
                EditWriteError::Engine(error) => error.into(),
            })
    }

    fn save_then(
        &mut self,
        step: Box<dyn FnOnce() -> io::Result<()> + Send + 'static>,
    ) -> Result<()> {
        Ok(self.handle.block_on(self.engine.save_edit(step))?)
    }
}

/// Whether the builder may change everything in a volume. The one place to
/// ask per region later: today a build session belongs to editors of the
/// whole map, and everybody else is a visitor.
fn permits(access: &Access, _area: &Selection) -> bool {
    access.edit().is_ok()
}

impl Edit {
    /// Run a step on a blocking worker while no other bulk step runs. It goes
    /// on to its end if the caller stops waiting.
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
            let session = Session {
                access: access.clone(),
                progress,
            };
            step(&bulk, &mut Live::new(engine, Some(session)), &access)
        })
        .await?
    }

    /// The state of the world that a new [`Plan`] starts from.
    pub async fn revision(&self) -> Result<Revision> {
        self.access.edit()?;
        let bulk = self.bulk.clone();
        spawn_blocking(move || bulk.journal.revision()).await?
    }

    /// Check a plan and compute what it would change. Writes nothing. The
    /// result can be applied as long as no other bulk edit came first.
    pub async fn prepare(&self, plan: Plan) -> Result<Prepared> {
        self.exclusive(Arc::default(), move |bulk, live, access| {
            let current = bulk.journal.revision()?;
            let bounds = Bounds::default();
            // Load nothing before the limits and the permission are checked.
            let area = plan.check(&current, bulk.limits, bounds, |area| permits(access, area))?;
            live.hold(&area.chunks().collect::<Vec<_>>())?;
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
        self.exclusive(progress.clone(), move |bulk, live, access| {
            live.hold(&prepared.preview().chunks)?;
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
        self.exclusive(progress.clone(), move |bulk, live, access| {
            apply::undo(&bulk.journal, live, &access.principal.id, number, &progress)
        })
        .await
    }

    /// Repeat one of the builder's own edits that was undone.
    pub async fn redo(&self, number: u64, progress: Arc<Progress>) -> Result<Outcome> {
        self.exclusive(progress.clone(), move |bulk, live, access| {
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
    pub async fn copy(&self, selection: Selection, mask: Mask, origin: Pos) -> Result<Clipboard> {
        self.exclusive(Arc::default(), move |bulk, live, _| {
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
            live.hold(&selection.chunks().collect::<Vec<_>>())?;
            let live = &*live;
            let memory = bulk.limits.memory;
            Ok(edit::copy(live, live, &selection, &mask, origin, memory)?)
        })
        .await
    }

    /// Read a schematic into a clipboard for [`edit::Operation::Paste`]. Also
    /// returns the identifiers of entities that are left out.
    pub async fn read_schematic(&self, schematic: Schematic) -> Result<(Clipboard, Vec<String>)> {
        self.access.edit()?;
        spawn_blocking(move || {
            Ok(edit::clipboard_from_schematic(
                &schematic,
                &state_from_name,
            )?)
        })
        .await?
    }
}

#[cfg(test)]
impl Bulk {
    pub(crate) fn journal(&self) -> &Journal {
        &self.journal
    }
}
