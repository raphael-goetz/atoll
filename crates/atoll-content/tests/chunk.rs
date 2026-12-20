//! Engine-independent conditional writes, persistence and packet projections.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{
    AllocationManifest, BlockChunk, BlockEdit, BlockFallback, BlockMutationError, BlockRegistry,
    BlockView,
    CarrierFamily::{self, *},
    CarrierPools, CarrierState, ContentId, ContentSet, Entry, LocalBlockPos, LogicalBlockState,
    StoredBlock,
};
use serde_json::json;

fn id(n: usize) -> ContentId {
    format!("cnt_{n:026}").parse().unwrap()
}

fn position(n: u8) -> LocalBlockPos {
    LocalBlockPos::new(n % 16, i32::from(n) * 5 - 64, n / 16).unwrap()
}

fn note(slot: u32) -> CarrierState {
    CarrierState {
        family: NoteBlock,
        slot,
    }
}

fn entry(n: usize, family: CarrierFamily, variants: bool) -> Entry {
    let mut block = json!({
        "carrier": family, "collision": family.collision(), "hardness": 2,
        "model": {"path":"port:models/lamp.json", "hash":"a".repeat(64)}
    });
    if variants {
        block["properties"] = json!({"lit":["off","on"]});
        block["variants"] = json!([
            {"when":{"lit":"off"}},
            {"when":{"lit":"on"}, "rotation":{"y":90}}
        ]);
        if n == 1 {
            block["fallback"] = json!("minecraft:stone");
        }
    }
    serde_json::from_value(json!({
        "id": id(n), "key":format!("port:lamp_{n}"), "schema_version":1,
        "definition":{"kind":"block","data":block}
    }))
    .unwrap()
}

fn compile(entries: Vec<Entry>, pools: CarrierPools) -> BlockRegistry {
    let content = ContentSet {
        entries,
        assets: BTreeMap::from([(
            "port:models/lamp.json".parse().unwrap(),
            "a".repeat(64).parse().unwrap(),
        )]),
        ..ContentSet::default()
    };
    let plan = content
        .plan_carriers(&pools, &AllocationManifest::default())
        .unwrap();
    BlockRegistry::compile(&content, &pools, &plan).unwrap()
}

fn lamps(first_slot: u32, count: usize) -> BlockRegistry {
    compile(
        (1..=count).map(|n| entry(n, NoteBlock, true)).collect(),
        CarrierPools {
            slots: BTreeMap::from([(NoteBlock, (first_slot..=20).collect())]),
        },
    )
}

fn lamp(n: usize, lit: bool) -> LogicalBlockState {
    LogicalBlockState {
        id: id(n),
        schema_version: 1,
        properties: BTreeMap::from([("lit".into(), if lit { "on" } else { "off" }.into())]),
    }
}

fn edit(n: u8, replacement: Option<LogicalBlockState>) -> BlockEdit {
    BlockEdit {
        position: position(n),
        replacement,
    }
}

