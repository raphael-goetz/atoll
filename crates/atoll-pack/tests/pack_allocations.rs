//! Exercise retained reservations through the public compiler and client archive.

#![allow(clippy::unwrap_used)]

use std::{collections::HashMap, io::Cursor};

use atoll_content::{
    CarrierFamily::{self, *},
    CarrierPools, ContentId, ContentSet, Definition, DiagnosticCode as ContentCode, Glyph,
};
use atoll_pack::compiler::{
    Allocations, CompileOptions, CompiledPack, DiagnosticCode, Target, carrier_state, compile,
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
