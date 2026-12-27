//! The approach from the road. The estate is in match coordinates, so the
//! clock, the broken panes and the bends in the drive survive the transfer.

use super::{AIR, Build, MAX, MIN, Platform, State, garden, markers::position, shell};
use crate::{GameField, MapBounds, PlayerLimits, ProtectedRegion, RegionShape};

const FRONT: i32 = 77;
const SPAWN: [i32; 3] = [0, 64, 61];
const BEAM: State = "minecraft:dark_oak_log[axis=x]";
const POST: State = "minecraft:dark_oak_log[axis=y]";
const PLANKS: State = "minecraft:dark_oak_planks";
const STONE: State = "minecraft:stone_bricks";
const MOSS: State = "minecraft:mossy_stone_bricks";
const CRACKED: State = "minecraft:cracked_stone_bricks";
const CARVED: State = "minecraft:chiseled_stone_bricks";
const CAP: State = "minecraft:deepslate_tile_slab[type=bottom,waterlogged=false]";
const CHAIN: State = "minecraft:iron_chain[axis=y,waterlogged=false]";
const BARRIER: State = "minecraft:barrier";

/// Build the Ghost House lobby for the same seed as [super::generate].
/// The `grave_1` through `grave_5` objectives point at the stones. Their
/// markers, `caretaker`, `hut` and `gate` are safe places to stand on the road
/// side of the locked gate. The `window` region encloses the lit panes.
pub fn forecourt(seed: u64) -> Platform {
    let mut b = Build::through(seed, FRONT);
    b.fill([MIN[0], 61, MIN[2]], [MAX[0], 62, FRONT], "minecraft:dirt");
    b.fill(
        [MIN[0], 63, MIN[2]],
        [MAX[0], 63, FRONT],
        "minecraft:grass_block",
    );
    garden::build(&mut b);
    shell::build(&mut b);
    shutter(&mut b);
    road(&mut b);
    wall(&mut b);
    hut(&mut b);
    graves(&mut b);
    arrivals(&mut b);
    b.finish(SPAWN)
}

fn shutter(b: &mut Build) {
    // Draw the curtains behind the lancets. Keep the broken glass and the
    // old boards in place, except across the one illuminated window.
    for side in [-1, 1] {
        b.fill(
            [-21, 64, side * 15],
            [21, 72, side * 15],
            "minecraft:black_concrete",
        );
        b.fill(
            [side * 21, 64, -15],
            [side * 21, 72, 15],
            "minecraft:black_concrete",
        );
    }
    b.fill([-2, 64, 16], [2, 67, 16], PLANKS);
    b.fill([-2, 65, 16], [2, 65, 16], BEAM);
    b.fill([11, 71, 17], [13, 71, 17], AIR);
    b.fill([12, 70, 16], [12, 72, 16], "minecraft:orange_stained_glass");
    b.set([12, 71, 15], "minecraft:shroomlight");
    b.set([12, 71, 14], "minecraft:black_concrete");
}

fn road(b: &mut Build) {
    // Twin cart ruts in packed mud. The shoulder crumbles into the grass.
    for z in 40..=63 {
        for x in -5_i32..=5 {
            let at = [x, 63, z];
            let roll = b.pick(at, 701, 12);
            let block = match (x.abs(), roll) {
                (5, 0..=8) | (4, 0..=3) => continue,
                (2, 0..=9) => "minecraft:brown_terracotta",
                (_, 0..=2) => "minecraft:coarse_dirt",
                (_, 3) => "minecraft:mossy_cobblestone",
                (_, 4) => "minecraft:cobblestone",
                _ => "minecraft:packed_mud",
            };
            b.set(at, block);
        }
    }
    for side in [-1, 1] {
        // Bare trunks and forked branches on both sides of the wall hide the
        // edge of the map when somebody looks back down the road.
        for [x, z] in [
            [13, 54],
            [16, 60],
            [24, 45],
            [26, 57],
            [29, 68],
            [16, 70],
            [6, 73],
        ] {
            garden::snag(b, side * x, z);
        }
    }
    garden::snag(b, -14, 45);
}

