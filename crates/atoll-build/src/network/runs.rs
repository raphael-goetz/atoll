//! Edits that were checked, wait for their start, run or have ended. Commands
//! in the game and the operations of the API share them.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use atoll_ops::{
    Principal,
    build::{
        Area, BuildAction, BuildEdit, BuildHost, Effect, ExportedArea, HistoryEntry, LostSession,
        Placement, PreparedRun, ProjectRef, RunState,
    },
};
use atoll_pumpkin::{export_display, state_from_name, state_name};
use atoll_store::{
    Storage,
    edits::{self, EditRow, EditState},
};
use atoll_types::{ApiError, ErrorCode, OperationId};
use atoll_world::{DATA_VERSION, MapStore, chunk::schematic::Schematic};
use tokio::{runtime::Handle, task::spawn_blocking};

use super::{BuildNetwork, Key, api_error, locked, sentence};
use crate::{
    Edit, Error,
    apply::{Outcome, Progress},
    edit::{
        Clipboard, Conflict, EditError, Limits, Mask, Omitted, Operation, Pattern, PhysicsPolicy,
        Plan, Prepared, Revision, Selection, Transform, schematic_from_clipboard,
    },
    syntax,
};

/// How long a checked edit waits for its start. Its world stays open.
const WAITING: Duration = Duration::from_secs(60);
/// How long the result of a run can be read.
const REMEMBERED: Duration = Duration::from_secs(600);
/// Worlds that may be open only because of one account's plans, exports and
/// edits that have not started. Without this, one account could take every
/// place of the host.
const PLANNED: usize = 2;
/// Admitted edits of one caller that have not started. They hold every changed
/// block, so a further one is refused. One that is admitted has an audit
/// record or gets it at this moment, so none of them may make room.
const PER_CALLER: usize = 2;

/// What a run will write.
enum Step {
    Apply(Box<Prepared>),
    Undo(u64),
    Redo(u64),
}

enum Phase {
    Waiting(Edit, Step),
    Running,
    Over(RunState),
}

pub(super) struct Run {
    /// Scope and account of the caller. Nobody else learns that it exists.
    caller: (String, String),
    /// The project it may have opened, if its caller is not inside.
    remote: Option<Key>,
    phase: Phase,
    progress: Arc<Progress>,
    /// When it was prepared, or when it ended.
    at: Instant,
}

/// An operation on a selection, before the world is asked.
pub(super) struct Wanted {
    pub(super) selection: Selection,
    pub(super) mask: Mask,
    pub(super) operation: Operation,
    pub(super) seed: u64,
}

fn owner(caller: &Principal) -> (String, String) {
    (caller.scope.clone(), caller.id.clone())
}

fn stopping() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "This network is stopping and takes no more edits",
    )
}

fn unknown_run() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "There is no such edit any more")
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What an edit leaves out or alone, for the person who asked for it.
pub(super) fn notes(omitted: &Omitted, left: &[Conflict]) -> Vec<String> {
    let mut notes = Vec::new();
    let mut note = |n: usize, one: &str, many: &str| {
        if n > 0 {
            notes.push(plural(n as u64, one, many));
        }
    };
    note(
        left.len(),
        "display stays, because it carries or rides something",
        "displays stay, because they carry or ride something",
    );
    note(
        omitted.stacked.len(),
        "display was not copied, because it carries or rides something",
        "displays were not copied, because they carry or ride something",
    );
    note(
        omitted.entities.len(),
        "entity of the schematic is no display and is left out",
        "entities of the schematic are no displays and are left out",
    );
    note(
        omitted.block_entities as usize,
        "block loses its contents, because the file is for another game version",
        "blocks lose their contents, because the file is for another game version",
    );
    note(
        omitted.operator_blocks as usize,
        "command or structure block comes empty",
        "command or structure blocks come empty",
    );
    note(
        omitted.spawners as usize,
        "spawner keeps only the kind of its mobs",
        "spawners keep only the kinds of their mobs",
    );
    note(
        omitted.displays as usize,
        "display cannot be read and is left out",
        "displays cannot be read and are left out",
    );
    if let Some(version) = omitted.data_version {
        notes.push(format!(
            "The file has data version {version}, not {DATA_VERSION}"
        ));
    }
    notes
}

