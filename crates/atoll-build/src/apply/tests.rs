//! The runner against a world in memory that can stop at any step, together
//! with the real journal, store and files.

use std::{path::PathBuf, sync::Arc};

use atoll_store::{BlobId, Store, edits::EditHistory};

use super::*;
use crate::edit::{
    Bounds, Cell, Display, EditError, Limits, Mask, Operation, Pattern, Plan, Pos, Selection,
    Transform, copy,
    grid::{DIRT, Grid, Registry, STAIRS, STONE, chest, display},
};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

/// A world in memory with a copy of what was saved last.
#[derive(Default)]
struct World {
    grid: Grid,
    saved: Grid,
    /// Calls until the world stops answering, as if the process had died.
    left: Option<usize>,
    /// Refuse the builder from this batch on.
    revoked_after: Option<usize>,
    written: usize,
    /// Somebody else's block, placed right before the next batch.
    intruder: Option<(Pos, Cell)>,
    /// The engine refuses these displays.
    refused: Vec<uuid::Uuid>,
    cancel_after: Option<(usize, Arc<Progress>)>,
    /// Cancel between two slices of the first batch.
    stop_at: Option<usize>,
    /// A player changes a container between slices.
    restock: Option<(Pos, Cell)>,
    held: usize,
    /// Stop after the step of a save instead of before it.
    late: bool,
    /// A region the builder may not change.
    barred: Option<Selection>,
}

impl World {
    fn new(grid: Grid) -> Self {
        Self {
            saved: grid.clone(),
            grid,
            ..Self::default()
        }
    }

    fn alive(&mut self) -> Result<()> {
        match &mut self.left {
            None => Ok(()),
            Some(0) => Err(Error::Unavailable),
            Some(left) => {
                *left -= 1;
                Ok(())
            }
        }
    }
}

impl View for World {
    fn cell(&self, pos: Pos) -> Option<Cell> {
        self.grid.cell(pos)
    }

    fn displays(&self, area: &Selection) -> Vec<Display> {
        self.grid.displays(area)
    }
}

impl Target for World {
    fn permits(&self, changes: &Changes) -> bool {
        self.barred
            .is_none_or(|barred| changes.blocks.iter().all(|c| !barred.contains(c.pos)))
    }

    fn hold(&mut self, chunks: &[[i32; 2]], _: Authority) -> Result<()> {
        self.alive()?;
        self.held = self.held.max(chunks.len());
        Ok(())
    }

    fn write(
        &mut self,
        changes: &Changes,
        _: PhysicsPolicy,
        authority: Authority,
        writes: Option<Arc<crate::journal::BatchWrites>>,
    ) -> Result<Vec<Conflict>> {
        self.alive()?;
        if authority == Authority::Builder && self.revoked_after.is_some_and(|n| self.written >= n)
        {
            return Err(Error::Forbidden);
        }
        if let Some((pos, cell)) = self.intruder.take() {
            self.grid.set(pos, cell);
        }
        let mut skipped = Vec::new();
        // Half of a batch may be in the world when the process dies.
        let dies = self.left == Some(0);
        let count = changes.blocks.len();
        let stop = self.stop_at.take();
        let end = stop.unwrap_or(if dies { count / 2 } else { count });
        let mut results = Vec::new();
        for change in &changes.blocks[..end] {
            let wrote = self.grid.write(change.pos, &change.old, &change.new);
            results.push(wrote);
            if !wrote {
                skipped.push(Conflict::Block(change.pos));
            }
        }
        if let Some(writes) = &writes {
            writes.advance(&results)?;
        }
        if let Some((pos, cell)) = self.restock.take() {
            self.grid.set(pos, cell);
        }
        if stop.is_some() {
            return Err(Error::Cancelled);
        }
        if dies {
            return Err(Error::Unavailable);
        }
        for change in &changes.displays {
            let id = change.display().id;
            if let Some(writes) = &writes {
                writes.advance(&[!self.refused.contains(&id)])?;
            }
            if self.refused.contains(&id) {
                skipped.push(Conflict::Display(id));
            } else {
                self.grid.write_display(change);
            }
        }
        self.written += 1;
        if let Some((after, progress)) = &self.cancel_after
            && self.written == *after
        {
            progress.cancel();
        }
        Ok(skipped)
    }

    fn save_then(
        &mut self,
        step: Box<dyn FnOnce() -> io::Result<()> + Send + 'static>,
    ) -> Result<()> {
        self.alive()?;
        self.saved = self.grid.clone();
        if self.left == Some(0) && !self.late {
            return Err(Error::Unavailable);
        }
        step()?;
        if self.left == Some(0) {
            return Err(Error::Unavailable);
        }
        Ok(())
    }
}

