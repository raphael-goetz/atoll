//! Swimmers drawn back to front, from three-pixel silhouettes to twelve-pixel divers.

use super::{School, View, light::Pulse, school::Swimmer};
use atoll_tide::{
    Frame, GLOW, Ink,
    ease::{smooth, span},
    ink::*,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Colours {
    hair: Ink,
    skin: Ink,
    shade: Ink,
    suit: Ink,
    trim: Ink,
}

fn colours(id: usize) -> Colours {
    const HAIR: [Ink; 5] = [GOLD_2, RED_3, ORANGE_2, INDIGO_1, WOOD_2];
    const SKIN: [Ink; 5] = [WOOD_5, WOOD_6, WOOD_3, WOOD_7, WOOD_4];
    const SHADE: [Ink; 5] = [ORANGE_2, WOOD_5, WOOD_2, PINK_8, WOOD_3];
    const SUIT: [(Ink, Ink); 8] = [
        (PINK_7, PINK_11),
        (GOLD_1, GOLD_3),
        (SKY_5, TEAL_3),
        (RED_7, WOOD_8),
        (VIOLET_13, VIOLET_19),
        (ORANGE_2, GOLD_2),
        (PINK_6, RED_10),
        (BLUE_15, SKY_10),
    ];
    // 73 and 200 are coprime. Permuting this product gives every diver
    // different colours, without putting all the red suits in one lane.
    let key = (73 * id + 17) % 200;
    let (suit, trim) = SUIT[key / 25];
    Colours {
        hair: HAIR[key % 5],
        skin: SKIN[key / 5 % 5],
        shade: SHADE[key / 5 % 5],
        suit,
        trim,
    }
}

fn diver(frame: &mut Frame, s: &Swimmer, i: usize, view: &View, flash: bool) {
    let (x, y) = s.p.pixel();
    let dir = if s.left { -1 } else { 1 };
    let size = (3.0 + 9.0 * s.depth * (view.size.x / 315.0).clamp(0.31, 1.0)).round() as i32;
    let kick =
        ((view.t * (8.0 + (i % 11) as f32 * 0.41) + i as f32 * 2.4).sin() * 1.25).round() as i32;
    let tilt = (s.bank * 1.6).round() as i32;
    let Colours {
        hair,
        skin,
        shade,
        suit,
        trim,
    } = colours(i);
    let trim = if flash { WHITE_3 | GLOW } else { trim };
    // Keep the head square even in a steep turn. The cap leads, the
    // shoulders follow, and the two straight legs alternate one pixel.
    let mut block = |u: i32, v: i32, w: i32, h: i32, ink: Ink| {
        let start = if dir == 1 { u } else { 1 - u - w };
        frame.rect(x + start, y + v, w, h, ink);
    };
    match size {
        ..=4 => {
            block(-1, kick.min(0), 1, 1, trim);
            block(0, -1, 2, 1, if s.depth < 0.24 { VIOLET_17 } else { hair });
            block(0, 0, 2, 1, if s.depth < 0.22 { VIOLET_19 } else { skin });
            if size == 4 {
                block(-2, 0, 1, 1, suit);
            }
        }
        5..=6 => {
            block(-2, kick, 1, 1, trim);
            block(-1, 0, 2, 2, suit);
            block(-1, -1, 1, 1, trim);
            block(0, -1, 3, 3, skin);
            block(0, -1, 3, 1, hair);
            block(0, 0, 1, 1, if size == 6 { hair } else { trim });
            block(1, 0, 1, 1, WHITE_2);
            block(2, 0, 1, 1, INDIGO_1);
            if size == 6 {
                block(2, 1, 2, 1, skin);
            }
        }
        7..=9 => {
            let b = tilt.signum();
            block(-3, kick - b, 2, 1, trim);
            block(-3, 1 - kick - b, 2, 1, shade);
            block(-2, -b, 3, 3, suit);
            block(-1, -1, 2, 1, trim);
            block(0, b - 2, 4, 4, skin);
            block(0, b - 2, 4, 1, hair);
            block(0, b - 1, 1, 2, hair);
            if i.is_multiple_of(3) {
                block(0, b - 1, 2, 1, trim);
            } else {
                block(1, b - 1, 1 + (i % 2) as i32, 1, hair);
            }
            block(0, b + 1, 2, 1, shade);
            block(2, b, 1, 1, WHITE_2);
            block(3, b, 1, 1, INDIGO_1);
            if size >= 8 {
                block(0, b + 2, 3, 1, trim);
                block(3, b + 2, 2, 1, skin);
            }
            if size >= 9 {
                block(-4, kick - b, 1, 1, trim);
            }
        }
        _ => {
            let b = tilt.signum();
            block(-5, kick - b, 3, 1, trim);
            block(-5, 2 - kick - b, 3, 1, shade);
            block(-3, -1 - b, 4, 4, suit);
            block(-3, -1 - b, 3, 1, trim);
            block(-3, 2 - b, 4, 1, RED_3);
            block(0, tilt - 3, 5, 5, skin);
            block(0, tilt - 3, 5, 2, hair);
            block(0, tilt - 2, 1, 3, hair);
            block(1, tilt - 1, 1 + (i % 2) as i32, 1, hair);
            if i.is_multiple_of(4) {
                block(0, tilt - 1, 3, 1, suit);
                block(3, tilt - 1, 2, 1, trim);
            }
            if i.is_multiple_of(3) {
                block(0, tilt - 3, 5, 1, trim);
            }
            block(3, tilt, 1, 1, WHITE_2);
            block(4, tilt, 1, 1, INDIGO_1);
            block(0, tilt + 1, 3, 1, shade);
            block(0, tilt + 2, 3, 1, trim);
            block(3, tilt + 2, size - 8, 1, skin);
            if kick > 0 {
                block(-2, 1 - b, 3, 1, skin);
            }
        }
    }
}

// Stagger the highlights so they do not march in sync across the zeros.
fn sweep(view: &View, i: usize) -> f32 {
    (view.t * 0.22 + view.at * 0.95 - i as f32 / 57.0).rem_euclid(1.0)
}

// Little wakes catch light between neighbours in the same lane. They
// break naturally when a hand separates the swimmers.
fn wakes(frame: &mut Frame, view: &View, school: &School) {
    if !(0.14..0.54).contains(&view.at) {
        // The soft tails follow the actual turn, even when a pointer
        // nudges the school away from its course.
        for (i, s) in school.swimmers.iter().enumerate() {
            let speed = s.velocity.length();
            if speed < 5.0 || s.depth < 0.18 {
                continue;
            }
            let span = (speed * 0.17).min(0.026 * view.size.x);
            let behind = s.velocity * (span / speed);
            let (x, y) = s.p.pixel();
            let (xx, yy) = (s.p - behind).pixel();
            let ink = if s.depth < 0.54 {
                BLUE_14
            } else if i.is_multiple_of(5) {
                SKY_5
            } else {
                BLUE_17
            };
            frame.line(x, y, xx, yy, ink);
        }
        return;
    }
    let reach = (view.size.x * 0.047).clamp(5.0, 18.0);
    for ids in [0..68, 68..134, 134..200] {
        let start = ids.start;
        for i in ids.clone() {
            let j = if i + 2 < ids.end {
                i + 2
            } else if start != 0 {
                start + i % 2
            } else {
                continue;
            };
            let a = school.swimmers[i].p;
            let b = school.swimmers[j].p;
            let delta = b - a;
            if delta.length() > reach {
                continue;
            }
            let (x, y) = a.pixel();
            let (xx, yy) = b.pixel();
            let ripple = sweep(view, i);
            let ink = if ripple < 0.064 { SKY_8 } else { BLUE_17 };
            frame.line(x, y, xx, yy, ink);
        }
    }
}

pub(super) fn draw(frame: &mut Frame, view: &View, school: &School, pulse: &Pulse) {
    wakes(frame, view, school);
    // Pause the ambient glints while the tap wave is travelling.
    let focus = smooth(span(view.at, 0.34, 0.49))
        * smooth(span(view.at, 0.54, 0.505))
        * smooth(span(pulse.age, 1.08, 1.2));
    for layer in 0..4 {
        for (i, s) in school.swimmers.iter().enumerate() {
            if ((s.depth * 4.0) as usize).min(3) != layer {
                continue;
            }
            let brightness = pulse.intensity(i);
            let ripple = sweep(view, i);
            let sheen = focus * (1.0 - ((ripple - 0.055) / 0.055).abs()).max(0.0);
            let glint = ripple < 0.035 || sheen > 0.35;
            let flash = brightness > 0.1;
            let (x, y) = s.p.pixel();
            if s.depth > 0.42 {
                frame.lamp(
                    x,
                    y,
                    if glint { 9 } else { 6 },
                    if glint {
                        105 + (sheen * 90.0) as u8
                    } else {
                        28
                    },
                );
            }
            diver(frame, s, i, view, flash || glint);
            if sheen > 0.51 && i.is_multiple_of(5) {
                let top = y - view.block / 4;
                frame.rect(x - 1, top, 3, 1, SKY_10 | GLOW);
                frame.rect(x, top - 1, 1, 3, WHITE_3 | GLOW);
            }
            if flash {
                frame.lamp(x, y, 10, (144.0 * brightness) as u8);
                frame.set(x, y - 2, WHITE_3 | GLOW);
                if brightness > 0.75 && i % 4 == 0 {
                    frame.rect(x - 1, y - 4, 3, 1, SKY_10 | GLOW);
                    frame.rect(x, y - 5, 1, 3, WHITE_3 | GLOW);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_swimmer_has_a_distinct_design() {
        for i in 0..super::super::school::COUNT {
            assert!((0..i).all(|j| colours(i) != colours(j)));
        }
    }
}
