//! A sheet pulled taut over the face. The long creases lead into the tears.
use serde_json::{Value, json};

use super::{
    art::Tile,
    model::{Model, Side::*},
};

mod cloth;
use cloth::*;

// Java's head layer is centred four player pixels above the shoulders and
// scales items by 5/8. Put the lowest thread one pixel above the floor.
pub(super) const HEAD_SCALE: f64 = 1.6;
pub(super) const HEAD_Y: f64 = -4.8;

pub(super) fn display() -> Value {
    json!({
        "head":{"rotation":[0,0,0],"translation":[0,HEAD_Y,0],"scale":[HEAD_SCALE,HEAD_SCALE,HEAD_SCALE]},
        "gui":{"rotation":[0,180,0],"translation":[0,3.4,0],"scale":[0.45,0.45,0.45]},
        "ground":{"translation":[0,5,0],"scale":[0.22,0.22,0.22]},
        "fixed":{"rotation":[0,180,0],"translation":[0,3.4,0],"scale":[0.45,0.45,0.45]}
    })
}

// North faces read from high to low X. Place one pinpoint inside each
// black socket. The house overlay is slightly forward to avoid z-fighting.
fn glints(model: &mut Model, z: f64) {
    for x in [4., 11.] {
        model
            .add("Eye", [x, 11., z], [1, 1, 1], HEAD.at(15, 0))
            .light = 13;
    }
}

pub(super) fn eyes() -> Model {
    let mut model = Model::default();
    glints(&mut model, 1.01);
    model
}

pub(super) fn figure() -> Model {
    let mut model = Model::default();
    let head = model.add("Head", [1., -1., 1.], [14, 16, 12], VEIL.at(0, 0));
    head.paint(North, HEAD.at(0, 0));
    head.paint(South, HOOD.at(0, 0));
    model.add("Crown", [2., 15., 2.], [12, 1, 10], VEIL.at(0, 1));
    model.add("Crown", [3., 16., 3.], [10, 1, 8], VEIL.at(0, 0));

    // Continue the hood over the shoulders, one unit into the body.
    // The hem is wider than a tile. Join two ten-unit panels and leave
    // both the seam and the underside open between the torn threads.
    for (x, u, seam) in [(-2., 6, East), (8., 0, West)] {
        let skirt = model.add("Hem", [x, -16., 1.5], [10, 16, 13], HEM.at(u, 0));
        skirt.paint(South, TRAIN.at(6 - u, 0));
        skirt.paint(West, SHROUD.at(1, 0));
        skirt.paint(East, SHROUD.at(2, 0));
        skirt.paint(Up, VEIL.at(0, 0));
        skirt.omit(seam);
        skirt.omit(Down);
    }

    for (x, y) in [(-1.5, -4.), (13.5, -3.)] {
        let arm = model.add("Sleeve", [x, y, -4.], [4, 7, 9], SLEEVE.at(0, 0));
        arm.paint(North, SLEEVE.at(9, 0));
        arm.paint(Up, SLEEVE.at(0, 7));
        arm.paint(Down, SLEEVE.at(5, 7));
        let hand = model.add("Hand", [x + 0.5, y + 1., -7.], [3, 4, 3], SLEEVE.at(10, 7));
        hand.paint(North, SLEEVE.at(13, 7));
    }
    // A low floor keeps the silhouette legible in unlit rooms while leaving
    // the eyes much brighter than the cloth.
    for part in &mut model.cubes {
        part.light = 3;
    }
    glints(&mut model, 1.05);
    model
}
