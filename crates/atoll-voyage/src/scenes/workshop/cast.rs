//! Faces, hands, paintbrush and a curious little seedling.

use super::{Layout, Picture, Workshop, art, editor::PAINT};
use crate::Input;
use atoll_tide::{
    Frame, GLOW, How, Ink, Rect,
    ease::{smooth, span, wave},
    ink::*,
};

pub(super) fn draw(f: &mut Frame, scene: &Workshop, input: &Input<'_>, t: f32, pause: f32) {
    let l = scene.layout;
    let active = scene.edit.paper != Picture::EMPTY;
    let age = if input.calm { 3. } else { scene.arrival };
    let walk = if age < 1.2 {
        smooth(age / 1.2)
    } else {
        1. - smooth((age - 1.2) / 1.6)
    };
    let x = l.customer + ((f.w() - l.customer + 32) as f32 * walk) as i32;
    let bounce = if walk > 0. {
        (wave(t, 0.42).abs() * 3.) as i32
    } else {
        0
    };
    let cheer = if active { arc(pause, 0.71, 1.14) } else { 0. };
    let jump = (cheer * 5.) as i32;
    shadow(f, l.artist, l.feet, if l.small { 13 } else { 21 });
    shadow(f, x, l.feet, if l.small { 13 } else { 20 });
    artist(f, scene, t, pause);
    let pose = Pose {
        x,
        y: l.feet - bounce - jump,
        small: l.small,
        joy: active && (0.65..1.55).contains(&pause),
        walking: walk > 0.,
        style: scene.guest,
    };
    pose.customer(f, &scene.edit.paper, t, pause);
    seedling(f, l, &scene.edit.paper, t, pause);
}

fn arc(t: f32, start: f32, end: f32) -> f32 {
    let u = span(t, start, end);
    4. * u * (1. - u)
}

fn shadow(f: &mut Frame, x: i32, y: i32, r: i32) {
    let dir = if x < f.w() / 2 { -1 } else { 1 };
    for j in 0..5 {
        let w = r - (j - 2_i32).abs() * 2;
        f.rect(x - w + dir * j, y + j - 2, 2 * w, 1, PINK_1);
    }
    f.rect(x - r + 4, y, 2 * r - 8, 2, VIOLET_1);
}

fn artist(f: &mut Frame, scene: &Workshop, t: f32, pause: f32) {
    let l = scene.layout;
    let (s, neck, hand, eyes) = if l.small {
        (&art::MINIARTIST, 18, (25, 19), [18, 21])
    } else {
        (&art::ARTIST, 26, (37, 27), [26, 31])
    };
    let x = l.artist - s.w() / 2;
    let y = l.feet + 1 - s.h();
    let nod = arc(pause, 0.48, 0.94) + 0.6 * arc(pause, 1.01, 1.32);
    let dy = (nod * 3.).round() as i32 + i32::from(wave(t, 3.8) > 0.55);
    f.draw_with(
        s,
        l.artist,
        l.feet,
        &How {
            clip: Some(Rect::new(x, y + neck, s.w(), s.h())),
            ..How::default()
        },
    );
    f.draw_with(
        s,
        l.artist + dy / 2,
        l.feet + dy,
        &How {
            clip: Some(Rect::new(x, y + dy, s.w() + 2, neck)),
            ..How::default()
        },
    );
    if nod > 0.3 || t.rem_euclid(5.3) > 5.14 {
        for eye in eyes {
            shut(
                f,
                x + eye + dy / 2,
                y + dy + if l.small { 12 } else { 17 },
                l.small,
            );
        }
    }
    let hx = x + hand.0;
    let hy = y + hand.1;
    let dab = if scene.edit.tip.is_some() {
        wave(t, 0.5)
    } else {
        wave(t, 3.7) * 0.45
    };
    let dx = if l.small { 6 } else { 10 } + (dab * 3.) as i32;
    let px = hx + dx;
    let py = hy - if l.small { 9 } else { 16 } + (dab * 2.) as i32;
    f.line(hx - 2, hy + 4, px, py, RED_1);
    f.line(hx - 1, hy + 4, px + 1, py, ORANGE_2);
    f.rect(hx - 1, hy, 3, 2, WOOD_8);
    f.rect(px - 2, py + 1, 4, 3, GOLD_1);
    f.rect(px - 1, py + 1, 2, 1, GOLD_3);
    let c = if scene.edit.tip.is_some() {
        TEAL_3
    } else {
        PAINT[scene.edit.colour]
    };
    let paint = if c == 0 { PINK_7 } else { c };
    f.disc(px + 1, py - 1, 2, paint | GLOW);
    f.set(px + 2, py - 3, paint | GLOW);
    f.set(px, py - 2, WHITE_2 | GLOW);
}

