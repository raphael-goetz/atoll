//! A painted item can turn, be worn as a hat, or land on a display shelf.
//! Each view uses the original ink, even for an isolated single dot.

use super::{Layout, Picture, Workshop, cast::arc};
use atoll_tide::{
    Frame, GLOW, Ink,
    ease::{lerp, smooth, span, wave},
    ink::*,
};

const LANDED: f32 = 0.58;
const PICKUP: f32 = 2.48;

pub(super) fn in_hand(age: f32) -> bool {
    !(LANDED..PICKUP).contains(&age)
}

fn pedestal(w: i32, l: Layout) -> (i32, i32) {
    if l.stacked {
        (w / 2, l.feet - 36)
    } else if l.wide && w - l.customer >= 50 {
        (w - 17, l.feet - 36)
    } else {
        (w - 15, l.feet - l.head * 2 + 1)
    }
}

pub(super) fn shelf(f: &mut Frame, l: Layout, p: &Picture, age: f32) {
    if *p == Picture::EMPTY {
        return;
    }
    let (x, y) = pedestal(f.w(), l);
    if l.wide && f.w() - l.customer >= 50 {
        f.rect(x - 11, y - 20, 23, 21, ORANGE_1);
        f.rect(x - 10, y - 19, 21, 20, RED_1);
        f.rect(x - 9, y - 18, 19, 19, BLUE_1);
        f.rect(x - 8, y - 19, 5, 1, GOLD_2);
        f.set(x + 9, y - 19, GOLD_2);
    }
    f.rect(x - 11, y + 1, 23, 4, PINK_1);
    f.rect(x - 10, y + 1, 21, 3, ORANGE_1);
    f.rect(x - 10, y + 1, 21, 1, GOLD_2);
    f.set(x - 9, y + 2, WHITE_2 | GLOW);
    if age >= LANDED {
        miniature(f, p, x, y);
        let glint = arc(age, LANDED, LANDED + 0.54);
        if glint > 0. {
            f.lamp(x, y - 6, 28, (214. * glint) as u8);
            for (dx, dy) in [(-9, -10), (7, -16), (10, -5)] {
                twinkle(f, x + dx, y + dy, (2. * glint).round() as i32);
            }
        }
    }
}

fn twinkle(f: &mut Frame, x: i32, y: i32, r: i32) {
    f.rect(x - r, y, r * 2 + 1, 1, GOLD_2 | GLOW);
    f.rect(x, y - r, 1, r * 2 + 1, WHITE_2 | GLOW);
}

pub(super) fn miniature(f: &mut Frame, p: &Picture, center: i32, bottom: i32) {
    Projection {
        center,
        bottom,
        scale: 1,
        turn: 0,
        swing: false,
    }
    .draw(f, p);
}

pub(super) fn held(
    f: &mut Frame,
    scene: &Workshop,
    (hx, hy): (i32, i32),
    age: f32,
    t: f32,
    pause: f32,
) {
    let l = scene.layout;
    let scale = if l.wide { 2 } else { 1 };
    let turn = match pause {
        1.65..1.80 => 1,
        1.80..2.12 => 2,
        2.12..2.28 => 3,
        _ => 0,
    };
    let swing = arc(pause, 2.8, 3.46);
    let bottom = hy - 3 - (wave(t, 2.9) * 1.5).round() as i32 - (swing * 3.) as i32;
    let center = hx - scale * 2;
    let center = if l.stacked {
        center
    } else {
        center.max(l.grid.right() + 8 * scale + 1)
    };
    let mut pose = Projection {
        center,
        bottom,
        scale,
        turn,
        swing: swing > 0.4,
    };
    if age < LANDED {
        // The customer lets go before walking away. Land on the same pixel
        // where the shelf will draw the keepsake in all subsequent frames.
        let (x, y) = pedestal(f.w(), l);
        let u = smooth(age / LANDED);
        pose.center = lerp(center as f32, x as f32, u).round() as i32;
        pose.bottom = lerp(bottom as f32, y as f32, u).round() as i32
            - (arc(age, 0., LANDED) * l.head as f32 * 1.35).round() as i32;
        if u > 0.4 {
            pose.scale = 1;
        }
        twinkle(f, pose.center - 6, pose.bottom + 3, 1);
    } else if age < 3. {
        let u = span(age, PICKUP, 3.);
        if u < 0.5 {
            pose.scale = 1;
        }
        pose.bottom -= (arc(u, 0., 1.) * 6.) as i32;
        twinkle(f, pose.center + 5, pose.bottom + 2, 1);
    }
    pose.draw(f, &scene.edit.paper);
    if (0.66..1.34).contains(&pause) {
        let b = scene.edit.paper.bounds();
        let r = (arc(pause, 0.66, 1.34) * scale as f32 * 1.4).round() as i32;
        twinkle(
            f,
            pose.center - b.w * scale / 2 - 2,
            pose.bottom - b.h * scale + 2,
            r,
        );
    }
}

