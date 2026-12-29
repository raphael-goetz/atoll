//! Sailing directions and the life between the islands.
use super::{Map, Point};
use crate::art::chart::*;
use atoll_tide::{
    Frame, GLOW, How, Ink, Rng,
    ease::{smooth, span, wave},
    ink::*,
};
use std::f32::consts::TAU;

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
    let (x, y) = map.project((31, 33), (20, 135));
    compass(f, x, y, if map.small { 12 } else { 21 }, t);
}

fn spark(f: &mut Frame, x: i32, y: i32, r: i32, c: Ink) {
    f.rect(x - r, y, r * 2 + 1, 1, c);
    f.rect(x, y - r, 1, r * 2 + 1, c);
    if r > 2 {
        f.disc(x, y, 2, c);
    }
    f.set(x, y, WHITE_2 | GLOW);
}

fn compass(f: &mut Frame, x: i32, y: i32, r: i32, t: f32) {
    for i in 0..144 {
        let (s, c) = (TAU * i as f32 / 144.0).sin_cos();
        let p = |d: i32| {
            (
                x + (c * d as f32).round() as i32,
                y + (s * d as f32).round() as i32,
            )
        };
        let (u, v) = p(r);
        f.set(u, v, if i % 6 == 0 { GOLD_3 } else { GOLD_2 });
        if i % 36 == 0 {
            let (a, b) = p(r + 4);
            spark(f, a, b, 2, GOLD_2 | GLOW);
        }
        if i % 18 == 0 {
            let (a, b) = p(if i % 36 == 0 { r - 1 } else { 2 * r / 3 });
            for z in -3..=3 {
                f.line(
                    x + (s * z as f32) as i32,
                    y - (c * z as f32) as i32,
                    a,
                    b,
                    if z < 0 { ORANGE_3 } else { GOLD_2 },
                );
            }
        }
    }
    let wind = 0.37 * wave(t, 12.4) + 0.1 * wave(t, 5.7);
    let dx = (wind.sin() * r as f32) as i32;
    let dy = (wind.cos() * r as f32) as i32;
    for i in -2..=2 {
        f.line(
            x + i,
            y,
            x + dx,
            y - dy,
            if i < 0 { RED_4 } else { ORANGE_3 },
        );
        f.line(
            x + i,
            y,
            x - dx,
            y + dy,
            if i < 0 { WOOD_5 } else { GOLD_3 },
        );
    }
    f.disc(x, y, 2, ORANGE_2);
    f.disc(x, y, 1, GOLD_3 | GLOW);
}