struct Fixture {
    root: tempfile::TempDir,
    store: Store,
}

impl Fixture {
    fn new() -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().join("store"))?;
        std::fs::create_dir(root.path().join("world"))?;
        Ok(Self { root, store })
    }

    fn world(&self) -> PathBuf {
        self.root.path().join("world")
    }

    /// What saving the world of this writer as a revision notes in the index.
    fn published(&self, generation: u64) -> TestResult {
        let branch = ("local".into(), "map".into(), "main".into());
        Ok(atoll_store::Storage::write(&self.store, |tx| {
            atoll_store::edits::publish(tx, &branch, generation)
        })?)
    }

    fn journal_with(&self, history: EditHistory) -> Journal {
        self.journal_of(b"head", 1, history)
    }

    /// The journal of a world that this writer opened from this head.
    fn journal_of(&self, head: &[u8], generation: u64, history: EditHistory) -> Journal {
        Journal::new(
            self.store.clone(),
            ("local".into(), "map".into(), "main".into()),
            BlobId::digest(head),
            generation,
            self.world(),
            self.root.path().join("staging"),
            history,
        )
    }

    /// A journal as a fresh process would open it.
    fn journal(&self) -> Journal {
        self.journal_with(EditHistory::default())
    }
}

fn prepare(
    journal: &Journal,
    world: &World,
    selection: Selection,
    operation: Operation,
) -> TestResult<Prepared> {
    let base = journal.revision()?;
    let plan = Plan {
        base: base.clone(),
        selection,
        mask: Mask::Any,
        operation,
        seed: 1,
        physics: PhysicsPolicy::Quiet,
        limits: Limits::default(),
    };
    Ok(plan.prepare(
        world,
        &Registry,
        &base,
        Limits::default(),
        Bounds::default(),
        |_| true,
    )?)
}

fn stone() -> Operation {
    Operation::Fill(Pattern::One(Cell::plain(STONE)))
}

/// Three batches: 80 by 80 blocks, 11 high, over chunk borders and the
/// origin, with a chest and two displays in it.
fn large() -> Selection {
    Selection::new([-40, 60, -40], [39, 70, 39])
}

fn scene() -> Grid {
    let mut grid = Grid::default();
    grid.fill([-3, 60, -3], [3, 60, 3], DIRT);
    grid.set([-1, 61, -1], chest(b"loot"));
    grid.set([39, 70, 39], chest(b"more loot"));
    grid.set([0, 61, -1], Cell::plain(STAIRS + 1));
    grid.add(display(1, [0.5, 61.5, 0.5], 135.0));
    grid.add(display(2, [-0.5, 62.5, 0.5], 45.0));
    grid
}

/// A clear and a turned paste of the same scene, as one edit: it removes and
/// adds chests and displays.
fn turn_scene(world: &World) -> TestResult<Prepared> {
    let clipboard = copy(world, &Registry, &large(), &Mask::Any, [0, 60, 0], u64::MAX)?;
    let base = Revision {
        head: BlobId::digest(b"head").to_string(),
        counter: 0,
    };
    let plan = |operation| Plan {
        base: base.clone(),
        selection: large(),
        mask: Mask::Any,
        operation,
        seed: 1,
        physics: PhysicsPolicy::Quiet,
        limits: Limits::default(),
    };
    let prepare = |operation| {
        plan(operation).prepare(
            world,
            &Registry,
            &base,
            Limits::default(),
            Bounds::default(),
            |_| true,
        )
    };
    let mut fill = prepare(stone())?;
    let cleared = prepare(Operation::Clear)?;
    let pasted = prepare(Operation::Paste {
        clipboard: Arc::new(clipboard),
        origin: [0, 60, 0],
        transform: Transform::IDENTITY.turned(1),
        air: true,
    })?;
    // Displays go last, so that every batch boundary lies between blocks.
    fill.changes.displays = cleared.changes.displays;
    fill.changes.displays.extend(pasted.changes.displays);
    Ok(fill)
}

