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
    glints(&mut model, 0.46);
    model
}

pub(super) fn figure() -> Model {
    let mut model = Model::default();
    let head = model.add("Head", [1., 3., 1.], [14, 12, 12], VEIL.at(0, 2));
    head.paint(North, HEAD.at(0, 2));
    head.paint(South, HOOD.at(0, 2));
    model.add("Crown", [2., 15., 2.], [12, 1, 10], VEIL.at(0, 1));
    model.add("Crown", [3., 16., 3.], [10, 1, 8], VEIL.at(0, 0));

    // The volumes intersect by one unit at each join, including the back.
    let chest = model.add("Shoulders", [2., -5., 3.], [12, 9, 9], SHROUD.at(0, 0));
    chest.paint(South, SHROUD.at(4, 7));
    let skirt = model.add("Hem", [0., -16., 2.], [16, 12, 12], HEM.at(0, 0));
    skirt.paint(South, TRAIN.at(0, 0));
    skirt.paint(West, TRAIN.at(2, 0));
    skirt.paint(East, HEM.at(2, 0));
    skirt.paint(Up, SHROUD.at(0, 0));
    // A solid underside would join the ends of the hanging threads.
    skirt.omit(Down);

    for (x, y) in [(-3., -4.), (14., -3.)] {
        let arm = model.add("Sleeve", [x, y, -4.], [5, 7, 9], SLEEVE.at(0, 0));
        arm.paint(North, SLEEVE.at(9, 0));
        arm.paint(Up, SLEEVE.at(0, 7));
        arm.paint(Down, SLEEVE.at(5, 7));
        let hand = model.add("Hand", [x + 1., y + 1., -7.], [3, 4, 3], SLEEVE.at(10, 7));
        hand.paint(North, SLEEVE.at(13, 7));
    }
    // A low floor keeps the silhouette legible in unlit rooms while leaving
    // the eyes much brighter than the cloth.
    for part in &mut model.cubes {
        part.light = 3;
    }
    glints(&mut model, 0.5);
    model
}
