//! Exercise retained reservations through the public compiler and client archive.

#![allow(clippy::unwrap_used)]

use std::{collections::HashMap, io::Cursor};

use atoll_content::{
    CarrierFamily::{self, *},
    CarrierPools, ContentId, ContentSet, Definition, DiagnosticCode as ContentCode, Glyph,
    ItemView, RestoredItem,
};
use atoll_pack::compiler::{
    Allocations, CompileOptions, CompiledPack, DiagnosticCode, Target, VanillaFallback,
    carrier_state, compile,
};
use atoll_store::BlobId;
use serde_json::{Value, json};
use zip::ZipArchive;

const MODEL: &[u8] = br#"{"parent":"minecraft:block/stone"}"#;
const TARGET: Target = Target::Java26_4_1;

fn id(n: u8) -> ContentId {
    format!("cnt_01J{n:023}").parse().unwrap()
}

fn model() -> Value {
    json!({"path":"demo:source.json", "hash":BlobId::digest(MODEL)})
}

fn block(n: u8, carrier: CarrierFamily) -> Value {
    json!({
        "id":id(n), "key":format!("demo:block_{n}"), "schema_version":1,
        "definition":{"kind":"block","data":{"model":model(), "hardness":1, "carrier":carrier}}
    })
}

fn blocks() -> ContentSet {
    let mut lamp = block(2, NoteBlock);
    let data = &mut lamp["definition"]["data"];
    data["properties"] = json!({"power":["off","low","high"]});
    data["variants"] = json!([
        {"when":{"power":"low"},"model":model()},
        {"when":{"power":"high"},"model":model()},
        {"when":{"power":"off"}}
    ]);
    set(json!([lamp, block(3, NoteBlock)]))
}

fn item_and_font() -> ContentSet {
    set(json!([
        {"id":id(4),"key":"demo:token","schema_version":1,
         "definition":{"kind":"item","data":{
             "model":model(),"display_name":[{"text":"Token"}],"material":"minecraft:paper"
         }}},
        {"id":id(5),"key":"demo:hud","schema_version":1,"definition":{"kind":"font","data":{
            "glyphs":{"left":{"kind":"space","advance":-4},"right":{"kind":"space","advance":4}}
        }}}
    ]))
}

fn set(entries: Value) -> ContentSet {
    serde_json::from_value(json!({
        "assets":{"demo:source.json":BlobId::digest(MODEL)}, "entries":entries
    }))
    .unwrap()
}

fn blobs() -> HashMap<BlobId, Vec<u8>> {
    HashMap::from([(BlobId::digest(MODEL), MODEL.to_vec())])
}

fn options(previous: Option<&Allocations>) -> CompileOptions<'_> {
    CompileOptions {
        previous,
        ..CompileOptions::new(TARGET)
    }
}

fn build(set: &ContentSet, previous: Option<&Allocations>) -> CompiledPack {
    compile(set, &blobs(), options(previous)).unwrap()
}

fn rejected(set: &ContentSet, options: CompileOptions<'_>, code: DiagnosticCode, path: &str) {
    let error = compile(set, &blobs(), options).unwrap_err();
    assert!(
        error
            .diagnostics
            .iter()
            .any(|d| d.code == code && d.path == path),
        "{error:?}"
    );
}