fn count(row: &EditRow, name: &str) -> u64 {
    row.plan
        .get(name)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default()
}

fn revision_text(revision: &Revision) -> String {
    format!("{}:{}", revision.head, revision.counter)
}

impl Edit {
    /// Check a wish against the world as it is, or as it was at `base`.
    pub(super) async fn checked(
        &self,
        wanted: Wanted,
        base: Option<Revision>,
        progress: Arc<Progress>,
    ) -> Result<Prepared, Error> {
        let base = match base {
            Some(base) => base,
            None => self.revision().await?,
        };
        let plan = Plan {
            base,
            selection: wanted.selection,
            mask: wanted.mask,
            operation: wanted.operation,
            seed: wanted.seed,
            physics: PhysicsPolicy::Quiet,
            limits: Limits::default(),
        };
        self.prepare(plan, progress).await
    }

    /// Read a file of the asset library.
    pub(super) async fn load_file(&self, bytes: Arc<Vec<u8>>) -> Result<Clipboard, Error> {
        let schematic = spawn_blocking(move || {
            Schematic::import(&bytes, |name| state_from_name(name).is_some())
                .map_err(|error| EditError::Schematic(error.to_string()))
        })
        .await??;
        self.read_schematic(schematic).await
    }
}

fn selection(area: Area) -> Selection {
    Selection::new(area.from, area.to)
}

fn turned(placement: Placement) -> Result<Transform, ApiError> {
    if placement.turns > 3 {
        return Err(invalid("turns must be from 0 to 3"));
    }
    let mut transform = Transform::IDENTITY;
    if placement.mirror {
        transform = transform.mirrored_x();
    }
    Ok(transform.turned(i32::from(placement.turns)))
}

fn pattern(text: &str) -> Result<Pattern, ApiError> {
    syntax::pattern(text).map_err(|error| invalid(format!("pattern, {error}")))
}

fn mask(text: Option<&String>) -> Result<Mask, ApiError> {
    text.map_or(Ok(Mask::Any), |text| {
        syntax::mask(text).map_err(|error| invalid(format!("mask, {error}")))
    })
}

fn paste(clipboard: Clipboard, to: [i32; 3], placement: Placement) -> Result<Wanted, ApiError> {
    Ok(Wanted {
        // A paste brings its own area.
        selection: Selection::new(to, to),
        mask: Mask::Any,
        operation: Operation::Paste {
            clipboard: Arc::new(clipboard),
            origin: to,
            transform: turned(placement)?,
            air: !placement.skip_air,
        },
        seed: 0,
    })
}

async fn check_edit(
    edit: &Edit,
    action: BuildEdit,
    file: Option<Arc<Vec<u8>>>,
    seed: u64,
) -> Result<Prepared, ApiError> {
    let progress = Arc::<Progress>::default();
    let write = |area, mask, operation| Wanted {
        selection: selection(area),
        mask,
        operation,
        seed,
    };
    let mut base = None;
    let wanted = match action {
        BuildEdit::Fill {
            area,
            pattern: to,
            mask: only,
        } => write(area, mask(only.as_ref())?, Operation::Fill(pattern(&to)?)),
        BuildEdit::Outline {
            area,
            pattern: to,
            mask: only,
        } => write(
            area,
            mask(only.as_ref())?,
            Operation::Outline(pattern(&to)?),
        ),
        BuildEdit::Hollow {
            area,
            walls,
            pattern: to,
        } => {
            if walls == 0 {
                return Err(invalid("walls must be at least 1"));
            }
            let inside = to.map_or(Ok(Pattern::air()), |to| pattern(&to))?;
            write(area, Mask::Any, Operation::Hollow { walls, inside })
        }
        BuildEdit::Clear { area } => write(area, Mask::Any, Operation::Clear),
        BuildEdit::Copy {
            area,
            to,
            placement,
        } => {
            // Turned first: a mistake there costs no reading.
            turned(placement)?;
            base = Some(edit.revision().await.map_err(api_error)?);
            let copied = edit
                .copy(selection(area), Mask::Any, area.from, progress.clone())
                .await
                .map_err(api_error)?;
            paste(copied, to, placement)?
        }
        BuildEdit::Schematic { to, placement, .. } => {
            turned(placement)?;
            let bytes = file.ok_or_else(|| invalid("The schematic is missing"))?;
            let clipboard = edit.load_file(bytes).await.map_err(api_error)?;
            paste(clipboard, to, placement)?
        }
    };
    edit.checked(wanted, base, progress)
        .await
        .map_err(api_error)
}

