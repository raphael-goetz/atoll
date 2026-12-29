//! The actors share the same ground line. Only the visitor's paper is
//! projected, in whole quarter turns with a one-pixel enamel edge.

use super::{Layout, Picture, Workshop, editor::PAINT, people::Person};
use crate::Input;
use atoll_tide::{
    Frame, GLOW,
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
    let x = l.customer + ((f.w() - l.customer + 48) as f32 * walk) as i32;
    let stride = if walk > 0. {
        (wave(t, 0.46) * 4.).round() as i32
    } else {
        0
    };
    let cheer = if active { arc(pause, 0.71, 1.14) } else { 0. };
    let dy = (cheer * l.head as f32 / 6.).round() as i32 + stride.abs() / 2;
    shadow(f, l.artist, l.feet, l.head);
    shadow(f, x, l.feet, l.head);
    artist(f, scene, t, pause);
    let visitor = Person {
        x,
        feet: l.feet - dy,
        side: l.head,
        painter: false,
        style: scene.guest,
    };
    let delighted = active && (0.65..1.55).contains(&pause);
    visitor.clothes(f, stride);
    visitor.face(f, (t + 1.15).rem_euclid(4.3) > 4.12, delighted, 0);
    let lift = arc(pause, 0.29, 1.82) + arc(pause, 3.8, 5.75) * 0.75;
    let (hx, hy) = visitor.arm(f, (lift * 8.) as i32);
    if active {
        let scale = if l.wide { 2 } else { 1 };
        let turn = match pause {
            1.65..1.80 => 1,
            1.80..2.12 => 2,
            2.12..2.28 => 3,
            _ => 0,
        };
        let swing = arc(pause, 2.8, 3.46);
        let bottom = hy - 3 - (wave(t, 2.9) * 1.5).round() as i32 - (swing * 6.) as i32;
        let center = hx - scale * 2 - (swing * 5.) as i32;
        let pose = Projection {
            center,
            bottom,
            scale,
            turn,
            swing: swing > 0.4,
        };
        pose.draw(f, &scene.edit.paper);
    }
    if delighted {
        heart(
            f,
            x + l.head / 3,
            visitor.feet - l.head * 7 / 4 - 8 - ((pause - 0.65) * 10.) as i32,
        );
    }
    seedling(f, l, &scene.edit.paper, t, pause);
}

fn arc(t: f32, start: f32, end: f32) -> f32 {
    let u = span(t, start, end);
    4. * u * (1. - u)
}

fn shadow(f: &mut Frame, x: i32, y: i32, w: i32) {
    f.rect(x - w / 2, y - 1, w, 3, PINK_1);
    f.rect(x - w / 3, y, w * 2 / 3, 1, VIOLET_1);
}

fn artist(f: &mut Frame, scene: &Workshop, t: f32, pause: f32) {
    let l = scene.layout;
    let painter = Person::painter(l);
    let nod = arc(pause, 0.48, 0.94) + 0.6 * arc(pause, 1.01, 1.32);
    painter.clothes(f, 0);
    painter.face(
        f,
        nod > 0.5 || t.rem_euclid(5.3) > 5.14,
        false,
        (nod * 3.).round() as i32,
    );
    let dab = if scene.edit.tip.is_some() {
        wave(t, 0.5)
    } else {
        wave(t, 3.7) * 0.45
    };
    let (hx, hy) = painter.arm(f, 3 + (dab * 3.) as i32);
    let n = if l.wide { 2 } else { 1 };
    let px = hx + n;
    let py = hy - 6 * n;
    f.rect(px, py, n + 1, 7 * n, RED_1);
    f.rect(px, py, n, 6 * n, ORANGE_2);
    f.rect(px - 1, py, 2 * n, 2 * n, GOLD_1);
    let colour = if scene.edit.tip.is_some() {
        TEAL_3
    } else {
        PAINT[scene.edit.colour]
    };
    f.rect(
        px - 1,
        py - 2 * n,
        2 * n,
        2 * n,
        if colour == 0 { PINK_7 } else { colour | GLOW },
    );
    f.set(px, py - 2 * n, WHITE_2 | GLOW);
    if let Some((x, y)) = scene.edit.tip {
        let cell = l.grid.w / 16;
        let tip_x = l.grid.x + cell * x + cell / 2;
        let tip_y = l.grid.y + cell * y + cell / 2;
        // A group of tiny flecks leaves the brush on every upward stroke.
        for i in 0..5 {
            let p = (t * 2. - 0.035 * i as f32).rem_euclid(1.);
            let u = px + ((tip_x - px) as f32 * p) as i32;
            let v = py + ((tip_y - py) as f32 * p - 4. * p * (1. - p) * l.head as f32) as i32;
            if p > 0.04 && p < 0.97 {
                let d = i32::from(i == 0 && l.wide);
                f.rect(
                    u - d,
                    v - d,
                    1 + d,
                    1 + d,
                    if i < 2 { WHITE_2 | GLOW } else { TEAL_3 | GLOW },
                );
            }
        }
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
                    let ink = if edge { VIOLET_6 } else { c | GLOW };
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
    let n = if l.wide || l.stacked {
        16
    } else if l.head >= 22 {
        10
    } else {
        7
    };
    let x = if l.stacked {
        f.w() / 2
    } else {
        let near_hand = l.customer - l.head - if l.wide { 14 } else { 7 };
        near_hand.max(l.pots.right() + 3 + n / 2)
    } + (sniff * 3. + hop * 2.) as i32;
    let y = l.feet - (hop * n as f32 * 0.48 + sniff * 2.) as i32;
    let a = x - n / 2;
    let b = y - n - 2;
    shadow(f, x, l.feet, n);
    f.lamp(x, y - n / 2, n + 9, 171);
    f.rect(a + 1, y - 2, n / 4, 2, ORANGE_2);
    f.rect(x + 1, y - 2, n / 4, 2, ORANGE_2);
    f.rect(a, b, n, n, LEAF_1);
    f.rect(a, b, n - 2, n - 2, LEAF_4);
    f.rect(a, b, n - 2, n / 2, LEAF_7);
    f.rect(a + 1, b + 1, n - 3, n - 4, GOLD_3);
    for dx in [n / 3, n * 2 / 3] {
        f.rect(a + dx, b + n / 3, 1, (n / 6).max(1), INDIGO_1);
    }
    if n >= 10 {
        f.rect(a + 1, b + n / 2 + 1, 2, 1, RED_8);
        f.rect(a + n - 4, b + n / 2 + 1, 2, 1, RED_8);
    }
    if sniff > 0.3 {
        f.rect(x, b + n / 2, 2, 1, PINK_3);
    }
    if p.fits_as_hat() && pause > 1.3 {
        let dy = (10. * (1. - smooth(span(pause, 1.3, 1.8)))) as i32;
        Projection {
            center: x,
            bottom: b - dy,
            scale: 1,
            turn: 0,
            swing: false,
        }
        .draw(f, p);
    } else {
        let stem = x + (wave(t, 2.1) * 1.1) as i32;
        f.rect(stem, b - 4, 1, 5, LEAF_4);
        for (u, v) in [(stem - n / 3, b - 5), (stem + 1, b - 4)] {
            f.rect(u, v, n / 3, 3, LEAF_4);
            f.rect(u, v, n / 3 - 1, 2, LEAF_7 | GLOW);
            f.set(u, v, LEAF_8);
        }
    }
}