#[test]
fn variant_slots_survive_reordering_removal_addition_and_restoration() {
    let mut set = blocks();
    let first = build(&set, None);
    let original = &first.manifest.allocations;
    // The inherited appearance shares the default slot.
    assert_eq!(original.blocks.assignments.len(), 4);
    let Definition::Block(lamp) = &mut set.entries[0].definition else {
        panic!()
    };
    lamp.variants.reverse();
    set.entries.reverse();
    let shuffled = build(&set, None);
    assert_eq!(shuffled.manifest, first.manifest);
    assert_eq!(shuffled.zip, first.zip);

    let removed = set.entries.pop().unwrap();
    set.retired.insert(removed.id);
    set.entries
        .push(serde_json::from_value(block(1, NoteBlock)).unwrap());
    let changed = build(&set, Some(original)).manifest.allocations;
    let slots = &changed.blocks.assignments;
    assert_eq!(slots.len(), 5);
    assert_eq!(slots[0].id, id(1));
    assert_eq!(slots[0].slot, 5);
    assert!(slots[1..4].iter().all(|slot| slot.retired));
    assert_eq!(slots[4], original.blocks.assignments[3]);

    set.retired.clear();
    set.entries.push(removed);
    let restored = build(&set, Some(&changed)).manifest.allocations;
    assert_eq!(
        restored.blocks.assignments[1..],
        original.blocks.assignments
    );
}

#[test]
fn retired_model_selectors_and_glyphs_cannot_be_reassigned() {
    let mut set = item_and_font();
    let original = build(&set, None).manifest.allocations;
    let mut item = set.entries.remove(0);
    let Definition::Font(font) = &mut set.entries[0].definition else {
        panic!()
    };
    let left = font.glyphs.remove("left").unwrap();
    font.glyphs
        .insert("back".into(), Glyph::Space { advance: -8 });
    let removed = build(&set, Some(&original));
    assert!(
        !removed
            .manifest
            .files
            .contains_key("assets/demo/items/token.json")
    );
    let retained = &removed.manifest.allocations;
    let glyphs = &retained.glyphs[&id(5)];
    for (name, code) in &original.glyphs[&id(5)] {
        assert_eq!(glyphs[name], *code);
        assert_ne!(glyphs["back"], *code);
    }

    item.id = id(6);
    set.entries.push(item.clone());
    rejected(
        &set,
        options(Some(retained)),
        DiagnosticCode::AllocationConflict,
        "/entries/1/key",
    );
    item.id = id(4);
    item.key = "demo:renamed".parse().unwrap();
    set.entries[1] = item;
    let Definition::Font(font) = &mut set.entries[0].definition else {
        panic!()
    };
    font.glyphs.insert("left".into(), left);
    let restored = build(&set, Some(retained));
    assert_eq!(restored.manifest.allocations.glyphs, retained.glyphs);
    assert_eq!(
        restored.manifest.allocations.item_models,
        original.item_models
    );
    assert!(
        restored
            .manifest
            .files
            .contains_key("assets/demo/items/token.json")
    );
}

#[test]
fn vanilla_named_items_receive_a_safe_private_selector() {
    let mut set = item_and_font();
    set.entries[0].key = "minecraft:paper".parse().unwrap();
    let output = build(&set, None);
    let selector = &output.manifest.allocations.item_models[&id(4)];
    assert_eq!(selector.namespace(), "atoll");
    let path = format!("assets/atoll/items/{}.json", selector.path());
    assert!(output.manifest.files.contains_key(&path));
    assert!(
        !output
            .manifest
            .files
            .contains_key("assets/minecraft/models/item/paper.json")
    );
    assert!(
        !output
            .manifest
            .files
            .contains_key("assets/minecraft/items/paper.json")
    );
}