#[test]
fn an_edit_is_applied_journaled_undone_and_redone() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(scene());
    let before = world.grid.clone();
    let edit = turn_scene(&world)?;
    let progress = Progress::default();
    let outcome = apply(&journal, &mut world, "one", edit, &progress)?;
    assert_eq!(outcome.changed, 80 * 80 * 11 + 4);
    assert_eq!(outcome.chunks.len(), 36);
    assert_eq!(outcome.revision.counter, 1);
    assert!(outcome.conflicts.is_empty());
    assert_eq!(progress.get().1, outcome.changed);
    assert_eq!(world.written, 3);
    assert_eq!(world.saved, world.grid);
    assert!(!fixture.world().join(crate::journal::FOLDER).exists());
    assert!(!fixture.root.path().join("staging").exists());
    let after = world.grid.clone();
    let number = outcome.number.ok_or("no number")?;

    // Only its builder can take it back, and only once.
    let quiet = Progress::default();
    for (actor, number) in [("two", number), ("one", number + 1)] {
        let result = undo(&journal, &mut world, actor, number, &quiet);
        assert!(matches!(result, Err(Error::NoSuchEdit)));
    }
    // A new process reads everything from the journal.
    let journal = fixture.journal();
    let back = undo(&journal, &mut world, "one", number, &quiet)?;
    assert_eq!(back.revision.counter, 2);
    assert!(back.conflicts.is_empty());
    assert_eq!(world.grid, before);
    let again = undo(&journal, &mut world, "one", number, &quiet);
    assert!(matches!(again, Err(Error::NoSuchEdit)));
    redo(&journal, &mut world, "one", number, &quiet)?;
    assert_eq!(world.grid, after);
    assert_eq!(journal.history()?.len(), 1);
    assert_eq!(journal.revision()?.counter, 3);
    Ok(())
}

#[test]
fn a_crash_at_any_step_is_rolled_back_without_duplicates() -> TestResult {
    let before = World::new(scene());
    let edit = turn_scene(&before)?;
    // Three writes and the save that closes the edit. Beyond that it is done.
    for steps in 0..=4 {
        let fixture = Fixture::new()?;
        let mut world = World::new(before.grid.clone());
        world.left = Some(steps);
        let result = apply(
            &fixture.journal(),
            &mut world,
            "one",
            edit.clone(),
            &Progress::default(),
        );
        assert!(
            matches!(result, Err(Error::Recovery)),
            "after {steps} steps"
        );
        // The disk may hold everything, nothing, or some chunks of each.
        let mut mixed = world.saved.clone();
        for change in &edit.changes.blocks {
            if (change.pos[0] >> 4) % 2 == 0 {
                mixed.set(change.pos, world.grid.cell(change.pos).ok_or("not loaded")?);
            }
        }
        for disk in [world.grid.clone(), world.saved.clone(), mixed] {
            // Each of them is a copy of the world with its own journal.
            let copy = Fixture::new()?;
            copy_folder(&fixture.world(), &copy.world())?;
            let journal = copy.journal();
            let mut loaded = World::new(disk);
            // A second crash during the recovery changes nothing.
            loaded.left = Some(3);
            assert!(recover(&journal, &mut loaded).is_err());
            loaded.left = None;
            let recovered = recover(&journal, &mut loaded)?.ok_or("nothing to recover")?;
            assert_eq!(recovered.number, 1);
            assert!(recovered.conflicts.is_empty(), "after {steps} steps");
            assert_eq!(loaded.grid, before.grid, "after {steps} steps");
            assert_eq!(loaded.saved, before.grid);
            assert_eq!(recover(&journal, &mut loaded)?, None);
        }
        // The original's index has no edit left either.
        let journal = fixture.journal();
        world.left = None;
        recover(&journal, &mut world)?;
        assert!(journal.history()?.is_empty());
        assert_eq!(journal.revision()?.counter, 0);
    }
    Ok(())
}

