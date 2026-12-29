//! Orthographic inspection sheets. Run `cargo run -p atoll-world --example manor -- 26`.
//! The plan cuts at eye level so that a lamp or a ceiling never hides a room.

use std::{collections::HashMap, error::Error, fs, path::Path};

use atoll_world::{MapStore, Platform, manor};

type Point = [i32; 3];
type Blocks = HashMap<Point, &'static str>;
type Result = std::result::Result<(), Box<dyn Error>>;
const TILE: usize = 16;
const KEY: u32 = 0xffdf63;
const LOCK: u32 = 0xff9254;
const HIDE: u32 = 0x64c5d6;
const RISK: u32 = 0xff465d;
const EXIT: u32 = 0x94ec9f;
const STEPS: u32 = 0xdab991;

// Two pixels per bit. A key, padlock, shelter, warning and arrow stay
// distinguishable from lights and one another even in greyscale.
fn symbol(rgb: u32) -> Option<[u8; 8]> {
    Some(match rgb {
        KEY => [0, 0x38, 0x44, 0x44, 0x38, 0x10, 0x1c, 0],
        LOCK => [0, 0x18, 0x24, 0x7e, 0x66, 0x66, 0x7e, 0],
        HIDE => [0, 0x18, 0x3c, 0x66, 0x42, 0x42, 0x66, 0],
        RISK => [0, 0x18, 0x18, 0x18, 0x18, 0, 0x18, 0],
        EXIT => [0, 0x08, 0x0c, 0x7e, 0x7e, 0x0c, 0x08, 0],
        STEPS => [0, 0xff, 0, 0, 0, 0xff, 0, 0],
        _ => return None,
    })
}

fn color(state: &str) -> u32 {
    let name = state
        .trim_start_matches("minecraft:")
        .split('[')
        .next()
        .unwrap_or_default();
    match name {
        "redstone_lamp" => 0x51332d,
        "glass" | "light_gray_stained_glass" => 0x859daa,
        "orange_stained_glass" | "yellow_terracotta" => 0xf6b05e,
        "cyan_stained_glass" | "light_blue_stained_glass" => 0x477495,
        "grass_block" | "rooted_dirt" => 0x465747,
        "coarse_dirt" => 0x795b49,
        "bricks" | "terracotta" => 0x874438,
        "dirt" => 0x25212b,
        "bookshelf" => 0xa27847,
        "barrel" | "loom" => 0x91603e,
        "calcite" | "quartz_block" | "white_wool" => 0xe7d9bb,
        "waxed_chiseled_copper" => 0xe08c4b,
        "flowering_azalea_leaves" => 0x6a764c,
        "iron_bars" | "iron_chain" => 0x404550,
        _ if name.contains("lantern") => 0x78eee3,
        _ if name.contains("candle") => 0xffcd6b,
        _ if name.contains("leaves") => 0x447555,
        _ if name.contains("copper") => 0x498680,
        _ if name.contains("red_") => 0x972939,
        _ if name.contains("green_") => 0x356458,
        _ if name.contains("purple_") => 0x6d426e,
        _ if name.contains("pink_") => 0xc07d8b,
        _ if name.contains("blue_") || name.contains("cyan_") => 0x417588,
        _ if name.contains("black") => 0x292434,
        _ if name.contains("deepslate") => 0x404357,
        _ if name.contains("door") => 0xe4b67a,
        _ if name.contains("spruce") => 0x966948,
        _ if name.contains("log") || name.contains("wood") => 0x48312c,
        _ if name.contains("oak") || name.contains("planks") => 0x634436,
        _ if name.contains("mossy") => 0x5d6656,
        _ => 0x81808a,
    }
}

fn save(
    path: &Path,
    width: usize,
    height: usize,
    sample: impl Fn(i32, i32) -> (u32, i32),
) -> Result {
    let mut image = Vec::with_capacity(width * height * TILE * TILE * 3);
    for row in 0..height {
        let tiles: Vec<_> = (0..width)
            .map(|col| sample(col as i32, row as i32))
            .collect();
        for v in 0..TILE {
            for &(rgb, light) in &tiles {
                let glyph = symbol(rgb);
                for u in 0..TILE {
                    if let Some(bits) = glyph {
                        let ink = bits[v / 2] & (0x80 >> (u / 2)) != 0;
                        let c = if ink { rgb } else { 0x171625 };
                        image.extend_from_slice(&c.to_be_bytes()[1..]);
                        continue;
                    }
                    let bevel = if u == 0 || v == 0 {
                        14
                    } else if u == TILE - 1 || v == TILE - 1 {
                        -24
                    } else {
                        0
                    };
                    let shade = if light == 0 { 100 } else { light + bevel };
                    for c in [rgb >> 16, (rgb >> 8) & 255, rgb & 255] {
                        image.push((c as i32 * shade / 100).clamp(0, 255) as u8);
                    }
                }
            }
        }
    }
    let file = fs::File::create(path)?;
    let mut encoder = png::Encoder::new(file, (width * TILE) as u32, (height * TILE) as u32);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&image)?;
    writer.finish()?;
    Ok(())
}