#[test]
fn compiled_patches_carriers_and_selectors_follow_ids_across_releases() {
    let mut set = item_and_font();
    let mut other = set.entries[0].clone();
    other.id = id(2);
    other.key = "demo:medal".parse().unwrap();
    let Definition::Item(item) = &mut other.definition else {
        panic!()
    };
    item.components.durability = Some(42);
    set.entries.push(other);
    let first = build(&set, None);
    set.entries.reverse();
    assert_eq!(build(&set, None), first);
    let manifest = &first.manifest;
    let items = manifest.item_registry(&first.registry).unwrap();
    assert_eq!(
        items.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        [id(2), id(4)]
    );
    for entry in items.iter() {
        assert_eq!(
            manifest.item_carriers[&entry.id].as_str(),
            "minecraft:paper"
        );
        assert_eq!(
            Some(&manifest.allocations.item_models[&entry.id]),
            entry.item_model.as_ref()
        );
    }
    let mut zip = ZipArchive::new(Cursor::new(&first.zip)).unwrap();
    for key in ["token", "medal"] {
        let file = zip
            .by_name(&format!("assets/demo/items/{key}.json"))
            .unwrap();
        let definition: Value = serde_json::from_reader(file).unwrap();
        assert_eq!(definition["model"]["model"], format!("demo:item/{key}"));
        assert!(
            manifest
                .files
                .contains_key(&format!("assets/demo/models/item/{key}.json"))
        );
    }
    set.entries[0].key = "demo:renamed".parse().unwrap();
    let Definition::Item(item) = &mut set.entries[0].definition else {
        panic!()
    };
    item.material = "minecraft:book".parse().unwrap();
    item.display_name[0].text = Some("Renamed medal".into());
    let renamed = build(&set, Some(&manifest.allocations));
    renamed.verify().unwrap();
    assert_eq!(renamed.zip, first.zip);
    assert_ne!(renamed.registry, first.registry);
    assert_eq!(
        renamed.manifest.item_carriers[&id(2)].as_str(),
        "minecraft:book"
    );
    assert_eq!(renamed.manifest.allocations, manifest.allocations);
    let updated = renamed.manifest.item_registry(&renamed.registry).unwrap();
    let saved = items.stack(id(2), 1, "en").unwrap();
    assert_eq!(
        updated.restore(&saved, &items, "en", "en").unwrap(),
        RestoredItem::Active(updated.stack(id(2), 1, "en").unwrap())
    );

    let mut tampered = manifest.clone();
    tampered.item_carriers.remove(&id(2));
    assert!(tampered.item_registry(&first.registry).is_err());
    let mut registry: Value = serde_json::from_slice(&first.registry).unwrap();
    let patch = &mut registry["item_patches"][id(2).to_string()];
    assert_eq!(patch["durability"], 42);
    assert_eq!(patch["max_stack_size"], 1);
    patch["durability"] = json!(999);
    let bytes = serde_json::to_vec(&registry).unwrap();
    let mut tampered = manifest.clone();
    tampered.registry.blake3 = BlobId::digest(&bytes);
    tampered.registry.size = bytes.len() as u64;
    assert_eq!(
        tampered.item_registry(&bytes).unwrap_err().code,
        DiagnosticCode::Integrity
    );
}

#[test]
fn optional_base_inherits_authored_vanilla_items_and_rejects_conflicts() {
    let mut set = item_and_font();
    let Definition::Item(item) = &mut set.entries[0].definition else {
        panic!()
    };
    item.fallback = Some(atoll_content::ItemFallback {
        material: "minecraft:gold_nugget".parse().unwrap(),
        label: "Gold token".into(),
    });
    let required = build(&set, None);
    assert!(required.manifest.fallbacks.is_empty());
    let optional = |fallbacks: &[VanillaFallback]| {
        compile(
            &set,
            &blobs(),
            CompileOptions {
                required: false,
                fallbacks,
                ..options(None)
            },
        )
    };
    let pack = optional(&[]).unwrap();
    pack.verify().unwrap();
    assert_eq!(required.zip, pack.zip);
    let mut fallback = pack.manifest.fallbacks[0].clone();
    assert_eq!(fallback.id, id(4));
    assert_eq!(fallback.layer, "base");
    assert_eq!(fallback.label, "Gold token");
    assert_eq!(fallback.material.as_str(), "minecraft:gold_nugget");
    let registry = pack.manifest.item_registry(&pack.registry).unwrap();
    let stack = registry.stack(id(4), 2, "en").unwrap();
    assert!(
        matches!(registry.view(&stack, false), ItemView::Vanilla(view, 2)
        if view.material == fallback.material && view.label == fallback.label)
    );
    assert_eq!(registry.view(&stack, true), ItemView::Packed(&stack));
    assert_eq!(optional(std::slice::from_ref(&fallback)).unwrap(), pack);
    fallback.label = "Conflict".into();
    assert_eq!(
        optional(&[fallback]).unwrap_err().diagnostics[0].code,
        DiagnosticCode::InvalidLayer
    );
}