#[test]
fn conditional_batch_is_all_or_nothing_and_only_the_winning_break_reports_a_drop_source() {
    let registry = lamps(1, 2);
    let mut chunk = BlockChunk::default();
    let place = [edit(0, Some(lamp(1, false))), edit(1, Some(lamp(2, true)))];
    let pending = chunk.prepare(0, place.clone(), &registry).unwrap();
    assert_eq!(
        pending.changes()[1].after.as_ref().unwrap().carrier,
        note(4)
    );
    drop(pending); // Physical compare-and-swap failed.
    assert_eq!(chunk, BlockChunk::default());
    chunk.prepare(0, place.clone(), &registry).unwrap().commit();
    let before = chunk.clone();
    assert!(matches!(
        chunk.prepare(0, place, &registry),
        Err(BlockMutationError::StaleRevision)
    ));
    let mut invalid = lamp(2, true);
    invalid.properties.clear();
    for rejected in [
        [edit(0, None), edit(0, Some(lamp(2, true)))],
        [edit(0, None), edit(1, Some(lamp(9, true)))],
        [edit(0, None), edit(1, Some(invalid))],
        [edit(0, None), edit(2, None)],
    ] {
        assert!(chunk.prepare(1, rejected, &registry).is_err());
        assert_eq!(chunk, before);
    }

    // Piston chain: compute all destinations from the original snapshot.
    let shift = [
        edit(0, None),
        edit(1, Some(lamp(1, false))),
        edit(2, Some(lamp(2, true))),
    ];
    chunk.prepare(1, shift, &registry).unwrap().commit();
    assert_eq!(chunk.get(position(1)), before.get(position(0)));
    assert_eq!(chunk.get(position(2)), before.get(position(1)));
    let explosion = [edit(1, None), edit(2, None)];
    let changes = chunk
        .prepare(2, explosion.clone(), &registry)
        .unwrap()
        .commit();
    assert_eq!(changes[0].before.as_ref().unwrap().logical, lamp(1, false));
    assert_eq!(changes[1].before.as_ref().unwrap().logical, lamp(2, true));
    assert!(changes.iter().all(|change| change.after.is_none()));
    assert!(matches!(
        chunk.prepare(2, explosion.clone(), &registry),
        Err(BlockMutationError::StaleRevision)
    ));
    assert!(matches!(
        chunk.prepare(3, explosion, &registry),
        Err(BlockMutationError::NoChange)
    ));
    assert_eq!(chunk.revision(), 3);
    assert_eq!(chunk.iter().count(), 0);
}

#[test]
fn rebind_is_conditional_and_unresolved_cells_are_inert_across_saves_and_rollback() {
    let original = lamps(1, 2);
    let current = lamps(7, 1);
    let mut chunk = BlockChunk::default();
    chunk
        .prepare(
            0,
            [edit(0, Some(lamp(1, true))), edit(1, Some(lamp(2, false)))],
            &original,
        )
        .unwrap()
        .commit();
    let saved = serde_json::to_vec(&chunk).unwrap();
    let mut loaded: BlockChunk = serde_json::from_slice(&saved).unwrap();
    assert_eq!(loaded, chunk);
    assert!(loaded.active(position(0), &current).is_none());
    assert!(loaded.active(position(1), &current).is_none());
    assert!(matches!(
        loaded.prepare(1, [edit(1, None)], &current),
        Err(BlockMutationError::Inactive)
    ));
    assert_eq!(
        loaded.encode(position(0), Some(note(2)), &current, true),
        Err(BlockMutationError::Inactive)
    );
    let rebind = loaded.prepare_rebind(&current).unwrap().unwrap();
    assert_eq!(rebind.changes().len(), 1);
    drop(rebind);
    assert_eq!(loaded, chunk);
    loaded.prepare_rebind(&current).unwrap().unwrap().commit();
    assert!(loaded.active(position(0), &current).is_some());
    assert_eq!(loaded.get(position(0)).unwrap().carrier, note(8));
    assert_eq!(loaded.get(position(0)).unwrap().logical, lamp(1, true));
    assert_eq!(loaded.get(position(1)), chunk.get(position(1)));
    assert!(loaded.prepare_rebind(&current).unwrap().is_none());
    assert_eq!(
        loaded.encode(position(1), Some(note(3)), &current, true),
        Ok(BlockView::Carrier(note(3)))
    );
    let mut restored: BlockChunk =
        serde_json::from_slice(&serde_json::to_vec(&loaded).unwrap()).unwrap();
    restored
        .prepare_rebind(&original)
        .unwrap()
        .unwrap()
        .commit();
    assert!(restored.active(position(1), &original).is_some());
    assert!(restored.iter().eq(chunk.iter()));

    let mut future = serde_json::to_value(&chunk).unwrap();
    future["cells"][0][1]["logical"]["schema_version"] = json!(42);
    future["cells"][1][1]["logical"]["properties"]["removed"] = json!("original");
    let mut inert: BlockChunk = serde_json::from_value(future.clone()).unwrap();
    assert!(inert.prepare_rebind(&original).unwrap().is_none());
    for (pos, stored) in inert.iter() {
        assert!(inert.active(pos, &original).is_none());
        assert_eq!(
            inert.encode(pos, Some(stored.carrier), &original, true),
            Ok(BlockView::Carrier(note(0)))
        );
    }
    assert_eq!(serde_json::to_value(&inert).unwrap(), future);
}

