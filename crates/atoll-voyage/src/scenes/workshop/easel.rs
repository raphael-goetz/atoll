//! The enamel rim, wooden frame and the visitor's paint pots.

use super::{Editor, Input, Layout, editor::PAINT};
use atoll_tide::{Frame, GLOW, Ink, Rect, ink::*};

fn frame(f: &mut Frame, l: Layout) {
    let r = l.grid;
    let cx = r.x + r.w / 2;
    let bottom = r.bottom();
    let floor = if l.stacked { l.feet - 5 } else { l.feet + 2 };
    for dir in [-1, 1] {
        let start = cx + dir * (r.w / 3);
        let end = start + dir * (floor - bottom) / 4;
        for (off, w, c) in [
            (-7, 14, VIOLET_1),
            (-6, 11, RED_1),
            (-5, 9, RED_3),
            (-4, 7, ORANGE_1),
            (-3, 4, ORANGE_2),
            (-4, 1, ORANGE_3),
        ] {
            for dx in off..off + w {
                f.line(start + dx, bottom, end + dx, floor, c);
            }
        }
        f.rect(end - 7, floor - 3, 14, 5, PINK_1);
        f.rect(end - 6, floor - 3, 12, 3, RED_2);
        f.rect(end - 5, floor - 3, 4, 1, ORANGE_2);
    }
    f.rect(cx - 6, r.y - 14, 12, 12, RED_2);
    f.rect(cx - 5, r.y - 14, 10, 10, ORANGE_2);
    f.rect(cx - 5, r.y - 14, 10, 1, GOLD_2);
    f.rect(cx - 3, r.y - 12, 6, 6, RED_2);
    for (d, c) in [
        (8, VIOLET_1),
        (7, RED_1),
        (6, ORANGE_2),
        (5, RED_3),
        (3, RED_1),
        (2, SKY_4),
        (1, TEAL_3 | GLOW),
    ] {
        f.rect(r.x - d, r.y - d, r.w + 2 * d, r.h + 2 * d, c);
    }
    f.rect(r.x - 5, r.y - 6, r.w + 10, 1, GOLD_2);
    f.rect(r.x - 5, r.y - 5, r.w + 10, 1, ORANGE_3);
    f.rect(r.x - 6, r.y - 5, 1, r.h + 8, ORANGE_3);
    for x in [r.x - 5, cx - 3, cx + 3, r.right() + 4] {
        f.rect(x - 1, r.y - 6, 3, 3, ORANGE_1);
        f.rect(x - 1, r.y - 6, 2, 2, GOLD_1);
        f.set(x - 1, r.y - 6, GOLD_3);
    }
    f.rect(cx - 15, r.y - 9, 30, 5, RED_2);
    f.rect(cx - 14, r.y - 9, 28, 3, ORANGE_2);
    f.rect(cx - 13, r.y - 9, 26, 1, GOLD_2);
    f.rect(cx - 5, r.y - 8, 10, 1, ORANGE_3);
    let tray = l.pots;
    f.rect(tray.x - 3, tray.bottom() - 5, tray.w + 6, 7, PINK_1);
    f.rect(tray.x - 2, tray.bottom() - 6, tray.w + 4, 6, RED_2);
    f.rect(tray.x - 2, tray.bottom() - 6, tray.w + 4, 2, ORANGE_2);
    f.rect(tray.x - 1, tray.bottom() - 6, tray.w + 2, 1, GOLD_2);
    for x in [tray.x + 3, cx - 7, cx + 5, tray.right() - 8] {
        f.rect(x, tray.bottom() - 3, 5, 1, RED_3);
    }
}