#[test]
fn invalid_pools_and_allocations_point_into_the_offending_inputs() {
    let set = blocks();
    let mut pools = CarrierPools::default();
    pools.slots.insert(NoteBlock, [1, 2].into());
    rejected(
        &set,
        CompileOptions {
            pools: Some(&pools),
            ..CompileOptions::new(TARGET)
        },
        DiagnosticCode::Content(ContentCode::CarrierExhausted),
        "/entries/0/definition/data/variants/0/model",
    );
    pools.slots.insert(NoteBlock, [0].into());
    rejected(
        &set,
        CompileOptions {
            pools: Some(&pools),
            ..CompileOptions::new(TARGET)
        },
        DiagnosticCode::AllocationConflict,
        "/pools",
    );

    let mut previous = build(&set, None).manifest.allocations;
    rejected(
        &set,
        CompileOptions {
            previous: Some(&previous),
            ..CompileOptions::new(Target::Java1_21_4)
        },
        DiagnosticCode::AllocationConflict,
        "/previous/target",
    );
    previous.blocks.assignments[1].slot = previous.blocks.assignments[0].slot;
    rejected(
        &set,
        options(Some(&previous)),
        DiagnosticCode::Content(ContentCode::CarrierConflict),
        "/previous/blocks/assignments/1/slot",
    );
}

#[test]
fn renamed_fonts_keep_independent_reservations_in_permanent_id_order() {
    let mut set = item_and_font();
    let mut other = set.entries[1].clone();
    other.id = id(2);
    other.key = "demo:toolbar".parse().unwrap();
    set.entries.push(other);
    let first = build(&set, None);
    set.entries.reverse();
    assert_eq!(build(&set, None), first);
    set.entries[1].key = "demo:renamed".parse().unwrap();
    let Definition::Font(font) = &mut set.entries[1].definition else {
        panic!()
    };
    font.glyphs.remove("right");
    font.glyphs
        .insert("ahead".into(), Glyph::Space { advance: 7 });
    let second = build(&set, Some(&first.manifest.allocations));
    let slots = &second.manifest.allocations.glyphs;
    assert_eq!(slots.keys().copied().collect::<Vec<_>>(), [id(2), id(5)]);
    assert_eq!(slots[&id(2)], first.manifest.allocations.glyphs[&id(2)]);
    assert_eq!(slots[&id(5)]["left"], '\u{e000}');
    assert_eq!(slots[&id(5)]["right"], '\u{e001}');
    assert_eq!(slots[&id(5)]["ahead"], '\u{e002}');
    let registry = second.manifest.hud_registry(&second.registry).unwrap();
    let renamed = registry.font(id(5)).unwrap();
    assert_eq!(renamed.key.as_str(), "demo:renamed");
    assert!(!renamed.glyphs.contains_key("right"));
    assert!(registry.font(id(2)).unwrap().glyphs.contains_key("right"));
}

#[test]
fn glyph_collisions_and_exhaustion_are_not_silently_remapped() {
    let set = item_and_font();
    let mut previous = build(&set, None).manifest.allocations;
    let glyphs = previous.glyphs.get_mut(&id(5)).unwrap();
    glyphs.insert("right".into(), glyphs["left"]);
    rejected(
        &set,
        options(Some(&previous)),
        DiagnosticCode::AllocationConflict,
        &format!("/previous/glyphs/{}/right", id(5)),
    );
    let [start, end] = TARGET.profile().glyph_range;
    previous.glyphs.insert(
        id(5),
        (start..=end)
            .map(|c| (format!("reserved_{}", c as u32), c))
            .collect(),
    );
    rejected(
        &set,
        options(Some(&previous)),
        DiagnosticCode::GlyphExhausted,
        "/entries/1/definition/data/glyphs/left",
    );
}

