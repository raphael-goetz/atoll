//! Family-local slots are persistent release data. They are independent of
//! engine state IDs. Extend each domain by appending, never by renumbering.

use std::collections::BTreeMap;

use atoll_content::{AllocationManifest, CarrierFamily, CarrierFamily::*, CarrierPools, ContentId};
use serde_json::{Value, json};

// Keep the 1.21.4 order for both targets. The pinned engine places the extra
// instruments in the middle, so using its numeric index would shift assignments.
const INSTRUMENTS: [&str; 27] = [
    "harp",
    "basedrum",
    "snare",
    "hat",
    "bass",
    "flute",
    "bell",
    "guitar",
    "chime",
    "xylophone",
    "iron_xylophone",
    "cow_bell",
    "didgeridoo",
    "bit",
    "banjo",
    "pling",
    "zombie",
    "skeleton",
    "creeper",
    "dragon",
    "wither_skeleton",
    "piglin",
    "custom_head",
    "trumpet",
    "trumpet_exposed",
    "trumpet_oxidized",
    "trumpet_weathered",
];
const MUSHROOMS: [&str; 3] = [
    "minecraft:brown_mushroom_block",
    "minecraft:red_mushroom_block",
    "minecraft:mushroom_stem",
];
const FACES: [&str; 6] = ["down", "east", "north", "south", "up", "west"];

fn note_states(pack_format: u32) -> u32 {
    let instruments = if pack_format == 46 {
        23
    } else {
        INSTRUMENTS.len() as u32
    };
    instruments * 25 * 2
}

pub(super) fn pools(pack_format: u32) -> CarrierPools {
    // Reserve the ordinary note block, each solid cap/stem, and every armed
    // tripwire. Worlds can narrow this further. Genuine vanilla states that
    // share an allocated selector need runtime substitution before delivery.
    CarrierPools {
        slots: BTreeMap::from([
            (NoteBlock, (1..note_states(pack_format)).collect()),
            (Mushroom, (0..192).filter(|n| n % 64 != 0).collect()),
            (Tripwire, (64..128).collect()),
            (DisplayEntity, (0..4096).collect()),
        ]),
    }
}

/// Return the vanilla block resource location and complete Java variant key
/// represented by a family-local slot. Use the target's pools to determine
/// eligibility. Displays and out-of-domain indices have no block state.
pub fn carrier_state(family: CarrierFamily, slot: u32) -> Option<(&'static str, String)> {
    let bit = |mask: u32| slot & mask != 0;
    match family {
        NoteBlock => {
            let instrument = INSTRUMENTS.get((slot / 50) as usize)?;
            let note = slot / 2 % 25;
            let powered = bit(1);
            Some((
                "minecraft:note_block",
                format!("instrument={instrument},note={note},powered={powered}"),
            ))
        }
        Mushroom => {
            let block = *MUSHROOMS.get((slot / 64) as usize)?;
            let selector = FACES
                .iter()
                .enumerate()
                .map(|(i, face)| format!("{face}={}", !bit(1 << i)))
                .collect::<Vec<_>>()
                .join(",");
            Some((block, selector))
        }
        Tripwire if slot < 128 => Some((
            "minecraft:tripwire",
            format!(
                "attached={},disarmed={},east={},north={},powered={},south={},west={}",
                bit(16),
                bit(64),
                bit(2),
                bit(1),
                bit(32),
                bit(4),
                bit(8)
            ),
        )),
        Tripwire | DisplayEntity => None,
    }
}

type Models = BTreeMap<(ContentId, BTreeMap<String, String>), String>;

/// Replacing a Java blockstate resource replaces the whole file. Supply one
/// non-overlapping variant for every state of each affected vanilla block.
pub(super) fn blockstates(
    assignments: &AllocationManifest,
    models: &Models,
    pack_format: u32,
) -> BTreeMap<String, Value> {
    let mut custom = BTreeMap::new();
    for entry in &assignments.assignments {
        if !entry.retired
            && let Some(model) = models.get(&(entry.id, entry.when.clone()))
        {
            custom.insert((entry.family, entry.slot), model);
        }
    }
    let mut files = BTreeMap::new();
    for (family, range) in [
        (NoteBlock, 0..note_states(pack_format)),
        (Mushroom, 0..64),
        (Mushroom, 64..128),
        (Mushroom, 128..192),
        (Tripwire, 0..128),
    ] {
        if custom
            .range((family, range.start)..(family, range.end))
            .next()
            .is_none()
        {
            continue;
        }
        for slot in range {
            let Some((block, when)) = carrier_state(family, slot) else {
                continue;
            };
            let name = block.trim_start_matches("minecraft:");
            let apply = match custom.get(&(family, slot)) {
                Some(model) => json!({"model": model}),
                None => match family {
                    NoteBlock => json!({"model":"minecraft:block/note_block"}),
                    Mushroom => mushroom_model(&mut files, name, slot % 64),
                    Tripwire => tripwire_model(slot),
                    DisplayEntity => continue,
                },
            };
            let file = files
                .entry(format!("assets/minecraft/blockstates/{name}.json"))
                .or_insert_with(|| json!({"variants": {}}));
            file["variants"][when] = apply;
        }
    }
    files
}