fn shut(f: &mut Frame, x: i32, y: i32, small: bool) {
    let w = if small { 1 } else { 2 };
    f.rect(x, y, w, w + 1, WOOD_8);
    f.rect(x - 1, y + 1, w + 2, 1, MAGENTA_1);
}

struct Pose {
    x: i32,
    y: i32,
    small: bool,
    joy: bool,
    walking: bool,
    style: usize,
}

impl Pose {
    fn customer(&self, f: &mut Frame, p: &Picture, t: f32, pause: f32) {
        let Self {
            x,
            y,
            small,
            joy,
            walking,
            style,
        } = *self;
        let (s, cut, palm, eyes, ey) = if small {
            (&art::MINIGUEST, 8, (4, 17), [13, 17], 12)
        } else {
            (&art::GUEST, 12, (6, 24), [20, 25], 18)
        };
        let left = x - s.w() / 2;
        let top = y + 1 - s.h();
        let colours = costume(style);
        let how = How {
            swap: Some(&colours),
            ..How::default()
        };
        let knees = if small { 36 } else { 52 };
        f.draw_with(
            s,
            x,
            y,
            &How {
                clip: Some(Rect::new(left + cut, top, s.w(), knees)),
                ..how
            },
        );
        for side in [-1, 1] {
            let stride = if walking {
                (wave(t, 0.42) * side as f32 * 4.) as i32
            } else {
                0
            };
            let dx = if side < 0 { left } else { x };
            f.draw_with(
                s,
                x + stride,
                y,
                &How {
                    clip: Some(Rect::new(
                        dx + stride,
                        top + knees,
                        if side < 0 { x - left } else { s.w() / 2 + 1 },
                        s.h() - knees,
                    )),
                    ..how
                },
            );
        }
        if joy || (t + 1.15).rem_euclid(4.3) > 4.12 {
            for eye in eyes {
                shut(f, left + eye, top + ey, small);
            }
        }
        let bounds = p.bounds();
        let scale = if small && (f.h() < 320 || f.w() > 265) {
            1
        } else {
            2
        };
        let lift = arc(pause, 0.32, 1.82) + arc(pause, 3.5, 5.75) * 0.75;
        let hand_y = top + palm.1 - (lift * if small { 4. } else { 9. }) as i32
            + (wave(t, 2.9) * 1.3) as i32;
        let mid = bounds.x + bounds.w / 2;
        let grip = (bounds.x..bounds.right())
            .filter(|&i| p.get(i, bounds.bottom() - 1) != 0)
            .min_by_key(|i| (mid - i).abs())
            .unwrap_or(mid);
        let reach = if small { 20 } else { 26 };
        let palm_x = x - reach + ((grip - mid) * scale / 2).clamp(-5, 2);
        let dx = palm_x - (left + palm.0);
        let dy = hand_y - (top + palm.1);
        let elbow = left + cut + 1;
        let ty = top + palm.1 + if small { 3 } else { 5 };
        for j in 0..if small { 4 } else { 6 } {
            f.line(
                elbow,
                ty + j,
                palm_x + 2,
                hand_y + j + 1,
                if j < 2 {
                    WOOD_8
                } else if j < 4 {
                    WOOD_5
                } else {
                    ORANGE_3
                },
            );
        }
        f.draw_with(
            s,
            x + dx,
            y + dy,
            &How {
                clip: Some(Rect::new(
                    left + dx,
                    hand_y - 2,
                    cut,
                    if small { 10 } else { 14 },
                )),
                ..how
            },
        );
        if p == &Picture::EMPTY {
            return;
        }
        let swing = -arc(pause, 1.92, 2.43) * 0.94 + arc(pause, 2.43, 2.96) * 0.13
            - arc(pause, 2.96, 3.28) * 0.07;
        let turn = span(pause, 3.84, 4.92);
        let yaw = (smooth(turn) * std::f32::consts::TAU).cos();
        let held = Held {
            cx: palm_x,
            anchor: grip,
            bottom: hand_y + 1,
            scale,
            angle: swing,
            yaw,
        };
        held.draw(f, p);
        if joy {
            heart(
                f,
                x + if small { 8 } else { 12 },
                top - 6 - ((pause - 0.65) * 10.) as i32,
            );
        }
    }
}

