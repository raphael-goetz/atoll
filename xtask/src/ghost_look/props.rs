//! Held items in Java model coordinates. Each patch starts at the top
//! left of a face, measured in pixels on the item's tile.
use serde_json::{Value, json};

use super::{
    art::Tile,
    model::{Cuboid, Model, Side::*},
};

static KEY: Tile = Tile {
    name: "key",
    palette: &[
        0x1e1422, 0x4c2230, 0x934121, 0xd47b28, 0xffb946, 0xfff19b, 0xb98854, 0xe0c28a, 0xfff7ce,
    ],
    rows: [
        b"4358888874543...",
        b"5288888887432...",
        b"4380088007321...",
        b"4370077007321...",
        b"4347800863432...",
        b"4332787623221...",
        b"4355444433555443",
        b"5355444433555443",
        b"325544443370702.",
        b"..443..32.......",
        b"...435443.......",
        b"554324332.......",
        b"55432..32.......",
        b"5543............",
        b"................",
        b"................",
    ],
};

static SICKLE: Tile = Tile {
    name: "sickle",
    palette: &[
        0x303045, 0x515e73, 0x84a3b4, 0xc6e5e9, 0xf3fffb, 0x42c8d1, 0xa2fff9, 0x3a2356, 0x74499d,
        0xb78ddf, 0x594965, 0x948891, 0xc4bda9, 0xf7edcf,
    ],
    rows: [
        b"DCB2211342210211",
        b"CBA2221632110221",
        b"9873221521100321",
        b"8776322...222110",
        b"98744633322221.3",
        b"87733332222221.3",
        b"DCB...22332221.4",
        b"CBA.214446633324",
        b"4322103323332234",
        b"632210323232334.",
        b"532110239324444.",
        b"3321..3.9.32211.",
        b"2651..9...91100.",
        b"11003322...0000.",
        b"33322393........",
        b"33323289........",
    ],
};

static CANDLE: Tile = Tile {
    name: "candlestick",
    palette: &[
        0x48182b, 0x7f3929, 0x984525, 0xd57a29, 0xffb946, 0xfff19b, 0x552333, 0x9e273a, 0xee5546,
        0xd59449, 0xf8d58a, 0xff6826, 0xffaa29, 0xffe362, 0xfff8d8,
    ],
    rows: [
        b"554444555444443.",
        b"432223454322223.",
        b"226662343266662.",
        b"5444443870EEAEEA",
        b"4333332770EAAEAA",
        b"4333332870EAAEA9",
        b"4333332770EA9AA9",
        b"4333332543EA9543",
        b"4333332...AA9543",
        b"555544443.543543",
        b".54333322EEADDC.",
        b".43222266E1ABEC.",
        b".326CDC..AAA....",
        b"....CDC.........",
        b"................",
        b"................",
    ],
};

// Centre the depth on the grip. Opposite faces share the front, edge
// and cap patches unless the part carries a different pattern on the back.
fn bar<'a>(
    model: &'a mut Model,
    tile: &'static Tile,
    [x, y]: [f64; 2],
    size: [i32; 3],
    [[u, v], [edge_u, edge_v], [cap_u, cap_v]]: [[i32; 2]; 3],
) -> &'a mut Cuboid {
    let z = 8. - f64::from(size[2]) * 0.5;
    let part = model.add("Metalwork", [x, y, z], size, tile.at(u, v));
    for side in [East, West] {
        part.paint(side, tile.at(edge_u, edge_v));
    }
    for side in [Up, Down] {
        part.paint(side, tile.at(cap_u, cap_v));
    }
    part
}

pub(super) fn key() -> Model {
    let mut model = Model::default();
    for (at, size, patches) in [
        ([7., -2.], [2, 9, 2], [[0, 0], [0, 0], [3, 6]]),
        ([4., 1.5], [3, 2, 2], [[2, 8], [2, 8], [1, 11]]),
        ([3., -2.], [4, 2, 2], [[5, 10], [10, 0], [12, 6]]),
        ([6., 7.], [4, 1, 3], [[0, 11], [2, 6], [0, 11]]),
        ([5., 8.], [6, 1, 2], [[9, 8], [1, 3], [3, 6]]),
        ([12., 10.], [1, 5, 2], [[3, 8], [3, 8], [2, 6]]),
        ([3., 10.], [1, 5, 2], [[7, 8], [7, 8], [0, 2]]),
        ([5., 15.], [6, 1, 2], [[10, 6], [2, 6], [10, 6]]),
        ([4., 9.], [8, 6, 3], [[2, 0], [10, 0], [2, 6]]),
    ] {
        bar(&mut model, &KEY, at, size, patches).light = 6;
    }
    model
}

