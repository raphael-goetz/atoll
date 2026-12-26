//! The mourner. Build up from the lowest thread, with the hollow facing north.
use super::{art::*, model::Model};
use serde_json::{Value, json};

const LINEN: usize = 0;
const FOLD: usize = 1;
const EDGE: usize = 2;
const LINING: usize = 3;
const VOID: usize = 4;
const EYE: usize = 5;
const HAND: usize = 6;
const NAIL: usize = 7;
const PLEAT: usize = 8;
const VEIL: usize = 9;
const HEM: usize = 10;
const STOLE: usize = 11;
const BRASS: usize = 12;
const WAX: usize = 13;
const THREAD: usize = 14;
const SEAM: usize = 15;

pub(super) fn atlas() -> Image {
    Image::draw(128, 128, |x, y| {
        let tile = ((x / 32) + 4 * (y / 32)) as usize;
        let (u, v) = (x % 32, y % 32);
        let grain = grain(x, y) * 0.082 + grain(x / 2, y / 3) * 0.10;
        let (a, b) = (u as f64 / 31., v as f64 / 31.);
        let ridge = (a * 15. + b * 1.8 + (b * 4.).sin()).cos();
        let fold = (ridge * 0.08 + grain + 0.10 * (a * 6. - b).sin()) * (1. - b * 0.4);
        let ice = rgb(0xe4f0e2);
        let deep = rgb(0x213337);
        let mid = rgb(0x71928c);
        let torn = (v + (u * 11 % 5) > 27) && (u % 9 < 2 || u % 7 == 0);
        match tile {
            LINEN => mix(mid, ice, 0.83 - b * 0.44 + fold),
            FOLD => mix(deep, ice, 0.68 - 0.4 * b + fold),
            EDGE => mix(mid, rgb(0xfff9df), 1. - a * 0.54 + fold),
            LINING => mix(SOOT, mid, 0.34 + fold - b * 0.16),
            VOID => mix(
                rgb(0x03040a),
                deep,
                grain + 0.48 * (a * 2. - 1.).abs().powi(5),
            ),
            EYE => mix(
                rgb(0x79bfb9),
                rgb(0xfff3ce),
                1. - (a - 0.42).abs() - (b - 0.4).abs() + grain,
            ),
            HAND => mix(rgb(0x525d5d), BONE, 0.77 - b * 0.36 + fold),
            NAIL => mix(SOOT, mid, 0.15 + 0.48 * b + grain),
            PLEAT => mix(deep, ice, 0.38 + a * 0.42 - b * 0.26 + fold),
            VEIL => mix(deep, mid, 0.72 - b * 0.48 + fold),
            HEM if torn => deep,
            HEM => mix(deep, ice, 0.85 - b * 0.46 + fold),
            STOLE if (u == 3 || u == 28) && v % 4 != 0 => BONE,
            STOLE => mix(deep, PATINA, 0.53 - b * 0.38 + fold),
            BRASS => mix(rgb(0x674430), CANDLE, 0.85 - b * 0.68 + fold),
            WAX => mix(rgb(0x2a1320), RUST, 0.94 - b * 0.6 + fold),
            THREAD => mix(mid, BONE, 0.62 - b * 0.55 + grain),
            _ if u.abs_diff(16) < 2 && v % 5 < 3 => rgb(0x534646),
            _ => mix(deep, ice, 0.76 - a * 0.3 - b * 0.32 + fold),
        }
    })
}

// Java applies a 5/8 scale in the head layer. At 1.6 each model unit is
// one player pixel. The hem sits 25 player pixels below the head centre.
pub(super) fn display() -> Value {
    json!({
        "head":{"rotation":[0,0,0],"translation":[0,-3.2,0],"scale":[1.6,1.6,1.6]},
        "gui":{"rotation":[12,155,0],"translation":[0,3.55,0],"scale":[0.46,0.46,0.46]},
        "ground":{"translation":[0,5,0],"scale":[0.22,0.22,0.22]},
        "fixed":{"rotation":[0,180,0],"translation":[0,3.6,0],"scale":[0.46,0.46,0.46]}
    })
}

mod figure;

/// Use the same atlas and head transform. Bring each front face just clear
/// of its twin on the worn model to avoid flicker at equal depth.
pub(super) fn eyes() -> Model {
    let mut eyes = mourner();
    eyes.cubes.retain(|part| part.tile == EYE);
    for part in &mut eyes.cubes {
        part.from[2] -= 0.04;
    }
    eyes
}

pub(super) fn mourner() -> Model {
    figure::sculpt()
}
