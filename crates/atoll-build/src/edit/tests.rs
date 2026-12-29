use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
};

use super::{
    grid::{CHEST, CUSTOM, DIRT, Grid, Registry, STAIRS, STONE, chest, custom, display},
    *,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const X: [i32; 2] = [-3, 2];
const Z: [i32; 2] = [-3, 2];

fn head(counter: u64) -> Revision {
    Revision {
        head: "head".into(),
        counter,
    }
}

fn plan(selection: Selection, operation: Operation) -> Plan {
    Plan {
        base: head(0),
        selection,
        mask: Mask::Any,
        operation,
        seed: 7,
        physics: PhysicsPolicy::Quiet,
        limits: Limits::default(),
    }
}

fn prepare(grid: &Grid, plan: &Plan) -> std::result::Result<Prepared, EditError> {
    plan.prepare(
        grid,
        &Registry,
        &head(0),
        Limits::default(),
        Bounds::default(),
        |_| true,
    )
}

/// Prepare, apply and return the changes.
fn run(grid: &mut Grid, plan: &Plan) -> std::result::Result<Changes, EditError> {
    let prepared = prepare(grid, plan)?;
    grid.apply(prepared.changes());
    Ok(prepared.changes)
}

fn stone() -> Pattern {
    Pattern::One(Cell::plain(STONE))
}

/// 2 by 2 blocks on each side of both chunk borders, two layers high.
fn border() -> Selection {
    Selection::new([1, 61, -2], [-2, 60, 1])
}

#[test]
fn fill_covers_exactly_the_selection_across_a_chunk_border() -> Result {
    let mut grid = Grid::default();
    grid.set([0, 60, 0], Cell::plain(STONE));
    let changes = run(&mut grid, &plan(border(), Operation::Fill(stone())))?;
    let filled = ["......", ".####.", ".####.", ".####.", ".####.", "......"];
    let empty = ["......"; 6];
    assert_eq!(grid.layer(59, X, Z), empty);
    assert_eq!(grid.layer(60, X, Z), filled);
    assert_eq!(grid.layer(61, X, Z), filled);
    assert_eq!(grid.layer(62, X, Z), empty);
    // The block that was stone already is no change.
    assert_eq!(changes.blocks.len(), 31);
    // Chunk by chunk, each from the bottom up.
    let mut order: Vec<_> = changes
        .blocks
        .iter()
        .map(|c| [c.pos[0] >> 4, c.pos[2] >> 4])
        .collect();
    order.dedup();
    assert_eq!(order, [[-1, -1], [0, -1], [-1, 0], [0, 0]]);
    assert_eq!(changes.blocks[0].pos, [-2, 60, -2]);
    assert_eq!(changes.blocks[1].pos, [-1, 60, -2]);
    Ok(())
}

#[test]
fn replace_and_masks_only_touch_what_they_name() -> Result {
    let mut grid = Grid::default();
    grid.fill([-2, 60, -2], [1, 60, -1], DIRT);
    grid.set([-1, 60, -1], Cell::plain(STAIRS + 1));
    let original = grid.clone();
    let replace = Operation::Replace {
        from: Mask::Blocks([DIRT].into()),
        to: stone(),
    };
    run(&mut grid, &plan(border(), replace.clone()))?;
    assert_eq!(
        grid.layer(60, X, Z),
        ["......", ".####.", ".#>##.", "......", "......", "......"]
    );

    // The plan's mask restricts the operation's own.
    let mut masked = plan(border(), replace);
    masked.mask = Mask::Inside(Selection::new([-2, 60, -2], [-1, 60, -2]));
    let mut grid = original.clone();
    run(&mut grid, &masked)?;
    assert_eq!(
        grid.layer(60, X, Z),
        ["......", ".##dd.", ".d>dd.", "......", "......", "......"]
    );

    let cases = [
        // Every facing is the same block, but one state.
        (Mask::Blocks([STAIRS].into()), 1),
        (Mask::States([STAIRS + 1].into()), 1),
        (Mask::States([STAIRS].into()), 0),
        (Mask::Air, 24),
        (Mask::Air.inverted(), 8),
        (Mask::Blocks(BTreeSet::new()), 0),
        (Mask::States(BTreeSet::new()).inverted(), 32),
        (Mask::All(vec![]), 32),
        (
            Mask::All(vec![
                Mask::Air.inverted(),
                Mask::Blocks([DIRT].into()).inverted(),
            ]),
            1,
        ),
    ];
    for (mask, expected) in cases {
        let mut fill = plan(border(), Operation::Fill(stone()));
        fill.mask = mask.clone();
        let blocks = prepare(&original, &fill)?.preview().blocks;
        assert_eq!(blocks, expected, "{mask:?}");
    }
    let deep = (0..40).fold(Mask::Any, |mask, _| mask.inverted());
    let mut fill = plan(border(), Operation::Fill(stone()));
    fill.mask = deep;
    assert_eq!(prepare(&original, &fill), Err(EditError::MaskDepth));
    Ok(())
}

#[test]
fn outline_writes_the_faces_and_hollow_the_inside() -> Result {
    let mut grid = Grid::default();
    let room = Selection::new([-3, 60, -3], [1, 62, 1]);
    run(&mut grid, &plan(room, Operation::Outline(stone())))?;
    let full = ["#####.", "#####.", "#####.", "#####.", "#####.", "......"];
    let ring = ["#####.", "#...#.", "#...#.", "#...#.", "#####.", "......"];
    assert_eq!(grid.layer(60, X, Z), full);
    assert_eq!(grid.layer(61, X, Z), ring);
    assert_eq!(grid.layer(62, X, Z), full);

    let mut grid = Grid::default();
    grid.fill(room.min(), room.max(), STONE);
    let hollow = |walls| {
        plan(
            room,
            Operation::Hollow {
                walls,
                inside: Pattern::air(),
            },
        )
    };
    let solid = grid.clone();
    run(&mut grid, &hollow(1))?;
    assert_eq!(grid.layer(60, X, Z), full);
    assert_eq!(grid.layer(61, X, Z), ring);
    assert_eq!(grid.layer(62, X, Z), full);
    // Walls as thick as the room leave nothing to clear. Zero counts as one.
    assert!(prepare(&solid, &hollow(2))?.changes().is_empty());
    assert!(prepare(&solid, &hollow(u32::MAX))?.changes().is_empty());
    assert_eq!(prepare(&solid, &hollow(0))?.preview().blocks, 9);
    Ok(())
}

/// An L of stairs, a chest and a display, astride the border at X = 0.
fn scene() -> Grid {
    let mut grid = Grid::default();
    grid.set([-1, 60, -2], Cell::plain(STAIRS)); // north
    grid.set([0, 60, -2], Cell::plain(STAIRS + 1)); // east
    grid.set([-1, 60, -1], chest(b"loot"));
    grid.add(display(1, [0.25, 60.5, -0.75], 90.0));
    grid
}

fn scene_box() -> Selection {
    Selection::new([-1, 60, -2], [0, 60, -1])
}

fn copied(grid: &Grid, origin: Pos) -> std::result::Result<Arc<Clipboard>, EditError> {
    copy(grid, &Registry, &scene_box(), &Mask::Any, origin, u64::MAX).map(Arc::new)
}

fn paste(clipboard: &Arc<Clipboard>, origin: Pos, transform: Transform) -> Operation {
    Operation::Paste {
        clipboard: Arc::clone(clipboard),
        origin,
        transform,
        air: true,
    }
}

#[test]
fn cut_leaves_later_contents_and_displays_alone() -> Result {
    let mut grid = scene();
    let source = copied(&grid, [0; 3])?;
    let pos = [-1, 60, -1];
    grid.set(pos, chest(b"changed"));
    grid.set([0, 60, -1], Cell::plain(STONE));
    grid.add(display(2, [0.5, 60.5, -0.5], 0.0));
    let cut = prepare(&grid, &plan(scene_box(), Operation::Cut(source)))?;
    for change in &cut.changes().blocks {
        assert_eq!(
            grid.write(change.pos, &change.old, &change.new),
            change.pos != pos
        );
    }
    for change in &cut.changes().displays {
        grid.write_display(change);
    }
    assert_eq!(grid.cell(pos), Some(chest(b"changed")));
    assert_eq!(grid.cell([0, 60, -1]), Some(Cell::plain(STONE)));
    assert_eq!(grid.all_displays(), [&display(2, [0.5, 60.5, -0.5], 0.0)]);
    Ok(())
}

#[test]
fn cut_compares_the_exact_display_position_in_the_original_selection() -> Result {
    let mut grid = Grid::default();
    // Relative to x = -1 this becomes 1.1, which cannot round-trip to 0.1.
    let original = display(1, [0.1, 60.5, -0.75], 90.0);
    grid.add(original.clone());
    let cut = Operation::Cut(copied(&grid, [0; 3])?);
    let other = scene_box().moved([1, 0, 0]).ok_or("invalid selection")?;
    assert!(matches!(
        prepare(&grid, &plan(other, cut.clone())),
        Err(EditError::Clipboard)
    ));
    let edit = prepare(&grid, &plan(scene_box(), cut))?;
    let [DisplayChange::Removed(removed)] = edit.changes().displays.as_slice() else {
        return Err("expected one display removal".into());
    };
    assert!(same_display(&original, removed));
    Ok(())
}

#[test]
fn cut_and_paste_move_blocks_contents_and_displays() -> Result {
    let mut grid = scene();
    let clipboard = copied(&grid, [-1, 60, -2])?;
    run(
        &mut grid,
        &plan(scene_box(), Operation::Cut(clipboard.clone())),
    )?;
    assert_eq!(grid, Grid::default());
    run(
        &mut grid,
        &plan(
            scene_box(),
            paste(&clipboard, [-17, 70, 15], Transform::IDENTITY),
        ),
    )?;
    assert_eq!(
        grid.layer(70, [-18, -15], [14, 17]),
        ["....", ".^>.", ".C..", "...."]
    );
    assert_eq!(grid.cell([-17, 70, 16]), Some(chest(b"loot")));
    let displays = grid.all_displays();
    assert_eq!(displays.len(), 1);
    assert_eq!(displays[0].position, [-15.75, 70.5, 16.25]);
    assert_eq!(displays[0].yaw, 90.0);
    Ok(())
}

#[test]
fn a_pasted_scene_turns_and_mirrors_with_its_contents() -> Result {
    // About the block at the scene's north-west corner, pasted at the origin.
    // Unturned: ^> above C, the display in the block south-east of ^.
    let cases = [
        (
            Transform::IDENTITY.turned(1),
            ["......", "......", "......", "..C>..", "...v..", "......"],
            [-0.25, 60.5, 1.25],
            180.0,
        ),
        (
            Transform::IDENTITY.turned(2),
            ["......", "......", "...C..", "..<v..", "......", "......"],
            [-0.25, 60.5, -0.25],
            270.0,
        ),
        (
            Transform::IDENTITY.turned(-1),
            ["......", "......", "...^..", "...<C.", "......", "......"],
            [1.25, 60.5, -0.25],
            0.0,
        ),
        (
            Transform::IDENTITY.mirrored_x(),
            ["......", "......", "......", "..<^..", "...C..", "......"],
            [-0.25, 60.5, 1.25],
            270.0,
        ),
        (
            Transform::IDENTITY.mirrored_z(),
            ["......", "......", "...C..", "...v>.", "......", "......"],
            [1.25, 60.5, -0.25],
            90.0,
        ),
    ];
    let clipboard = copied(&scene(), [-1, 60, -2])?;
    for (transform, expected, position, yaw) in cases {
        let mut grid = Grid::default();
        run(
            &mut grid,
            &plan(scene_box(), paste(&clipboard, [0, 60, 0], transform)),
        )?;
        assert_eq!(grid.layer(60, X, Z), expected, "{transform:?}");
        let displays = grid.all_displays();
        assert_eq!(displays.len(), 1);
        assert_eq!(displays[0].position, position, "{transform:?}");
        assert_eq!(displays[0].yaw, yaw, "{transform:?}");
        assert_eq!(displays[0].pitch, 12.0);
        let chests: Vec<_> = Selection::new([-3, 60, -3], [2, 60, 2])
            .positions()
            .filter_map(|pos| grid.cell(pos))
            .filter(|cell| cell.state == CHEST)
            .collect();
        assert_eq!(chests, [chest(b"loot")]);
    }
    Ok(())
}

#[test]
fn a_display_on_a_block_face_stays_in_the_paste_mask() -> Result {
    let mut source = Grid::default();
    source.add(display(1, [-1.0, 60.0, -2.0], 0.0));
    let clip = copied(&source, [-1, 60, -2])?;
    for by in Transform::all() {
        for dest in [[64, 60, 64], [-64, 60, -64]] {
            let mut out = Grid::default();
            let mut edit = plan(scene_box(), paste(&clip, dest, by));
            let block = Selection::new(dest, dest);
            edit.mask = Mask::Inside(block);
            run(&mut out, &edit)?;
            let displays = out.all_displays();
            assert_eq!(displays.len(), 1, "{by:?} at {dest:?}");
            assert!(block.contains_point(displays[0].position));
        }
    }
    Ok(())
}

#[test]
fn transforms_form_a_group_and_keep_points_in_their_blocks() -> Result {
    let pos = [2, 5, -7];
    let point = [2.25, 5.5, -6.125];
    let floor = |p: [f64; 3]| p.map(|n| n.floor() as i32);
    for by in Transform::all() {
        assert_eq!(floor(by.point(point)), by.block(pos).ok_or("overflow")?);
        let [x, y, z] = by.block(pos).ok_or("overflow")?;
        assert_eq!(by.turned(1).block(pos), Some([-z, y, x]));
        assert_eq!(by.turned(-3), by.turned(1));
        assert_eq!(by.mirrored_x().block(pos), Some([-x, y, z]));
        assert_eq!(by.mirrored_z().block(pos), Some([x, y, -z]));
        assert_eq!(by.mirrored_x().mirrored_x(), by);
        assert_eq!(by.mirrored_z().mirrored_z(), by);
        assert!((0.0..360.0).contains(&by.yaw(-1e-9)));
        // Turning in one step or two gives the same clipboard.
        let clipboard = copied(&scene(), [3, 60, 1])?;
        assert_eq!(
            clipboard
                .oriented(&Registry, by)?
                .oriented(&Registry, Transform::IDENTITY.turned(1))?,
            clipboard.oriented(&Registry, by.turned(1))?
        );
    }
    Ok(())
}

#[test]
fn a_paste_can_leave_air_and_holes_alone_and_never_repeats_an_id() -> Result {
    let mut grid = Grid::default();
    grid.fill([-3, 60, -3], [2, 60, 2], DIRT);
    let clipboard = copied(&scene(), [-1, 60, -2])?;
    let mut without_air = plan(
        scene_box(),
        Operation::Paste {
            clipboard: Arc::clone(&clipboard),
            origin: [0, 60, 0],
            transform: Transform::IDENTITY,
            air: false,
        },
    );
    run(&mut grid, &without_air)?;
    assert_eq!(
        grid.layer(60, X, Z),
        ["dddddd", "dddddd", "dddddd", "ddd^>d", "dddCdd", "dddddd"]
    );
    // Once more after another edit: a new display, not the same one again.
    without_air.base = head(1);
    let again = without_air.prepare(
        &grid,
        &Registry,
        &head(1),
        Limits::default(),
        Bounds::default(),
        |_| true,
    )?;
    assert!(again.changes().blocks.is_empty());
    grid.apply(again.changes());
    assert_eq!(grid.all_displays().len(), 2);

    let holes = copy(
        &scene(),
        &Registry,
        &scene_box(),
        &Mask::Blocks([STAIRS].into()),
        [-1, 60, -2],
        u64::MAX,
    )?;
    let mut grid = Grid::default();
    grid.fill([-3, 60, -3], [2, 60, 2], DIRT);
    run(
        &mut grid,
        &plan(
            scene_box(),
            paste(&Arc::new(holes), [0, 60, 0], Transform::IDENTITY),
        ),
    )?;
    assert_eq!(grid.layer(60, X, Z)[3..5], ["ddd^>d", "dddddd"]);

    // Pasting with the selection as mask keeps both kinds of content inside.
    let mut inside = plan(
        Selection::new([0, 60, 0], [0, 60, 1]),
        paste(&clipboard, [0, 60, 0], Transform::IDENTITY),
    );
    inside.mask = Mask::Inside(inside.selection);
    let changes = run(&mut Grid::default(), &inside)?;
    assert_eq!(changes.blocks.len(), 2);
    assert!(changes.displays.is_empty());
    Ok(())
}

#[test]
fn custom_blocks_travel_with_their_data_and_refuse_an_unknown_turn() -> Result {
    let mut grid = Grid::default();
    let lamp = custom(r#"{"id":"demo:lamp"}"#);
    grid.set([-1, 60, -2], lamp.clone());
    let clipboard = copied(&grid, [-1, 60, -2])?;
    let turned = Transform::IDENTITY.turned(1);
    let changes = run(
        &mut Grid::default(),
        &plan(scene_box(), paste(&clipboard, [0, 60, 0], turned)),
    )?;
    assert_eq!(changes.blocks.len(), 1);
    assert_eq!(changes.blocks[0].new, lamp);
    assert_eq!(changes.blocks[0].new.state, CUSTOM);

    grid.set(
        [-1, 60, -2],
        custom(r#"{"id":"demo:chair","properties":{"facing":"north"}}"#),
    );
    let clipboard = copied(&grid, [-1, 60, -2])?;
    let paste = |by| plan(scene_box(), paste(&clipboard, [0, 60, 0], by));
    assert_eq!(
        prepare(&Grid::default(), &paste(turned)),
        Err(EditError::Orientation)
    );
    assert!(prepare(&Grid::default(), &paste(Transform::IDENTITY)).is_ok());

    let mut matrix = display(1, [0.5; 3], 0.0);
    matrix.mirrors = false;
    let clipboard = Clipboard::new([1; 3], [0; 3], vec![None], vec![matrix])?;
    assert!(clipboard.oriented(&Registry, turned).is_ok());
    assert_eq!(
        clipboard.oriented(&Registry, Transform::IDENTITY.mirrored_z()),
        Err(EditError::Orientation)
    );
    Ok(())
}

#[test]
fn patterns_are_reproducible_and_follow_their_weights() -> Result {
    let grid = Grid::default();
    let mixed = Pattern::Weighted(vec![
        (3, Cell::plain(STONE)),
        (0, Cell::plain(CHEST)),
        (1, Cell::plain(DIRT)),
    ]);
    let mut fill = plan(
        Selection::new([-32, 60, -32], [31, 63, 31]),
        Operation::Fill(mixed.clone()),
    );
    let first = prepare(&grid, &fill)?;
    assert_eq!(first, prepare(&grid, &fill)?);
    let mut counts = BTreeMap::new();
    for change in &first.changes().blocks {
        *counts.entry(change.new.state).or_insert(0) += 1;
    }
    assert_eq!(counts.keys().copied().collect::<Vec<_>>(), [STONE, DIRT]);
    assert!((11_900..12_700).contains(&counts[&STONE]), "{counts:?}");
    // The block at a position does not depend on the rest of the selection.
    let part = plan(
        Selection::new([-5, 61, 3], [4, 62, 9]),
        Operation::Fill(mixed),
    );
    for change in prepare(&grid, &part)?.changes().blocks.iter() {
        assert!(first.changes().blocks.contains(change));
    }
    fill.seed += 1;
    assert_ne!(first.changes(), prepare(&grid, &fill)?.changes());

    for weights in [vec![], vec![(0, Cell::plain(STONE))]] {
        let empty = plan(border(), Operation::Fill(Pattern::Weighted(weights)));
        assert_eq!(prepare(&grid, &empty), Err(EditError::EmptyPattern));
    }
    let unknown = plan(border(), Operation::Fill(Pattern::One(Cell::plain(999))));
    assert_eq!(prepare(&grid, &unknown), Err(EditError::UnknownState(999)));
    Ok(())
}

#[test]
fn a_clipboard_repeats_through_negative_coordinates() -> Result {
    let tile = Clipboard::new(
        [2, 1, 2],
        [0; 3],
        vec![
            Some(Cell::plain(STONE)),
            Some(Cell::plain(DIRT)),
            None,
            Some(Cell::plain(STAIRS)),
        ],
        vec![],
    )?;
    let mut grid = Grid::default();
    grid.set([-2, 60, -1], Cell::plain(CHEST));
    run(
        &mut grid,
        &plan(
            border(),
            Operation::Fill(Pattern::Repeat {
                clipboard: Arc::new(tile),
                anchor: [0, 0, 0],
            }),
        ),
    )?;
    let expected = ["......", ".#d#d.", ".C^.^.", ".#d#d.", "..^.^.", "......"];
    assert_eq!(grid.layer(60, X, Z), expected);
    Ok(())
}

#[test]
fn a_plan_replays_and_goes_stale() -> Result {
    let grid = scene();
    let mut fill = plan(
        Selection::new([-600, 60, 0], [-1, 60, 16]),
        Operation::Fill(stone()),
    );
    fill.limits.chunks = 100;
    let preview = prepare(&grid, &fill)?;
    assert_eq!(preview, prepare(&grid, &fill)?);
    let shown = preview.preview();
    assert_eq!(shown.blocks, 600 * 17);
    assert_eq!(shown.displays, 0);
    assert_eq!(shown.chunks.len(), 38 * 2);
    assert_eq!(shown.regions, [[-2, 0], [-1, 0]]);
    assert_eq!(shown.area, fill.selection);
    assert!(shown.memory >= shown.blocks * size_of::<Change>() as u64);

    let mut other_head = head(0);
    other_head.head = "next".into();
    for current in [head(1), other_head] {
        let result = fill.prepare(
            &grid,
            &Registry,
            &current,
            Limits::default(),
            Bounds::default(),
            |_| true,
        );
        assert_eq!(result, Err(EditError::Stale));
    }
    Ok(())
}

#[test]
fn every_check_refuses_before_a_block_is_read() {
    let fill = plan(
        Selection::new([-20, 60, 0], [19, 61, 0]),
        Operation::Fill(stone()),
    );
    let host = Limits::default();
    let refused = |plan: &Plan, host: Limits, allow: bool| {
        let grid = Grid::default();
        let result = plan.prepare(&grid, &Registry, &head(0), host, Bounds::default(), |_| {
            allow
        });
        assert_eq!(grid.reads.get(), 0, "read before the checks passed");
        result.err()
    };
    let limit = |change: fn(&mut Limits)| {
        let mut limits = host;
        change(&mut limits);
        limits
    };
    assert_eq!(refused(&fill, host, false), Some(EditError::Forbidden));
    let blocks = limit(|l| l.blocks = 79);
    let chunks = limit(|l| l.chunks = 3);
    let memory = limit(|l| l.memory = 80);
    let too_many = Some(EditError::TooManyBlocks { limit: 79 });
    let chunky = Some(EditError::TooManyChunks {
        chunks: 4,
        limit: 3,
    });
    let hungry = Some(EditError::TooMuchMemory { limit: 80 });
    for (limits, expected) in [(blocks, too_many), (chunks, chunky), (memory, hungry)] {
        // The host's limit and the plan's own work the same way.
        assert_eq!(refused(&fill, limits, true), expected);
        let mut own = fill.clone();
        own.limits = limits;
        assert_eq!(refused(&own, host, true), expected);
    }
    // A host cannot raise the fixed maximum.
    let huge = plan(
        Selection::new([0, -64, 0], [127, 64, 127]),
        Operation::Fill(stone()),
    );
    assert_eq!(
        refused(&huge, limit(|l| l.blocks = u64::MAX), true),
        Some(EditError::TooManyBlocks {
            limit: MAX_EDIT_BLOCKS
        })
    );
    let everything = plan(
        Selection::new([i32::MIN; 3], [i32::MAX; 3]),
        Operation::Clear,
    );
    assert_eq!(everything.selection.volume(), u64::MAX);
    assert_eq!(
        refused(&everything, host, true),
        Some(EditError::OutOfWorld)
    );
}

#[test]
fn a_paste_is_checked_where_it_lands() -> Result {
    let clipboard = copied(&scene(), [-1, 60, -2])?;
    let mut pasted = plan(
        scene_box(),
        paste(&clipboard, [0, 60, 0], Transform::IDENTITY),
    );
    let forbidden = [1, 60, 1];
    let attempt = |plan: &Plan| {
        plan.prepare(
            &Grid::default(),
            &Registry,
            &head(0),
            Limits::default(),
            Bounds::default(),
            |area| !area.contains(forbidden),
        )
    };
    assert_eq!(attempt(&pasted), Err(EditError::Forbidden));
    // Turned away from the border it is fine.
    pasted.operation = paste(&clipboard, [0, 60, 0], Transform::IDENTITY.turned(2));
    assert!(attempt(&pasted).is_ok());
    pasted.physics = PhysicsPolicy::Neighbors;
    assert_eq!(attempt(&pasted), Err(EditError::NeighborsUnavailable));
    for origin in [[i32::MAX, 60, 0], [0, 320, 0], [0, -65, 0]] {
        let away = plan(scene_box(), paste(&clipboard, origin, Transform::IDENTITY));
        assert_eq!(attempt(&away), Err(EditError::OutOfWorld), "{origin:?}");
    }
    Ok(())
}

#[test]
fn edges_of_the_world_and_of_the_input_do_not_panic() -> Result {
    let mut grid = Grid::default();
    let one = |pos| plan(Selection::new(pos, pos), Operation::Fill(stone()));
    for pos in [
        [0, -64, 0],
        [0, 319, 0],
        [-29_999_984, 0, 29_999_984],
        [-1, 0, -1],
    ] {
        assert_eq!(run(&mut grid, &one(pos))?.blocks.len(), 1, "{pos:?}");
    }
    for pos in [[0, -65, 0], [0, 320, 0], [29_999_985, 0, 0], [i32::MIN; 3]] {
        assert_eq!(prepare(&grid, &one(pos)), Err(EditError::OutOfWorld));
    }
    // One block is all face and no inside.
    let single = Selection::new([5, 5, 5], [5, 5, 5]);
    assert_eq!(
        prepare(&grid, &plan(single, Operation::Outline(stone())))?
            .preview()
            .blocks,
        1
    );
    // A chunk that is not loaded is an error, not air.
    grid.loaded = Some(Selection::new([0, 0, 0], [15, 100, 15]));
    let across = plan(
        Selection::new([15, 60, 0], [16, 60, 0]),
        Operation::Fill(stone()),
    );
    assert_eq!(prepare(&grid, &across), Err(EditError::Unloaded));

    let too_large = Clipboard::new([129, 128, 128], [0; 3], vec![], vec![]);
    assert_eq!(
        too_large,
        Err(EditError::TooManyBlocks {
            limit: MAX_EDIT_BLOCKS
        })
    );
    assert_eq!(
        Clipboard::new([u32::MAX; 3], [0; 3], vec![], vec![]),
        Err(EditError::OutOfWorld)
    );
    for (size, cells) in [([0, 1, 1], 0), ([2, 1, 1], 1)] {
        assert_eq!(
            Clipboard::new(size, [0; 3], vec![None; cells], vec![]),
            Err(EditError::Clipboard)
        );
    }
    let lost = display(1, [f64::NAN, 0.0, 0.0], 0.0);
    assert_eq!(
        Clipboard::new([1; 3], [0; 3], vec![None], vec![lost]),
        Err(EditError::Clipboard)
    );
    let large = Selection::new([0, 0, 0], [128, 127, 127]);
    assert_eq!(
        copy(&grid, &Registry, &large, &Mask::Any, [0; 3], u64::MAX),
        Err(EditError::TooManyBlocks {
            limit: MAX_EDIT_BLOCKS
        })
    );
    Ok(())
}

#[test]
fn block_entities_count_towards_the_memory_limit() -> Result {
    let mut grid = Grid::default();
    grid.set([0, 60, 0], chest(&[7; 4096]));
    let mut clear = plan(Selection::new([0, 60, 0], [1, 60, 0]), Operation::Clear);
    clear.limits.memory = 1024;
    assert_eq!(
        prepare(&grid, &clear),
        Err(EditError::TooMuchMemory { limit: 1024 })
    );
    clear.limits.memory = 8192;
    assert!(prepare(&grid, &clear)?.preview().memory > 4096);
    assert_eq!(
        copy(&grid, &Registry, &clear.selection, &Mask::Any, [0; 3], 1024),
        Err(EditError::TooMuchMemory { limit: 1024 })
    );
    Ok(())
}

#[test]
fn undo_keeps_another_builders_blocks_and_names_them() -> Result {
    let mut grid = scene();
    let before = grid.clone();
    let first = run(&mut grid, &plan(border(), Operation::Clear))?;
    let mut fill = plan(border(), Operation::Fill(stone()));
    fill.mask = Mask::Inside(Selection::new([-1, 60, -2], [-1, 60, -1]));
    // Somebody else builds where the stairs and the chest were.
    run(&mut grid, &fill)?;
    // Records come back from the journal the way they went in.
    let reloaded = Batch::decode(&batches(first.clone())[0].encode())?.changes;
    assert_eq!(reloaded, first);
    let none = HashSet::new();
    let back = undo(&grid, reloaded, &none)?;
    assert_eq!(
        back.conflicts,
        [Conflict::Block([-1, 60, -2]), Conflict::Block([-1, 60, -1])]
    );
    grid.apply(&back.changes);
    assert_eq!(grid.layer(60, X, Z)[1..3], ["..#>..", "..#..."]);
    assert_eq!(grid.all_displays(), before.all_displays());

    // Redo clears again what undo restored, and only that.
    let again = redo(&grid, back.changes.clone(), &none);
    assert_eq!(again?.changes, Changes::default(), "undo is not undone yet");
    let again = redo(&grid, first, &none)?;
    assert_eq!(again.conflicts, back.conflicts);
    grid.apply(&again.changes);
    assert_eq!(grid.layer(60, X, Z)[1..3], ["..#...", "..#..."]);
    assert!(grid.all_displays().is_empty());
    Ok(())
}

#[test]
fn undo_notices_changed_contents_and_displays_and_ignores_skipped_blocks() -> Result {
    let mut grid = Grid::default();
    let clipboard = copied(&scene(), [-1, 60, -2])?;
    let edit = run(
        &mut grid,
        &plan(
            scene_box(),
            paste(&clipboard, [0, 60, 0], Transform::IDENTITY),
        ),
    )?;
    grid.set([0, 60, 1], chest(b"loot and more"));
    let mut moved = grid.all_displays()[0].clone();
    let id = moved.id;
    moved.yaw = 91.0;
    grid.add(moved);
    let skipped = HashSet::from([Conflict::Block([1, 60, 0])]);
    let back = undo(&grid, edit.clone(), &skipped)?;
    assert_eq!(
        back.conflicts,
        [Conflict::Block([0, 60, 1]), Conflict::Display(id)]
    );
    let positions: Vec<_> = back.changes.blocks.iter().map(|c| c.pos).collect();
    assert_eq!(positions, [[0, 60, 0]]);
    assert!(back.changes.displays.is_empty());
    // A display the engine refused is nobody's conflict either.
    let skipped = HashSet::from([Conflict::Display(id)]);
    let back = undo(&grid, edit, &skipped)?;
    assert_eq!(back.conflicts, [Conflict::Block([0, 60, 1])]);
    Ok(())
}

#[test]
fn rollback_leaves_a_display_another_builder_turned() -> Result {
    let mut grid = Grid::default();
    let placed = display(9, [0.5, 60., 0.5], 0.);
    let id = placed.id;
    grid.add(Display {
        yaw: 90.,
        ..placed.clone()
    });
    let back = rollback(
        &grid,
        Changes {
            blocks: Vec::new(),
            displays: vec![DisplayChange::Added(placed)],
        },
    )?;
    assert!(back.changes.is_empty());
    assert_eq!(back.conflicts, [Conflict::Display(id)]);
    Ok(())
}

#[test]
fn rollback_works_from_every_point_and_twice() -> Result {
    let mut before = scene();
    before.fill([-2, 61, -2], [1, 61, 1], DIRT);
    let clipboard = copied(&before, [-1, 60, -2])?;
    let turned = paste(&clipboard, [0, 60, -1], Transform::IDENTITY.turned(1));
    let mut both = prepare(&before, &plan(border(), Operation::Clear))?.changes;
    both.displays
        .extend(prepare(&before, &plan(border(), turned))?.changes.displays);
    for written in 0..=both.blocks.len() + both.displays.len() {
        let mut grid = before.clone();
        for change in both.blocks.iter().take(written) {
            assert!(grid.write(change.pos, &change.old, &change.new));
        }
        let displays = written.saturating_sub(both.blocks.len());
        for change in both.displays.iter().take(displays) {
            grid.write_display(change);
        }
        let back = rollback(&grid, both.clone())?;
        assert!(back.conflicts.is_empty());
        grid.apply(&back.changes);
        assert_eq!(grid, before, "after {written} writes");
        assert!(rollback(&grid, both.clone())?.changes.is_empty());
    }
    Ok(())
}

#[test]
fn plan_changes_include_inventories_and_display_transforms() {
    let mut changes = Changes {
        blocks: vec![Change {
            pos: [1, 60, 2],
            old: chest(b"occupied"),
            new: Cell::plain(STONE),
        }],
        displays: vec![DisplayChange::Added(display(1, [1.5, 61., 2.5], 0.))],
    };
    let reviewed = changes.digest();
    assert_eq!(reviewed, changes.clone().digest());
    changes.blocks[0].old = chest(b"empty");
    assert_ne!(reviewed, changes.digest());
    changes.blocks[0].old = chest(b"occupied");
    changes.displays[0] = DisplayChange::Added(display(1, [1.5, 61., 2.5], 90.));
    assert_ne!(reviewed, changes.digest());
}

#[test]
fn records_round_trip_and_damage_is_never_partial() -> Result {
    let mut changes = Changes {
        blocks: vec![
            Change {
                pos: [-1, 60, i32::MIN],
                old: chest(b"loot"),
                new: custom("{}"),
            },
            Change {
                pos: [16, -64, 0],
                old: Cell::default(),
                new: Cell::plain(STONE),
            },
        ],
        displays: vec![
            DisplayChange::Added(display(1, [0.1, -2.5, 3.0], 45.5)),
            DisplayChange::Removed(display(2, [0.0; 3], 0.0)),
        ],
    };
    let batch = Batch {
        number: 3,
        changes: changes.clone(),
    };
    let bytes = batch.encode();
    assert_eq!(Batch::decode(&bytes)?, batch);
    for end in 0..bytes.len() {
        assert_eq!(Batch::decode(&bytes[..end]), Err(EditError::Record));
    }
    let mut longer = bytes;
    longer.push(0);
    assert_eq!(Batch::decode(&longer), Err(EditError::Record));

    let filler = changes.blocks[1].clone();
    changes.blocks.resize(MAX_BATCH_CHANGES + 1, filler);
    let cut = batches(changes.clone());
    assert_eq!(cut.len(), 2);
    assert_eq!([cut[0].number, cut[1].number], [0, 1]);
    assert_eq!(cut[1].changes.blocks.len(), 1);
    assert_eq!(cut[1].changes.displays, changes.displays);
    assert!(batches(Changes::default()).is_empty());
    Ok(())
}

/// One stair and a chest in a row, with a display, in Sponge v3.
fn schematic(entity: &str) -> Result<Vec<u8>> {
    schematic_with(entity, "minecraft:chest", 5141)
}

/// A display's data that the engine reads as it is.
fn same(data: &[u8]) -> Option<Vec<u8>> {
    Some(data.to_vec())
}

/// The same with another block entity in place of the chest.
fn schematic_with(entity: &str, block: &str, data_version: i32) -> Result<Vec<u8>> {
    schematic_of(entity, block, block, &[], data_version)
}

/// The same with the ID of the block entity and more of its fields.
fn schematic_of(
    entity: &str,
    block: &str,
    id: &str,
    fields: &[u8],
    data_version: i32,
) -> Result<Vec<u8>> {
    use std::io::Write;
    fn tag(out: &mut Vec<u8>, id: u8, name: &str) {
        out.push(id);
        text(out, name);
    }
    fn text(out: &mut Vec<u8>, value: &str) {
        out.extend((value.len() as u16).to_be_bytes());
        out.extend(value.as_bytes());
    }
    fn int(out: &mut Vec<u8>, name: &str, value: i32) {
        tag(out, 3, name);
        out.extend(value.to_be_bytes());
    }
    let mut doc = vec![10, 0, 0];
    tag(&mut doc, 10, "Schematic");
    int(&mut doc, "Version", 3);
    int(&mut doc, "DataVersion", data_version);
    for (name, value) in [("Width", 2_u16), ("Height", 1), ("Length", 1)] {
        tag(&mut doc, 2, name);
        doc.extend(value.to_be_bytes());
    }
    tag(&mut doc, 11, "Offset");
    doc.extend([3_i32, -2, 0, 1].into_iter().flat_map(i32::to_be_bytes));
    tag(&mut doc, 10, "Blocks");
    tag(&mut doc, 10, "Palette");
    int(&mut doc, "minecraft:oak_stairs[facing=east]", 5);
    int(&mut doc, &format!("{block}[facing=north]"), 9);
    doc.push(0);
    tag(&mut doc, 7, "Data");
    doc.extend(2_i32.to_be_bytes());
    doc.extend([5, 9]);
    tag(&mut doc, 9, "BlockEntities");
    doc.extend([10, 0, 0, 0, 1]);
    tag(&mut doc, 8, "Id");
    text(&mut doc, id);
    tag(&mut doc, 11, "Pos");
    doc.extend([3_i32, 1, 0, 0].into_iter().flat_map(i32::to_be_bytes));
    tag(&mut doc, 10, "Data");
    int(&mut doc, "loot", 64);
    tag(&mut doc, 1, "allow_op_features");
    doc.push(1);
    doc.extend(fields);
    doc.extend([0; 3]); // Data, entry, Blocks
    tag(&mut doc, 9, "Entities");
    doc.extend([10, 0, 0, 0, 1]);
    tag(&mut doc, 8, "Id");
    text(&mut doc, entity);
    tag(&mut doc, 9, "Pos");
    doc.extend([6, 0, 0, 0, 3]);
    doc.extend([0.25_f64, 0.5, 0.75].into_iter().flat_map(f64::to_be_bytes));
    tag(&mut doc, 10, "Data");
    tag(&mut doc, 9, "Rotation");
    doc.extend([5, 0, 0, 0, 2]);
    doc.extend([90.0_f32, 12.0].into_iter().flat_map(f32::to_be_bytes));
    doc.extend([0; 4]); // Data, entry, Schematic, root
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(&doc)?;
    Ok(gzip.finish()?)
}

#[test]
fn a_schematic_pastes_turns_and_undoes_like_any_clipboard() -> Result {
    use atoll_world::chunk::schematic::Schematic;
    let resolve = |name: &str| match name {
        "minecraft:oak_stairs[facing=east]" => Some(STAIRS + 1),
        "minecraft:chest[facing=north]" => Some(CHEST),
        _ => None,
    };
    let known = |name: &str| resolve(name).is_some();
    let file = Schematic::import(&schematic("minecraft:item_display")?, known)?;
    let clipboard = clipboard_from_schematic(&file, 5141, &resolve, &same)?;
    assert_eq!(*clipboard.omitted(), Omitted::default());
    assert_eq!(clipboard.offset(), [-2, 0, 1]);
    let clipboard = Arc::new(clipboard);

    let mut grid = Grid::default();
    grid.fill([-3, 60, -3], [2, 60, 2], DIRT);
    let before = grid.clone();
    // Unturned at the origin: X -2 and -1, Z 1. A clockwise turn sends (x, z)
    // to (-z, x).
    let edit = run(
        &mut grid,
        &plan(
            border(),
            paste(&clipboard, [0, 60, 0], Transform::IDENTITY.turned(1)),
        ),
    )?;
    assert_eq!(
        grid.layer(60, X, Z),
        ["dddddd", "ddvddd", "ddCddd", "dddddd", "dddddd", "dddddd"]
    );
    let nbt = b"\x0a\x08\0\x02id\0\x0fminecraft:chest\x03\0\x04loot\0\0\0\x40\0";
    assert_eq!(
        grid.cell([-1, 60, -1]),
        Some(Cell::with_entity(CHEST, nbt.to_vec()))
    );
    let shown = grid.all_displays()[0].clone();
    assert_eq!(shown.position, [-0.75, 60.5, -1.75]);
    assert_eq!((shown.yaw, shown.pitch), (180.0, 12.0));
    assert_eq!(
        &shown.data[..],
        b"\x0a\x08\0\x02id\0\x16minecraft:item_display\0"
    );
    let back = undo(&grid, edit, &HashSet::new())?;
    assert!(back.conflicts.is_empty());
    grid.apply(&back.changes);
    assert_eq!(grid, before);

    let file = Schematic::import(&schematic("minecraft:cow")?, known)?;
    let clipboard = clipboard_from_schematic(&file, 5141, &resolve, &same)?;
    assert_eq!(clipboard.omitted().entities, ["minecraft:cow"]);
    assert!(clipboard.displays().is_empty());
    assert_eq!(
        clipboard_from_schematic(&file, 5141, &|_| None, &same).err(),
        Some(EditError::UnknownName(
            "minecraft:chest[facing=north]".into()
        ))
    );
    Ok(())
}

#[test]
fn a_custom_item_in_a_schematic_becomes_a_plain_item() -> Result {
    use atoll_world::chunk::schematic::Schematic;
    let chest = |identity: &[u8]| {
        let mut item = b"\x0a\0\x04item\x0a\0\x15minecraft:custom_data".to_vec();
        item.extend(identity);
        item.extend(b"\x08\0\x05owner\0\x04kept\0\0");
        let id = "minecraft:chest";
        let file = schematic_of("minecraft:item_display", id, id, &item, 5141)?;
        Result::Ok(Schematic::import(&file, |_| true)?.nbt().to_vec())
    };
    assert_eq!(chest(b"\x08\0\x08atoll:id\0\x03any")?, chest(b"")?);
    Ok(())
}

#[test]
fn a_foreign_or_powerful_block_entity_is_left_out_and_reported() -> Result {
    use atoll_world::chunk::schematic::Schematic;
    let resolve = |name: &str| match name.split_once('[').map_or(name, |(name, _)| name) {
        "minecraft:oak_stairs" => Some(STAIRS + 1),
        _ => Some(CHEST),
    };
    let read = |block: &str, version| -> Result<Clipboard> {
        let bytes = schematic_with("minecraft:item_display", block, version)?;
        let file = Schematic::import(&bytes, |_| true)?;
        Ok(clipboard_from_schematic(&file, 5141, &resolve, &same)?)
    };
    // The block comes along, only its data does not.
    let empty = Cell::plain(CHEST);
    let old = read("minecraft:chest", 3465)?;
    assert_eq!(old.get([1, 0, 0]), Some(&empty));
    assert!(old.displays().is_empty());
    assert_eq!(
        *old.omitted(),
        Omitted {
            data_version: Some(3465),
            block_entities: 1,
            displays: 1,
            ..Omitted::default()
        }
    );
    for block in [
        "minecraft:command_block",
        "minecraft:chain_command_block",
        "minecraft:repeating_command_block",
        "minecraft:structure_block",
        "minecraft:jigsaw",
        "minecraft:test_instance_block",
    ] {
        let powerful = read(block, 5141)?;
        assert_eq!(powerful.get([1, 0, 0]), Some(&empty), "{block}");
        assert_eq!(powerful.omitted().operator_blocks, 1, "{block}");
        assert_eq!(powerful.omitted().data_version, None);
    }
    // A sign keeps its text and loses the right to run commands.
    let sign = read("minecraft:oak_sign", 5141)?;
    let data = sign
        .get([1, 0, 0])
        .and_then(|cell| cell.extra.as_ref()?.entity.clone())
        .ok_or("no sign data")?;
    let has = |name: &[u8]| data.windows(name.len()).any(|bytes| bytes == name);
    assert!(has(b"loot"));
    assert!(!has(b"allow_op_features"));

    // The preview names what is missing, also after a turn.
    let paste = paste(&Arc::new(old), [0, 60, 0], Transform::IDENTITY.turned(1));
    let preview = prepare(&Grid::default(), &plan(border(), paste))?.preview;
    assert_eq!(preview.omitted.data_version, Some(3465));
    assert_eq!(preview.omitted.block_entities, 1);
    Ok(())
}

#[test]
fn a_stacked_display_is_neither_cut_nor_copied_and_is_listed() -> Result {
    let mut grid = scene();
    let mut stacked = display(2, [0.5, 60.5, -1.5], 0.0);
    stacked.stacked = true;
    let id = stacked.id;
    grid.add(stacked.clone());
    let clipboard = copied(&grid, [0; 3])?;
    assert_eq!(clipboard.displays().len(), 1);
    assert_eq!(clipboard.omitted().stacked, [id]);
    let clear = prepare(&grid, &plan(scene_box(), Operation::Clear))?;
    assert_eq!(clear.preview().left, [Conflict::Display(id)]);
    assert_eq!(clear.preview().displays, 1);
    grid.apply(clear.changes());
    assert_eq!(grid.all_displays(), [&stacked]);

    // Stacked during the edit: the rollback cannot take it back, and says so.
    let added = Changes {
        blocks: Vec::new(),
        displays: vec![DisplayChange::Added(display(2, [0.5, 60.5, -1.5], 0.0))],
    };
    let back = rollback(&grid, added)?;
    assert!(back.changes.is_empty());
    assert_eq!(back.conflicts, [Conflict::Display(id)]);
    Ok(())
}

#[test]
fn a_block_entity_that_ticks_is_no_conflict() -> Result {
    let mut grid = Grid::default();
    let hopper = |ticks: &str| chest(format!("loot|{ticks}").as_bytes());
    grid.set([0, 60, 0], hopper("8"));
    let before = grid.clone();
    let one = Selection::new([0, 60, 0], [0, 60, 0]);
    let cut = prepare(&grid, &plan(one, Operation::Clear))?.changes;
    // It ticks between the plan and the write.
    grid.set([0, 60, 0], hopper("7"));
    assert!(rollback(&grid, cut.clone())?.changes.is_empty());
    grid.apply(&cut);
    let back = undo(&grid, cut.clone(), &HashSet::new())?;
    grid.apply(&back.changes);
    // The record kept the counter.
    assert_eq!(grid, before);
    grid.set([0, 60, 0], hopper("3"));
    let again = redo(&grid, cut, &HashSet::new())?;
    assert!(again.conflicts.is_empty());
    grid.set([0, 60, 0], chest(b"less|3"));
    let changes = again.changes.blocks[0].clone();
    assert!(!grid.write(changes.pos, &changes.old, &changes.new));
    Ok(())
}

#[test]
fn a_spawner_pastes_without_the_command_of_its_mob() -> Result {
    use atoll_world::chunk::schematic::Schematic;
    // SpawnData: { entity: { Command, Pos, id } }
    let mut fields = Vec::new();
    let mut name = |kind: u8, name: &str, value: &[u8]| {
        fields.push(kind);
        fields.extend((name.len() as u16).to_be_bytes());
        fields.extend(name.as_bytes());
        fields.extend(value);
    };
    let string = |value: &str| {
        let length = (value.len() as u16).to_be_bytes();
        [&length[..], value.as_bytes()].concat()
    };
    name(10, "SpawnData", &[]);
    name(10, "entity", &[]);
    name(8, "Command", &string("op somebody"));
    let rail: Vec<u8> = [5.5_f64, 60.0, 5.5]
        .into_iter()
        .flat_map(f64::to_be_bytes)
        .collect();
    name(9, "Pos", &[&[6, 0, 0, 0, 3][..], &rail[..]].concat());
    name(8, "id", &string("minecraft:command_block_minecart"));
    fields.extend([0; 2]);

    for (block, id) in [
        ("minecraft:spawner", "minecraft:mob_spawner"),
        ("minecraft:trial_spawner", "minecraft:trial_spawner"),
    ] {
        let bytes = schematic_of("minecraft:item_display", block, id, &fields, 5141)?;
        let file = Schematic::import(&bytes, |_| true)?;
        let clipboard = clipboard_from_schematic(&file, 5141, &|_| Some(CHEST), &same)?;
        let paste = paste(&Arc::new(clipboard), [0, 60, 0], Transform::IDENTITY);
        let mut grid = Grid::default();
        let prepared = prepare(&grid, &plan(scene_box(), paste))?;
        assert_eq!(prepared.preview().omitted.spawners, 1, "{block}");
        grid.apply(prepared.changes());
        let data = grid
            .all_cells()
            .find_map(|cell| cell.extra.as_ref()?.entity.clone())
            .ok_or("no spawner")?;
        let has = |text: &str| {
            data.windows(text.len())
                .any(|bytes| bytes == text.as_bytes())
        };
        assert!(has("minecraft:command_block_minecart"), "{block}");
        for gone in ["Command", "op somebody", "Pos"] {
            assert!(!has(gone), "{block}: {gone}");
        }
    }
    Ok(())
}

#[test]
fn a_display_the_engine_cannot_read_is_left_out_and_counted() -> Result {
    use atoll_world::chunk::schematic::Schematic;
    let file = Schematic::import(&schematic("minecraft:block_display")?, |_| true)?;
    let read = |translate: &Translate<'_>| {
        clipboard_from_schematic(&file, 5141, &|_| Some(CHEST), translate)
    };
    let clipboard = read(&|_| None)?;
    assert!(clipboard.displays().is_empty());
    assert_eq!(clipboard.omitted().displays, 1);
    // What the translation returns is what the clipboard holds.
    let clipboard = read(&|_| Some(b"translated".to_vec()))?;
    assert_eq!(&*clipboard.displays()[0].data, b"translated");
    assert_eq!(*clipboard.omitted(), Omitted::default());
    Ok(())
}