fn front(dir: &Path, world: &Blocks) -> Result {
    // Look north from just beyond the porch. Shade by depth, occlusion
    // under overhangs and the face exposed to moonlight.
    let hit = |x, y| {
        (-18..=22)
            .rev()
            .find_map(|z| world.get(&[x, y, z]).map(|s| (s, z)))
    };
    save(&dir.join("front.png"), 55, 42, |u, v| {
        let (x, y) = (u - 27, 102 - v);
        if y < 63 {
            return (0x15201f, 0);
        }
        let Some((state, z)) = hit(x, y) else {
            return (0x11182d + (v as u32) * 0x010102, 0);
        };
        let mut light = 68 + z;
        if hit(x, y + 1).is_none_or(|(_, d)| d < z) {
            light += 24;
        }
        if hit(x - 1, y).is_some_and(|(_, d)| d > z) {
            light -= 20;
        }
        if hit(x, y + 1).is_some_and(|(_, d)| d > z) {
            light -= 16;
        }
        if state.contains("glass") {
            light += 36;
        }
        let distance = (x.abs() - 5).abs() + (y - 65).abs() + (z - 21).abs();
        light += (8 - distance).max(0) * 7;
        (color(state), light)
    })
}

fn plans(dir: &Path, map: &Platform, world: &Blocks) -> Result {
    for (name, y, radius, back, front) in [
        ("grounds", 64, 40, -40, 40),
        ("cellar", 60, 24, -33, 18),
        ("ground", 64, 26, -19, 23),
        ("upper", 70, 24, -18, 18),
        ("attic", 74, 24, -18, 18),
    ] {
        let mut icons = HashMap::new();
        for (id, m) in &map.metadata.markers {
            let rgb = match id.split('_').next() {
                Some("key") => KEY,
                Some("lock") => LOCK,
                Some("hide") => HIDE,
                Some("risk") => RISK,
                Some("exit") => EXIT,
                _ => continue,
            };
            icons.insert(m.position.xyz.map(|n| n.floor() as i32), rgb);
        }
        // Show the entire flight on each of the two levels it joins.
        for (&[x, h, z], state) in world {
            if h < 74
                && (state.starts_with("minecraft:dark_oak_stairs[")
                    || state.starts_with("minecraft:stone_brick_stairs["))
                && (state.contains("facing=north") || state.contains("facing=south"))
            {
                let levels = match h {
                    ..=63 => [60, 64],
                    64..=69 => [64, 70],
                    _ => [70, 74],
                };
                if levels.contains(&y) {
                    icons.insert([x, y, z], STEPS);
                }
            }
        }
        let grounds = name == "grounds";
        save(
            &dir.join(format!("{name}.png")),
            radius * 2,
            (front - back) as usize,
            |u, v| {
                let x = u - radius as i32;
                let z = back + v;
                let roof = grounds && x.abs() <= 24 && (-18..=21).contains(&z);
                if !roof && let Some(&rgb) = icons.get(&[x, y, z]) {
                    return (rgb, 110);
                }
                let top = if grounds { 99 } else { y + 1 };
                for h in (y - 1..=top).rev() {
                    if let Some(state) = world.get(&[x, h, z]) {
                        let shade = if roof {
                            65 + (h - 64) * 2
                        } else if h < y {
                            if world.contains_key(&[x - 1, y, z])
                                || world.contains_key(&[x, y, z - 1])
                            {
                                46
                            } else {
                                69
                            }
                        } else if h == y {
                            95
                        } else {
                            119
                        };
                        return (color(state), shade);
                    }
                }
                (0x101524, 0)
            },
        )?;
    }
    Ok(())
}

fn main() -> Result {
    let seed = std::env::args()
        .nth(1)
        .map(|s| s.parse())
        .transpose()?
        .unwrap_or(26);
    let dir = Path::new("target/manor").join(seed.to_string());
    fs::create_dir_all(&dir)?;
    let map = manor::generate(seed);
    let mut world = Blocks::new();
    for c in &map.blocks {
        for x in c.min[0]..=c.max[0] {
            for y in c.min[1]..=c.max[1] {
                for z in c.min[2]..=c.max[2] {
                    world.insert([x, y, z], c.block);
                }
            }
        }
    }
    front(&dir, &world)?;
    plans(&dir, &map, &world)?;
    let scratch = tempfile::tempdir()?;
    let maps = MapStore::new(atoll_store::Store::open(scratch.path())?);
    let id = maps.stage_platform(&map)?.id();
    let mut chunks = 0;
    for &index in maps.manifest(id)?.regions.values() {
        chunks += maps.index(index)?.slots.len();
    }
    println!(
        "{}  {id}\n{} blocks, {chunks} chunks including margin, {} bytes, {} markers",
        dir.display(),
        world.len(),
        maps.release_size(id)?,
        map.metadata.markers.len()
    );
    Ok(())
}