#[test]
fn each_allocated_carrier_resolves_to_a_model_in_both_archives() {
    let set = set(json!([
        block(1, Mushroom),
        block(2, Tripwire),
        block(3, DisplayEntity)
    ]));
    for target in [TARGET, Target::Java1_21_4] {
        let output = compile(&set, &blobs(), CompileOptions::new(target)).unwrap();
        assert_eq!(output.manifest.allocations.blocks.assignments.len(), 3);
        let mut archive = ZipArchive::new(Cursor::new(&output.zip)).unwrap();
        let mut read = |name: &str| {
            serde_json::from_reader::<_, Value>(archive.by_name(name).unwrap()).unwrap()
        };
        for assignment in output.manifest.allocations.blocks.assignments {
            let slot = assignment.slot;
            let node = if assignment.family == DisplayEntity {
                read(&format!("assets/atoll/items/display/{slot}.json"))["model"].clone()
            } else {
                let (name, selector) = carrier_state(assignment.family, slot).unwrap();
                let block = name.strip_prefix("minecraft:").unwrap();
                read(&format!("assets/minecraft/blockstates/{block}.json"))["variants"][selector]
                    .clone()
            };
            let model = node["model"]
                .as_str()
                .unwrap()
                .strip_prefix("demo:block/")
                .unwrap();
            let resource = read(&format!("assets/demo/models/block/{model}.json"));
            assert_eq!(resource["parent"], "minecraft:block/stone");
        }
    }
}

#[test]
fn world_pools_retain_history_and_reject_cross_world_or_reserved_slots() {
    let a = "demo:harbor".parse().unwrap();
    let b = "demo:quarry".parse().unwrap();
    let blocks = set(json!([block(2, Slab), block(1, Slab)]));
    let restricted = |slots| CarrierPools {
        slots: [(Slab, slots)].into(),
    };
    let pools = restricted([1, 3].into());
    let first = compile(
        &blocks,
        &blobs(),
        CompileOptions {
            world: Some(&a),
            pools: Some(&pools),
            ..options(None)
        },
    )
    .unwrap();
    let prior = &first.manifest.allocations;
    assert_eq!(prior.world, a);
    assert_eq!(prior.pools.as_ref(), Some(&pools));
    assert_eq!(prior.blocks.assignments[0].id, id(1));
    assert_eq!(prior.blocks.assignments[0].slot, 1);
    let next = |world| CompileOptions {
        world: Some(world),
        ..options(Some(prior))
    };
    rejected(
        &blocks,
        next(&b),
        DiagnosticCode::AllocationConflict,
        "/previous/world",
    );
    let other = compile(
        &blocks,
        &blobs(),
        CompileOptions {
            world: Some(&b),
            pools: Some(&restricted([0, 4].into())),
            ..options(None)
        },
    )
    .unwrap();
    assert_eq!(other.manifest.allocations.blocks.assignments[0].slot, 0);
    assert_ne!(
        other.manifest.allocation_revision,
        first.manifest.allocation_revision
    );

    let one = set(json!([block(2, Slab)]));
    let removed = compile(&one, &blobs(), next(&a)).unwrap();
    let registry = removed.manifest.block_registry(&removed.registry).unwrap();
    assert_eq!(registry.world(), &a);
    assert!(registry.get(id(1)).is_none());
    let status = &registry.pool_status()[0];
    assert_eq!((status.active, status.retired, status.free), (1, 1, 0));
    let restore = || CompileOptions {
        world: Some(&a),
        ..options(Some(&removed.manifest.allocations))
    };
    assert_eq!(compile(&blocks, &blobs(), restore()).unwrap(), first);
    rejected(
        &set(json!([block(3, Slab)])),
        restore(),
        DiagnosticCode::Content(ContentCode::CarrierExhausted),
        "/entries/0/definition/data/carrier",
    );
    for (family, slot) in [
        (NoteBlock, 0),
        (NoteBlock, 951),
        (Mushroom, 64),
        (Tripwire, 63),
        (Slab, 5),
    ] {
        let invalid = CarrierPools {
            slots: [(family, [slot].into())].into(),
        };
        rejected(
            &blocks,
            CompileOptions {
                pools: Some(&invalid),
                ..options(None)
            },
            DiagnosticCode::AllocationConflict,
            "/pools",
        );
    }
    let mut bad = first.manifest.clone();
    bad.allocations.world = b;
    assert_eq!(
        bad.block_registry(&first.registry).unwrap_err().code,
        DiagnosticCode::Integrity
    );
}

