//! The actors share the same ground line. Only the visitor's paper is
//! projected, in whole quarter turns with a one-pixel enamel edge.

use super::{Layout, Picture, Workshop, item, people::Person, room};
use atoll_tide::{
    Frame, GLOW,
    ease::{smooth, span, wave},
    ink::*,
};

pub(super) fn draw(f: &mut Frame, scene: &Workshop, age: f32, t: f32, pause: f32) {
    let l = scene.layout;
    let active = scene.edit.paper != Picture::EMPTY;
    let walk = if age < 1.2 {
        smooth(span(age, 0.39, 1.2))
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
    room::shadow(f, l.artist, l.feet, l.head);
    room::shadow(f, x, l.feet, l.head);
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
    let hat = if scene.edit.paper.fits_as_hat() {
        smooth(span(pause, 3.1, 3.5))
    } else {
        0.
    };
    if active && item::in_hand(age) {
        let windup = arc(pause, 2.45, 2.91);
        let swing = arc(pause, 2.8, 3.46);
        let reach = (swing * 5. - windup * 3.).round() as i32;
        let height = (lift * 8.).max(hat * 10.).max(windup * 8. + swing * 3.);
        let (hx, hy) = visitor.arm(f, height as i32, reach);
        let clearance = if l.wide { 1. } else { 6. };
        item::held(f, scene, (hx, hy - (clearance * hat) as i32), age, t, pause);
    } else {
        visitor.arm_down(f, stride);
    }
    if delighted {
        let y = visitor.feet - l.head * 7 / 4 - 8 - ((pause - 0.65) * 10.) as i32;
        heart(
            f,
            x + l.head / 3,
            if l.stacked {
                y.max(l.pots.bottom() + 2)
            } else {
                y
            },
        );
    }
    seedling(f, l, &scene.edit.paper, t, pause, hat > 0.99);
}

pub(super) fn arc(t: f32, start: f32, end: f32) -> f32 {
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
    let (hx, hy) = painter.arm(f, 3 + (dab * 3.) as i32, 0);
    let n = if l.wide { 2 } else { 1 };
    let px = hx + n;
    let py = hy - 6 * n;
    f.rect(px, py, n + 1, 7 * n, RED_1);
    f.rect(px, py, n, 6 * n, ORANGE_2);
    f.rect(px - 1, py, 2 * n, 2 * n, GOLD_1);
    let colour = scene.edit.brush_ink();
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
                    if i < 2 { WHITE_2 | GLOW } else { colour | GLOW },
                );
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

fn seedling(f: &mut Frame, l: Layout, p: &Picture, t: f32, pause: f32, dressed: bool) {
    let play = if *p == Picture::EMPTY { 0. } else { pause };
    let hop =
        (arc(play, 1.08, 1.61) + arc(play, 1.77, 2.12)).max(arc(t.rem_euclid(6.7), 5.87, 6.43));
    let sniff = arc(play, 2.15, 2.95);
    let n = if l.wide || (l.stacked && f.w() >= 145) {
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
        let brim = if dressed { 8 } else { n / 2 };
        near_hand.max(l.pots.right() + 3 + brim)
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
    let pleased = dressed && (3.77..4.72).contains(&pause);
    for dx in [n / 3, n * 2 / 3] {
        let eye = a + dx + i32::from(sniff > 0.5 && n >= 10);
        if pleased && n >= 10 {
            f.rect(eye - 1, b + n / 3 + 1, 2, 1, INDIGO_1);
            f.set(eye, b + n / 3, INDIGO_1);
        } else {
            f.rect(eye, b + n / 3, (n / 8).max(1), (n / 5).max(1), INDIGO_1);
            if n == 16 {
                f.set(eye, b + n / 3, WHITE_2 | GLOW);
            }
        }
    }
    if n >= 10 {
        f.rect(a + 1, b + n / 2 + 1, 2, 1, RED_8);
        f.rect(a + n - 4, b + n / 2 + 1, 2, 1, RED_8);
    }
    if sniff > 0.3 {
        let nose = x + n / 4;
        f.rect(nose, b + n / 2 + 1, 2, 1, PINK_3);
        for i in [0., 0.5] {
            let inhale = (pause * 3. + i).fract();
            f.set(
                nose + 2 + ((1. - inhale) * 3.) as i32,
                b - 3 + (inhale * 5.) as i32,
                GOLD_3 | GLOW,
            );
        }
    } else if n >= 10 {
        f.rect(x - 1, b + n / 2 + 1, 2, if pleased { 2 } else { 1 }, PINK_3);
    }
    if dressed {
        let dy = (5. * (1. - smooth(span(pause, 3.47, 3.76))) + 2. * arc(pause, 3.76, 3.98)) as i32;
        item::miniature(f, p, x, b - dy);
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