fn wall(b: &mut Build) {
    // Two courses and a coping stone. Even a player jumping from a tree or
    // the hut roof meets a continuous collision surface above the wall.
    for [x, z] in (40..64)
        .flat_map(|z| [[-20, z], [20, z]])
        .chain((-20..=20).map(|x| [x, 64]))
    {
        for y in 64..=65 {
            let at = [x, y, z];
            let block = match b.pick(at, 702, 7) {
                0..=2 => MOSS,
                3 => CRACKED,
                _ => STONE,
            };
            b.set(at, block);
        }
        let pier = (x + z) % 6 == 0;
        b.set([x, 66, z], if pier { CARVED } else { CAP });
        if pier {
            b.set([x, 67, z], CAP);
        }
        b.fill([x, if pier { 68 } else { 67 }, z], [x, 76, z], BARRIER);
    }
    for x in -20..=20 {
        for y in 67..=70 {
            if b.get([x, y, 39]) == AIR {
                b.set([x, y, 39], BARRIER);
            }
        }
    }

    // The portcullis is already shut in the match. Add its lock and the
    // caretaker's lantern on the road side, just beside his shoulder.
    b.set([0, 65, 39], "minecraft:waxed_chiseled_copper");
    b.set([0, 66, 40], CHAIN);
    b.set([0, 67, 40], BEAM);
    b.fill([4, 64, 42], [4, 67, 42], POST);
    b.fill([3, 67, 42], [4, 67, 42], BEAM);
    b.set([3, 66, 42], CHAIN);
    b.set(
        [3, 65, 42],
        "minecraft:lantern[hanging=true,waterlogged=false]",
    );
}

fn hut(b: &mut Build) {
    // A boarded window faces the gate. The southeast corner has fallen
    // away, leaving the hearth and a few roof beams exposed to the rain.
    b.fill([10, 63, 41], [16, 63, 47], "minecraft:spruce_planks");
    b.fill([10, 64, 41], [16, 66, 41], PLANKS);
    b.fill([10, 64, 41], [10, 66, 47], PLANKS);
    b.fill([10, 64, 47], [13, 65, 47], MOSS);
    b.fill([16, 64, 41], [16, 66, 44], CRACKED);
    b.fill([10, 64, 44], [10, 65, 45], AIR);
    b.fill([12, 65, 41], [14, 65, 41], "minecraft:black_stained_glass");
    b.fill([12, 65, 42], [14, 65, 42], BEAM);
    for [x, z] in [[10, 41], [10, 47], [16, 41], [16, 44]] {
        b.fill([x, 64, z], [x, 67, z], POST);
    }
    for z in [41, 44, 47] {
        b.fill([10, 67, z], [if z == 47 { 13 } else { 16 }, 67, z], BEAM);
    }
    b.fill([10, 67, 41], [10, 67, 47], "minecraft:dark_oak_log[axis=z]");
    for x in 9_i32..=17 {
        let y = 68 + (4 - (x - 13).abs()) / 2;
        let end = 46 - (x - 11).max(0) + b.pick([x, y, 41], 703, 2) as i32;
        b.fill([x, y, 40], [x, y, end], "minecraft:deepslate_tiles");
        b.set([x, y, end + 1], CAP);
    }
    // Rafters and the remains of the chimney tie the slate to the frame.
    for z in [41, 44] {
        b.fill([11, 68, z], [15, 68, z], BEAM);
        b.set([13, 69, z], POST);
    }
    b.fill([15, 64, 42], [15, 70, 43], "minecraft:bricks");
    b.set([15, 71, 42], "minecraft:bricks");
    b.set([15, 64, 43], "minecraft:black_concrete");
    b.set([11, 66, 46], "minecraft:cobweb");
    b.set(
        [13, 64, 46],
        "minecraft:spruce_stairs[facing=south,half=bottom,shape=straight,waterlogged=false]",
    );
}