fn enamel(c: Ink) -> Ink {
    match c {
        WHITE_2 => VIOLET_17,
        GOLD_2 => ORANGE_2,
        ORANGE_2 | RED_7 => RED_2,
        PINK_7 | VIOLET_15 => PINK_3,
        TEAL_3 => BLUE_15,
        LEAF_7 | TEAL_1 => LEAF_1,
        BLUE_18 | INDIGO_12 => INDIGO_5,
        _ => VIOLET_6,
    }
}

struct Projection {
    center: i32,
    bottom: i32,
    scale: i32,
    turn: i32,
    swing: bool,
}

impl Projection {
    fn draw(&self, f: &mut Frame, p: &Picture) {
        let b = p.bounds();
        let size = self.scale;
        let side = self.turn % 2 == 1;
        let width = if side {
            1
        } else if self.swing {
            b.h
        } else {
            b.w
        };
        let left = self.center - width * size / 2;
        // Extrude first: adjacent painted cells hide internal seams. In
        // profile, keep the colour of the nearest occupied cell on each row.
        for edge in [true, false] {
            for y in 0..b.h {
                for col in 0..b.w {
                    let x = if self.turn == 3 { b.w - 1 - col } else { col };
                    let c = p.get(b.x + x, b.y + y);
                    if c == 0 {
                        continue;
                    }
                    let (u, v) = if side {
                        (0, y - b.h)
                    } else if self.swing {
                        (y, -1 - x)
                    } else if self.turn == 2 {
                        (b.w - 1 - x, y - b.h)
                    } else {
                        (x, y - b.h)
                    };
                    let d = i32::from(edge);
                    let ink = if edge { enamel(c) } else { c | GLOW };
                    f.rect(
                        left + u * size + d,
                        self.bottom + v * size + d,
                        size + if side { 2 } else { 0 },
                        size,
                        ink,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enamel_never_covers_a_painted_pixel_even_on_the_back_of_an_item() {
        let mut frame = Frame::new(48, 48);
        let mut picture = Picture::EMPTY;
        for (index, c) in [(0, RED_7), (17, TEAL_3), (20, INDIGO_1), (255, GOLD_2)] {
            picture.0[index] = c;
        }
        for scale in [1, 2] {
            for turn in [0, 2] {
                frame.clear(0);
                let pose = Projection {
                    center: 24,
                    bottom: 40,
                    scale,
                    turn,
                    swing: false,
                };
                pose.draw(&mut frame, &picture);
                for y in 0..16 {
                    for x in 0..16 {
                        let u = if turn == 2 { 15 - x } else { x };
                        let actual = frame.get(24 + (u - 8) * scale, 40 + (y - 16) * scale);
                        let ink = if actual & GLOW == 0 {
                            0
                        } else {
                            actual & !GLOW
                        };
                        assert_eq!(ink, picture.get(x, y));
                    }
                }
            }
        }
    }
}