#[test]
fn rotated_appearances_and_displaced_vanilla_states_match_both_packs() {
    let mut lamp = block(1, NoteBlock);
    let data = &mut lamp["definition"]["data"];
    data["rotation"] = json!({"x":90});
    data["orientation"] = json!("axis");
    data["properties"] = json!({"axis":["y","x","z"]});
    data["variants"] = json!([
        {"when":{"axis":"y"}},
        {"when":{"axis":"z"},"rotation":{"y":180}},
        {"when":{"axis":"x"},"model":model()}
    ]);
    let mut content = set(json!([
        lamp,
        block(2, Mushroom),
        block(3, Tripwire),
        block(4, Slab)
    ]));
    for target in [TARGET, Target::Java1_21_4] {
        let pack = compile(&content, &blobs(), CompileOptions::new(target)).unwrap();
        pack.verify().unwrap();
        for entry in &mut content.entries {
            if let Definition::Block(block) = &mut entry.definition {
                block.variants.reverse();
            }
        }
        content.entries.reverse();
        assert_eq!(
            compile(&content, &blobs(), CompileOptions::new(target)).unwrap(),
            pack
        );
        let registry = pack.manifest.block_registry(&pack.registry).unwrap();
        let mut archive = ZipArchive::new(Cursor::new(&pack.zip)).unwrap();
        let mut read = |name: &str| {
            serde_json::from_reader::<_, Value>(archive.by_name(name).unwrap()).unwrap()
        };
        let notes = read("assets/minecraft/blockstates/note_block.json");
        for (axis, x, y) in [("x", 90, 0), ("y", 90, 0), ("z", 0, 180)] {
            let properties = [("axis".into(), axis.into())].into();
            let preview = registry.preview(id(1), &properties).unwrap();
            let slot = preview.carrier.slot;
            assert_eq!((preview.rotation.x, preview.rotation.y), (x, y));
            let (_, selector) = carrier_state(NoteBlock, slot).unwrap();
            let node = &notes["variants"][selector];
            assert_eq!(node["x"].as_u64().unwrap_or_default(), u64::from(x));
            assert_eq!(node["y"].as_u64().unwrap_or_default(), u64::from(y));
            let path = if axis == "x" {
                format!("demo:block/block_1/variant_{slot}")
            } else {
                "demo:block/block_1".into()
            };
            assert_eq!(node["model"], path);
            assert_eq!(registry.vanilla(preview.carrier).slot, 0);
        }
        let cap = registry.get(id(2)).unwrap().assignments[0].state();
        let alias = registry.vanilla(cap);
        let (_, selector) = carrier_state(alias.family, alias.slot).unwrap();
        assert_eq!(
            notes["variants"][selector]["model"],
            "atoll:block/carrier/brown_mushroom_block/1"
        );
        let original = read("assets/atoll/models/block/carrier/brown_mushroom_block/1.json");
        assert_eq!(
            original["textures"]["down"],
            "minecraft:block/mushroom_block_inside"
        );
        assert_eq!(
            original["textures"]["up"],
            "minecraft:block/brown_mushroom_block"
        );
        assert_eq!(registry.vanilla(alias).slot, 0);
        let wire = registry.get(id(3)).unwrap().assignments[0].state();
        let wires = read("assets/minecraft/blockstates/tripwire.json");
        let genuine = carrier_state(Tripwire, registry.vanilla(wire).slot)
            .unwrap()
            .1;
        assert_eq!(
            wires["variants"][genuine]["model"],
            "minecraft:block/tripwire_ns"
        );
        let slab = registry.get(id(4)).unwrap().assignments[0].state();
        let slabs = read("assets/minecraft/blockstates/petrified_oak_slab.json");
        let variants = &slabs["variants"];
        assert_eq!(
            variants["type=bottom,waterlogged=false"]["model"],
            "demo:block/block_4"
        );
        assert_eq!(
            variants["type=bottom,waterlogged=true"]["model"],
            "minecraft:block/oak_slab"
        );
        assert_eq!(
            variants["type=top"]["model"],
            "minecraft:block/oak_slab_top"
        );
        assert_eq!(
            variants["type=double"]["model"],
            "minecraft:block/oak_planks"
        );
        assert_eq!(
            carrier_state(Slab, registry.vanilla(slab).slot).unwrap().0,
            "minecraft:oak_slab"
        );
    }
}

