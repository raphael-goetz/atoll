//! A framed sheet, six miniature samples and a belt of enamel colours.

use super::{Editor, Input, Layout, art, editor::PAINT};
use atoll_tide::{Frame, GLOW, Ink, Rect, ink::*};

fn frame(f: &mut Frame, l: Layout) {
    let r = l.grid;
    let rim = (l.pots.y - r.bottom()).min(6);
    let post = if l.wide || l.stacked { 16 } else { 8 };
    for x in [r.x + post / 2, r.right() - 3 * post / 2] {
        let h = l.feet - r.bottom();
        f.rect(x, r.bottom(), post, h, PINK_1);
        f.rect(x + 1, r.bottom(), post - 3, h - 2, RED_2);
        f.rect(x + 1, r.bottom(), 2, h - 3, ORANGE_2);
        f.rect(x + post / 2, r.bottom(), 1, h - 6, ORANGE_1);
    }
    for (d, c) in [
        (rim + 1, VIOLET_1),
        (rim, RED_2),
        (rim - 1, ORANGE_1),
        (2, RED_1),
        (1, SKY_9 | GLOW),
    ] {
        f.rect(r.x - d, r.y - d, r.w + 2 * d, r.h + 2 * d, c);
    }
    f.rect(r.x - rim, r.y - rim, r.w + 2 * rim, 1, ORANGE_3);
    f.rect(r.x - rim, r.y - rim, 1, r.h + 2 * rim, ORANGE_2);
    for x in (r.x..r.right()).step_by(16) {
        f.rect(x, r.y - rim + 1, 1, rim - 2, RED_1);
        f.rect(x + 1, r.y - rim + 1, 4, 1, ORANGE_2);
    }
    for y in (r.y..r.bottom()).step_by(16) {
        f.rect(r.x - rim + 1, y, rim - 2, 1, RED_1);
        f.rect(r.right() + 1, y, rim - 2, 1, RED_1);
    }
    for x in [r.x - rim, r.right() + rim - 3] {
        for y in [r.y - rim, r.bottom() + rim - 3] {
            f.rect(x, y, 3, 3, ORANGE_1);
            f.rect(x, y, 2, 2, GOLD_1);
            f.set(x, y, GOLD_3 | GLOW);
        }
    }
}

fn slots(f: &mut Frame, l: Layout, input: &Input<'_>, e: &Editor) {
    let hit = l.item_hit(input);
    for index in 0..6 {
        let r = l.item_slot(index);
        let selected = e.selected == Some(index);
        let rim = if selected {
            GOLD_2 | GLOW
        } else if hit == Some(index) {
            WHITE_2 | GLOW
        } else {
            ORANGE_1
        };
        f.rect(r.x, r.y, r.w, r.h, PINK_1);
        f.rect(r.x, r.y, r.w - 1, r.h - 1, rim);
        let pad = if r.w >= 20 { 2 } else { 1 };
        f.rect(r.x + pad, r.y + pad, r.w - 2 * pad, r.h - 2 * pad, BLUE_1);
        if r.w >= 20 {
            f.rect(r.x + pad, r.y + pad, r.w - 2 * pad, 1, INDIGO_7);
            f.rect(r.x + pad, r.y + pad, 1, r.h - 2 * pad, VIOLET_6);
            f.set(r.x, r.y, WHITE_2);
        }
        let x = r.x + r.w / 2;
        let y = r.y + r.h / 2 + 7;
        f.draw(art::ITEMS.at(index as usize), x, y);
        if selected {
            f.lamp(x, y - 8, 16, 136);
        }
    }
    let r = l.pots;
    let n = r.w / 13;
    f.rect(r.x - 2, r.y - 1, r.w + 4, n + 3, RED_1);
    f.rect(r.x - 2, r.y - 1, r.w + 4, 1, ORANGE_2);
    let hover = l.pot_hit(input);
    for (i, &c) in PAINT.iter().enumerate() {
        let x = r.x + i as i32 * n;
        let y = r.y;
        f.rect(x, y, n, n, BLUE_1);
        if hover == Some(i) {
            f.rect(x, y, n, n, WHITE_1 | GLOW);
        } else if n >= 9 {
            f.rect(x + 1, y + 1, n - 2, n - 2, VIOLET_8);
        }
        let inset = if n >= 9 { 2 } else { 1 };
        let face = n - inset * 2 + i32::from(n < 7);
        if c == 0 {
            f.rect(x + inset, y + inset, face, face, WHITE_2 | GLOW);
            f.rect(x + inset, y + inset, face, face / 2, PINK_7 | GLOW);
            f.line(
                x + inset,
                y + inset + face - 1,
                x + inset + face - 1,
                y + inset,
                BLUE_1,
            );
        } else {
            f.rect(x + inset, y + inset, face, face, c | GLOW);
            if n >= 8 {
                f.rect(x + inset, y + inset, n / 3, 1, WHITE_2);
                f.rect(x + inset, y + inset, 1, 2, WHITE_2);
            }
        }
    }
    let (slide, lift) = e.selection(input.calm);
    let x = r.x + (slide * n as f32).round() as i32;
    let y = r.y - (lift * (n / 3).min(3) as f32).round() as i32;
    for d in 0..=1 {
        let c = if d == 0 {
            WHITE_3 | GLOW
        } else {
            GOLD_1 | GLOW
        };
        f.rect(x - d, y - d, n + d * 2, 1, c);
        f.rect(x - d, y + n - 1 + d, n + d * 2, 1, c);
        f.rect(x - d, y - d, 1, n + d * 2, c);
        f.rect(x + n - 1 + d, y - d, 1, n + d * 2, c);
    }
}
fn focus(f: &mut Frame, r: Rect, c: Ink) {
    // At thumbnail sizes put the brackets outside the cell. The drawing
    // and the selected ink must both remain visible under the cursor.
    let pad = i32::from(r.w < 6);
    let length = if r.w < 6 { 1 } else { 2 };
    for (x, dx) in [(r.x - pad, 1), (r.right() - 1 + pad, -1)] {
        for (y, dy) in [(r.y - pad, 1), (r.bottom() - 1 + pad, -1)] {
            f.set(x + dx, y + dy, BLUE_1);
            f.line(x, y, x + dx * length, y, WHITE_2 | GLOW);
            f.line(x, y, x, y + dy * length, WHITE_2 | GLOW);
        }
    }
    let cx = r.x + r.w / 2;
    let cy = r.y + r.h / 2;
    if c != 0 {
        let d = i32::from(r.w >= 4);
        f.rect(cx - d, cy - d, d + 1, d + 1, c | GLOW);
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
            for row in [y, y + 1] {
                if e.paper.get(8, (row - r.y) / n) == 0 {
                    f.set(r.x + r.w / 2, row, GOLD_2 | GLOW);
                }
            }
        }
        for y in [r.y - 2, r.bottom()] {
            f.rect(r.x + r.w / 2 - 1, y, 3, 2, GOLD_2 | GLOW);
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
        let c = e.brush_ink() | GLOW;
        f.line(cx - n / 2, cy, cx + n / 2, cy, c);
        f.line(cx, cy - n / 2, cx, cy + n / 2, c);
        f.rect(cx - 1, cy - 1, 3, 3, WHITE_2 | GLOW);
    }
    slots(f, l, input, e);
}
