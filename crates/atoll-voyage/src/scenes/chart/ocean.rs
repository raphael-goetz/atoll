//! Sailing directions and the life between the islands.
use super::wildlife;
use super::{Map, Point};
use crate::art::chart::*;
use atoll_tide::{Frame, GLOW, How, Ink, Rng, ease::wave, ink::*};

pub(super) fn water(f: &mut Frame, map: Map, t: f32) {
    f.clear(SKY_1);
    let mut rng = Rng::new(834);
    for _ in 0..f.w() * f.h() / 630 {
        let p = rng.unit() * 9.0;
        let x = (rng.range(0, f.w()) + map.offset.0 + (wave(t + p, 6.7) * 3.0) as i32)
            .rem_euclid(f.w());
        let y = (rng.range(0, f.h()) + map.offset.1).rem_euclid(f.h());
        let l = rng.range(3, 10);
        let c = if wave(t + p, 5.3) > 0.06 {
            SKY_5
        } else {
            SKY_2
        };
        f.rect(x, y, l, 1, c);
        f.rect(x + l - 1, y - 1, l - 2, 1, c);
    }
    if map.mini {
        return;
    }
    let (x, y) = map.project(if map.small { (25, 30) } else { (17, 26) }, (20, 135));
    compass(f, x, y, if map.small { 7 } else { 11 }, t);
}

fn spark(f: &mut Frame, x: i32, y: i32, r: i32, c: Ink) {
    f.rect(x - r, y, r * 2 + 1, 1, c);
    f.rect(x, y - r, 1, r * 2 + 1, c);
    f.set(x, y, WHITE_2 | GLOW);
}

fn compass(f: &mut Frame, x: i32, y: i32, r: i32, t: f32) {
    // A brass box with a recessed enamel face and four corner pins.
    for (inset, c) in [(0, WOOD_3), (1, GOLD_2), (2, BLUE_5), (3, SKY_1)] {
        let a = r - inset;
        f.rect(x - a, y - a, 2 * a + 1, 2 * a + 1, c);
    }
    f.rect(x - r, y - r, 2 * r + 1, 1, GOLD_3);
    for side in [-1, 1] {
        for dir in [-1, 1] {
            let (u, v) = (x + side * (r - 1), y + dir * (r - 1));
            f.rect(u - 1, v - 1, 3, 3, ORANGE_2);
            f.set(u, v, GOLD_3 | GLOW);
            for d in 3..r - 3 {
                f.set(x + side * d, y + dir * d, SKY_7);
            }
        }
        spark(f, x, y + side * (r + 1), 2, GOLD_2);
        spark(f, x + side * (r + 1), y, 2, GOLD_2);
        for d in 0..r - 2 {
            let h = 1 + (r - 3 - d) / 3;
            f.rect(x + side * d, y - h + 1, 1, h, GOLD_3);
            f.rect(x + side * d, y + 1, 1, h - 1, ORANGE_3);
        }
    }
    let wind = 0.37 * wave(t, 12.4) + 0.1 * wave(t, 5.7);
    for d in 1..r - 1 {
        let dx = (wind * d as f32).round() as i32;
        let w = 1 + (r - 2 - d) / 3;
        f.rect(x + dx - w + 1, y - d, w, 1, RED_7);
        f.rect(x + dx + 1, y - d, w, 1, RED_9);
        f.rect(x - dx - w + 1, y + d, w, 1, SKY_7);
        f.rect(x - dx + 1, y + d, w, 1, SKY_10);
    }
    f.rect(x - 1, y - 1, 3, 3, ORANGE_2);
    f.set(x, y, GOLD_3 | GLOW);
}

const COURSE: [(Point, Point); 14] = [
    ((79, 87), (69, 29)),
    ((107, 114), (77, 66)),
    ((148, 88), (115, 78)),
    ((171, 53), (146, 58)),
    ((211, 48), (153, 94)),
    ((237, 65), (146, 126)),
    ((233, 137), (130, 145)),
    ((195, 146), (88, 145)),
    ((166, 173), (77, 182)),
    ((133, 216), (64, 144)),
    ((86, 211), (66, 105)),
    ((74, 150), (61, 75)),
    ((83, 112), (63, 60)),
    ((79, 93), (68, 45)),
];

