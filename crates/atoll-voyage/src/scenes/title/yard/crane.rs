//! The pulley, masonry course and pallet use a single repeating clock.
use super::S;
use crate::world::blocks::{self, Look};
use atoll_tide::{
    Frame, How, Ink, Rect,
    ease::{lerp, smooth, span, wave},
    ink::*,
    ramp_swap,
};
use std::sync::LazyLock;

static TIMBER: LazyLock<[Ink; 256]> = LazyLock::new(|| {
    ramp_swap(
        &[PINK_1, WOOD_1, WOOD_2, WOOD_3, WOOD_5],
        &[VIOLET_1, PINK_1, RED_1, ORANGE_1, WOOD_5],
    )
});
const CRANE: &[&str] = &[
    "ppppppp", "     _l", "      l", "      l", "      l", "      l", "      l", "      l",
];
const STONE: &[&str] = &["wwwb", "wwwb"];
const COURSE: &[&str] = &["wwwb"];

fn mast(f: &mut Frame, x: i32, y: i32, height: i32, look: &Look) {
    let wood = Look {
        swap: Some(&TIMBER),
        ..*look
    };
    blocks::build(f, &CRANE[..(height / S) as usize], x - 60, y, S, &wood);
    blocks::build(f, &["p"], x - 60, y, S, &wood);
    let boom = y - height;
    // The hoist runs on a brass rail. Metal straps bind the mast to the boom.
    f.rect(x - 60, boom, 54, 1, WOOD_5);
    f.rect(x - 60, boom + 7, 48, 1, RED_1);
    f.rect(x - 60, boom + 6, 48, 1, ORANGE_3);
    for dx in [-60, -14] {
        f.rect(x + dx, boom - 1, 3, 10, VIOLET_2);
        f.rect(x + dx, boom - 1, 2, 8, RED_3);
        f.rect(x + dx, boom - 1, 2, 2, GOLD_2);
    }
    for band in [boom + 9, y - height / 2 - 2, y - 9] {
        f.rect(x - 13, band, 10, 4, VIOLET_1);
        f.rect(x - 13, band, 8, 2, RED_3);
        f.rect(x - 12, band, 2, 2, WOOD_5);
    }
}

pub(super) fn draw(f: &mut Frame, t: f32, x: i32, y: i32, height: i32, look: &Look) {
    mast(f, x, y, height, look);
    blocks::build(f, STONE, x - 44, y, S, look);
    blocks::build(f, &["h", "h", "h"], x - 12, y, S, look);
    // The hoist shuttles between the supply lift and the next open cell.
    // After four placements the whole course beds into the scaffold together.
    let course = (t / 11.6 + 2.2).rem_euclid(4.0);
    let p = course.fract();
    let index = course as usize;
    let shown = index + usize::from(p >= 0.68);
    let seat = if shown == 4 {
        (8.0 * smooth(span(p, 0.87, 1.0))).round() as i32
    } else {
        0
    };
    blocks::build(
        f,
        COURSE,
        x - 44,
        y - 16 + seat,
        S,
        &Look {
            shown,
            ..Look::default()
        },
    );
    blocks::build(f, &["fffff", "l   l"], x - 52, y, S, look);
    let target = x - 40 + index as i32 * S;
    let pallet = x - 56;
    let slide = smooth(span(p, 0.19, 0.54)) - smooth(span(p, 0.77, 0.95));
    let pulley = lerp(pallet as f32, target as f32, slide).round() as i32;
    let sway = wave(span(p, 0.19, 0.6), 1.0) - wave(span(p, 0.77, 0.98), 1.0);
    let load = pulley - (1.6 * sway).round() as i32;
    let lift = smooth(span(p, 0.02, 0.19)) - smooth(span(p, 0.88, 1.0));
    let drop = smooth(span(p, 0.55, 0.68)) - smooth(span(p, 0.71, 0.8));
    let high = lerp(-8.0, (24 - height).min(-26) as f32, lift);
    let bottom = y + lerp(high, -16.0, drop).round() as i32;

    let rail = y - height + 4;
    f.line(pulley, rail + 4, load, bottom - 10, PINK_1);
    f.rect(pulley - 4, rail - 1, 8, 7, VIOLET_1);
    f.rect(pulley - 3, rail, 6, 5, RED_3);
    f.rect(pulley - 2, rail, 4, 4, ORANGE_3);
    let tooth = ((pulley - pallet + bottom - y) / 3).rem_euclid(2);
    f.rect(pulley - 2 + tooth, rail, 2, 2, GOLD_3);
    f.rect(load - 1, bottom - 12, 2, 4, WOOD_1);
    f.rect(load - 4, bottom - 10, S, 2, RED_2);
    f.rect(load - 3, bottom - 10, 5, 1, ORANGE_3);
    if p < 0.68 {
        let kind = if index == 3 { 'b' } else { 'w' };
        if let Some(tile) = blocks::tile(kind, S) {
            f.draw(tile, load, bottom - 1);
            let grip = span(p, 0., 0.02) - span(p, 0.66, 0.68);
            let reach = (4. * grip).round() as i32;
            if reach > 0 {
                for dx in [-4, 2] {
                    f.rect(load + dx, bottom - 8, 2, reach, RED_1);
                    f.set(load + dx, bottom - 9 + reach, ORANGE_3);
                }
            }
        }
    } else {
        let age = span(p, 0.68, 0.75);
        if age < 1.0 {
            let rise = (wave(age, 2.0) * 4.).round() as i32;
            for side in [-1, 1] {
                let px = target + side * (4 + (4. * age) as i32);
                f.rect(px, y - 17 - rise, 2, 2, WOOD_7);
                f.set(px + side, y - 19 - rise, PINK_9);
            }
        }
        let next = if index == 2 { 'b' } else { 'w' };
        if let Some(tile) = blocks::tile(next, S) {
            let height = (8. * smooth(span(p, 0.72, 0.89))).round() as i32;
            let clip = Rect::new(pallet - 4, y - 16, S, S);
            f.draw_with(
                tile,
                pallet,
                y - 1 - height,
                &How {
                    clip: Some(clip),
                    ..How::default()
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_stones_then_a_seamless_return_to_the_pallet() {
        for height in [48, 56, 64] {
            let render = |phase: f32| {
                let mut f = Frame::new(64, 72);
                draw(
                    &mut f,
                    (phase - 2.2) * 11.6,
                    60,
                    68,
                    height,
                    &Look::default(),
                );
                f
            };
            for count in 0..4 {
                let f = render(count as f32 + 4.1);
                for i in 0..4 {
                    assert_eq!(f.get(20 + i * S, 48) != 0, i < count);
                }
            }
            let mut before = render(3.999);
            let mut after = render(4.001);
            for y in 0..before.h() {
                assert_eq!(before.row(y), after.row(y));
            }
        }
    }
}
