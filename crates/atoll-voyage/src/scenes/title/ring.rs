//! Planks, pilings and patches of grass frame a channel to the gate.
use super::{
    camera::{Point, View, mix},
    lagoon,
};
use crate::{
    art::title,
    folk::{Act, Person, person_small},
};
use atoll_tide::{Frame, GLOW, Sprite, ink::*};

pub(super) fn far(f: &mut Frame, v: &View) {
    let (cx, cy) = v.castle;
    let (gx, gy) = v.gate;
    let (wx, wy) = v.yard;
    let left = (gx - 42, gy - 5);
    let right = (wx + 36, wy - 8);
    for (a, b) in [(left, (cx, cy)), ((cx, cy), right)] {
        let n = ((b.0 - a.0) / 26).max(1);
        for i in 0..n {
            let from = between(a, b, i as f32 / n as f32);
            let to = between(a, b, (i + 1) as f32 / n as f32);
            planks(f, from, to, false);
            f.draw(&title::STEP, from.0, from.1 + 3);
        }
    }
    for i in 0..5 {
        let x = wx + 62 + i * 14;
        let y = wy - 8 - i * 9 - i * i;
        f.draw(&title::STEP, x, y);
        if i == 4 {
            f.set(x, y - 8, GOLD_2 | GLOW);
        }
    }
}

fn between((x, y): Point, (u, v): Point, t: f32) -> Point {
    (mix(x, u, t), mix(y, v, t))
}

fn planks(f: &mut Frame, a: Point, b: Point, near: bool) {
    let n = (b.0 - a.0).abs().max((b.1 - a.1).abs()).max(1);
    let spacing = if near { 15 } else { 10 };
    let depth = if near { 9 } else { 4 };
    for i in 0..=n {
        let p = i as f32 / n as f32;
        let (x, y) = between(a, b, p);
        let y = y + if near {
            (8.0 * p * (1.0 - p)).round() as i32
        } else {
            0
        };
        if i % spacing == 3 {
            f.rect(x, y + 1, 2, depth, PINK_1);
            f.rect(x, y + 2, 1, depth - 2, RED_3);
            f.rect(x - 1, y + depth + 1, 4, 1, VIOLET_6);
            f.rect(x + 1, y + depth + 3, 2, 1, VIOLET_8);
            f.rect(x, y - 3, 2, 4, RED_1);
            f.set(x, y - 3, WOOD_5);
        }
        let oak = if i % 4 == 0 { WOOD_3 } else { WOOD_5 };
        if near {
            f.rect(x, y - 1, 2, 5, RED_1);
            f.rect(x, y - 1, 2, 2, oak);
            f.set(x, y + 1, if i % 5 == 1 { ORANGE_1 } else { ORANGE_2 });
            f.set(x, y + 2, RED_2);
        } else {
            f.set(x, y + 1, RED_1);
            f.set(x, y, WOOD_3);
        }
    }
}

fn islet(f: &mut Frame, v: &View, s: &Sprite, (x, y): Point) {
    let line = y + s.h() * 2 / 5;
    f.draw(s, x, line);
    lagoon::mirror(f, v, (x, line + 1), s.w() - 3, s.h());
}

pub(super) fn front(f: &mut Frame, v: &View) {
    let (gx, gy) = v.gate;
    let (wx, wy) = v.yard;
    let (dx, dy) = v.drift;
    let width = v.w;
    let reach = v.h * 75 / 100 + dy + mix(0, v.h * 3 / 4, v.push);
    let side = mix(0, width / 2, v.push);
    let left = width / 16 + dx - side;
    let lip = if v.close { 65 } else { 42 };
    let nodes = [
        ((gx - lip, gy), &title::STEP),
        ((left + 9, gy + 11), &title::STEP),
        ((left - 5, gy + 23), &title::RUSHES),
        ((left + 7, reach - 21), &title::ROCK),
        ((width * 19 / 100 + dx - side, reach - 9), &title::FLOWERS),
        ((width * 37 / 100 + dx - side, reach), &title::BUSH),
        ((width * 52 / 100 + dx + side, reach - 9), &title::KNOLL),
        ((wx - 57 + side / 3, wy + 17), &title::RUSHES),
        ((wx - 53, wy + 4), &title::STEP),
    ];
    let east = [
        ((wx + 51, wy - 1), &title::STEP),
        ((width * 95 / 100 + dx + side, wy + 9), &title::RUSHES),
        ((width * 85 / 100 + dx + side, reach - 16), &title::KNOLL),
    ];
    for chain in [&nodes[..], &east[..]] {
        for pair in chain.windows(2) {
            let (a, b) = (pair[0].0, pair[1].0);
            planks(f, a, b, true);
        }
        for &(point, sprite) in &chain[1..] {
            islet(f, v, sprite, point);
        }
    }
    for (i, pair) in nodes.windows(2).enumerate().skip(3).take(4) {
        let (a, b) = (pair[0].0, pair[1].0);
        let n = if v.dawn {
            3
        } else {
            usize::from(i.is_multiple_of(2))
        };
        for j in 0..n {
            let t = v.t + 6.7 * i as f32;
            let p = (t / 17.4 + j as f32 / n as f32).fract();
            let progress = 1.0 - (2.0 * p - 1.0).abs();
            let (x, y) = between(a, b, progress);
            let y = y + (8.0 * progress * (1.0 - progress)).round() as i32;
            if (a.0 - b.0).abs() > 33 || j == 0 {
                person_small(
                    f,
                    &Person::nth((i + j) as u32),
                    Act::Walk,
                    t + j as f32 * 0.39,
                    x,
                    y,
                    p > 0.5,
                );
            }
        }
        if i == 4 || i == 6 {
            let (x, y) = between(a, b, 0.73);
            f.rect(x, y - 8, 1, 10, RED_1);
            f.rect(x - 1, y - 9, 3, 4, RED_3);
            f.set(x, y - 10, RED_1);
            if v.open > 0.45 + i as f32 * 0.06 {
                f.rect(x, y - 8, 1, 2, GOLD_3 | GLOW);
                f.lamp(x, y - 7, 10, 182);
            }
        }
    }
}
