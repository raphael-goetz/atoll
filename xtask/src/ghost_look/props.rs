//! Cast keys and the three implements from the scullery.
use super::{
    art::*,
    model::{Axis::Z, Cuboid, Model},
};
use serde_json::{Value, json};

const STEEL: usize = 0;
const EDGE: usize = 1;
const OAK: usize = 2;
const WRAP: usize = 3;
const BRASS: usize = 4;
const GREEN: usize = 5;
const PIT: usize = 6;
const EMBER: usize = 7;

pub(super) fn atlas() -> Image {
    Image::draw(64, 64, |x, y| {
        let i = (x / 16 + 4 * (y / 16)) as usize;
        let (u, v) = (x % 16, y % 16);
        let speck = grain(x, y);
        let bevel = if u == 0 || v == 0 {
            0.24
        } else if u == 15 || v == 15 {
            -0.21
        } else {
            0.
        };
        let gleam = if (u + v * 2).rem_euclid(21) < 3 {
            0.20
        } else {
            0.
        };
        let value = 0.8 - f64::from(u + v) / 51. + speck * 0.17 + bevel + gleam;
        match i {
            STEEL => mix(SOOT, rgb(0xb9c7bc), value * 0.78),
            EDGE => mix(rgb(0x566564), BONE, value),
            OAK => mix(
                rgb(0x362129),
                rgb(0xb57947),
                0.57 + grain(u, v / 8) * 0.44 + speck * 0.11 + bevel,
            ),
            WRAP => mix(
                SOOT,
                RUST,
                value - if (u + v * 3) % 10 < 2 { 0.34 } else { 0. },
            ),
            BRASS => mix(rgb(0x59322b), CANDLE, value),
            GREEN => mix(rgb(0x1e363b), PATINA, value),
            PIT => mix(SOOT, rgb(0x524953), value),
            EMBER => mix(RUST, CANDLE, value),
            8..=11 => {
                let colour = [rgb(0xf04839), rgb(0x499ff5), rgb(0xffc326), rgb(0x50c96d)][i - 8];
                if u + v < 6 {
                    BONE
                } else {
                    mix(SOOT, colour, value + 0.19)
                }
            }
            _ => mix(rgb(0x2a2126), BONE, 0.28 + speck * 0.09 + bevel),
        }
    })
}

// A smith's elevation. Each piece is centred through the thickness of the tool.
impl Model {
    fn bar(&mut self, tile: usize, x: f64, y: f64, w: f64, h: f64, depth: f64) -> &mut Cuboid {
        self.add(
            "ironwork",
            [x, y, 8. - depth / 2.],
            [x + w, y + h, 8. + depth / 2.],
            tile,
        )
    }
}

pub(super) fn key(colour: usize) -> Model {
    let mut m = Model::default();
    m.bar(BRASS, 7.44, 0.8, 1.12, 9.8, 1.1);
    m.bar(GREEN, 7., 7.6, 2., 0.74, 1.48);
    m.bar(BRASS, 6.8, 8.35, 2.4, 0.43, 1.7);
    m.bar(BRASS, 7., 1.4, 4., 0.83, 1.24);
    for tooth in 0..=colour {
        m.bar(STEEL, 8.4 + tooth as f64 * 0.72, 2.2, 0.56, 1.19, 1.);
    }
    // Apertures and teeth work even in an unlit room or in greyscale.
    let bow = match colour {
        0 => [
            "#######", "#.....#", "#.....#", "#.....#", "#.....#", "#.....#", "#######",
        ],
        1 => [
            "...#...", "..###..", ".##.##.", "##...##", ".##.##.", "..###..", "...#...",
        ],
        2 => [
            "...#...", ".#####.", ".#...#.", "##...##", ".#...#.", ".#####.", "...#...",
        ],
        _ => [
            "..###..", "..#.#..", "###.###", "#.....#", "###.###", "..#.#..", "..###..",
        ],
    };
    for (row, line) in bow.iter().enumerate() {
        for (col, pixel) in line.bytes().enumerate() {
            if pixel == b'#' {
                m.bar(
                    8 + colour,
                    4.5 + col as f64,
                    14.4 - row as f64,
                    1.,
                    1.,
                    1.29,
                );
            }
        }
    }
    m.bar(BRASS, 7.15, 8.4, 1.7, 1.21, 1.52);
    m.bar(8 + colour, 7.56, 8.59, 0.88, 0.84, 1.72);
    m
}

