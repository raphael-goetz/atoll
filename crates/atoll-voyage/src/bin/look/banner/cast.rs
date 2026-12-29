//! One crossing and one bite. The float moves before the rod springs back.
use super::{BASE, PERIOD};
use atoll_tide::{
    Frame, GLOW,
    ease::{span, wave},
    ink::*,
};
use atoll_voyage::{
    folk::{self, Act, Bird, Person},
    world::fx,
};

pub(super) fn angler(f: &mut Frame, seat: &mut Frame, t: f32, x: i32, y: i32) {
    let u = span(t, 1.32, 2.14);
    let leap = 4. * u * (1. - u);
    let lift = (leap * 3.).round() as i32;
    // Crop the shared sitting pose at the waist. The normal pose has both
    // feet up on a dock. Here one boot kicks forward over the ledge.
    seat.clear(0);
    folk::person_big(seat, &Person::nth(0), Act::Sit, t, 20, 45, false);
    for v in 0..seat.h() {
        for u in 0..seat.w() {
            let ink = seat.get(u, v);
            if ink != 0 {
                f.set(x + u - 23, y + v - seat.h(), ink);
            }
        }
    }
    f.rect(x - 11, y - 1, 16, 2, RED_1);
    f.rect(x - 4, y - 1, 3, 2, GOLD_2);
    f.rect(x - 16, y - 1, 5, 3, WOOD_5);
    f.rect(x - 16, y - 1, 4, 2, WOOD_7);
    for (offset, phase) in [(-10, 0.), (-2, 0.64)] {
        let v = y + 6 + (wave(t + phase, PERIOD / 3.) * 1.1).round() as i32;
        f.rect(x + offset, y + 1, 5, v - y - 1, INDIGO_2);
        f.rect(x + offset, y + 1, 2, v - y - 1, INDIGO_11);
        f.rect(x + offset, v - 1, 7, 4, MAGENTA_1);
        f.rect(x + offset, v - 1, 6, 2, WOOD_2);
        f.rect(x + offset + 3, v - 1, 3, 1, WOOD_4);
    }
    if leap > 0.42 {
        f.rect(x - 2, y - 13, 5, 2, RED_2);
        f.rect(x - 1, y - 12, 3, 1, RED_8);
    }
    let tip = y - 24 + (wave(t, PERIOD / 2.) * 1.6).round() as i32 - lift;
    let bx = x + 32 - lift;
    let by = BASE + 14 + (wave(t, PERIOD / 3.) * 1.3).round() as i32 + lift;
    // The thin end bends towards the float, while the grip follows the wrist.
    for (offset, ink) in [(0, INDIGO_1), (1, WOOD_5)] {
        f.line(x + 3, y - 1 - lift + offset, x + 22, tip + 3 + offset, ink);
        f.line(x + 22, tip + 3 + offset, bx - 1, tip + offset, ink);
    }
    f.line(bx - 1, tip, bx, by, VIOLET_19);
    f.rect(x + 6, y - 5 - lift, 5, 5, WOOD_5);
    f.rect(x + 6, y - 5 - lift, 4, 2, WOOD_7);
    f.rect(x + 11, y - 7 - lift, 3, 3, RED_1);
    f.set(x + 12, y - 6 - lift, GOLD_2 | GLOW);
    f.rect(bx - 2, tip, 3, 2, GOLD_2 | GLOW);
    fx::ring(f, bx, by, 10, (t * 2. / PERIOD).fract(), SKY_10);
    f.rect(bx - 1, by - 3, 3, 4, WHITE_2);
    f.rect(bx - 1, by - 1, 3, 3, RED_7 | GLOW);
    if leap > 0. {
        folk::animal(
            f,
            folk::Animal::Fish,
            1,
            t,
            x + 42 - (u * 18.) as i32,
            BASE + 15 - (leap * 17.) as i32,
            true,
        );
    }
    for (start, dx) in [(1.31, 42), (2.12, 24)] {
        if (start..start + 0.9).contains(&t) {
            fx::ring(f, x + dx, BASE + 15, 14, (t - start) / 0.9, SKY_10);
        }
    }
}

pub(super) fn tern(f: &mut Frame, t: f32, x: i32, y: i32) {
    let p = (t + 3.4).rem_euclid(PERIOD);
    let (act, time, x, y) = if p < 3.4 {
        let u = p / 3.4;
        let x = x + ((504 - x) as f32 * (1. - u) * (1. - u * 0.36)).round() as i32;
        let y = 18 + (29. * u.powi(4)).round() as i32 + (wave(u, 0.65) * 2.).round() as i32;
        (if p < 1.6 { Bird::Flap } else { Bird::Glide }, p, x, y)
    } else if p < 4. {
        (Bird::Land, p - 3.4, x, y)
    } else if p < 4.9 {
        (Bird::Think, p - 4., x, y + 1)
    } else {
        let u = (p - 4.9) / 1.5;
        (
            Bird::Flap,
            p - 4.9,
            x - (u * 172.) as i32,
            y - 9 - (u.sqrt() * 30.).round() as i32,
        )
    };
    folk::tern(f, act, time, x, y, true);
}
