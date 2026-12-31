//! Nearest-neighbour art proofs, written only to the requested directory.
use std::path::Path;

use anyhow::Result;

use super::{POWERS, art::*, face::CAUGHT, gear, ghost, save, view};

const DARK: Ink = rgb(0x0d111d);
const PANEL: Ink = rgb(0x151c2a);

impl Image {
    fn stamp(&mut self, src: &Self, cx: i32, cy: i32, scale: i32) {
        for y in 0..src.h * scale {
            for x in 0..src.w * scale {
                let colour = src.at(x / scale, y / scale);
                if colour[3] != 0 {
                    self.set(
                        cx + x - src.w * scale / 2,
                        cy + y - src.h * scale / 2,
                        colour,
                    );
                }
            }
        }
    }

    fn label(&mut self, cx: i32, y: i32, name: &str) {
        // Five rows of three bits, top to bottom.
        let letters = [
            0o25755, 0o65656, 0o34443, 0o65556, 0o74647, 0o74644, 0o34553, 0o55755, 0o72227,
            0o11152, 0o55655, 0o44447, 0o57755, 0o57555, 0o25552, 0o65644, 0o25573, 0o65655,
            0o34216, 0o72222, 0o55557, 0o55552, 0o55775, 0o55255, 0o55222, 0o71247,
        ];
        let left = cx - (name.len() as i32 * 10 - 4) / 2;
        for (i, c) in name.bytes().enumerate() {
            let letter = letters[usize::from(c - b'a')];
            for dy in 0..10 {
                for dx in 0..6 {
                    if letter & (1 << (14 - dy / 2 * 3 - dx / 2)) != 0 {
                        self.set(left + i as i32 * 10 + dx, y + dy, rgb(0xc0cdd9));
                    }
                }
            }
        }
    }
}

fn player() -> Image {
    Image::draw(16, 32, |x, y| {
        if (8..20).contains(&y) || (4..12).contains(&x) {
            if (8..20).contains(&y) && (x == 3 || x == 12) || y >= 20 && x == 8 {
                rgb(0x293345)
            } else {
                rgb(0x394659)
            }
        } else {
            [0; 4]
        }
    })
}

pub(super) fn write(dir: &Path) -> Result<()> {
    let png = |key: &str, img: &Image| save(&dir.join(format!("{key}.png")), &img.png()?);
    let mut sheet = Image::draw(1408, 1248, |_, y| match y {
        284..=555 | 750..=885 => PANEL,
        _ => DARK,
    });
    let figure = ghost::figure();
    for (x, yaw) in [(278, 0.), (562, 90.), (846, 180.)] {
        sheet.stamp(&view::worn(&figure, 240, yaw, 6., false), x, 136, 1);
    }
    sheet.stamp(&player(), 1130, 136, 6);
    sheet.label(562, 250, "ghost");
    png("ghost-night", &view::distances(&figure))?;

    let mut textures: Vec<_> = figure.textures().into_values().collect();
    let mut slots = Vec::new();
    let mut hands = Image::draw(960, 720, |x, y| {
        if (x / 240 + y / 240) % 2 == 0 {
            DARK
        } else {
            PANEL
        }
    });
    let width = 4 * view::HAND_ZOOM;
    let fist = Image::draw(width, width, |x, y| {
        if y < 4 {
            rgb(0x526078)
        } else if x < 5 {
            rgb(0x414d64)
        } else {
            rgb(0x303a51)
        }
    });
    for ((key, model), x) in gear().into_iter().zip([296, 704, 1112]) {
        textures.extend(model.textures().into_values());
        let img = view::item(&model, key, 224);
        sheet.stamp(&img, x, 408, 1);
        sheet.label(x, 526, key);
        let y = slots.len() as i32 * 240 + 120;
        for (x, first, left) in [
            (120, true, true),
            (360, true, false),
            (600, false, true),
            (840, false, false),
        ] {
            hands.stamp(&view::held(&model, key, first, left), x, y, 1);
            if !first {
                hands.stamp(&fist, x, y, 1);
            }
        }
        slots.push(view::item(&model, key, 16));
    }
    png("hands", &hands)?;
    for (i, (_, _, tile)) in POWERS.iter().enumerate() {
        let icon = tile.image();
        let x = 137 + i as i32 * 162;
        sheet.stamp(&icon, x, 636, 8);
        sheet.label(x, 714, tile.name);
        slots.push(icon);
        textures.push(tile);
    }
    for (x, background, frame) in [
        (360, DARK, rgb(0x394659)),
        (1048, rgb(0xc0c6ce), rgb(0x858f9e)),
    ] {
        let mut row = Image::draw(slots.len() as i32 * 20, 20, |x, y| {
            if (1..19).contains(&(x % 20)) && (1..19).contains(&y) {
                background
            } else {
                frame
            }
        });
        for (i, item) in slots.iter().enumerate() {
            row.stamp(item, i as i32 * 20 + 10, 10, 1);
        }
        sheet.stamp(&row, x, 776, 1);
        sheet.stamp(&row, x, 836, 3);
    }
    sheet.stamp(&CAUGHT.image(), 704, 1050, 17);
    sheet.label(704, 1206, "caught");
    png("look", &sheet)?;

    textures.push(&CAUGHT);
    let mut pixels = Image::draw(1000, 880, |_, _| DARK);
    for (i, tile) in textures.iter().enumerate() {
        let x = 100 + i as i32 % 5 * 200;
        let y = 90 + i as i32 / 5 * 220;
        let image = tile.image();
        pixels.stamp(&image, x, y, 10);
        pixels.stamp(&image, x, y + 100, 1);
    }
    png("textures", &pixels)?;
    for cue in super::sound::CUES {
        let plot = super::spectrum::plot(&cue.samples());
        png(&format!("sound-{}", cue.key), &plot)?;
    }
    Ok(())
}
