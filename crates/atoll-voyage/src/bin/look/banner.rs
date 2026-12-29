//! Native editions of the harbour. The two headlands come from the title
//! scene. The foreground is an island chain set in Tide type.
//!
//! Export a still with `look banner --out banner.png`. For the two link cards
//! use `look social` with `--size 1280x640` and `--size 1200x630`.
//! The loop has 64 exposures. Quantise the sheet once so the palette stays
//! stable, then retain only changed pixels in subsequent frames.
//! ```text
//! look banner --film 64 --every 0.1 --cols 8 --raw --out frames.png
//! magick frames.png -strip +dither -colors 240 -crop 480x200 +repage \
//!   -set delay 10 -loop 0 -layers OptimizeTransparency -set dispose None \
//!   -scale 200% banner.gif
//! ```

#[cfg(test)]
mod assets;
mod cast;
mod letters;
mod water;

use super::{Image, Result, args::Options, contact::Sheet, write};
use atoll_tide::{Font, Frame, GLOW, Mood, Screen, ink::*};
use atoll_voyage::{
    Input, Side,
    scenes::title,
    world::{blocks, sky},
};

const WIDTH: i32 = 480;
const HEIGHT: i32 = 200;
const PERIOD: f32 = 6.4;
const BASE: i32 = 141;
const HORIZON: i32 = 87;
const LINE: &str = "Make Minecraft networks affordable again";

pub(crate) fn preview(args: &[String]) -> Result<()> {
    if super::help(args) {
        return Ok(());
    }
    let opts = Options::read(&args[1..])?;
    let social = args[0] == "social";
    if social && opts.film > 1 {
        return Err("social cards are single images, use banner for a film".into());
    }
    let size = if social && args.iter().any(|a| a == "--size") {
        match opts.sizes.as_slice() {
            [(1200, 630)] => (1200, 630),
            [(1280, 640)] => (1280, 640),
            _ => return Err("social size must be 1280x640 or 1200x630".into()),
        }
    } else if social {
        (1280, 640)
    } else {
        (960, 400)
    };
    let mut sheet = Sheet::default();
    let mut poster = Poster::new(social);
    for i in 0..opts.film {
        let t = if opts.calm {
            0.0
        } else {
            opts.time + opts.every * i as f32
        };
        let mut picture = poster.paint(t);
        if social {
            picture = card(&picture, size);
        } else if opts.film == 1 && !opts.raw {
            picture = enlarge(&picture, size, 2);
        }
        if opts.film == 1 {
            return write(&opts.out, &picture);
        }
        sheet.push(format!("{}  {t:.2}s", args[0]), picture);
    }
    sheet.save(&opts, false)
}

// Crop from the centre of a whole-pixel enlargement, including on the odd
// widths left by the two social sites' slightly different aspect ratios.
fn enlarge(image: &Image, (width, height): (usize, usize), scale: usize) -> Image {
    let mut pixels = Vec::with_capacity(width * height);
    let margin = (image.width * scale - width) / 2;
    for y in 0..height {
        let row = (y / scale) * image.width;
        for x in 0..width {
            pixels.push(image.pixels[row + (x + margin) / scale]);
        }
    }
    Image {
        width,
        height,
        pixels,
    }
}

struct Poster {
    plate: Frame,
    frame: Frame,
    lettering: letters::Word,
    inset: i32,
    social: bool,
    mood: Mood,
    screen: Screen,
}