impl BuildNetwork {
    /// Keep a checked edit until somebody starts it.
    pub(super) fn wait(
        &self,
        caller: &Principal,
        edit: Edit,
        step: Prepared,
        progress: Arc<Progress>,
    ) -> Result<OperationId, ApiError> {
        self.keep(caller, None, edit, Step::Apply(Box::new(step)), progress)
    }

    fn keep(
        &self,
        caller: &Principal,
        remote: Option<Key>,
        edit: Edit,
        step: Step,
        progress: Arc<Progress>,
    ) -> Result<OperationId, ApiError> {
        let run = OperationId::generate();
        let caller = owner(caller);
        let mut runs = locked(&self.runs);
        // Under this lock, so that a host that stops finds every run.
        if self.is_stopping() {
            return Err(stopping());
        }
        let waiting = runs
            .values()
            .filter(|run| run.caller == caller && matches!(run.phase, Phase::Waiting(..)))
            .count();
        if waiting >= PER_CALLER {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                format!(
                    "{waiting} of your edits wait for their start or for /build confirm. Try again when one has started"
                ),
            ));
        }
        runs.insert(
            run,
            Run {
                caller,
                remote,
                phase: Phase::Waiting(edit, step),
                progress,
                at: Instant::now(),
            },
        );
        Ok(run)
    }

    /// Start a waiting run on a task of its own. Repeating it does nothing.
    pub(super) fn start(&self, id: OperationId) {
        let Some(host) = self.own.upgrade() else {
            return;
        };
        let (edit, step, progress, remote) = {
            let mut runs = locked(&self.runs);
            let Some(run) = runs.get_mut(&id) else {
                return;
            };
            match std::mem::replace(&mut run.phase, Phase::Running) {
                Phase::Waiting(edit, step) => (edit, step, run.progress.clone(), run.remote.take()),
                phase => {
                    run.phase = phase;
                    return;
                }
            }
        };
        if let Some(key) = remote {
            self.in_use(&key);
        }
        tokio::spawn(async move {
            let result = match step {
                Step::Apply(prepared) => edit.apply(*prepared, progress).await,
                Step::Undo(number) => edit.undo(number, progress).await,
                Step::Redo(number) => edit.redo(number, progress).await,
            };
            let state = match result {
                Ok(outcome) => done(&outcome),
                Err(Error::Cancelled) => RunState::Cancelled,
                Err(Error::RolledBack { cause, conflicts })
                    if matches!(*cause, Error::Cancelled) =>
                {
                    let places = plural(conflicts.len() as u64, "place", "places");
                    RunState::Failed {
                        reason: format!("Cancelled, but {places} had changed meanwhile and stay"),
                    }
                }
                Err(error) => RunState::Failed {
                    reason: api_error(error).message,
                },
            };
            drop(edit);
            if let Some(run) = locked(&host.runs).get_mut(&id) {
                run.phase = Phase::Over(state);
                run.at = Instant::now();
            }
        });
    }

    /// Start a run and wait for its end. For a player's own commands.
    pub(super) async fn finish(&self, id: OperationId) -> Option<RunState> {
        self.start(id);
        loop {
            {
                let runs = locked(&self.runs);
                if let Phase::Over(state) = &runs.get(&id)?.phase {
                    return Some(state.clone());
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Stop a run, or forget it if it has not started.
    pub(super) fn stop(&self, id: OperationId) {
        if let Some(run) = locked(&self.runs).get_mut(&id) {
            run.progress.cancel();
            if matches!(run.phase, Phase::Waiting(..)) {
                run.phase = Phase::Over(RunState::Cancelled);
                run.at = Instant::now();
            }
        }
    }

    pub(super) fn cancel_all(&self) {
        for run in locked(&self.runs).values() {
            run.progress.cancel();
        }
    }

    pub(super) fn forget_waiting(&self) {
        locked(&self.runs).retain(|_, run| !matches!(run.phase, Phase::Waiting(..)));
    }

    pub(super) fn expire(&self) {
        locked(&self.runs).retain(|_, run| match run.phase {
            Phase::Waiting(..) => run.at.elapsed() < WAITING,
            Phase::Running => true,
            Phase::Over(_) => run.at.elapsed() < REMEMBERED,
        });
    }

    fn state(&self, caller: &Principal, id: OperationId) -> Result<RunState, ApiError> {
        let runs = locked(&self.runs);
        let run = runs
            .get(&id)
            .filter(|run| run.caller == owner(caller))
            .ok_or_else(unknown_run)?;
        Ok(match &run.phase {
            Phase::Waiting(..) => RunState::Waiting,
            Phase::Running => {
                let (done, total) = run.progress.get();
                RunState::Running { done, total }
            }
            Phase::Over(state) => state.clone(),
        })
    }

    /// Open a project for a caller who is not in it. Until an edit starts or
    /// somebody enters, the world counts as opened by a plan: an apply gets
    /// here before anybody has looked at its plan. Blocks.
    fn enter(&self, caller: &Principal, project: &ProjectRef) -> Result<Edit, ApiError> {
        if self.is_stopping() {
            return Err(stopping());
        }
        let key = Key {
            scope: caller.scope.clone(),
            project: project.clone(),
        };
        let world = self.project(caller, project).map_err(api_error)?;
        // Asked before the world opens, because that claims the branch.
        if !self.builds(caller, project).map_err(api_error)? {
            return Err(api_error(Error::Forbidden));
        }
        let handle = Handle::current();
        let seen = world.failed_loads();
        let opens = !handle.block_on(world.is_open());
        if opens {
            self.plan(caller, &key)?;
        }
        let edit = handle.block_on(world.edit_after(caller.clone(), seen));
        if opens && !handle.block_on(world.is_open()) {
            self.in_use(&key);
        }
        edit.map_err(api_error)
    }

    /// Note that a plan, an export or an edit that has not started is about to
    /// open a world, or refuse it.
    fn plan(&self, caller: &Principal, key: &Key) -> Result<(), ApiError> {
        let caller = owner(caller);
        let mut projects = locked(&self.projects);
        let open = projects
            .iter()
            .filter(|(known, entry)| *known != key && entry.planned.as_ref() == Some(&caller))
            .count();
        if open >= PLANNED {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                format!(
                    "{open} projects are open only because of your plans, exports and edits that have not started. Start one of those edits, or try again in about a minute"
                ),
            ));
        }
        if let Some(entry) = projects.get_mut(key) {
            entry.planned = Some(caller);
        }
        Ok(())
    }

    /// Note that a world is not open only because of a plan.
    pub(super) fn in_use(&self, key: &Key) {
        if let Some(entry) = locked(&self.projects).get_mut(key) {
            entry.planned = None;
        }
    }

    /// Writer generation of a project's world, if it is open here. Blocks.
    fn live(&self, key: &Key) -> Result<Option<u64>, ApiError> {
        let open = locked(&self.projects)
            .get(key)
            .map(|entry| entry.project.clone());
        match open {
            Some(open) if Handle::current().block_on(open.is_open()) => Ok(MapStore::new(
                self.store.clone(),
            )
            .writer_generation(&key.scope, key.project.map, &key.project.branch)?),
            _ => Ok(None),
        }
    }
}

pub(super) fn entry((number, row): (u64, EditRow)) -> HistoryEntry {
    HistoryEntry {
        number,
        at: row.at,
        blocks: count(&row, "blocks"),
        displays: count(&row, "displays"),
        undone: row.state == EditState::Undone,
    }
}

impl BuildHost for BuildNetwork {
    fn prepare(
        &self,
        caller: &Principal,
        project: &ProjectRef,
        action: BuildAction,
        admit: bool,
    ) -> Result<PreparedRun, ApiError> {
        let edit = self.enter(caller, project)?;
        let handle = Handle::current();
        let (step, revision, effect) = match action {
            BuildAction::Edit {
                edit: wanted,
                file,
                seed,
            } => {
                let prepared = handle.block_on(check_edit(&edit, wanted, file, seed))?;
                let preview = prepared.preview();
                let effect = Effect {
                    area: Some([preview.area.min(), preview.area.max()]),
                    volume: preview.area.volume(),
                    blocks: preview.blocks,
                    displays: preview.displays,
                    chunks: preview.chunks.len() as u64,
                    notes: notes(&preview.omitted, &preview.left),
                };
                let revision = format!(
                    "{}:{}",
                    revision_text(prepared.base()),
                    prepared.changes().digest()
                );
                (Step::Apply(Box::new(prepared)), revision, effect)
            }
            BuildAction::Undo(number) | BuildAction::Redo(number) => {
                let undo = matches!(action, BuildAction::Undo(_));
                let revision = handle.block_on(edit.revision()).map_err(api_error)?;
                let history = handle.block_on(edit.history()).map_err(api_error)?;
                let entry = history
                    .into_iter()
                    .find(|(known, _)| *known == number)
                    .map(entry)
                    .filter(|entry| entry.undone != undo)
                    .ok_or_else(|| api_error(Error::NoSuchEdit))?;
                let effect = Effect {
                    area: None,
                    volume: 0,
                    blocks: entry.blocks,
                    displays: entry.displays,
                    chunks: 0,
                    notes: Vec::new(),
                };
                let step = if undo {
                    Step::Undo(number)
                } else {
                    Step::Redo(number)
                };
                (step, revision_text(&revision), effect)
            }
        };
        Ok(PreparedRun {
            // A plan holds nothing: its apply checks the world again.
            run: if admit {
                let key = Key {
                    scope: caller.scope.clone(),
                    project: project.clone(),
                };
                Some(self.keep(caller, Some(key), edit, step, Arc::default())?)
            } else {
                None
            },
            revision,
            effect,
        })
    }

    fn export(
        &self,
        caller: &Principal,
        project: &ProjectRef,
        area: Area,
        origin: [i32; 3],
    ) -> Result<ExportedArea, ApiError> {
        let edit = self.enter(caller, project)?;
        let copied = Handle::current()
            .block_on(edit.copy(selection(area), Mask::Any, origin, Arc::default()))
            .map_err(api_error)?;
        let exported =
            schematic_from_clipboard(&copied, DATA_VERSION, &state_name, &export_display)
                .map_err(|error| api_error(error.into()))?;
        let mut notes = notes(copied.omitted(), &[]);
        if exported.custom > 0 {
            let blocks = plural(exported.custom, "custom block", "custom blocks");
            notes.push(format!("{blocks} saved as the plain block that shows it"));
        }
        if exported.displays > 0 {
            let displays = plural(exported.displays, "display", "displays");
            notes.push(format!(
                "{displays} left out, because the format cannot hold it"
            ));
        }
        Ok(ExportedArea {
            bytes: exported.bytes,
            notes,
        })
    }

    fn history(
        &self,
        caller: &Principal,
        project: &ProjectRef,
    ) -> Result<Vec<HistoryEntry>, ApiError> {
        // The index in the store has it all, so no world opens for this.
        self.readable(caller, project).map_err(api_error)?;
        let key = Key {
            scope: caller.scope.clone(),
            project: project.clone(),
        };
        let live = self.live(&key)?;
        let branch = (key.scope, project.map.to_string(), project.branch.clone());
        let rows = self
            .store
            .read(|tx| edits::list(tx, &branch))
            .map_err(ApiError::from)?;
        Ok(rows
            .into_iter()
            .filter(|(_, row)| row.actor == caller.id)
            .filter_map(|(number, row)| Some(entry((number, edits::current(row, live)?))))
            .collect())
    }

    fn unsaved(&self, caller: &Principal, project: &ProjectRef) -> Result<LostSession, ApiError> {
        // A save that still runs holds the project, and ends the note itself.
        let project = self.project(caller, project).map_err(api_error)?;
        let note = Handle::current()
            .block_on(project.unsaved())
            .map_err(api_error)?
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::NotFound,
                    "No failed save of this project waits for a decision",
                )
            })?;
        Ok(LostSession {
            generation: note.generation,
            kept: self
                .settings
                .root
                .join(&note.folder)
                .join("instance/world")
                .is_dir(),
            folder: self
                .settings
                .root
                .file_name()
                .map(|root| format!("{}/{}", root.to_string_lossy(), note.folder))
                .unwrap_or(note.folder),
            at: note.at,
        })
    }

    fn open_generation(&self, scope: &str, project: &ProjectRef) -> Result<Option<u64>, ApiError> {
        self.live(&Key {
            scope: scope.into(),
            project: project.clone(),
        })
    }

    fn waits(&self, run: OperationId) -> bool {
        locked(&self.runs)
            .get(&run)
            .is_some_and(|run| matches!(run.phase, Phase::Waiting(..)))
    }

    fn run(&self, caller: &Principal, run: OperationId) -> Result<RunState, ApiError> {
        self.state(caller, run)
    }

    fn cancel(&self, caller: &Principal, run: OperationId) -> Result<(), ApiError> {
        self.state(caller, run)?;
        self.stop(run);
        Ok(())
    }
}