const COURSE: [(Point, Point); 14] = [
    ((77, 79), (69, 29)),
    ((119, 90), (77, 66)),
    ((155, 64), (115, 78)),
    ((163, 33), (146, 58)),
    ((212, 29), (153, 94)),
    ((246, 62), (146, 126)),
    ((241, 121), (130, 145)),
    ((194, 137), (88, 145)),
    ((161, 167), (77, 182)),
    ((142, 197), (64, 144)),
    ((94, 180), (66, 105)),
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

pub(super) fn voyage(f: &mut Frame, map: Map, t: f32) {
    let mut last = (-500, -500);
    for i in 0..280 {
        let (x, y) = course(map, i as f32 / 280.0);
        let (dx, dy) = (x - last.0, y - last.1);
        if dx * dx + dy * dy >= 25 {
            f.rect(x, y, 2, 2, GOLD_2 | GLOW);
            last = (x, y);
        }
        if i % 60 == 20 {
            spark(f, x, y, 2, GOLD_2 | GLOW);
        }
    }
    serpent(f, map, t);
    whales(f, map, t);
    for i in 0..if map.small { 2 } else { 3 } {
        let p = t / 39.0 + [0.19, 0.52, 0.84][i];
        let (x, y) = course(map, p);
        let (next, _) = course(map, p + 0.006);
        for j in 1..16 {
            let (u, v) = course(map, p - j as f32 * 0.0024);
            if j % 5 != 0 {
                for sign in [-1, 1] {
                    f.rect(
                        u - 1,
                        v + 1 + sign * (1 + j / 5),
                        3,
                        1,
                        if j < 9 { SKY_10 } else { SKY_7 },
                    );
                }
            }
        }
        f.draw_with(
            if map.small { &CUTTER } else { &SLOOP },
            x,
            y + wave(t + i as f32, 2.7).round() as i32,
            &How {
                flip: next < x,
                ..How::default()
            },
        );
    }
}

fn serpent(f: &mut Frame, map: Map, t: f32) {
    let (cx, cy) = map.project((187, 18), (93, 11));
    let swim = t * TAU / 32.0;
    let direction = if swim.cos() > 0.0 { 1 } else { -1 };
    let x = cx + (swim.sin() * if map.small { 38.0 } else { 56.0 }) as i32;
    let y = cy + (swim.cos() * 8.0) as i32;
    let dive = smooth(span(swim.cos().abs(), 0.05, 0.54));
    let len = if map.small { 40 } else { 69 };
    for d in (3..len).rev() {
        let a = x - d * direction;
        let b = y + (wave(t - d as f32 * 0.067, 1.97) * 4.0) as i32;
        let r = ((len - d) as f32 * 0.042 + 2.25) as i32;
        f.disc(a, b, r, if dive < 0.45 { SKY_2 } else { LEAF_1 });
        if dive > 0.45 {
            f.disc(a, b - 1, r - 1, LEAF_4);
            f.disc(a, b - 2, r - 1, LEAF_7);
            if d % 15 < 8 {
                f.set(a, b + r + 2, SKY_9);
            }
        }
    }
    f.draw_with(
        &DRAGON,
        x,
        y + 4,
        &How {
            flip: direction < 0,
            seen: (16.0 * dive) as u8,
            ..How::default()
        },
    );
}

fn whales(f: &mut Frame, map: Map, t: f32) {
    let (x, y) = map.project((113, 216), (44, 210));
    for baby in [false, true] {
        let time = t + if baby { 1.1 } else { 0.0 };
        let u = x + (wave(time, 15.2) * 12.0) as i32 + if baby { 22 } else { 0 };
        let v = y
            + (wave(time, 4.7) * 2.0) as i32
            + if baby {
                if map.tall { 9 } else { 15 }
            } else {
                0
            };
        let body = if baby { &CALF } else { &WHALE };
        let tail = u + body.w() / 2 + 3;
        let bob = (wave(time, 1.7) * 2.0).round() as i32;
        for i in 0..3 {
            let w = body.w() / 2 - i * 3;
            f.rect(
                u - w + 2,
                v + 2 + i * 2,
                w * 2,
                1,
                if i == 0 { SKY_7 } else { SKY_5 },
            );
        }
        f.draw(&FLUKE, tail, v - body.h() / 2 + 6 + bob);
        f.draw(body, u, v);
        let blow = wave(time + 0.12, 5.7);
        let high = (smooth(span(blow, -0.93, -0.12)) * if baby { 7.0 } else { 12.0 }) as i32;
        for j in 0..high {
            for sign in [-1, 1] {
                let px = u - 3 + sign * j * j / (high * 2);
                let py = v - body.h() + 1 - j + (j * j * j) / (high * high * 2);
                f.rect(px, py, 2, 2, if j > high / 2 { SKY_10 } else { SKY_9 });
            }
        }
    }
}

pub(super) fn gulls(f: &mut Frame, map: Map, t: f32) {
    for i in 0..3 {
        let p = t + i as f32 * 0.45;
        let (x, y) = map.project((168, 111), (102, 100));
        let x = x + (wave(p, 21.0) * 77.0) as i32;
        let y = y + (wave(p + 4.0, 16.3) * 41.0) as i32 + i * 4;
        let flap = (wave(p, 1.35) * 2.0).round() as i32;
        for (u, v, c) in [(x - 4, y + 12, SKY_2), (x, y, WHITE_2)] {
            for side in [-1, 1] {
                f.line(u, v, u + side * 2, v - 1, c);
                f.line(u + side * 2, v - 1, u + side * 4, v - 1 + flap, c);
            }
        }
    }
}