#[test]
fn save_bounds_and_viewer_readiness_are_checked() {
    assert!(LocalBlockPos::new(16, 0, 0).is_none());
    assert!(LocalBlockPos::new(0, 0, 16).is_none());
    assert_eq!(
        LocalBlockPos::new(15, -64, 15).unwrap().coordinates(),
        (15, -64, 15)
    );
    let registry = lamps(1, 2);
    let mut chunk = BlockChunk::default();
    chunk
        .prepare(
            0,
            [edit(0, Some(lamp(1, false))), edit(1, Some(lamp(2, true)))],
            &registry,
        )
        .unwrap()
        .commit();
    assert_eq!(
        chunk.encode(position(0), None, &registry, true),
        Err(BlockMutationError::BackingMismatch)
    );
    assert_eq!(
        chunk.encode(position(0), Some(note(4)), &registry, false),
        Err(BlockMutationError::BackingMismatch)
    );
    assert_eq!(
        chunk.encode(position(0), Some(note(1)), &registry, false),
        Ok(BlockView::Fallback(BlockFallback::Stone))
    );
    assert_eq!(
        chunk.encode(position(1), Some(note(4)), &registry, false),
        Ok(BlockView::Unavailable)
    );
    assert_eq!(
        chunk.encode(position(2), Some(note(1)), &registry, false),
        Ok(BlockView::Unchanged)
    );
    assert_eq!(
        chunk.encode(position(2), None, &registry, true),
        Ok(BlockView::Unchanged)
    );

    for (pointer, value) in [
        ("/format", json!("unknown")),
        ("/cells/0/0/xz", json!(256)),
        ("/cells/0/1/carrier/slot", json!(0)),
        ("/cells/0/1/carrier/slot", json!(u32::MAX)),
        ("/cells/0/1/carrier/family", json!("display_entity")),
    ] {
        let mut bad = serde_json::to_value(&chunk).unwrap();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(
            serde_json::from_value::<BlockChunk>(bad).is_err(),
            "{pointer}"
        );
    }
    let mut bad = serde_json::to_value(&chunk).unwrap();
    bad["cells"][1][0] = bad["cells"][0][0].clone();
    assert!(serde_json::from_value::<BlockChunk>(bad).is_err());
    let mut full = serde_json::to_value(&chunk).unwrap();
    full["revision"] = json!(u64::MAX);
    let mut full: BlockChunk = serde_json::from_value(full).unwrap();
    assert!(matches!(
        full.prepare(u64::MAX, [edit(0, None)], &registry),
        Err(BlockMutationError::RevisionExhausted)
    ));
    assert!(full.iter().eq(chunk.iter()));
}

#[test]
fn every_carrier_coexists_with_an_identical_vanilla_neighbor_without_double_substitution() {
    let mut pools = CarrierPools::default();
    let mut entries = Vec::new();
    for family in [NoteBlock, Mushroom, Tripwire, Slab] {
        let slots: BTreeSet<_> = (0..1350)
            .filter(|&slot| CarrierState { family, slot }.is_custom_slot())
            .collect();
        for _ in &slots {
            entries.push(entry(entries.len() + 1, family, false));
        }
        pools.slots.insert(family, slots);
    }
    let registry = compile(entries, pools);
    let mut chunk = BlockChunk::default();
    let places = registry.iter().enumerate().map(|(index, block)| BlockEdit {
        position: LocalBlockPos::new(0, index as i32, 0).unwrap(),
        replacement: Some(LogicalBlockState {
            id: block.id,
            schema_version: 1,
            properties: BTreeMap::new(),
        }),
    });
    chunk.prepare(0, places, &registry).unwrap().commit();
    for (position, stored) in chunk.iter() {
        let (_, y, _) = position.coordinates();
        let neighbor = LocalBlockPos::new(1, y, 0).unwrap();
        let state = stored.carrier;
        assert_eq!(
            chunk.encode(position, Some(state), &registry, true),
            Ok(BlockView::Carrier(state))
        );
        let vanilla = state.vanilla_replacement().unwrap();
        assert_ne!(vanilla, state);
        assert_eq!(
            chunk.encode(neighbor, Some(state), &registry, true),
            Ok(BlockView::Carrier(vanilla))
        );
        if state.family == Mushroom {
            assert_eq!(
                chunk.encode(neighbor, Some(vanilla), &registry, true),
                Ok(BlockView::Carrier(note(0)))
            );
        }
    }
}