fn copy_folder(from: &std::path::Path, to: &std::path::Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[test]
fn an_edit_closed_before_the_crash_stays() -> TestResult {
    let fixture = Fixture::new()?;
    let mut world = World::new(scene());
    let edit = turn_scene(&world)?;
    // The folder has left the world, then the answer is lost.
    world.left = Some(4);
    world.late = true;
    let journal = fixture.journal();
    let outcome = apply(&journal, &mut world, "one", edit, &Progress::default())?;
    assert_eq!(outcome.revision.counter, 1);
    assert_eq!(world.saved, world.grid);
    assert_eq!(journal.history()?.len(), 1);
    Ok(())
}

#[test]
fn an_unlisted_state_is_settled_at_the_next_load() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(scene());
    let intent = || Intent {
        actor: "one",
        kind: EditKind::Edit,
        plan: Value::Null,
    };
    let list = batches(turn_scene(&world)?.changes);
    let batch = &list[0];

    // Closed, but the process died before the index heard of it.
    let entry = journal.begin(intent(), 1)?;
    journal.record(&entry, batch)?;
    let skipped = [Conflict::Block(batch.changes.blocks[0].pos)];
    journal.record_skipped(&entry, &skipped)?;
    journal.close()()?;
    assert_eq!(recover(&journal, &mut world)?, None);
    assert_eq!(journal.revision()?.counter, 1);
    assert_eq!(journal.load(entry.number())?.0.state, EditState::Done);
    assert_eq!(journal.load(entry.number())?.2, skipped);

    // Rolled back and closed, but still listed.
    let entry = journal.begin(intent(), 1)?;
    journal.record(&entry, batch)?;
    journal.abandon(entry.number())?;
    journal.close()()?;
    assert_eq!(recover(&journal, &mut world)?, None);
    assert_eq!(journal.revision()?.counter, 1);
    assert_eq!(journal.history()?.len(), 1);

    // A second edit cannot start over a running one.
    journal.begin(intent(), 1)?;
    assert!(matches!(journal.begin(intent(), 1), Err(Error::Recovery)));
    Ok(())
}

#[test]
fn a_copy_taken_during_an_edit_goes_back_even_after_the_edit_finished() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(scene());
    let before = world.grid.clone();
    let edit = turn_scene(&world)?;
    let list = batches(edit.changes.clone());
    // Take the copy after the second of three batches.
    let entry = journal.begin(
        Intent {
            actor: "one",
            kind: EditKind::Edit,
            plan: Value::Null,
        },
        3,
    )?;
    for batch in &list[..2] {
        let writes = journal.record(&entry, batch)?;
        world.write(
            &batch.changes,
            PhysicsPolicy::Quiet,
            Authority::Builder,
            Some(writes),
        )?;
    }
    let copy = fixture.root.path().join("copy");
    copy_folder(&fixture.world(), &copy)?;
    let mut copied = World::new(world.grid.clone());
    let writes = journal.record(&entry, &list[2])?;
    world.write(
        &list[2].changes,
        PhysicsPolicy::Quiet,
        Authority::Builder,
        Some(writes),
    )?;
    world.save_then(Box::new(journal.close()))?;
    journal.commit(&entry, &[])?;
    assert_eq!(journal.history()?.len(), 1);

    std::fs::remove_dir_all(fixture.world())?;
    std::fs::rename(copy, fixture.world())?;
    let recovered = recover(&journal, &mut copied)?.ok_or("nothing to recover")?;
    assert_eq!(recovered.number, entry.number());
    assert_eq!(copied.grid, before);
    // This world never saw the edit, so its history does not offer it.
    assert!(journal.history()?.is_empty());

    // A journal with a missing batch is reported, never half applied.
    let entry = journal.begin(
        Intent {
            actor: "one",
            kind: EditKind::Edit,
            plan: Value::Null,
        },
        3,
    )?;
    journal.record(&entry, &list[0])?;
    journal.record(&entry, &list[1])?;
    std::fs::remove_file(fixture.world().join("atoll-edit/0.batch"))?;
    let writes = copied.grid.writes;
    assert!(matches!(
        recover(&journal, &mut copied),
        Err(Error::Recovery)
    ));
    assert_eq!(copied.grid.writes, writes);
    Ok(())
}

#[test]
fn cancelling_preserves_matching_hand_edits_before_and_after_the_cursor() -> TestResult {
    for index in [0, 2] {
        let fixture = Fixture::new()?;
        let journal = fixture.journal();
        let mut world = World::new(Grid::default());
        let row = Selection::new([0, 60, 0], [2, 60, 0]);
        let edit = prepare(&journal, &world, row, stone())?;
        let pos = edit.changes.blocks[index].pos;
        world.intruder = Some((pos, Cell::plain(STONE)));
        world.stop_at = Some(2);
        let result = apply(&journal, &mut world, "one", edit, &Progress::default());
        assert!(matches!(
            result,
            Err(Error::Cancelled | Error::RolledBack { .. })
        ));
        let mut expected = Grid::default();
        expected.set(pos, Cell::plain(STONE));
        assert_eq!(world.grid, expected);
        assert_eq!(world.saved, expected);
    }
    Ok(())
}

