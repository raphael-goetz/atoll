//! The metalwork is laid out in front elevation. A bar's coordinates are
//! measured from the top left of the hotbar slot, before display transforms.
use serde_json::{Value, json};

use super::{
    art::Tile,
    model::{Cuboid, Model, Patch, Side::*},
};

const BRASS: &[u32] = &[0x623029, 0x9e5429, 0xd98932, 0xffc653, 0xfff3a5];

static KEY: Tile = Tile {
    name: "key",
    palette: BRASS,
    rows: [
        b".....344433.....",
        b".....432221.....",
        b"....43....32....",
        b"....42....21....",
        b"....32....21....",
        b"....31....31....",
        b".....322232.....",
        b".....123321.....",
        b".......21.......",
        b".......43.......",
        b".......31.......",
        b".......32332....",
        b".......31.......",
        b".......31.......",
        b".......424332...",
        b".......211111...",
    ],
};

static SICKLE: Tile = Tile {
    name: "sickle",
    // Blue iron with a bone-white ground edge, walnut and a brass pin.
    palette: &[
        0x293449, 0x52667c, 0x829eaa, 0xc0d6d4, 0xfffae3, 0x48232a, 0x86412d, 0xc36d37, 0xf6ac5a,
        0xffda73,
    ],
    rows: [
        b".....233332.....",
        b"..323443322211..",
        b"..343322222221..",
        b"..321344432121..",
        b".32........12...",
        b".32........12...",
        b".24.......2321..",
        b".13.......1920..",
        b"..134.....0110..",
        b"...........85...",
        b"...........76...",
        b"...........76...",
        b"...........65...",
        b"...........87...",
        b"...........76...",
        b"...........65...",
    ],
};

static CANDLE: Tile = Tile {
    name: "candlestick",
    // The top left square is the inside of the drip pan. The wax and
    // tongues of fire occupy the strip to its right.
    palette: &[
        BRASS[0], BRASS[1], BRASS[2], BRASS[3], BRASS[4], 0xb26942, 0xe29f5c, 0xffdf94, 0xfff6c6,
        0xff772c, 0xffc23b, 0xfffcd3,
    ],
    rows: [
        b"34444433328887..",
        b"43333333228776..",
        b"43222222218775..",
        b"43211112218765..",
        b"4321111221......",
        b"3321111221BA..42",
        b"3321111221A9..32",
        b"3322222221....31",
        b"2222222111....31",
        b"2111111110....21",
        b"3443322321433131",
        b"4332221110221042",
        b"4443322110......",
        b"3222111100......",
        b"1221110000......",
        b"................",
    ],
};

fn bar(model: &mut Model, [x, y, w, h, depth]: [i32; 5], patch: Patch) -> &mut Cuboid {
    model.add(
        "Metalwork",
        [
            f64::from(16 - x - w),
            f64::from(16 - y - h),
            8. - f64::from(depth) * 0.5,
        ],
        [w, h, depth],
        patch,
    )
}

pub(super) fn key() -> Model {
    let mut model = Model::default();
    for rect @ [x, y, ..] in [
        [5, 0, 6, 2, 2],
        [4, 2, 2, 4, 2],
        [10, 2, 2, 4, 2],
        [5, 6, 6, 2, 2],
        [7, 8, 2, 8, 2],
        [9, 11, 3, 1, 1],
        [9, 14, 4, 2, 2],
    ] {
        bar(&mut model, rect, KEY.at(x, y)).light = 6;
    }
    model
}

pub(super) fn sickle() -> Model {
    let mut model = Model::default();
    for rect @ [x, y, ..] in [
        [11, 9, 2, 7, 2],
        [10, 6, 4, 3, 3],
        [11, 4, 2, 2, 1],
        [11, 1, 3, 3, 1],
        [5, 0, 6, 4, 1],
        [2, 1, 3, 3, 1],
        [1, 4, 2, 4, 1],
        [2, 8, 3, 1, 1],
    ] {
        bar(&mut model, rect, SICKLE.at(x, y));
    }
    model
}

pub(super) fn candlestick() -> Model {
    let mut model = Model::default();
    // Cross the two brass bars to round off the foot. The shallow bar
    // starts just above the floor so their undersides never coincide.
    for (rect, u, v) in [
        ([5, 13, 6, 3, 8], 0, 12),
        ([7, 6, 2, 7, 2], 14, 5),
        ([6, 7, 4, 2, 4], 10, 10),
        ([4, 5, 8, 1, 6], 0, 10),
    ] {
        let part = bar(&mut model, rect, CANDLE.at(u, v));
        part.paint(Up, CANDLE.at(0, 0));
        part.paint(Down, CANDLE.at(0, 0));
    }
    let rim = model.add("Foot", [3., 0.125, 6.], [10, 2, 4], CANDLE.at(0, 12));
    rim.paint(Up, CANDLE.at(0, 0));
    rim.paint(Down, CANDLE.at(0, 0));
    bar(&mut model, [6, 3, 4, 2, 4], CANDLE.at(10, 0));
    bar(&mut model, [7, 1, 2, 2, 2], CANDLE.at(10, 5)).light = 15;
    let tip = bar(&mut model, [8, 0, 1, 1, 1], CANDLE.at(11, 5));
    tip.light = 15;
    tip.angle = 22.5;
    model
}

// Grip in model coordinates, with the rotations as seen after the client
// applies its left-hand convention. The sickle handle is off centre.
pub(super) struct Grip {
    pub(super) pivot: [f64; 3],
    pub(super) scale: f64,
    pub(super) yaw: f64,
    pub(super) roll: f64,
}

pub(super) fn grip(key: &str, first: bool, left: bool) -> Grip {
    let (pivot, size, roll) = match key {
        "key" => ([8., 6., 8.], 0.72, 18.),
        "sickle" => ([4., 3.5, 8.], 1.1, 12.),
        _ => ([8., 5., 8.], 1., 0.),
    };
    Grip {
        pivot,
        scale: if first { size * 0.82 } else { size },
        yaw: match (first, left) {
            (false, _) => -90.,
            (true, true) => 68.,
            (true, false) => -68.,
        },
        roll,
    }
}

fn hand(key: &str, first: bool, left: bool) -> Value {
    let Grip {
        pivot,
        scale,
        yaw,
        roll,
    } = grip(key, first, left);
    // Rotate about the grip instead of the centre of the inventory slot.
    let [x, y, _] = pivot.map(|n| (n - 8.) * scale);
    let (s, c) = roll.to_radians().sin_cos();
    let (dx, dy) = (x * c - y * s, x * s + y * c);
    let (sin, cos) = yaw.to_radians().sin_cos();
    let sign = if left { -1. } else { 1. };
    let pixel = |n: f64| (n * 100.).round() / 100.;
    json!({"rotation":[0,sign*yaw,sign*roll],
        "translation":[pixel(-sign*dx*cos),pixel(-dy),pixel(dx*sin)],
        "scale":[scale,scale,scale]})
}

pub(super) fn display(key: &str) -> Value {
    json!({
        "gui":{"rotation":[0,180,0]},
        "ground":{"rotation":[0,180,0],"translation":[0,4,0],"scale":[0.5,0.5,0.5]},
        "fixed":{"rotation":[0,180,0]},
        "thirdperson_righthand":hand(key,false,false),
        "thirdperson_lefthand":hand(key,false,true),
        "firstperson_righthand":hand(key,true,false),
        "firstperson_lefthand":hand(key,true,true)
    })
}
