//! Low banks of cloud. Leave a saddle between the peaks behind the angler.
use super::{HORIZON, PERIOD};
use atoll_tide::{Frame, GLOW, ease::wave, ink::*};
use atoll_voyage::world::sky;

pub(super) const SUN: i32 = 234;

pub(super) fn dusk(f: &mut Frame) {
    sky::gradient(f, HORIZON, sky::DUSK);
    sky::stars(f, HORIZON, sky::DUSK, 4.);
    // The upper terraces face the sun. The lower ones are in its lee.
    const CROWN: &[&str] = &[
        "                         yyoor",
        "                      yyooorrrpp",
        "                      yorrrrpppppp",
        "      yoorr          yorrppppppmmmm",
        "    yoorrrpp      yyorrppppmmmmmmmm",
        "  yoorrrpppppp  yoorppppmmmmmmmmmmm",
        "yorrppppppppppoorppppppmmmmmmmmmmmm",
        "rppppppmmmmmmpppppmmmmmmmmmmmmmmmmm",
    ];
    const SHELF: &[&str] = &[
        "                   rrpp     rr",
        "          orr   rrppppppppprrpppp",
        "   oorrrrppppppppppmmmmmppppmmmmmm",
        "rrpppppppmmmmmmmmm    mmmmmmmm",
    ];
    bank(f, 225, 12, CROWN);
    bank(f, 208, 55, SHELF);
    sky::cloud(f, 146, 80, 0, sky::DUSK, false);
    sky::sun(f, SUN, 48, 11);
    f.rect(SUN - 29, 55, 22, 2, WOOD_5);
    f.rect(SUN - 21, 59, 39, 1, WOOD_8);
}

fn bank(f: &mut Frame, x: i32, y: i32, rows: &[&str]) {
    for (j, row) in rows.iter().enumerate() {
        for (i, c) in row.bytes().enumerate() {
            let (fill, light) = match c {
                b'y' => (WOOD_8, GOLD_3),
                b'o' => (WOOD_5, WOOD_8),
                b'r' => (RED_8, WOOD_5),
                b'p' => (PINK_6, PINK_7),
                b'm' => (PINK_4, PINK_6),
                _ => continue,
            };
            let u = x + i as i32 * 8;
            let v = y + j as i32 * 8;
            f.rect(u, v, 8, 8, fill);
            if j == 0 || rows[j - 1].as_bytes().get(i).is_none_or(|&b| b == b' ') {
                f.rect(u, v, 8, 1, light | GLOW);
            }
            if i == 0 || row.as_bytes()[i - 1] == b' ' {
                f.rect(u, v, 1, 8, light | GLOW);
            }
        }
    }
}

pub(super) fn stars(f: &mut Frame, t: f32) {
    for (i, (x, y)) in [
        (26, 12),
        (107, 24),
        (168, 13),
        (259, 24),
        (321, 8),
        (386, 19),
    ]
    .into_iter()
    .enumerate()
    {
        let pulse = wave(t + i as f32 * 1.72, PERIOD / (1 + (i % 3)) as f32);
        if pulse > 0.6 {
            f.rect(x - 1, y, 3, 1, VIOLET_17);
            f.rect(x, y - 1, 1, 3, VIOLET_17);
        }
        f.set(
            x,
            y,
            if pulse > 0.4 {
                WHITE_2 | GLOW
            } else {
                INDIGO_14
            },
        );
    }
}