impl Poster {
    fn new(social: bool) -> Self {
        let inset = if social { 26 } else { 0 };
        // A wide camera pushes the shores to either side. Take the exposure
        // between the outbound and returning passes of the title bird.
        let mut harbour = title::new();
        let mut wide = Frame::new(680, 184);
        harbour.resize(wide.w(), wide.h(), Side::Middle);
        let input = Input {
            time: 9.,
            at: 0.5,
            side: Side::Middle,
            ..Input::default()
        };
        harbour.draw(&mut wide, &input);
        let mut plate = Frame::new(WIDTH, 214);
        sky::gradient(&mut plate, HORIZON, sky::DUSK);
        sky::stars(&mut plate, HORIZON, sky::DUSK, 4.);
        sky::cloud(&mut plate, 385, 94, 2, sky::DUSK, false);
        sky::cloud(&mut plate, 295, 86, 1, sky::DUSK, false);
        sky::cloud(&mut plate, 135, 80, 0, sky::DUSK, false);
        sky::sun(&mut plate, 227, 49, 11);
        plate.rect(201, 56, 21, 2, WOOD_5);
        plate.rect(211, 60, 34, 1, WOOD_8);
        // Keep only the two shore silhouettes. The crane, citadel and skiff
        // are behind the type in this view and would fill its counters.
        let mut take = |left, right, top, bottom, dx, dy| {
            for y in top..bottom {
                for x in left..right {
                    let ink = wide.get(x + 100, y);
                    if y < HORIZON
                        && matches!(
                            ink & !GLOW,
                            INDIGO_6
                                | VIOLET_3
                                | VIOLET_5
                                | VIOLET_7
                                | PINK_4
                                | PINK_6
                                | PINK_7
                                | RED_8
                                | WOOD_5
                                | WOOD_8
                        )
                    {
                        continue;
                    }
                    plate.set(x + dx, y + dy, ink);
                    plate.light(x + dx, y + dy, wide.light_at(x + 100, y));
                }
            }
        };
        take(22, 64, 21, 83, inset, 0);
        take(71, 103, 67, 83, inset, 0);
        take(7, 119, 83, 115, inset, 0);
        take(418, 477, 24, 97, -13 - inset, 6);
        take(413, 476, 97, 113, -13 - inset, 6);
        let look = blocks::Look::default();
        for (x, y) in [
            (inset, 115),
            (103 + inset, 115),
            (392 - inset, 119),
            (456 - inset, 119),
        ] {
            blocks::build(&mut plate, &["ggg", " mc"], x, y, 8, &look);
        }
        Self {
            plate,
            frame: Frame::new(WIDTH, 214),
            lettering: letters::Word::new(social),
            inset,
            social,
            mood: harbour.mood(&input),
            screen: Screen::new(),
        }
    }

    fn paint(&mut self, time: f32) -> Image {
        let t = (time.rem_euclid(PERIOD) + 0.7).rem_euclid(PERIOD);
        let f = &mut self.frame;
        let inset = self.inset;
        f.clear(0);
        water::ocean(f, &self.plate, t, inset);
        water::lighthouse(f, t, inset);
        self.lettering.draw(f, t);
        water::boat(f, t, inset);
        let height = if self.social { 214 } else { HEIGHT as usize };
        let mut image = Image {
            width: WIDTH as usize,
            height,
            pixels: vec![[0; 4]; WIDTH as usize * height],
        };
        self.screen
            .show(f, &self.mood, image.pixels.as_flattened_mut());
        image
    }
}

fn card(source: &Image, size: (usize, usize)) -> Image {
    let mut image = enlarge(source, size, 3);
    let w = Font::Big.width(LINE);
    let mut sign = Frame::new(w, 10);
    sign.text(Font::Big, 0, 0, LINE, WHITE_2);
    let left = (image.width - w as usize * 4) / 2;
    let top = image.height - 86;
    for (shift, tone) in [(5, INDIGO_1), (0, WHITE_2)] {
        let [r, g, b] = RGB[tone as usize];
        for y in 0..40 {
            for x in 0..w as usize * 4 {
                if sign.get(x as i32 / 4, y as i32 / 4) != 0 {
                    image.pixels[(top + y + shift) * image.width + left + x + shift] =
                        [r, g, b, 255];
                }
            }
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_repeats_and_the_first_frame_is_opaque() {
        let mut poster = Poster::new(false);
        let still = poster.paint(0.);
        assert!(still.pixels.iter().all(|c| c[3] == 255));
        assert_eq!((still.width, still.height), (480, 200));
        assert!(still.pixels == poster.paint(PERIOD).pixels);
        assert!(still.pixels != poster.paint(PERIOD / 2.).pixels);
    }

    #[test]
    fn full_caption_fits_both_versions_with_space_to_spare() {
        let mut poster = Poster::new(true);
        let image = poster.paint(0.);
        for size in [(1280, 640), (1200, 630)] {
            let frame = card(&image, size);
            assert_eq!((frame.width, frame.height), size);
            assert!(Font::Big.width(LINE) as usize * 4 + 128 < size.0);
            assert!(frame.pixels.iter().all(|c| c[3] == 255));
        }
    }
}