/// The state of a run that came to its end.
pub(super) fn done(outcome: &Outcome) -> RunState {
    RunState::Done {
        number: outcome.number,
        changed: outcome.changed,
        left: outcome.conflicts.len() as u64,
    }
}

/// What a finished run means to its builder.
pub(super) fn told(state: &RunState) -> String {
    use crate::tools::{changes, grouped};
    match state {
        RunState::Done {
            number: None, left, ..
        } if *left == 0 => "Nothing had to change".into(),
        RunState::Done {
            number,
            changed,
            left,
        } => {
            let mut text = format!("Done: {}", changes(*changed));
            if let Some(number) = number {
                text += &format!(", edit {number}");
            }
            if *left > 0 {
                text += &format!(". {} places stay as they were", grouped(*left));
            }
            text
        }
        RunState::Cancelled => "Cancelled. The world is as it was before".into(),
        RunState::Failed { reason } => sentence(reason),
        RunState::Waiting | RunState::Running { .. } => "Still running".into(),
    }
}

/// The edits an unnamed undo and redo mean.
pub(super) fn latest(history: &[HistoryEntry]) -> [Option<u64>; 2] {
    let done = history
        .iter()
        .filter(|entry| !entry.undone)
        .map(|entry| entry.number)
        .max();
    // A new edit ends what an unnamed redo repeats.
    let undone = history
        .iter()
        .filter(|entry| entry.undone && done.is_none_or(|done| entry.number > done))
        .map(|entry| entry.number)
        .min();
    [done, undone]
}