fn graves(b: &mut Build) {
    for (i, [x, z]) in [[-8, 59], [-8, 51], [-8, 43], [8, 58], [8, 49]]
        .into_iter()
        .enumerate()
    {
        let head = [x, 65, z];
        let stone = [MOSS, CRACKED, CARVED, STONE, "minecraft:calcite"][i];
        b.fill([x, 64, z], head, stone);
        b.fill([x, 63, z + 1], [x, 63, z + 2], "minecraft:coarse_dirt");
        match i {
            0 => b.set([x, 66, z], CAP),
            1 => b.set([x, 63, z + 1], "minecraft:rooted_dirt"),
            2 => {
                b.fill([x - 1, 65, z], [x + 1, 65, z], stone);
                b.set([x, 66, z], MOSS);
            }
            3 => b.fill([x + 1, 64, z], [x + 1, 65, z], CRACKED),
            _ => {
                // A freshly dug shaft. The transparent cover is flush
                // with the path, including the grave's reading position.
                b.fill([x, 61, z + 1], [x, 61, z + 2], "minecraft:black_concrete");
                b.fill([x, 62, z + 1], [x, 62, z + 2], AIR);
                b.fill([x, 63, z + 1], [x, 63, z + 2], BARRIER);
                b.set([x + 1, 64, z + 1], "minecraft:rooted_dirt");
            }
        }
        b.fixture("grave", [x, 64, z + 2], head);
    }
}

fn arrivals(b: &mut Build) {
    b.metadata.players = PlayerLimits { min: 1, max: 16 };
    if let Some(world) = b.metadata.dimensions.get_mut("minecraft:overworld") {
        world.bounds = Some(MapBounds {
            min: MIN,
            max: [MAX[0], MAX[1], FRONT],
        });
    }
    b.metadata
        .fields
        .insert("lobby_time".into(), GameField::Integer(18000));
    // The release validator only accepts a subset of full blocks underfoot.
    // Keep every arrival on a cobble or a dry patch of the cart track.
    b.set([0, 63, 61], "minecraft:cobblestone");
    b.spawn("arrival".into(), SPAWN);
    let mut n = 1;
    for z in [58, 55, 52, 49, 46] {
        for x in [-2, 0, 2] {
            n += 1;
            let surface = if x == 0 {
                "minecraft:dirt"
            } else {
                "minecraft:brown_terracotta"
            };
            b.set([x, 63, z], surface);
            let yaw = ((x as f32).atan2((39 - z) as f32).to_degrees() * 10.0).round() / 10.0;
            b.oriented_spawn(format!("arrival_{n}"), [x, 64, z], yaw);
        }
    }
    for (name, p) in [
        ("gate", [0, 64, 41]),
        ("caretaker", [2, 64, 42]),
        ("hut", [12, 64, 44]),
    ] {
        b.mark(name.into(), p);
    }
    for (name, min, max) in [
        ("gate", [-3, 64, 40], [3, 67, 44]),
        ("window", [12, 70, 16], [12, 72, 16]),
    ] {
        b.metadata.regions.insert(
            name.into(),
            ProtectedRegion {
                dimension: "minecraft:overworld".into(),
                shape: RegionShape::Cuboid {
                    bounds: MapBounds { min, max },
                },
                priority: 0,
                rules: Default::default(),
            },
        );
    }

    // One point per second. Skim over the west wing of the gate, then
    // swing across the face of the manor and slow as the window fills the view.
    let flight = [
        (0, 65.6, 61),
        (-3, 67.5, 51),
        (-6, 71.5, 41),
        (-9, 73.0, 31),
        (-10, 72.5, 23),
        (-2, 72.0, 22),
        (7, 71.7, 21),
        (12, 71.5, 19),
    ]
    .into_iter()
    .map(|(x, y, z)| {
        let mut camera = position([x, 64, z]);
        camera.xyz[1] = y;
        camera
    })
    .collect();
    b.metadata.paths.insert("lobby_camera".into(), flight);
}
