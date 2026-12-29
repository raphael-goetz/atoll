//! The two friends in the foreground. All five angles are drawn on the pixel grid.
use crate::art::title;
use atoll_tide::{Frame, GLOW, Sprite, ease::wave, ink::*};

/// The middle of the waterline is (x, y).
pub(super) fn draw(f: &mut Frame, t: f32, x: i32, y: i32) {
    if x > f.w() + 60 || y > f.h() + 84 {
        return;
    }
    let y = y + (1.3 * wave(t, 2.85) + 0.6 * wave(t, 4.7)).round() as i32;
    let roll = (1.5 * wave(t, 3.8) + 0.5 * wave(t, 1.65)).round() as i32;
    let angle = (roll + 2) as usize;
    let lean = roll / 2;
    let hull = title::BOAT_HULL.at(angle);
    let lamp_x = x + 35 + lean + (1.35 * wave(t, 2.12)).round() as i32;
    let lamp_y = y - 18 + roll.signum();

    reflection(f, hull, t, x, y, lamp_x);
    wake(f, t, x, y);
    f.draw(&title::BOAT_RAIL, x - 2, y - 17);
    f.draw(title::BOAT_SAIL.at(angle), x + 15, y - 17);
    let (arm, glance) = gestures(t);
    let breath = i32::from(wave(t, 3.1) > 0.5);
    f.draw(title::BOAT_LOOK.at(glance), x + 2 + lean, y - 17 - breath);
    f.draw(title::BOAT_POINT.at(arm), x - 22 + lean, y - 16 - lean);
    f.draw(hull, x + 3, y);

    // The brass lantern swings from its hook a little behind the boat's roll.
    f.line(x + 35 + lean, lamp_y - 15, lamp_x, lamp_y - 12, RED_1);
    f.draw(&title::BOAT_LAMP, lamp_x, lamp_y);
    let flame = 216.0 + 17.0 * wave(t, 0.47) + 12.0 * wave(t, 0.31);
    f.lamp(lamp_x, lamp_y - 6, 15, flame as u8);
}

// A small dip before lifting, then the finger overshoots and settles. The
// second traveller follows the gesture with a short delay, then looks ahead.
fn gestures(t: f32) -> (usize, usize) {
    let beat = t.rem_euclid(13.2);
    let (drop, lift) = if beat < 3.4 { (0.6, 3.4) } else { (8.2, 13.2) };
    let arm = if beat < drop {
        7
    } else if beat < drop + 0.6 {
        5 - ((beat - drop) * 9.0) as usize
    } else if beat < lift - 0.6 {
        0
    } else {
        1 + ((beat - lift + 0.6) * 10.0) as usize
    };
    let glance = if (3.65..5.9).contains(&beat) || (9.3..10.6).contains(&beat) {
        let age = (beat - 3.65)
            .min(5.9 - beat)
            .max((beat - 9.3).min(10.6 - beat));
        if (4.72..4.85).contains(&beat) {
            4
        } else {
            ((age * 14.0) as usize).min(3)
        }
    } else {
        0
    };
    (arm, glance)
}

fn reflection(f: &mut Frame, hull: &Sprite, t: f32, x: i32, y: i32, lamp: i32) {
    // Fold the real planks at the waterline, with a different slip on each
    // ripple. Gaps open further from the boat, revealing the moving sea.
    for depth in 0..22 {
        let swell = wave(t - depth as f32 * 0.19, 1.47);
        let slip = ((1.5 + depth as f32 * 0.21) * swell).round() as i32;
        let row = hull.h() - 3 - depth - slip / 2;
        for col in 0..hull.w() {
            if (col + 6 * depth + slip).rem_euclid(21) < depth - 3 {
                continue;
            }
            let ink = match hull.get(col, row) {
                0 => continue,
                GOLD_2 | ORANGE_3 => RED_8,
                ORANGE_2 | RED_4 => RED_6,
                RED_2 | ORANGE_1 => PINK_3,
                RED_1 => VIOLET_2,
                _ => INDIGO_1,
            };
            f.set(x - 36 + col + slip, y + depth, ink);
        }
        if depth > 3 && swell > -0.75 {
            let half = 3 + slip.abs();
            let cx = lamp + slip;
            f.rect(cx - half, y + depth, half * 2, 1, PINK_3);
            if (7..17).contains(&depth) {
                let glint = if swell > 0.2 { GOLD_2 | GLOW } else { ORANGE_2 };
                f.rect(cx - 3, y + depth, 6, 1, glint);
            }
        }
    }
}

fn wake(f: &mut Frame, t: f32, x: i32, y: i32) {
    // Two diverging ribbons, breaking into separate crests in the distance.
    for (offset, start, slope) in [(23, -6, 5), (21, -2, 3)] {
        for d in 0..26 {
            let crest = wave(t - d as f32 * 0.17, 1.13);
            let u = x + offset + d * slope + (crest * 2.0) as i32;
            let v = y + start + d;
            let width = slope + 4 + (3.0 * crest) as i32;
            if d < 12 || crest > -0.5 {
                f.rect(u, v, width, 2, VIOLET_8);
            }
            if d < 5 || crest > -0.2 {
                let foam = if d < 5 { VIOLET_19 } else { INDIGO_14 };
                f.rect(u - 1, v, width, 1, foam);
            }
        }
    }
    let spray = (2.6 * wave(t, 1.23)).round() as i32;
    f.rect(x - 46 + spray, y - 6, 17, 2, VIOLET_17);
    f.rect(x - 40, y - 7, 11, 2, VIOLET_19);
    f.rect(x - 44, y - 5, 15, 2, PINK_10);
    f.rect(x - 52 + spray, y - 4, 11, 1, VIOLET_18);
    f.rect(x - 58 + spray, y - 2, 7, 1, INDIGO_14);
    f.rect(x - 37, y - 3, 10, 2, VIOLET_16);
    f.rect(x - 30 + spray, y - 1, 16, 1, VIOLET_17);
    f.rect(x - 23, y, 13, 1, VIOLET_16);
}
