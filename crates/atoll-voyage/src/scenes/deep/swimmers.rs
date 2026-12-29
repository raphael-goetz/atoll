//! Swimmers drawn back to front, from three-pixel silhouettes to twelve-pixel divers.

use super::{School, View, light::Pulse, school::Swimmer};
use atoll_tide::{Frame, GLOW, Ink, ink::*};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Colours {
    hair: Ink,
    skin: Ink,
    suit: Ink,
    trim: Ink,
}

fn colours(id: usize) -> Colours {
    const HAIR: [Ink; 5] = [GOLD_2, RED_3, ORANGE_2, INDIGO_1, WOOD_2];
    const SKIN: [Ink; 5] = [WOOD_5, WOOD_6, WOOD_3, WOOD_7, WOOD_4];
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
        suit,
        trim,
    }
}

fn diver(frame: &mut Frame, s: &Swimmer, i: usize, view: &View, flash: bool) {
    let (x, y) = s.p.pixel();
    let dir = if s.left { -1 } else { 1 };
    let room = (view.size.y / 128.0).clamp(0.52, 1.0);
    let size = (3.0 + 9.0 * s.depth * room).round() as i32;
    let kick =
        ((view.t * (8.0 + (i % 11) as f32 * 0.41) + i as f32 * 2.4).sin() * 1.25).round() as i32;
    let tilt = (s.bank * 1.6).round() as i32;
    let Colours {
        hair,
        skin,
        suit,
        trim,
    } = colours(i);
    let trim = if flash { WHITE_3 | GLOW } else { trim };
    let mut dot = |u: i32, v: i32, ink: Ink| frame.set(x + dir * u, y + v, ink);
    match size {
        ..=4 => {
            dot(
                -1,
                kick.min(0),
                if i.is_multiple_of(3) {
                    BLUE_19
                } else {
                    VIOLET_17
                },
            );
            dot(0, 0, if flash { WHITE_3 } else { VIOLET_17 });
            dot(1, 0, if i.is_multiple_of(3) { RED_9 } else { WOOD_7 });
            if size == 4 {
                dot(1, -1, trim);
            }
        }
        5..=6 => {
            dot(-2, kick, SKY_8);
            dot(-1, 0, suit);
            dot(-1, 1, suit);
            dot(0, 0, trim);
            dot(0, 1, VIOLET_11);
            dot(1, -1, hair);
            dot(2, -1, hair);
            dot(1, 0, skin);
            dot(2, 0, WOOD_7);
            if size == 6 {
                dot(3, 0, trim);
            }
        }
        7..=9 => {
            let bank = tilt.signum();
            dot(-3, kick - bank, trim);
            dot(-2, -bank, skin);
            dot(-2, 1 - bank, RED_3);
            dot(-1, -1, trim);
            dot(-1, 0, suit);
            dot(-1, 1, suit);
            dot(0, -1, suit);
            dot(0, 0, suit);
            dot(0, 1, skin);
            for u in 1..=3 {
                dot(u, bank - 2, hair);
                dot(u, bank - 1, skin);
                dot(u, bank, skin);
            }
            dot(1, bank - 1, hair);
            dot(2, bank, WOOD_7);
            dot(3, bank, skin);
            dot(4, bank, WOOD_7);
            if size > 7 {
                dot(-4, kick - bank, trim);
            }
            if size > 8 {
                dot(3, bank - 1, INDIGO_1);
                dot(2, bank - 3, trim);
            }
        }
        _ => {
            // The head leads the turn. The two legs trail at opposite
            // phases, and the back arm sweeps forward on every other kick.
            let bank = tilt.signum();
            let back = -bank;
            dot(-5, back + kick, trim);
            dot(-4, back + kick, suit);
            dot(-4, back + 1 - kick, WOOD_5);
            dot(-3, back, skin);
            dot(-3, back + 1, WOOD_3);
            dot(-2, back, suit);
            dot(-2, back + 1, suit);
            for u in -1..=1 {
                dot(u, -1, trim);
                dot(u, 0, suit);
                dot(u, 1, suit);
                dot(u, 2, if i.is_multiple_of(2) { PINK_3 } else { RED_3 });
            }
            for u in 1..=4 {
                dot(u, tilt - 2, hair);
                dot(u, tilt - 1, skin);
                dot(u, tilt, skin);
                dot(u, tilt + 1, skin);
            }
            dot(1, tilt, hair);
            dot(1, tilt - 1, hair);
            dot(2, tilt - 1, hair);
            dot(2, tilt - 3, if i.is_multiple_of(4) { trim } else { hair });
            dot(3, tilt - 3, hair);
            dot(3, tilt - 1, INDIGO_1);
            dot(4, tilt, WOOD_7);
            dot(4, tilt + 1, skin);
            dot(5, tilt + 1, skin);
            if size == 12 {
                dot(6, tilt + 1, WOOD_7);
            }
            if kick > 0 {
                dot(0, 1, skin);
                dot(1, 1 + bank, skin);
                dot(2, 1 + bank, WOOD_7);
            } else {
                dot(-1, 1, skin);
                dot(0, 1, skin);
                dot(-2, 2, WOOD_7);
            }
        }
    }
}

pub(super) fn draw(frame: &mut Frame, view: &View, school: &School, pulse: &Pulse) {
    for layer in 0..4 {
        for (i, s) in school.swimmers.iter().enumerate() {
            if ((s.depth * 4.0) as usize).min(3) != layer {
                continue;
            }
            let brightness = pulse.intensity(i);
            let flash = brightness > 0.1;
            let (x, y) = s.p.pixel();
            if s.depth > 0.42 {
                frame.lamp(x, y, 7, 30);
            }
            diver(frame, s, i, view, flash);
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