#[test]
fn overlays_and_plain_material_fallbacks_cannot_replace_block_mappings() {
    use atoll_pack::compiler::{ConflictPolicy, Overlay};
    let blocks = set(json!([block(1, Mushroom)]));
    for (name, value) in [
        (
            "assets/minecraft/blockstates/note_block.json",
            json!({"variants":{"":{"model":"minecraft:block/stone"}}}),
        ),
        (
            "assets/atoll/models/block/carrier/brown_mushroom_block/1.json",
            json!({"parent":"minecraft:block/stone"}),
        ),
    ] {
        let overlay = Overlay {
            conflict: ConflictPolicy::PreferOverlay,
            files: [(name.into(), serde_json::to_vec(&value).unwrap())].into(),
        };
        rejected(
            &blocks,
            CompileOptions {
                overlays: &[overlay],
                ..options(None)
            },
            DiagnosticCode::OverlayConflict,
            "/overlays",
        );
    }
    rejected(
        &blocks,
        CompileOptions {
            required: false,
            fallbacks: &[VanillaFallback {
                id: id(1),
                layer: "base".into(),
                material: "minecraft:paper".parse().unwrap(),
                label: "Not a full cube".into(),
            }],
            ..options(None)
        },
        DiagnosticCode::InvalidLayer,
        "/fallbacks/0",
    );
}

#[test]
fn an_item_without_a_model_takes_no_part_in_model_overrides() {
    let mut set = item_and_font();
    let plain = json!({"id":id(6),"key":"demo:plain","schema_version":1,
    "definition":{"kind":"item","data":{
        "display_name":[{"text":"Plain"}],"material":"minecraft:iron_sword"
    }}});
    set.entries.push(serde_json::from_value(plain).unwrap());
    for target in [TARGET, Target::Java1_21_4] {
        let output = compile(&set, &blobs(), CompileOptions::new(target)).unwrap();
        let selectors = &output.manifest.allocations.item_models;
        assert!(selectors.contains_key(&id(4)));
        assert!(!selectors.contains_key(&id(6)), "{selectors:?}");
        let files: Vec<_> = output.manifest.files.keys().collect();
        assert!(
            files
                .iter()
                .all(|path| !path.contains("plain") && !path.contains("iron_sword")),
            "{files:?}"
        );
        let mut archive = ZipArchive::new(Cursor::new(&output.zip)).unwrap();
        assert!(
            archive
                .by_name("assets/minecraft/items/iron_sword.json")
                .is_err()
        );
    }
}