// Vanilla mushrooms use six independently rotated multipart faces. A variants
// file needs one cube for each remaining combination of outside/inside faces.
fn mushroom_model(files: &mut BTreeMap<String, Value>, name: &str, mask: u32) -> Value {
    if mask == 0 {
        return json!({"model": format!("minecraft:block/{name}_inventory")});
    }
    let outer = format!("minecraft:block/{name}");
    let mut textures = json!({"particle": outer});
    for (i, face) in FACES.iter().enumerate() {
        textures[*face] = if mask & (1 << i) == 0 {
            json!(outer)
        } else {
            json!("minecraft:block/mushroom_block_inside")
        };
    }
    let path = format!("block/carrier/{name}/{mask}");
    files.insert(
        format!("assets/atoll/models/{path}.json"),
        json!({"parent":"minecraft:block/cube","textures":textures}),
    );
    json!({"model": format!("atoll:{path}")})
}

fn tripwire_model(slot: u32) -> Value {
    // Low bits are north, east, south, west, clockwise from bit zero.
    let (shape, y) = match slot & 15 {
        0 | 5 => ("ns", 0),
        10 => ("ns", 90),
        1 => ("n", 0),
        2 => ("n", 90),
        4 => ("n", 180),
        8 => ("n", 270),
        3 => ("ne", 0),
        6 => ("ne", 90),
        12 => ("ne", 180),
        9 => ("ne", 270),
        7 => ("nse", 0),
        14 => ("nse", 90),
        13 => ("nse", 180),
        11 => ("nse", 270),
        _ => ("nsew", 0),
    };
    let attached = if slot & 16 != 0 { "attached_" } else { "" };
    json!({"model": format!("minecraft:block/tripwire_{attached}{shape}"), "y": y})
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;

    use atoll_content::plan_carriers;

    use super::*;

    #[test]
    fn pool_slots_are_unique_and_exclude_genuine_vanilla_reservations() {
        let current = pools(104);
        let fixture = pools(46);
        let mut states = BTreeSet::new();
        for (&family, slots) in &current.slots {
            assert!(fixture.slots[&family].is_subset(slots));
            for &slot in slots {
                if family == DisplayEntity {
                    assert!(carrier_state(family, slot).is_none());
                } else {
                    assert!(states.insert(carrier_state(family, slot).unwrap()));
                }
            }
            assert!(carrier_state(family, u32::MAX).is_none());
        }
        assert!(!current.slots[&NoteBlock].contains(&0));
        for slot in [0, 64, 128] {
            assert!(!current.slots[&Mushroom].contains(&slot));
        }
        assert_eq!(current.slots[&Tripwire].first(), Some(&64));
        assert_eq!(fixture.slots[&NoteBlock].last(), Some(&1149));
        assert_eq!(current.slots[&NoteBlock].last(), Some(&1349));
    }

    #[test]
    fn notes_include_only_the_targets_instruments_and_restore_retired_states() {
        let id = "cnt_00000000000000000000000001".parse().unwrap();
        let models = Models::from([((id, BTreeMap::new()), "demo:block/custom".into())]);
        let mut allocation = plan_carriers(
            [(id, NoteBlock)],
            &pools(46),
            &AllocationManifest::default(),
        )
        .unwrap();
        for (format, count) in [(46, 1150), (104, 1350)] {
            let files = blockstates(&allocation, &models, format);
            let variants = files["assets/minecraft/blockstates/note_block.json"]["variants"]
                .as_object()
                .unwrap();
            assert_eq!(variants.len(), count);
            assert_eq!(
                variants["instrument=harp,note=0,powered=false"]["model"],
                "minecraft:block/note_block"
            );
            assert_eq!(
                variants["instrument=harp,note=0,powered=true"]["model"],
                "demo:block/custom"
            );
            assert_eq!(
                variants.contains_key("instrument=trumpet,note=0,powered=false"),
                format == 104
            );
        }
        allocation.assignments[0].retired = true;
        assert!(blockstates(&allocation, &models, 104).is_empty());
    }

    #[test]
    fn mushroom_faces_and_tripwire_connections_survive_on_unassigned_states() {
        let a = "cnt_00000000000000000000000001".parse().unwrap();
        let b = "cnt_00000000000000000000000002".parse().unwrap();
        let models = Models::from([
            ((a, BTreeMap::new()), "demo:block/full".into()),
            ((b, BTreeMap::new()), "demo:block/thin".into()),
        ]);
        let allocation = plan_carriers(
            [(a, Mushroom), (b, Tripwire)],
            &pools(104),
            &AllocationManifest::default(),
        )
        .unwrap();
        let files = blockstates(&allocation, &models, 104);
        let caps = &files["assets/minecraft/blockstates/brown_mushroom_block.json"]["variants"];
        assert_eq!(caps.as_object().unwrap().len(), 64);
        assert_eq!(
            caps[carrier_state(Mushroom, 1).unwrap().1]["model"],
            "demo:block/full"
        );
        assert_eq!(
            caps[carrier_state(Mushroom, 2).unwrap().1]["model"],
            "atoll:block/carrier/brown_mushroom_block/2"
        );
        let textures =
            &files["assets/atoll/models/block/carrier/brown_mushroom_block/2.json"]["textures"];
        assert_eq!(textures["east"], "minecraft:block/mushroom_block_inside");
        assert_eq!(textures["west"], "minecraft:block/brown_mushroom_block");
        assert!(!files.contains_key("assets/minecraft/blockstates/red_mushroom_block.json"));
        let wires = &files["assets/minecraft/blockstates/tripwire.json"]["variants"];
        assert_eq!(wires.as_object().unwrap().len(), 128);
        assert_eq!(
            wires[carrier_state(Tripwire, 64).unwrap().1]["model"],
            "demo:block/thin"
        );
        assert_eq!(
            wires[carrier_state(Tripwire, 16 + 6).unwrap().1],
            json!({"model":"minecraft:block/tripwire_attached_ne", "y":90})
        );
    }
}