fn pot(f: &mut Frame, area: Rect, c: Ink, active: bool, hover: bool) {
    let x = area.x + 1;
    let y = area.y
        + if active {
            0
        } else if hover {
            1
        } else {
            2
        };
    let w = area.w - 2;
    if active || hover {
        f.rect(
            x - 1,
            y - 1,
            w + 2,
            11,
            if active { GOLD_2 | GLOW } else { WHITE_1 },
        );
        f.rect(x + w / 2 - 2, y - 4, 5, 1, GOLD_2 | GLOW);
        f.rect(x + w / 2 - 1, y - 3, 3, 1, GOLD_2 | GLOW);
        f.set(x + w / 2, y - 2, GOLD_2 | GLOW);
    }
    f.rect(x, y, w, 10, BLUE_1);
    f.rect(x + 1, y + 2, w - 2, 7, VIOLET_11);
    if c == 0 {
        f.rect(x + 1, y + 1, w - 2, 5, PINK_7);
        f.rect(x + 1, y + 5, w - 2, 3, WHITE_1);
        f.line(x + 1, y + 7, x + w - 2, y + 1, BLUE_1);
    } else {
        f.rect(x + 1, y + 1, w - 2, 7, c | GLOW);
        f.rect(x, y + 1, w, 1, c | GLOW);
        f.rect(x + 1, y + 3, 1, 3, WHITE_1 | GLOW);
        f.rect(x + w - 2, y + 4, 1, 4, INDIGO_7);
        f.rect(x, y, w, 1, VIOLET_17);
        f.rect(x + 1, y, w / 2, 1, WHITE_1);
    }
}

fn focus(f: &mut Frame, r: Rect, c: Ink) {
    for (x, dx) in [(r.x, 1), (r.right() - 1, -1)] {
        for (y, dy) in [(r.y, 1), (r.bottom() - 1, -1)] {
            f.rect(x - 1, y - 1, 3, 3, BLUE_1);
            f.line(x, y, x + dx * 2, y, WHITE_2 | GLOW);
            f.line(x, y, x, y + dy * 2, WHITE_2 | GLOW);
        }
    }
    let cx = r.x + r.w / 2;
    let cy = r.y + r.h / 2;
    if c != 0 {
        f.rect(cx - 1, cy - 1, 2, 2, c | GLOW);
    } else {
        f.line(cx - 1, cy + 1, cx + 1, cy - 1, PINK_7 | GLOW);
    }
}

pub(super) fn draw(f: &mut Frame, l: Layout, input: &Input<'_>, e: &Editor) {
    frame(f, l);
    let r = l.grid;
    let n = r.w / 16;
    f.rect(r.x, r.y, r.w, r.h, INDIGO_2);
    let cursor = if e.keyboard {
        Some(e.cursor)
    } else {
        l.point(input)
    };
    for y in 0..16 {
        for x in 0..16 {
            let ink = e.paper.get(x, y);
            let px = r.x + x * n;
            let py = r.y + y * n;
            if ink == 0 {
                f.rect(
                    px + 1,
                    py + 1,
                    n - 1,
                    n - 1,
                    if (x + y) % 2 == 0 { BLUE_1 } else { BLUE_2 },
                );
            } else {
                f.rect(px, py, n, n, ink | GLOW);
            }
        }
    }
    if e.mirror {
        for y in (r.y..r.bottom()).step_by(4) {
            f.rect(r.x + r.w / 2, y, 1, 2, GOLD_2 | GLOW);
        }
    }
    if let Some((x, y)) = cursor {
        focus(
            f,
            Rect::new(r.x + x * n, r.y + y * n, n, n),
            PAINT[e.colour],
        );
        if e.mirror {
            focus(
                f,
                Rect::new(r.x + (15 - x) * n, r.y + y * n, n, n),
                PAINT[e.colour],
            );
        }
    } else if let Some((x, y)) = e.tip {
        let cx = r.x + x * n + n / 2;
        let cy = r.y + y * n + n / 2;
        f.line(cx - n / 2, cy, cx + n / 2, cy, TEAL_3 | GLOW);
        f.line(cx, cy - n / 2, cx, cy + n / 2, TEAL_3 | GLOW);
        f.rect(cx - 1, cy - 1, 3, 3, WHITE_2 | GLOW);
    }
    let pitch = l.pots.w / 13;
    for (i, c) in PAINT.iter().enumerate() {
        let r = Rect::new(l.pots.x + i as i32 * pitch, l.pots.y, pitch, l.pots.h);
        pot(f, r, *c, i == e.colour, l.pot_hit(input) == Some(i));
    }
}