pub(super) fn implement(index: usize) -> Model {
    let mut m = Model::default();
    let x = if index == 0 { 8. } else { 6. };
    let shaft = if index == 0 { STEEL } else { OAK };
    m.bar(shaft, x - 0.64, 0.6, 1.28, 13.4, 1.28);
    m.bar(WRAP, x - 0.78, 1.1, 1.56, 4.6, 1.65);
    for y in [0.56, 5.55, 10.7] {
        m.bar(BRASS, x - 0.98, y, 1.96, 0.54, 1.85);
    }
    match index {
        0 => {
            m.bar(PIT, 7.17, 11.3, 1.66, 2., 1.6);
            m.bar(EMBER, 7.6, 13.95, 0.8, 1.72, 0.8);
            m.bar(STEEL, 9.17, 10.32, 0.93, 3.8, 0.96).tilt(Z, 45.);
            m.bar(EMBER, 10.40, 9.96, 0.58, 1.45, 0.65);
        }
        1 => {
            m.bar(STEEL, 3.5, 11.46, 6.3, 3., 2.8);
            m.bar(PIT, 3., 11.25, 1.31, 3.45, 2.99);
            m.bar(GREEN, 5., 11.52, 2., 2.93, 2.93);
            m.bar(BRASS, 5.5, 12.36, 1., 1., 3.12);
            m.bar(STEEL, 9.47, 10.5, 4.27, 4.03, 2.4);
            m.bar(STEEL, 8.52, 9.97, 5.43, 2.15, 2.13).tilt(Z, -22.5);
            m.bar(STEEL, 9.38, 13.49, 4.38, 1.32, 1.83).tilt(Z, 22.5);
            m.bar(EDGE, 13.47, 9.05, 1., 6.38, 1.57);
            m.bar(WRAP, 13.84, 9.01, 0.69, 1.34, 1.65);
            m.bar(WRAP, 13.48, 10.59, 0.59, 0.46, 1.68);
        }
        _ => {
            m.bar(GREEN, 4.95, 11.3, 2.1, 2.93, 2.);
            m.bar(STEEL, 5.21, 13.88, 6.42, 1.75, 1.3);
            m.bar(EDGE, 7.09, 13.68, 4.12, 0.56, 1.36);
            m.bar(STEEL, 10.42, 12.95, 4.39, 1.55, 1.16).tilt(Z, -45.);
            m.bar(EDGE, 10.35, 12.75, 3.61, 0.59, 1.23).tilt(Z, -45.);
            m.bar(STEEL, 13.08, 9.68, 1.52, 3.49, 1.02);
            m.bar(EDGE, 12.91, 10., 0.49, 2.52, 1.13);
            m.bar(STEEL, 11.05, 8.41, 3.62, 1.16, 0.87).tilt(Z, 45.);
            m.bar(EDGE, 10.82, 9., 3.02, 0.48, 0.93).tilt(Z, 45.);
            m.bar(EDGE, 9.53, 7.38, 2.73, 0.61, 0.6).tilt(Z, 22.5);
        }
    }
    m
}

pub(super) fn display(key: bool) -> Value {
    let scale = if key { 0.64 } else { 1.19 };
    let held = json!({"rotation":[0,-90,26],"translation":[0,3,1],"scale":[scale,scale,scale]});
    json!({
        "gui":{"rotation":[8,167,-26],"scale":[0.91,0.91,0.91]},
        "ground":{"translation":[0,3,0],"scale":[0.47,0.47,0.47]},
        "fixed":{"rotation":[0,180,0]},
        "thirdperson_righthand":held,"thirdperson_lefthand":held,
        "firstperson_righthand":{"rotation":[0,-76,18],"translation":[1,3,1],"scale":[0.82,0.82,0.82]},
        "firstperson_lefthand":{"rotation":[0,-76,18],"translation":[1,3,1],"scale":[0.82,0.82,0.82]}
    })
}