#[test]
fn cancelling_preserves_matching_hand_edits_after_a_restart() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(Grid::default());
    let row = Selection::new([0, 60, 0], [3, 60, 0]);
    let edit = prepare(&journal, &world, row, stone())?;
    let last = edit.changes.blocks.last().unwrap().pos;
    world.intruder = Some((last, Cell::plain(STONE)));
    // The target stops answering halfway through a batch, before the
    // editor can take back anything it has written.
    world.left = Some(1);
    let result = apply(&journal, &mut world, "one", edit, &Progress::default());
    assert!(matches!(result, Err(Error::Recovery)));
    let mut reopened = World::new(world.grid);
    let repaired = recover(&fixture.journal(), &mut reopened)?.ok_or("no repair")?;
    assert_eq!(repaired.restored, 2);
    let mut expected = Grid::default();
    expected.set(last, Cell::plain(STONE));
    assert_eq!(reopened.saved, expected);
    Ok(())
}

#[test]
fn cancelling_leaves_a_restocked_chest_alone() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(Grid::default());
    let row = Selection::new([0, 60, 0], [2, 60, 0]);
    let mut edit = prepare(&journal, &world, row, stone())?;
    let pos = edit.changes.blocks[0].pos;
    edit.changes.blocks[0].new = chest(b"original");
    world.stop_at = Some(2);
    world.restock = Some((pos, chest(b"restocked")));
    let result = apply(&journal, &mut world, "one", edit, &Progress::default());
    assert_eq!(world.grid.cell(pos), Some(chest(b"restocked")));
    assert!(matches!(result, Err(Error::RolledBack { conflicts, .. })
        if conflicts == [Conflict::Block(pos)]));
    Ok(())
}

#[test]
fn cancelling_and_losing_the_permission_restore_the_world() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let before = scene();
    let progress = Arc::new(Progress::default());
    let mut world = World::new(before.clone());
    world.cancel_after = Some((2, Arc::clone(&progress)));
    let edit = turn_scene(&world)?;
    let result = apply(&journal, &mut world, "one", edit.clone(), &progress);
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(world.grid, before);
    assert_eq!(world.saved, before);

    let mut world = World::new(before.clone());
    world.revoked_after = Some(1);
    let result = apply(
        &journal,
        &mut world,
        "one",
        edit.clone(),
        &Progress::default(),
    );
    assert!(matches!(result, Err(Error::Forbidden)));
    assert_eq!(world.grid, before);
    assert!(journal.history()?.is_empty());
    assert_eq!(journal.revision()?.counter, 0);

    // Refused in the first tick: nothing was ever written.
    let mut world = World::new(before);
    world.revoked_after = Some(0);
    let result = apply(&journal, &mut world, "one", edit, &Progress::default());
    assert!(matches!(result, Err(Error::Forbidden)));
    assert_eq!(world.grid.writes, 0);
    Ok(())
}

#[test]
fn an_undo_across_a_new_border_writes_nothing() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(Grid::default());
    let area = Selection::new([0, 0, 0], [9, 0, 0]);
    let prepared = prepare(&journal, &world, area, stone())?;
    let progress = Progress::default();
    let number = apply(&journal, &mut world, "builder", prepared, &progress)?
        .number
        .ok_or("no number")?;
    let (before, writes) = (world.grid.clone(), world.written);
    // One of the ten blocks lies in a region that was closed since.
    world.barred = Some(Selection::new([9, 0, 0], [20, 9, 9]));
    let refused = undo(&journal, &mut world, "builder", number, &progress);
    assert!(matches!(refused, Err(Error::Edit(EditError::Forbidden))));
    assert_eq!((&world.grid, world.written), (&before, writes));
    world.barred = None;
    undo(&journal, &mut world, "builder", number, &progress)?;
    assert_eq!(world.grid, Grid::default());
    Ok(())
}

#[test]
fn a_plan_from_before_another_edit_writes_nothing() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(Grid::default());
    let one = Selection::new([0, 60, 0], [0, 60, 0]);
    let first = prepare(&journal, &world, one, stone())?;
    let second = first.clone();
    apply(&journal, &mut world, "one", first, &Progress::default())?;
    let writes = world.grid.writes;
    let result = apply(&journal, &mut world, "two", second, &Progress::default());
    assert!(matches!(result, Err(Error::Edit(EditError::Stale))));
    assert_eq!(world.grid.writes, writes);

    // An edit without changes leaves no trace.
    let same = prepare(&journal, &world, one, stone())?;
    let outcome = apply(&journal, &mut world, "one", same, &Progress::default())?;
    assert_eq!((outcome.number, outcome.revision.counter), (None, 1));
    Ok(())
}