#[test]
fn randomized_mutations_match_a_reference_map_and_all_packet_projections() {
    let registry = lamps(1, 3);
    for seed in 1..=32_u64 {
        // Reproducible xorshift64 inputs, including cancellation and stale
        // snapshots, without a platform RNG dependency in the browser crate.
        let mut bits = seed;
        let mut next = || {
            bits ^= bits << 13;
            bits ^= bits >> 7;
            bits ^= bits << 17;
            bits
        };
        let mut chunk = BlockChunk::default();
        let mut reference = BTreeMap::new();
        let mut revision = 0_u64;
        // Two connected clients receive only successful deltas, in different
        // forms. Every non-custom cell starts as the genuine note at slot 1.
        let mut singles: BTreeMap<_, _> = (0..16)
            .map(position)
            .map(|p| (p, BlockView::Carrier(note(0))))
            .collect();
        let mut grouped = singles.clone();
        for step in 0..128_u32 {
            let before = chunk.clone();
            let stale = next().is_multiple_of(7);
            let cancel = next().is_multiple_of(5);
            let mut valid = !stale;
            let mut touched = BTreeSet::new();
            let mut expected = reference.clone();
            let mut edits = Vec::new();
            for _ in 0..(1 + next() % 4) {
                let n = (next() % 16) as u8;
                let pos = position(n);
                let slot = (next() % 8) as u32;
                valid &= touched.insert(pos) && slot <= 6;
                let replacement = if slot == 0 {
                    valid &= expected.remove(&pos).is_some();
                    None
                } else {
                    let logical = lamp(slot.div_ceil(2) as usize, slot.is_multiple_of(2));
                    let cell = StoredBlock {
                        logical: logical.clone(),
                        carrier: note(slot),
                    };
                    valid &= expected.get(&pos) != Some(&cell);
                    expected.insert(pos, cell);
                    Some(logical)
                };
                edits.push(edit(n, replacement));
            }
            let mut committed = Vec::new();
            match chunk.prepare(revision + u64::from(stale), edits, &registry) {
                Ok(batch) => {
                    assert!(valid, "seed {seed}, step {step}");
                    if !cancel {
                        committed = batch.commit();
                        assert_eq!(committed.len(), touched.len());
                        reference = expected;
                        revision += 1;
                    }
                }
                Err(_) => assert!(!valid, "seed {seed}, step {step}"),
            }
            if !valid || cancel {
                assert_eq!(chunk, before);
            }
            assert_eq!(chunk.revision(), revision);
            assert!(chunk.iter().eq(reference.iter().map(|(&p, v)| (p, v))));
            if step.is_multiple_of(16) {
                chunk = serde_json::from_slice(&serde_json::to_vec(&chunk).unwrap()).unwrap();
            }

            let encode = |pos, state| chunk.encode(pos, Some(state), &registry, true).unwrap();
            let mut sections = BTreeMap::<i32, Vec<LocalBlockPos>>::new();
            for change in committed {
                let pos = change.position;
                let actual = change.after.map_or(note(1), |s| s.carrier);
                singles.insert(pos, encode(pos, actual));
                sections
                    .entry(pos.coordinates().1.div_euclid(16))
                    .or_default()
                    .push(pos);
            }
            for positions in sections.values() {
                for &pos in positions {
                    let actual = chunk.get(pos).map_or(note(1), |s| s.carrier);
                    grouped.insert(pos, encode(pos, actual));
                }
            }
            // A rejoining client reads every physical state afresh.
            for pos in (0..16).map(position) {
                let cell = reference.get(&pos);
                let initial = encode(pos, cell.map_or(note(1), |s| s.carrier));
                assert_eq!(
                    initial,
                    BlockView::Carrier(cell.map_or(note(0), |s| s.carrier))
                );
                assert_eq!(initial, singles[&pos]);
                assert_eq!(initial, grouped[&pos]);
            }
        }
    }
}
