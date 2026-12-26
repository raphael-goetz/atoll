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

pub(super) fn mourner() -> Model {
    let mut m = Model::default();
    // Author all pieces around the spine. The two sides have different poses.
    let mut put = |name, x: f64, y: f64, z: f64, w: f64, h: f64, d: f64, tile| {
        let p = [8. + x - w / 2., y - 15., 8. + z - d / 2.];
        m.add(name, p, [p[0] + w, p[1] + h, p[2] + d], tile);
    };
    put("gown", 0., 5., 0.8, 8., 14., 6., FOLD);
    put("mantle", 0., 15., 0., 10., 6., 7., LINEN);
    put("cowl", 0., 19., 0., 11., 3., 7.6, EDGE);
    put("throat", 0., 20., -3.85, 5., 2., 0.5, LINING);
    put("back seam", 0., 7., 4., 1.4, 14., 0.6, SEAM);
    put("train", 0., 3.5, 4.7, 7., 12., 1.7, VEIL);
    put("spine", 0., 4.7, 5.63, 1.2, 10., 0.3, PLEAT);
    for (i, bottom) in [2., 0., 3.2, 1.3, 4., 2.8, 0.7, 3.6, 1.5]
        .into_iter()
        .enumerate()
    {
        let x = i as f64 - 4.;
        let top = 13. + (i * 3 % 5) as f64;
        let z = -2.35 - (i % 2) as f64 * 0.54;
        put(
            "rent",
            x,
            bottom,
            z,
            1.06,
            top - bottom,
            1.45,
            [HEM, PLEAT, VEIL][i % 3],
        );
        put(
            "trailing strip",
            -x,
            bottom * 0.8 + 0.65,
            4.7 + (i % 3) as f64 * 0.25,
            1.02,
            8.,
            1.36,
            [FOLD, LINING, HEM][i % 3],
        );
    }
    for s in [-1., 1.] {
        put("side pleat", 4.45 * s, 3.8, 1.4, 1.22, 11., 6., PLEAT);
        put("edge in flight", 5.2 * s, 2.4, 3.7, 0.65, 8.5, 4.8, THREAD);
        put("stole", 2.5 * s, 11., -3.66, 1.6, 9., 0.55, STOLE);
        put("knot", 2.5 * s, 10.5, -3.65, 1.7, 0.6, 0.7, BRASS);
        for i in 0..3 {
            put(
                "tassel",
                2.5 * s + (i as f64 - 1.) * 0.53,
                7.8 + i as f64 * 0.6,
                -3.7,
                0.24,
                2.9 - i as f64 * 0.6,
                0.28,
                THREAD,
            );
        }
        // Face set deep inside a stepped hood, with a crushed velvet lining.
        put("veil", 4.4 * s, 19.5, 0., 1.5, 9., 8.5, FOLD);
        put("hood rim", 4.1 * s, 21.5, -4.55, 1.16, 7.4, 1.35, EDGE);
        put("inner rim", 3.42 * s, 22., -4.1, 0.65, 6., 0.9, LINING);
        put("brow", 2.9 * s, 28., -4.7, 1.5, 1.65, 1.35, LINEN);
        put("drawn corner", 3.56 * s, 20., -4.55, 1., 2.7, 1.18, LINEN);
        put("hollow", 1.58 * s, 24.7, -3.68, 1.55, 1.48, 0.24, LINING);
        put("glimmer", 1.58 * s, 25., -3.9, 1.05, 0.87, 0.32, EYE);
        // The reaching hand hangs higher and further forward.
        let lift = if s > 0. { 3. } else { 0. };
        let reach = lift * 1.25;
        put("shoulder", 5.9 * s, 16., 0., 3.5, 5., 6.6, LINEN);
        put(
            "sleeve",
            7.23 * s,
            12. + lift,
            -1.2,
            3.65,
            7. - lift,
            6.6,
            FOLD,
        );
        put(
            "elbow",
            7.63 * s,
            11. + lift,
            -2.5 - reach * 0.5,
            4.1,
            5.,
            5. + reach,
            LINEN,
        );
        put(
            "bell cuff",
            7.76 * s,
            10.5 + lift,
            -4.7 - reach,
            4.65,
            5.36,
            2.23,
            HEM,
        );
        put(
            "dark inside",
            7.76 * s,
            10.7 + lift,
            -5.9 - reach,
            4.,
            4.6,
            0.25,
            LINING,
        );
        put(
            "wrist",
            7.76 * s,
            11.4 + lift,
            -6.2 - reach,
            2.55,
            2.35,
            1.3,
            HAND,
        );
        put(
            "palm",
            7.76 * s,
            10.8 + lift,
            -7. - reach,
            3.4,
            2.5,
            1.35,
            HAND,
        );
        put(
            "thumb",
            5.83 * s,
            10.1 + lift,
            -7.35 - reach,
            0.76,
            2.45,
            0.95,
            HAND,
        );
        for (i, len) in [4.1, 5.35, 4.7, 3.6].into_iter().enumerate() {
            let x = s * (6.47 + i as f64 * 0.88);
            let y = 11.15 + lift - len;
            let z = -7.27 - reach - (i % 2) as f64 * 0.35;
            put("finger", x, y, z, 0.56, len, 0.72, HAND);
            put("hook", x, y - 0.58, z + 0.29, 0.45, 1.12, 0.63, NAIL);
        }
        for i in 0..3 {
            put(
                "frayed sleeve",
                s * (8.4 + i as f64 * 0.66),
                6.2 + lift + i as f64 * 1.1,
                -4.55 - reach,
                0.47,
                5.1 - i as f64 * 1.1,
                1.5,
                [FOLD, EDGE, VEIL][i],
            );
        }
    }
    put("hood", 0., 21.7, 1.6, 8., 7., 6.6, LINEN);
    put("absence", 0., 21.2, -2.55, 7.55, 7.8, 2.16, VOID);
    put("hood crown", 0., 28.4, 0., 8.4, 1.7, 8.5, LINEN);
    put("hood crest", 0., 30., 0., 5.9, 0.7, 6.45, EDGE);
    put("arch", 0., 28.95, -4.6, 4.5, 1.18, 1.75, EDGE);
    put("mourning pin", 0., 17.2, -4., 2.2, 2.55, 0.8, BRASS);
    put("seal", 0., 17.53, -4.5, 1.52, 1.77, 0.41, WAX);
    put("drop", 0., 15.76, -4.1, 0.55, 1.55, 0.6, BRASS);
    for part in &mut m.cubes {
        part.light = match part.tile {
            EYE => 11,
            VOID | LINING | NAIL => 0,
            EDGE | THREAD => 5,
            _ => 3,
        };
    }
    m
}