pub(super) fn sickle() -> Model {
    let mut model = Model::default();
    model.add("Handle", [2.5, 0., 6.5], [3, 8, 3], SICKLE.at(0, 0));
    bar(
        &mut model,
        &SICKLE,
        [2., 8.],
        [4, 3, 4],
        [[0, 11], [11, 11], [10, 3]],
    );

    // Mirror the back so the bright edge follows the curve on both sides.
    for (at, size, patches @ [[u, v], ..]) in [
        ([0., 11.], [6, 3, 2], [[7, 0], [4, 7], [7, 0]]),
        ([-1., 14.], [6, 3, 2], [[0, 8], [14, 1], [0, 8]]),
        ([0., 17.], [3, 3, 2], [[13, 0], [14, 1], [4, 0]]),
        ([3., 17.], [4, 5, 2], [[3, 0], [3, 0], [3, 0]]),
        ([7., 19.], [5, 4, 2], [[6, 4], [6, 4], [6, 4]]),
        ([12., 18.], [4, 4, 2], [[11, 7], [11, 7], [0, 14]]),
        ([16., 16.], [2, 4, 2], [[13, 7], [13, 7], [1, 8]]),
        ([18., 13.], [1, 5, 1], [[15, 4], [15, 4], [7, 0]]),
    ] {
        let blade = bar(&mut model, &SICKLE, at, size, patches);
        blade.paint(South, SICKLE.at(u, v).mirrored());
        blade.light = 3;
    }
    bar(
        &mut model,
        &SICKLE,
        [6., 8.],
        [4, 3, 1],
        [[4, 13], [8, 4], [3, 5]],
    );
    let charm = bar(
        &mut model,
        &SICKLE,
        [8., 3.],
        [3, 5, 1],
        [[6, 8], [8, 8], [6, 4]],
    );
    charm.paint(South, SICKLE.at(8, 8));
    charm.paint(East, SICKLE.at(6, 8));
    charm.paint(Down, SICKLE.at(8, 12));
    model
}

pub(super) fn candlestick() -> Model {
    let mut model = Model::default();
    for (at, size, patches) in [
        ([4.5, -1.], [7, 3, 7], [[2, 9], [2, 9], [0, 3]]),
        ([6.5, 2.], [3, 7, 3], [[7, 1], [7, 1], [13, 7]]),
        ([0.5, 9.], [15, 3, 3], [[0, 0], [1, 10], [0, 0]]),
    ] {
        bar(&mut model, &CANDLE, at, size, patches);
    }
    // The middle candle stands two pixels taller than its neighbours.
    for (x, height, wax) in [(12.5, 5, [13, 3]), (6.5, 7, [10, 3]), (0.5, 5, [13, 3])] {
        bar(
            &mut model,
            &CANDLE,
            [x, 12.],
            [3, height, 3],
            [wax, wax, [9, 10]],
        );
        let y = 12. + f64::from(height);
        bar(
            &mut model,
            &CANDLE,
            [x, y],
            [3, 2, 2],
            [[12, 10], [12, 10], [4, 12]],
        )
        .light = 15;
        model
            .add("Flame", [x + 1., y + 2., 7.5], [1; 3], CANDLE.at(14, 10))
            .light = 15;
    }
    model
}

// Grip in model coordinates, with the rotations as seen after the client
// applies its left-hand convention. The sickle handle is off centre.
pub(super) struct Grip {
    pub(super) pivot: [f64; 3],
    pub(super) scale: f64,
    pub(super) yaw: i32,
    pub(super) roll: i32,
}

fn rounded(n: f64) -> f64 {
    (n * 1_000_000.).round() / 1_000_000.
}

pub(super) fn grip(key: &str, first: bool, left: bool) -> Grip {
    let (pivot, size, first_person, third_person) = match key {
        "key" => ([8., 6., 8.], 0.78, [-66, 8], [-49, 17]),
        "sickle" => ([4., 3.5, 8.], 0.89, [-68, 16], [-108, 4]),
        _ => ([8., 5., 8.], 0.86, [-64, 0], [-39, 0]),
    };
    let [yaw, roll] = if first { first_person } else { third_person };
    Grip {
        pivot,
        scale: if first { rounded(size * 0.82) } else { size },
        yaw: match (first, left) {
            (_, false) => yaw,
            (true, true) => -yaw,
            (false, true) => -180 - yaw,
        },
        roll,
    }
}

fn pose(rotation: [i32; 3], translation: [f64; 3], scale: f64) -> Value {
    json!({"rotation":rotation, "translation":translation, "scale":[scale,scale,scale]})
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
    let (s, c) = f64::from(roll).to_radians().sin_cos();
    let (dx, dy) = (x * c - y * s, x * s + y * c);
    let (sin, cos) = f64::from(yaw).to_radians().sin_cos();
    let sign = if left { -1 } else { 1 };
    pose(
        [0, sign * yaw, sign * roll],
        [-f64::from(sign) * dx * cos, -dy, dx * sin].map(rounded),
        scale,
    )
}

pub(super) fn inventory(key: &str) -> ([i32; 3], [f64; 3], f64) {
    match key {
        "key" => ([0, 0, 0], [0., 0.872222, 0.], 0.872222),
        "sickle" => ([4, 175, -28], [1.95709, -2.956405, 0.], 0.676572),
        _ => ([0, 180, 0], [0., -1.706522, 0.], 0.682609),
    }
}

pub(super) fn display(key: &str) -> Value {
    let (rotation, translation, scale) = inventory(key);
    let (ground, fixed, frame_scale) = match key {
        "key" => ([0., 5., 0.], [0., 0.886111, 0.], 0.886111),
        "sickle" => ([0.5, 4., 0.], [0.693478, -2.427174, 0.], 0.693478),
        _ => ([0., 4.5, 0.], [0., -1.733696, 0.], 0.693478),
    };
    json!({
        "gui":pose(rotation, translation, scale),
        "ground":pose([0,180,0], ground, 0.5),
        "fixed":pose([0,180,0], fixed, frame_scale),
        "thirdperson_righthand":hand(key,false,false),
        "thirdperson_lefthand":hand(key,false,true),
        "firstperson_righthand":hand(key,true,false),
        "firstperson_lefthand":hand(key,true,true)
    })
}
