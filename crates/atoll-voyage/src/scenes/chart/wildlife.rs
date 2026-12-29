//! Little sea creatures travel in cells just like the islands.
use super::{Map, Point};
use crate::art::chart::{CALF, DRAGON, FLUKE, WHALE};
use atoll_tide::{
    Frame, How,
    ease::{smooth, span, wave},
    ink::*,
};

pub(super) fn serpent(f: &mut Frame, map: Map, t: f32, boats: &[Point]) {
    let (cx, cy) = map.project((194, 26), (93, 13));
    let radius = if map.small { 24.0 } else { 61.0 };
    // Each segment swims through the head's earlier position. The whole
    // tail follows it into a dive rather than flipping at the end of a lap.
    let sample = |lag: f32| {
        let age = t + 0.25 - lag;
        let heading = wave(age + 8.0, 32.0);
        let x = (cx + (wave(age, 32.0) * radius) as i32) & !1;
        let sway = if map.small { 1.8 } else { 3.8 };
        let y = (cy + ((heading + wave(t - lag * 0.49, 1.66)) * sway) as i32) & !1;
        let dive = boats
            .iter()
            .any(|&(u, v)| (x - u).abs() < 11 && (y - v + 6).abs() < 9);
        let above = if dive {
            0.0
        } else {
            smooth(span(heading.abs(), 0.18, 0.51))
        };
        (x, y, heading < 0.0, above)
    };
    let n = if map.small { 25 } else { 34 };
    for i in (1..=n).rev() {
        let (x, y, _, above) = sample(i as f32 * if map.small { 0.32 } else { 0.17 });
        let h = if i < n / 2 {
            8
        } else if i < n - 5 {
            6
        } else {
            4
        };
        if above > 0.42 {
            f.rect(x - 2, y - h / 2, 4, h, LEAF_1);
            f.rect(x - 2, y - h / 2, 4, h - 2, LEAF_4);
            f.rect(x - 2, y - h / 2, 4, h / 2, LEAF_7);
            if i % 4 == 0 {
                f.rect(x, y - h / 2 - 2, 2, 2, LEAF_8);
            }
            if i % 9 < 5 {
                f.rect(x, y + h / 2 + 2, 2, 1, SKY_9);
            }
        } else {
            f.rect(x - 2, y - 2, 4, 4, SKY_2);
            if i % 7 == 2 {
                f.rect(x - 1, y - 2, 2, 2, SKY_7);
            }
        }
    }
    let (x, y, flip, above) = sample(0.0);
    f.draw_with(
        &DRAGON,
        x,
        y + 5,
        &How {
            flip,
            seen: (16.0 * above) as u8,
            ..How::default()
        },
    );
}

pub(super) fn whales(f: &mut Frame, map: Map, t: f32) {
    let (x, y) = if map.small {
        map.project((110, 248), (40, 211))
    } else {
        map.project((147, 229), (40, 211))
    };
    for baby in [false, true] {
        if map.small && !baby {
            continue;
        }
        let time = t + if baby { 1.1 } else { 0.0 };
        let u = x + (wave(time, 15.2) * 7.0) as i32 + if baby && !map.small { 26 } else { 0 };
        let v = y + (wave(time, 4.7) * 2.0) as i32 + if baby && !map.small { 15 } else { 0 };
        let body = if baby { &CALF } else { &WHALE };
        let tail = u + body.w() / 2 + 3;
        let bob = (wave(time, 1.7) * 2.0).round() as i32;
        for i in 0..3 {
            let w = body.w() / 2 - i * 3;
            let drift = (wave(time + i as f32, 3.8) * 3.0) as i32;
            for side in [-1, 1] {
                f.rect(
                    u + side * w / 2 + drift - w / 3,
                    v + 1 + i * 2,
                    w * 2 / 3,
                    1,
                    if i == 0 { SKY_9 } else { SKY_5 },
                );
            }
        }
        f.draw(&FLUKE, tail, v - body.h() / 2 + 6 + bob);
        f.draw(body, u, v);
        fountain(f, (u - 4, v - body.h() + 1), time, baby);
    }
}

fn fountain(f: &mut Frame, (x, y): Point, t: f32, baby: bool) {
    let flow = smooth(span(wave(t + 3.45, 7.1), -0.94, -0.05));
    let h = (flow * if baby { 7.0 } else { 11.0 }) as i32;
    if h == 0 {
        return;
    }
    f.rect(x - 1, y - h / 2, 2, h / 2 + 1, SKY_9);
    for side in [-1, 1] {
        for j in 0..h {
            let col = x + side * j * 3 / 4;
            let row = y - h + (2 * j - h).pow(2) / (2 * h);
            f.rect(col, row, 2, 2, if j % 4 == 0 { SKY_10 } else { SKY_9 });
        }
        let drop = (t * 2.7 + side as f32 * 0.24).rem_euclid(1.0);
        f.rect(
            x + side * (h * 3 / 4 + 1),
            y - h / 2 + (drop * drop * h as f32 * 0.53) as i32,
            2,
            1,
            SKY_10,
        );
    }
}