#[test]
fn an_audit_failure_rolls_back_the_saved_batch_and_keeps_intervening_work() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(Grid::default());
    let row = Selection::new([0, 60, 0], [2, 60, 0]);
    let edit = prepare(&journal, &world, row, stone())?;
    let taken = [1, 60, 0];
    world.intruder = Some((taken, Cell::plain(DIRT)));
    let progress = Progress::default();
    let folder = fixture.world().join(crate::journal::FOLDER);
    progress.audit(move |number, changed, left| {
        assert!(folder.is_dir());
        assert_eq!((number, changed, left), (Some(1), 2, 1));
        Err(Error::Audit)
    });
    let result = apply(&journal, &mut world, "one", edit, &progress);
    assert!(matches!(result, Err(Error::RolledBack { cause, conflicts })
        if matches!(*cause, Error::Audit) && conflicts == [Conflict::Block(taken)]));
    let mut expected = Grid::default();
    expected.set(taken, Cell::plain(DIRT));
    assert_eq!(world.saved, expected);
    assert_eq!(world.grid, expected);
    assert!(journal.history()?.is_empty());
    assert_eq!(journal.revision()?.counter, 0);
    Ok(())
}

#[test]
fn a_block_placed_during_the_edit_survives_it_and_its_undo() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(Grid::default());
    let row = Selection::new([-1, 60, 0], [1, 60, 0]);
    let edit = prepare(&journal, &world, row, stone())?;
    world.intruder = Some(([0, 60, 0], Cell::plain(DIRT)));
    let outcome = apply(&journal, &mut world, "one", edit, &Progress::default())?;
    assert_eq!(outcome.conflicts, [Conflict::Block([0, 60, 0])]);
    assert_eq!(outcome.changed, 2);
    assert_eq!(world.grid.layer(60, [-1, 1], [0, 0]), ["#d#"]);

    // A second builder takes one of the edit's own blocks before the undo.
    let second = prepare(
        &journal,
        &world,
        Selection::new([1, 60, 0], [1, 60, 0]),
        Operation::Fill(Pattern::One(Cell::plain(STAIRS))),
    )?;
    apply(&journal, &mut world, "two", second, &Progress::default())?;
    let number = outcome.number.ok_or("no number")?;
    let back = undo(
        &fixture.journal(),
        &mut world,
        "one",
        number,
        &Progress::default(),
    )?;
    // The block the edit never wrote is no conflict of its undo.
    assert_eq!(back.conflicts, [Conflict::Block([1, 60, 0])]);
    assert_eq!(world.grid.layer(60, [-1, 1], [0, 0]), [".d^"]);
    Ok(())
}

#[test]
fn redo_only_repeats_positions_actually_undone() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::default();
    let progress = Progress::default();
    let area = Selection::new([0, 60, 0], [3, 60, 0]);
    let edit = prepare(&journal, &world, area, stone())?;
    let number = apply(&journal, &mut world, "one", edit, &progress)?
        .number
        .ok_or("no edit")?;

    // One change before planning and a second during the write. Both
    // look like a successful undo when redo compares the blocks.
    world.grid.set([0, 60, 0], Cell::default());
    world.intruder = Some(([1, 60, 0], Cell::default()));
    let back = undo(&journal, &mut world, "one", number, &progress)?;
    assert_eq!((back.changed, back.conflicts.len()), (2, 2));
    assert_eq!(fixture.journal().load(number)?.2, back.conflicts);
    fixture.published(1)?;
    let next = fixture.journal_of(b"saved", 2, EditHistory::default());
    recover(&next, &mut world)?;
    world.grid.set([2, 60, 0], Cell::plain(STONE));
    let repeated = redo(&next, &mut world, "one", number, &progress)?;
    assert_eq!(repeated.changed, 1);
    assert_eq!(repeated.conflicts, [Conflict::Block([2, 60, 0])]);
    assert_eq!(world.grid.layer(60, [0, 3], [0, 0]), ["..##"]);
    assert_eq!(
        undo(&next, &mut world, "one", number, &progress)?.changed,
        1
    );
    assert_eq!(world.grid.layer(60, [0, 3], [0, 0]), ["..#."]);
    Ok(())
}

