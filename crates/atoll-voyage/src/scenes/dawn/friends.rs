//! The friends on the bluff. Each strip shares its first eleven poses, from
//! watching the harbour through the turn to a wave with smiling eyes.

use crate::{art::dawn::*, world::blocks};
use atoll_tide::{Frame, Strip, ease::wave, ink::*};

// Native pixel sizes keep the single-pixel features sharp in the smaller frames.
const LARGE: [&Strip; 5] = [
    &CUBE_CAPE_20,
    &CUBE_SATCHEL_20,
    &CUBE_RED_20,
    &CUBE_BLUE_20,
    &CUBE_LILAC_20,
];
const MEDIUM: [&Strip; 5] = [
    &CUBE_CAPE_16,
    &CUBE_SATCHEL_16,
    &CUBE_RED_16,
    &CUBE_BLUE_16,
    &CUBE_LILAC_16,
];
const SMALL: [&Strip; 5] = [
    &CUBE_CAPE_12,
    &CUBE_SATCHEL_12,
    &CUBE_RED_12,
    &CUBE_BLUE_12,
    &CUBE_LILAC_12,
];

// The red scarf notices the visitor first. The others follow, left and right.
const TURN: [f32; 5] = [0.595, 0.575, 0.535, 0.555, 0.585];

/// Return the patch of grass where the tern can settle.
pub(super) fn draw(f: &mut Frame, t: f32, at: f32, dx: i32, dy: i32, closing: bool) -> (i32, i32) {
    let (strips, stride, depth, perch) = if closing {
        (SMALL, 19, 7, 64)
    } else if f.w() >= 320 && f.h() >= 172 {
        (LARGE, 28, 13, 92)
    } else if f.w() >= 188 && f.h() >= 138 {
        (MEDIUM, 22, 10, 76)
    } else {
        (SMALL, 16, 8, 52)
    };
    let cx = f.w() / 2 - (stride / 2).min(10) + dx.clamp(-depth / 3, depth / 3);
    let ground = if closing {
        f.h() - depth + dy / 4
    } else {
        f.h() - depth + dy.clamp(-3, 3)
    };
    let at = if closing { closing_pose(at) } else { at };
    meadow(f, t, cx, ground, stride);
    for (i, strip) in strips.into_iter().enumerate() {
        let x = cx + (i as i32 - 2) * stride;
        let half = stride / 4;
        for j in 0..stride / 4 {
            let u = x - half + j * 3 / 2;
            let colour = if j < 2 { LEAF_1 } else { LEAF_3 };
            f.rect(u, ground + j, 2 * half + 3, 1, colour);
        }
        let frame = pose(i, t, at - TURN[i]);
        if i == 2 && frame < 4 {
            scarf(f, x, ground, stride, frame, t);
        }
        f.draw(strip.at(frame), x, ground - 1);
    }
    (cx + perch, ground)
}

// Keep the same staggered turn in the shorter scroll of the closing band.
fn closing_pose(at: f32) -> f32 {
    if at > 0.5 {
        TURN[2] + (at - 0.5) * 2.6
    } else {
        at
    }
}

// The loose end catches the same gust as the green cape and tucks in
// behind the scarf knot when the traveller turns.
fn scarf(f: &mut Frame, x: i32, ground: i32, stride: i32, frame: usize, t: f32) {
    let size = if stride == 28 { 3 } else { 2 };
    let knot = ground - stride / 3 - i32::from(frame == 1);
    let links = if stride < 20 { 4 } else { 5 };
    let length = links - (frame as i32 - 1).max(0);
    for j in 0..length {
        let lift = wave(t - j as f32 * 0.13, 2.8) * j as f32 * 0.55;
        let y = knot + 1 - lift.round() as i32;
        let u = x - (j + 1) * size;
        f.rect(u, y, size, size + 1, RED_2);
        f.rect(
            u,
            y,
            size,
            size - 1,
            if j == links - 2 { WOOD_5 } else { RED_7 },
        );
    }
}

