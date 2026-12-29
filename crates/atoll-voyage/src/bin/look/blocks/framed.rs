//! Recompose the sample at card sizes using native tiles at each distance.

use atoll_tide::{Font, Frame, GLOW, bayer, ink::*};
use atoll_voyage::world::blocks::{self, Look};

pub(super) fn draw(f: &mut Frame, look: &Look) {
    let top = catalogue(f, look);
    let height = f.h() - top;
    let size = match (f.w() / 24).min(height / 10) {
        16.. => 16,
        8.. => 8,
        _ => 4,
    };
    let x = (f.w() - 24 * size) / 2;
    let ground = f.h() - size * 2;
    let horizon = ground - size * 2;
    let sun = x + size * 14;
    sunset(f, top, horizon, sun, size);
    let far = ["   r    ", "  rwr R ", "  wuw b ", "gggogggg", " mscsm  "];
    if size >= 8 {
        for u in [x - 8, x + 13 * size, x + 20 * size] {
            blocks::build(f, &far, u, horizon + 4, 4, look);
        }
    }
    f.rect(0, horizon, f.w(), f.h() - horizon, INDIGO_8);
    for v in horizon..f.h() {
        let offset = ((v as f32 * 1.72 + look.time * 3.).sin() * 4.) as i32;
        let width = (v - horizon) * size / (f.h() - horizon).max(1) + size / 2;
        let ink = [PINK_6, RED_8, GOLD_2, VIOLET_14][v.rem_euclid(4) as usize];
        f.rect(sun + offset - width / 2, v, width, 1, ink);
        f.rect((v * 23).rem_euclid(f.w().max(1)), v, size, 1, INDIGO_12);
    }
    let land = [
        "ggggggggggggggggg      ggggggggggggg",
        "dmsscdmdcWcmddsV        Vmsddccmddmc",
    ];
    let bank = ["gggggggg", "smdcdmms"];
    // Continue the coastline to the crop even on very wide cards.
    let mut left = x - size * 5;
    while left > 0 {
        left -= size * 8;
        blocks::build(f, &bank, left, f.h(), size, look);
    }
    let mut right = x + size * 31;
    while right < f.w() {
        blocks::build(f, &bank, right, f.h(), size, look);
        right += size * 8;
    }
    let cottage = [
        "  rrrb ", " rrrrr ", "rrrrrrr", "nlwpwln", " loEol ", " lwDwl ",
    ];
    let garden = [" LML ", "LLLLL", " MLL ", " Vll ", " *ll*"];
    let gate = ["   x   ", "  qqq  ", " qPPPq ", " qPPPq ", " qPPPq "];
    let bridge = ["ffffffff", " ______ "];
    for (rows, dx, dy) in [
        (&land[..], -5, 2),
        (&cottage[..], 4, 0),
        (&garden[..], -1, 0),
        (&gate[..], 17, 0),
        (&bridge[..], 11, 1),
        (&["*C"][..], 10, 0),
    ] {
        let left = x + dx * size;
        let bottom = ground + dy * size;
        blocks::build(f, rows, left, bottom, size, look);
        blocks::cast_with(f, rows, left, bottom, size, look);
    }
    // A slab fills only the upper half of the grid cell.
    let hooks = ["n    n"];
    let left = x + 12 * size;
    let bottom = ground + size + size / 2;
    blocks::build(f, &hooks, left, bottom, size, look);
    blocks::cast_with(f, &hooks, left, bottom, size, look);
}

fn sunset(f: &mut Frame, top: i32, horizon: i32, sun: i32, size: i32) {
    let colours = [
        INDIGO_4, INDIGO_6, INDIGO_8, VIOLET_5, VIOLET_7, PINK_4, PINK_6, PINK_7, RED_8, WOOD_5,
    ];
    let height = (horizon - top).max(1);
    for (i, &ink) in colours.iter().enumerate() {
        let y = top + i as i32 * height / 10;
        f.rect(0, y, f.w(), height / 10 + 1, ink);
        if i > 0 {
            for x in (y & 1..f.w()).step_by(2) {
                f.set(x, y, colours[i - 1]);
            }
        }
    }
    let radius = (height / 7).max(size / 2).min(size * 2);
    let cy = top + height / 2;
    for (r, seen, c) in [
        (radius * 2, 4, RED_8),
        (radius * 3 / 2, 9, WOOD_8),
        (radius + 2, 13, GOLD_3),
    ] {
        for dy in -r..r {
            for dx in -r..r {
                if bayer(dx, dy) < seen {
                    f.set(sun + dx, cy + dy, c);
                }
            }
        }
    }
    f.rect(
        sun - radius,
        cy - radius,
        radius * 2,
        radius * 2,
        GOLD_3 | GLOW,
    );
    f.rect(
        sun - radius,
        cy - radius,
        radius * 2,
        radius * 2 - 2,
        WHITE_2 | GLOW,
    );
    for (x, level, width, storeys) in [(-1, 4, 7, 3), (4, 7, 6, 2), (17, 6, 8, 2), (19, 2, 7, 3)] {
        let left = sun + (x - 14) * size;
        let baseline = top + height * level / 9;
        for tier in 0..storeys {
            let x = left + tier * size;
            let y = baseline - tier * size / 2;
            let w = (width - 2 * tier) * size;
            f.rect(x, y, w, size / 2, if tier == 0 { PINK_7 } else { PINK_8 });
            f.rect(x, y, w, 1, PINK_11);
        }
    }
}

fn catalogue(f: &mut Frame, look: &Look) -> i32 {
    // Portrait proofs can carry the full key. Small landscape cards devote
    // the whole image to the scene so their native pixels stay distinct.
    if f.h() <= f.w() || f.w() < 168 || f.h() < 220 {
        return 0;
    }
    let mut y = 3;
    for (size, pitch, advance) in [(16, 18, 24), (8, 10, 10), (4, 6, 6)] {
        let cols = (f.w() - 2) / pitch;
        let left = (f.w() - cols * pitch) / 2;
        for (i, c) in blocks::CODES.chars().enumerate() {
            let x = left + (i as i32 % cols) * pitch + 1;
            let v = y + (i as i32 / cols) * advance;
            let mut buf = [0; 4];
            let name = c.encode_utf8(&mut buf);
            f.rect(x - 1, v - 1, size + 1, size + 1, INDIGO_2);
            blocks::build(f, &[name], x, v + size, size, look);
            if size == 16 {
                f.text(Font::Small, x + 6, v + 17, name, WHITE_1);
            }
        }
        y += (blocks::CODES.len() as i32 + cols - 1) / cols * advance + 2;
    }
    y
}