#[test]
fn history_is_bounded_and_its_blobs_can_be_collected() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal_with(EditHistory {
        edits: 2,
        bytes: u64::MAX,
    });
    let mut world = World::new(Grid::default());
    for x in 0..3 {
        let one = Selection::new([x, 60, 0], [x, 60, 0]);
        let edit = prepare(&journal, &world, one, stone())?;
        apply(&journal, &mut world, "one", edit, &Progress::default())?;
    }
    let numbers: Vec<_> = journal.history()?.into_iter().map(|(n, _)| n).collect();
    assert_eq!(numbers, [2, 3]);
    let mut live = HashSet::new();
    atoll_store::Storage::read(&fixture.store, |tx| {
        atoll_store::edits::roots(tx, &mut live)
    })?;
    let blobs = atoll_store::Storage::blobs(&fixture.store);
    assert_eq!(blobs.gc(&live, std::time::Duration::ZERO)?, 1);
    undo(&journal, &mut world, "one", 3, &Progress::default())?;
    assert!(matches!(
        undo(&journal, &mut world, "one", 1, &Progress::default()),
        Err(Error::NoSuchEdit)
    ));
    Ok(())
}

/// A published edit, undone in a session that never published anything.
#[test]
fn an_undo_lost_with_its_world_did_not_happen() -> TestResult {
    // The head may have moved meanwhile, for example with the map's metadata.
    let heads = [&b"published"[..], b"metadata"];
    for (finished, head) in [true, false]
        .into_iter()
        .flat_map(|f| heads.map(|h| (f, h)))
    {
        let fixture = Fixture::new()?;
        let open =
            |head: &[u8], generation| fixture.journal_of(head, generation, EditHistory::default());
        let mut world = World::new(Grid::default());
        let one = Selection::new([0, 60, 0], [0, 60, 0]);
        let first = open(b"empty", 1);
        let edit = prepare(&first, &world, one, stone())?;
        let quiet = Progress::default();
        let number = apply(&first, &mut world, "one", edit, &quiet)?
            .number
            .ok_or("no number")?;
        fixture.published(1)?;
        let published = world.grid.clone();

        let second = open(b"published", 2);
        recover(&second, &mut world)?;
        if finished {
            undo(&second, &mut world, "one", number, &quiet)?;
            redo(&second, &mut world, "one", number, &quiet)?;
            undo(&second, &mut world, "one", number, &quiet)?;
        } else {
            // The process dies with every batch recorded, and the folder goes
            // with the directory.
            let (_, list, _) = second.load(number)?;
            let intent = Intent {
                actor: "one",
                kind: EditKind::Undo(number),
                plan: Value::Null,
            };
            let entry = second.begin(intent, 1)?;
            second.record(&entry, &list[0])?;
            std::fs::remove_dir_all(fixture.world().join(crate::journal::FOLDER))?;
        }

        // The branch opens from its head again: there the edit is present.
        let third = open(head, 3);
        let mut world = World::new(published);
        assert_eq!(recover(&third, &mut world)?, None);
        let history = third.history()?;
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].1.state, EditState::Done);
        let back = undo(&third, &mut world, "one", number, &quiet)?;
        assert!(back.conflicts.is_empty());
        assert_eq!(world.grid, Grid::default());
    }
    Ok(())
}

#[test]
fn edits_lost_with_their_world_leave_the_history() -> TestResult {
    for head in [&b"published"[..], b"metadata"] {
        edits_are_lost(head)?;
    }
    Ok(())
}

/// Lose a session and open the branch from this head.
fn edits_are_lost(head: &[u8]) -> TestResult {
    let fixture = Fixture::new()?;
    let open =
        |head: &[u8], generation| fixture.journal_of(head, generation, EditHistory::default());
    let quiet = Progress::default();
    let fill = |journal: &Journal, world: &mut World, x| -> TestResult<u64> {
        let one = Selection::new([x, 60, 0], [x, 60, 0]);
        let edit = prepare(journal, world, one, stone())?;
        let outcome = apply(journal, world, "one", edit, &quiet)?;
        Ok(outcome.number.ok_or("no number")?)
    };
    let mut world = World::new(Grid::default());
    let first = open(b"empty", 1);
    let kept = fill(&first, &mut world, 0)?;
    fixture.published(1)?;
    let published = world.grid.clone();
    let second = open(b"published", 2);
    for x in 1..5 {
        fill(&second, &mut world, x)?;
    }
    assert_eq!(second.history()?.len(), 5);

    let third = open(head, 3);
    let mut world = World::new(published);
    recover(&third, &mut world)?;
    let numbers = |journal: &Journal| -> TestResult<Vec<u64>> {
        Ok(journal.history()?.into_iter().map(|(n, _)| n).collect())
    };
    assert_eq!(numbers(&third)?, [kept]);
    // Opening the same world again drops nothing of its own.
    let next = fill(&third, &mut world, 7)?;
    recover(&third, &mut world)?;
    assert_eq!(numbers(&third)?, [kept, next]);
    Ok(())
}

