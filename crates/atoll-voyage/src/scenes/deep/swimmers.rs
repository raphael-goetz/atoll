//! Swimmers drawn back to front, from three-pixel silhouettes to twelve-pixel divers.

use super::{Point, School, View, school::Swimmer};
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

fn thread(frame: &mut Frame, root: Point, end: Point, t: f32, pulse: f32) {
    let mut prev = root;
    let bend = (end.x - root.x) * 0.027;
    let phase = t.fract();
    for j in 1..=36 {
        let q = j as f32 / 36.0;
        let x = root.x + (end.x - root.x) * q * q * (3.0 - 2.0 * q);
        let y = root.y + (end.y - root.y) * q - bend * (q * std::f32::consts::TAU).sin();
        let point = Point::new(x, y);
        let dot = (q - phase).abs() < 0.042 || (q - pulse * 2.0).abs() < 0.09;
        let ink = if dot {
            SKY_10 | GLOW
        } else if q < 0.24 {
            TEAL_3 | GLOW
        } else {
            SKY_9
        };
        let (a, b) = prev.pixel();
        let (c, d) = point.pixel();
        if q < 0.24 {
            frame.line(a + 1, b, c + 1, d, SKY_6);
        }
        frame.line(a, b, c, d, ink);
        if dot {
            frame.light(c, d, 75);
        }
        prev = point;
    }
}

pub(super) fn draw(frame: &mut Frame, view: &View, school: &School, pulse: f32) {
    let root = view.pearl + Point::new(0.0, -25.0);
    let other = view.furnace + Point::new(0.0, -46.0);
    let links = if view.compare > 0.5 {
        [2, 24, 51, 76, 103, 127, 150, 178]
    } else if (0.36..0.56).contains(&view.at) {
        [150, 159, 165, 174, 181, 189, 193, 199]
    } else {
        [53, 60, 67, 94, 105, 159, 167, 174]
    };
    for (n, id) in links.into_iter().enumerate() {
        let from = if view.compare > 0.5 && id >= 100 {
            other
        } else {
            root
        };
        thread(
            frame,
            from,
            school.swimmers[id].p,
            view.t * 0.54 + n as f32 * 0.39,
            pulse,
        );
    }
    super::reef::turtle(frame, view);
    let speed = view.size.length() * 1.18;
    for layer in 0..4 {
        for (i, s) in school.swimmers.iter().enumerate() {
            if ((s.depth * 4.0) as usize).min(3) != layer {
                continue;
            }
            let flash = pulse < 1.5 && ((s.p - root).length() / speed - pulse + 0.07).abs() < 0.08;
            let (x, y) = s.p.pixel();
            if s.depth > 0.42 {
                frame.lamp(x, y, 7, 30);
            }
            diver(frame, s, i, view, flash);
            if flash {
                frame.lamp(x, y, 7, 82);
                frame.set(x, y - 2, WHITE_3 | GLOW);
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