fn costume(style: usize) -> [Ink; 256] {
    let mut swap = std::array::from_fn(|i| i as u8);
    if style == 1 {
        for (src, dest) in [
            (RED_5, INDIGO_12),
            (RED_2, INDIGO_3),
            (RED_1, BLUE_1),
            (SKY_7, LEAF_4),
            (SKY_3, LEAF_1),
            (WOOD_8, WOOD_4),
            (WOOD_5, WOOD_3),
            (ORANGE_2, VIOLET_15),
        ] {
            swap[src as usize] = dest;
        }
    } else if style == 2 {
        for (src, dest) in [
            (RED_5, GOLD_1),
            (RED_2, ORANGE_2),
            (RED_1, ORANGE_1),
            (SKY_7, VIOLET_13),
            (SKY_3, VIOLET_5),
        ] {
            swap[src as usize] = dest;
        }
    }
    swap
}

struct Held {
    cx: i32,
    anchor: i32,
    bottom: i32,
    scale: i32,
    angle: f32,
    yaw: f32,
}

impl Held {
    // Inverse mapping samples every screen pixel, even mid-swing. At rest
    // this becomes a direct 1:1 or 2:1 copy of the exact paint on the easel.
    fn draw(&self, f: &mut Frame, p: &Picture) {
        let b = p.bounds();
        let (s, c) = self.angle.sin_cos();
        let scale = self.scale as f32;
        let width = if self.yaw.abs() < 0.07 {
            0.07
        } else {
            self.yaw
        };
        let reach = (b.w + b.h) * self.scale;
        for dy in -reach..=b.w * self.scale {
            for dx in -reach..=reach {
                let (u, v) = (dx as f32 + 0.5, dy as f32 + 0.5);
                let px = ((u * c + v * s) / (scale * width)).floor() as i32 + self.anchor;
                let py = ((v * c - u * s) / scale).floor() as i32 + b.bottom();
                if b.contains(px, py) {
                    let colour = p.get(px, py);
                    if colour != 0 {
                        f.set(self.cx + dx, self.bottom + dy, colour | GLOW);
                    }
                }
            }
        }
    }
}

fn heart(f: &mut Frame, x: i32, y: i32) {
    for (j, bits) in [0x36, 0x7f, 0x7f, 0x3e, 0x1c, 8].into_iter().enumerate() {
        for i in 0..7 {
            if bits & (1 << i) != 0 {
                f.set(
                    x - 3 + i,
                    y + j as i32,
                    if j < 3 { RED_7 | GLOW } else { PINK_7 | GLOW },
                );
            }
        }
    }
    f.set(x - 1, y + 1, WHITE_2 | GLOW);
}

fn seedling(f: &mut Frame, l: Layout, p: &Picture, t: f32, pause: f32) {
    let hop = arc(pause, 1.08, 1.61) + arc(pause, 1.77, 2.12) + arc(t.rem_euclid(6.7), 5.87, 6.43);
    let sniff = arc(pause, 2.15, 3.27);
    let x = if l.stacked {
        f.w() / 2 - 4
    } else {
        l.customer - if l.small { 27 } else { 35 }
    } + (sniff * 6. + hop * 2.) as i32;
    let y = l.feet - (hop * 10. + sniff * 3.) as i32;
    shadow(f, x, l.feet, 10);
    for foot in [-1, 1] {
        f.rect(x + foot * 5 - 2, y - 4, 4, 4, ORANGE_1);
        f.rect(x + foot * 5 - 2, y - 2, 3, 2, ORANGE_3);
    }
    f.draw_with(
        &art::PIP,
        x,
        y - 2,
        &How {
            flip: true,
            ..How::default()
        },
    );
    f.draw(&art::LEAVES, x + (wave(t, 2.1) * 1.6) as i32, y - 17);
    if sniff > 0.3 {
        f.set(x + 4, y - 8, MAGENTA_1);
        f.set(x + 5, y - 8, MAGENTA_1);
        f.set(x + 5, y - 7, MAGENTA_1);
    }
    if p.fits_as_hat() && pause > 1.3 {
        let dy = (12. * (1. - smooth(span(pause, 1.3, 1.8)))) as i32;
        Held {
            cx: x,
            anchor: p.bounds().x + p.bounds().w / 2,
            bottom: y - 17 - dy,
            scale: 1,
            angle: 0.,
            yaw: 1.,
        }
        .draw(f, p);
    }
}