#[test]
fn a_rollback_names_what_it_left_alone() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let progress = Arc::new(Progress::default());
    let mut world = World::new(Grid::default());
    let edit = prepare(&journal, &world, large(), stone())?;
    // In the first batch, the only one that is written.
    let taken = large().min();
    world.intruder = Some((taken, Cell::plain(DIRT)));
    world.cancel_after = Some((1, Arc::clone(&progress)));
    let result = apply(&journal, &mut world, "one", edit, &progress);
    let Err(Error::RolledBack { cause, conflicts }) = result else {
        panic!("expected a rollback with conflicts: {result:?}");
    };
    assert!(matches!(*cause, Error::Cancelled));
    assert_eq!(conflicts, [Conflict::Block(taken)]);
    let mut expected = Grid::default();
    expected.set(taken, Cell::plain(DIRT));
    assert_eq!(world.grid, expected);
    assert!(!journal.is_marked()?);
    Ok(())
}

#[test]
fn a_failed_recovery_can_be_repeated() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(scene());
    let before = world.grid.clone();
    let edit = turn_scene(&world)?;
    world.left = Some(2);
    let result = apply(
        &journal,
        &mut world,
        "one",
        edit.clone(),
        &Progress::default(),
    );
    assert!(matches!(result, Err(Error::Recovery)));
    assert!(journal.is_marked()?);
    // The world answers again. The same journal takes the rest back.
    world.left = None;
    recover(&journal, &mut world)?.ok_or("nothing to recover")?;
    assert_eq!(world.grid, before);
    apply(&journal, &mut world, "one", edit, &Progress::default())?;
    Ok(())
}

#[test]
fn a_refused_display_is_a_conflict_and_not_counted() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(scene());
    let edit = prepare(&journal, &world, large(), Operation::Clear)?;
    let total = edit.preview().blocks + edit.preview().displays;
    let refused = uuid::Uuid::from_u128(1);
    world.refused = vec![refused];
    let outcome = apply(&journal, &mut world, "one", edit, &Progress::default())?;
    assert_eq!(outcome.conflicts, [Conflict::Display(refused)]);
    assert_eq!(outcome.changed, total - 1);
    // Its undo neither adds it a second time nor reports it.
    let number = outcome.number.ok_or("no number")?;
    let back = undo(&journal, &mut world, "one", number, &Progress::default())?;
    assert!(back.conflicts.is_empty());
    assert_eq!(world.grid, scene());
    Ok(())
}

#[cfg(unix)]
#[test]
fn an_edit_the_history_missed_still_makes_older_plans_stale() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(Grid::default());
    let one = Selection::new([0, 60, 0], [0, 60, 0]);
    let older = prepare(&journal, &world, one, stone())?;
    let list = batches(older.changes.clone());
    let intent = Intent {
        actor: "one",
        kind: EditKind::Edit,
        plan: Value::Null,
    };
    let entry = journal.begin(intent, 1)?;
    journal.record(&entry, &list[0])?;
    journal.close()()?;
    // The list of skipped blocks cannot be stored: its directory is a file.
    let blobs = fixture.root.path().join("store/blobs");
    std::fs::rename(&blobs, fixture.root.path().join("away"))?;
    std::fs::write(&blobs, b"")?;
    let result = journal.commit(&entry, &[Conflict::Block([0, 60, 0])]);
    assert!(matches!(result, Err(Error::Unrecorded(_))));
    std::fs::remove_file(&blobs)?;
    std::fs::rename(fixture.root.path().join("away"), &blobs)?;
    assert_eq!(journal.revision()?.counter, 1);
    let result = apply(&journal, &mut world, "two", older, &Progress::default());
    assert!(matches!(result, Err(Error::Edit(EditError::Stale))));
    Ok(())
}

/// The world cannot be marked: its directory is gone.
#[test]
fn an_edit_that_cannot_begin_leaves_no_trace() -> TestResult {
    let fixture = Fixture::new()?;
    let journal = fixture.journal();
    let mut world = World::new(Grid::default());
    let one = Selection::new([0, 60, 0], [0, 60, 0]);
    let edit = prepare(&journal, &world, one, stone())?;
    std::fs::remove_dir(fixture.world())?;
    let result = apply(
        &journal,
        &mut world,
        "one",
        edit.clone(),
        &Progress::default(),
    );
    assert!(matches!(result, Err(Error::Io(_))));
    assert!(journal.history()?.is_empty());
    assert_eq!(world.grid, Grid::default());
    std::fs::create_dir(fixture.world())?;
    apply(&journal, &mut world, "one", edit, &Progress::default())?;
    Ok(())
}