fn course(map: Map, part: f32) -> Point {
    let n = COURSE.len();
    let turn = part.rem_euclid(1.0) * n as f32;
    let i = turn.floor() as usize;
    let k = turn.fract();
    let pin = |j| {
        let (wide, tall) = COURSE[(i + j + n - 1) % n];
        map.project(wide, tall)
    };
    let (a, b, c, d) = (pin(0), pin(1), pin(2), pin(3));
    // Catmull-Rom interpolation makes the wake tangent to the charted course.
    let curve = |a: i32, b: i32, c: i32, d: i32| {
        let m = (c - a) as f32 * 0.5;
        let n = (d - b) as f32 * 0.5;
        (b as f32
            + m * k
            + (3.0 * (c - b) as f32 - 2.0 * m - n) * k * k
            + (2.0 * (b - c) as f32 + m + n) * k * k * k)
            .round() as i32
    };
    (curve(a.0, b.0, c.0, d.0), curve(a.1, b.1, c.1, d.1))
}

pub(super) struct Boat {
    x: i32,
    y: i32,
    flip: bool,
}

impl Boat {
    pub(super) fn draw(self, f: &mut Frame, map: Map) {
        let sprite = if map.mini {
            &SKIFF
        } else if map.small {
            &CUTTER
        } else {
            &SLOOP
        };
        f.draw_with(
            sprite,
            self.x,
            self.y,
            &How {
                flip: self.flip,
                ..How::default()
            },
        );
    }
}

pub(super) fn voyage(f: &mut Frame, map: Map, t: f32) -> [Option<Boat>; 3] {
    let mut last = (-500, -500);
    for i in 0..280 {
        let (px, py) = course(map, i as f32 / 280.0);
        let (x, y) = (px & !1, py & !1);
        let (dx, dy) = (x - last.0, y - last.1);
        if dx * dx + dy * dy >= 25 {
            f.rect(x, y, 2, 2, GOLD_2 | GLOW);
            last = (x, y);
        }
        if i % 60 == 20 {
            spark(f, x, y, 2, GOLD_2 | GLOW);
        }
    }
    let turns = [0.060, 0.453, 0.760].map(|start| t / 39.0 + start);
    let boats = turns.map(|p| course(map, p));
    let count = if map.mini {
        1
    } else if map.small {
        2
    } else {
        3
    };
    if !map.mini {
        wildlife::serpent(f, map, t, &boats[..count]);
        wildlife::whales(f, map, t);
    }
    let mut fleet = [None, None, None];
    for (i, &(x, y)) in boats[..count].iter().enumerate() {
        let p = turns[i];
        let (next, next_y) = course(map, p + 0.008);
        let (prev, prev_y) = course(map, p - 0.008);
        let horizontal = (next - prev).abs() >= (next_y - prev_y).abs();
        for j in 1..if map.mini { 9 } else { 16 } {
            let (u, v) = course(map, p - j as f32 * 0.0024);
            if j % 5 != 0 {
                for sign in [-1, 1] {
                    let cross = sign * (1 + j / 5);
                    let (dx, dy) = if horizontal { (0, cross) } else { (cross, 0) };
                    f.rect(
                        (u - 1 + dx) & !1,
                        (v + 1 + dy) & !1,
                        2,
                        2,
                        if j < 9 { SKY_10 } else { SKY_7 },
                    );
                }
            }
        }
        fleet[i] = Some(Boat {
            x,
            y: y + wave(t + i as f32, 2.7).round() as i32,
            flip: next < prev,
        });
    }
    fleet
}

pub(super) fn gulls(f: &mut Frame, map: Map, t: f32) {
    for i in 0..3 {
        let p = t + i as f32 * 0.34;
        let (x, y) = map.project((168, 111), (102, 100));
        let x = x + (wave(p, 21.0) * 66.0) as i32 - i * 7;
        let y = y + (wave(p + 4.0, 16.3) * 41.0) as i32 + [0, 7, 3][i as usize];
        let flap = (wave(p, 1.35) * 2.0).round() as i32;
        for (u, v, c) in [(x - 4, y + 12, BLUE_5), (x, y, WHITE_2)] {
            for side in [-1, 1] {
                f.line(u, v, u + side * 2, v - 1, c);
                f.line(u + side * 2, v - 1, u + side * 4, v - 1 + flap, c);
            }
        }
    }
}
