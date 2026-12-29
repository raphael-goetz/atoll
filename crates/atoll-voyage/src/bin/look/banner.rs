//! Native README and social wordmarks. See design/banner.md for export steps.
#[cfg(test)]
mod assets;
mod letters;

use super::{Image, Result, args::Options, contact::Sheet, picture, write};
use std::path::Path;

const PERIOD: f32 = 6.4;
const NIGHT: [u8; 4] = [8, 6, 65, 255];
const FOAM: [u8; 4] = [255, 247, 227, 255];
const SUN: [u8; 4] = [250, 214, 92, 255];
const BANNER: (usize, usize) = (1280, 400);

pub(crate) fn preview(args: &[String]) -> Result<()> {
    if super::help(args) {
        return Ok(());
    }
    let opts = Options::read(&args[1..])?;
    if opts
        .out
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gif"))
    {
        return Err("look writes PNGs. See design/banner.md to encode a looping GIF".into());
    }
    let social = args[0] == "social";
    if social && opts.film > 1 {
        return Err("social cards are single images, use banner for a film".into());
    }
    let request = args
        .iter()
        .any(|a| a == "--size")
        .then_some(opts.sizes.as_slice());
    let size = match (social, request) {
        (true, Some([(1200, 630)])) => (1200, 630),
        (true, None | Some([(1280, 640)])) => (1280, 640),
        (true, _) => return Err("social size must be 1280x640 or 1200x630".into()),
        (false, None | Some([(1280, 400)])) => BANNER,
        _ => return Err("banner size must be 1280x400".into()),
    };
    let mut sheet = Sheet::default();
    let poster = Poster::new(size)?;
    for i in 0..opts.film {
        let t = if opts.calm {
            0.0
        } else {
            opts.time + opts.every * i as f32
        };
        let picture = poster.paint(t);
        if opts.film == 1 {
            return write(&opts.out, &picture);
        }
        sheet.push(format!("{}  {t:.2}s", args[0]), picture);
    }
    sheet.save(&opts, false)
}

struct Poster {
    ground: Image,
    word: letters::Word,
}

impl Poster {
    fn new((width, height): (usize, usize)) -> Result<Self> {
        let mut ground = Image {
            width,
            height,
            pixels: vec![NIGHT; width * height],
        };
        let banner = (width, height) == BANNER;
        if banner {
            // Let the host page show through the stepped corners in either theme.
            for y in 0..16 {
                let cut = if y < 8 { 16 } else { 8 };
                for row in [y, height - 1 - y] {
                    let start = row * width;
                    ground.pixels[start..start + cut].fill([0; 4]);
                    ground.pixels[start + width - cut..start + width].fill([0; 4]);
                }
            }
        }
        // Jersey 10, set once at its native cell size. No host font lookup.
        let mask = picture::read(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/banner-slogan.png"),
        )?;
        if (mask.width, mask.height) != (279, 12) {
            return Err("expected the 279x12 Jersey 10 slogan".into());
        }
        let left = (width - mask.width * 4) / 2;
        let top = if banner { 324 } else { height / 2 + 178 };
        for (i, pixel) in mask.pixels.iter().enumerate() {
            if pixel[0] == 0 {
                let (x, y) = (i % mask.width, i / mask.width);
                // The space before "affordable" ends at cell 171.
                let ink = if x < 171 { FOAM } else { SUN };
                stamp(&mut ground, left + x * 4, top + y * 4, 4, ink);
            }
        }
        Ok(Self {
            ground,
            word: letters::Word::new(),
        })
    }

    fn paint(&self, time: f32) -> Image {
        let mut image = Image {
            width: self.ground.width,
            height: self.ground.height,
            pixels: self.ground.pixels.clone(),
        };
        let (scale, top) = if (image.width, image.height) == BANNER {
            (3, 16)
        } else {
            (4, image.height / 2 - 246)
        };
        let left = (image.width - letters::WIDTH * scale) / 2;
        self.word.draw(time.rem_euclid(PERIOD), |x, y, colour| {
            stamp(&mut image, left + x * scale, top + y * scale, scale, colour);
        });
        image
    }
}

fn stamp(image: &mut Image, x: usize, y: usize, size: usize, colour: [u8; 4]) {
    for row in y..y + size {
        let start = row * image.width + x;
        image.pixels[start..start + size].fill(colour);
    }
}