fn meadow(f: &mut Frame, t: f32, cx: i32, ground: i32, stride: i32) {
    let (rows, left): (&[&str], _) = match stride {
        28 => (
            &[
                "   *              *",
                "  ggm*           LggM",
                "ggddmggggggggggggdddd",
            ],
            cx - 160,
        ),
        22 => (&["*", "ggggggggggg"], cx - 80),
        19 => (&[" *         *", "gg         gg", "ddgggggggggdd"], cx - 96),
        _ => (&["ggggggg"], cx - 48),
    };
    // A foreshortened top face gives the low morning sun room to cast long
    // shadows. Leave the fringe and exposed ends of the grass blocks intact.
    let (start, tiles, top) = match stride {
        28 => (cx - 80, 12, 5),
        22 => (left, 11, 3),
        19 => (left + 32, 9, 2),
        _ => (left, 7, 2),
    };
    blocks::build(
        f,
        rows,
        left,
        ground + top + 16,
        16,
        &blocks::Look::default(),
    );
    for i in 0..tiles {
        let x = start + 16 * i;
        f.rect(x, ground, 16, top, LEAF_7);
        f.rect(x, ground, 15, 1, LEAF_8);
        f.rect(x + 3 + (i * 3) % 10, ground + top - 1, 3, 1, LEAF_6);
    }
    // The buds sit below the hands, even during the turn.
    for i in [-2, -1, 0, 1] {
        let x = cx + i * stride + stride / 2;
        let bend = wave(t + i as f32 * 0.34, 2.4).round() as i32;
        f.rect(x - 2, ground - 2, 4, 2, LEAF_3);
        f.rect(x, ground - 4, 1, 3, LEAF_6);
        f.rect(x - 3 + bend, ground - 3, 2, 1, LEAF_7);
        f.set(x + bend, ground - 5, LEAF_7);
        if i == -2 || i == 1 {
            f.rect(
                x - 1 + bend,
                ground - 6,
                3,
                2,
                if i < 0 { RED_8 } else { GOLD_2 },
            );
            f.set(x - 1 + bend, ground - 6, WHITE_2);
        }
    }
}

fn pose(i: usize, t: f32, turn: f32) -> usize {
    if turn < 0.0 {
        return watching(i, t);
    }
    // Turn the head first, then pivot the shoulders before raising the hand.
    if turn < 0.092 {
        return 2 + (turn / 0.023) as usize;
    }
    let clock = t + i as f32 * 0.43;
    if clock.rem_euclid(4.1 + i as f32 * 0.27) > 3.91 + i as f32 * 0.27 {
        return 10;
    }
    let beat = wave(clock, 1.15 + i as f32 * 0.09);
    6 + ((beat + 1.0) * 1.5).round() as usize
}

fn watching(i: usize, t: f32) -> usize {
    let breath = wave(t + i as f32 * 0.68, 3.2 + i as f32 * 0.29);
    match i {
        0 => {
            // A glance left, the arm extends, then settles back into the cape.
            let point = (t.rem_euclid(13.7) - 4.3).abs();
            if point < 1.3 {
                return [20, 19, 18, 17][((point - 0.9).max(0.0) * 10.0) as usize];
            }
            let wind = wave(t, 2.8) * 2.0 + wave(t, 1.7);
            [11, 12, 13, usize::from(breath > 0.3), 14, 15, 16][(wind.round() + 3.0) as usize]
        }
        4 => {
            // Two little kicks and a rest.
            let kick = t.rem_euclid(5.3);
            if kick < 2.4 {
                return [0, 11, 12, 13, 12, 11][(kick * 5.0) as usize % 6];
            }
            usize::from(breath > 0.3)
        }
        _ => usize::from(breath > 0.3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tern_has_room_to_land_even_at_the_edges_of_parallax() {
        for (w, h) in [(110, 80), (130, 110), (200, 150), (400, 190)] {
            let mut f = Frame::new(w, h);
            let half = if w < 200 { 6 } else { 16 };
            for drift in [-6, 6] {
                for at in [0.5, 0.7] {
                    f.clear(0);
                    let (x, y) = draw(&mut f, 4.0, at, drift, drift, false);
                    assert!(x - half >= 0 && x + half < w);
                    for u in x - half..=x + half {
                        assert_ne!(f.get(u, y), 0);
                        assert_eq!(f.get(u, y - 1), 0);
                    }
                }
            }
        }
    }

    #[test]
    fn the_closing_group_turns_just_after_halfway() {
        for (i, start) in TURN.into_iter().enumerate() {
            assert_eq!(pose(i, 2., closing_pose(0.5) - start), watching(i, 2.));
            assert!((6..=10).contains(&pose(i, 2., closing_pose(0.56) - start)));
        }
        assert_eq!(pose(2, 2., closing_pose(0.501) - TURN[2]), 2);
    }

    #[test]
    fn all_sizes_watch_at_halfway_and_wave_by_seven_tenths() {
        for strips in [SMALL, MEDIUM, LARGE] {
            for (i, strip) in strips.into_iter().enumerate() {
                for tick in 0..500 {
                    let t = tick as f32 / 30.0;
                    let back = pose(i, t, 0.5 - TURN[i]);
                    assert_eq!(back, watching(i, t));
                    assert!(back < strip.len());
                    let greeting = pose(i, t, 0.7 - TURN[i]);
                    assert!((6..=10).contains(&greeting));
                    assert!(greeting < strip.len());
                }
            }
        }
    }
}
