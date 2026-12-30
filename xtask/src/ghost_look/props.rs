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
        b".......31111....",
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
        b"33221.33321.2321",
        b"22212.32212.2211",
        b"43443.24443.3443",
        b"................",
        b"23.321.23443....",
        b"23.321..........",
        b"14.421....2321..",
        b"14.421....1920..",
        b"13........0110..",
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
        b"34444433328877..",
        b"43333333228776..",
        b"43222222218765..",
        b"43211112218765..",
        b"4321111221......",
        b"3321111221.A....",
        b"3321111221BA....",
        b"3322222221A9....",
        b"2222222111......",
        b"2111111110......",
        b"34433223324331..",
        b"12211111213221..",
        b"443322321042....",
        b"122211110031....",
        b"..........31....",
        b"..........42....",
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
        [9, 11, 3, 2, 2],
        [9, 14, 4, 2, 2],
    ] {
        bar(&mut model, rect, KEY.at(x, y)).light = 6;
    }
    model
}

pub(super) fn sickle() -> Model {
    let mut model = Model::default();
    bar(&mut model, [11, 9, 2, 7, 2], SICKLE.at(11, 9));
    bar(&mut model, [10, 6, 4, 3, 3], SICKLE.at(10, 6));
    // Alternate thickness at the bends. The joints overlap without putting
    // two iron faces in the same plane. The bright edge follows the inside.
    for ([x, y], [w, h, d], angle, u, v) in [
        ([11.75, 4.5], [3, 4, 2], -22.5, 3, 4),
        ([10.5, 2.25], [4, 3, 1], 22.5, 12, 0),
        ([6.75, 1.5], [5, 3, 2], 0., 0, 0),
        ([3.5, 2.75], [5, 3, 1], -22.5, 6, 0),
        ([2., 5.75], [2, 5, 2], 0., 0, 4),
        ([3.75, 8.5], [5, 1, 1], 22.5, 7, 4),
    ] {
        let centre = [16. - x, 16. - y, 8.];
        let size = [w, h, d];
        let from = std::array::from_fn(|i| centre[i] - f64::from(size[i]) * 0.5);
        model.add("Blade", from, size, SICKLE.at(u, v)).angle = angle;
    }
    model
}

pub(super) fn candlestick() -> Model {
    let mut model = Model::default();
    for (y, width, height, u, v) in [
        (14, 8, 2, 0, 12),
        (13, 4, 1, 10, 11),
        (9, 2, 4, 10, 12),
        (8, 4, 1, 10, 10),
        (6, 10, 2, 0, 10),
    ] {
        let part = bar(
            &mut model,
            [8 - width / 2, y, width, height, width],
            CANDLE.at(u, v),
        );
        part.paint(Up, CANDLE.at(0, 0));
        part.paint(Down, CANDLE.at(0, 0));
    }
    bar(&mut model, [6, 3, 4, 3, 4], CANDLE.at(10, 0));
    bar(&mut model, [7, 1, 2, 2, 2], CANDLE.at(10, 6)).light = 15;
    bar(&mut model, [8, 0, 1, 1, 1], CANDLE.at(11, 5)).light = 15;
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
