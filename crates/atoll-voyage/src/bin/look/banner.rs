//! Native README and social wordmarks. See design/banner.md for export steps.
#[cfg(test)]
mod assets;
mod letters;

use super::{Image, Result, args::Options, contact::Sheet, picture, write};
use std::path::Path;

const PERIOD: f32 = 6.4;
const BLACK: [u8; 4] = [0, 0, 0, 255];
const WHITE: [u8; 4] = [250, 250, 250, 255];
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
    scale: usize,
    left: usize,
    top: usize,
}

impl Poster {
    fn new((width, height): (usize, usize)) -> Result<Self> {
        let mut ground = Image {
            width,
            height,
            pixels: vec![BLACK; width * height],
        };
        let banner = (width, height) == BANNER;
        let (scale, rows, em, gap) = if banner {
            (3, letters::HEIGHT - 10, 50, 32)
        } else {
            (4, letters::HEIGHT, 70, 47)
        };
        let span = letters::WIDTH * scale;
        let left = (width - span) / 2;
        // Jersey 10 has 1,400 units per em and 75 units per native cell.
        let mask = picture::read(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/banner-slogan.png"),
        )?;
        if (mask.width, mask.height) != (279, 12) {
            return Err("expected the 279x12 Jersey 10 slogan".into());
        }
        let line_height = (em * mask.height * 75 + 700) / 1400;
        let top = (height - rows * scale - gap - line_height) / 2;
        let line = height - top - line_height;
        let columns = slogan_columns(&mask, span)?;
        for y in 0..line_height {
            let v = (2 * y + 1) * mask.height / (2 * line_height);
            for (x, &u) in columns.iter().enumerate() {
                if mask.pixels[v * mask.width + u][0] == 0 {
                    ground.pixels[(line + y) * width + left + x] = WHITE;
                }
            }
        }
        Ok(Self {
            ground,
            word: letters::Word::new(),
            scale,
            left,
            top,
        })
    }

    fn paint(&self, time: f32) -> Image {
        let mut image = Image {
            width: self.ground.width,
            height: self.ground.height,
            pixels: self.ground.pixels.clone(),
        };
        let scale = self.scale;
        self.word.draw(time.rem_euclid(PERIOD), |x, y, colour| {
            // Five rows of grass sit above ten eight-row courses. Omit the
            // fourth row of each course on the README, preserving the joints.
            let y = if scale == 3 {
                let body = y.saturating_sub(5).min(80);
                if body % 8 == 3 {
                    return;
                }
                y - (body + 4) / 8
            } else {
                y
            };
            for row in 0..scale {
                let at = (self.top + y * scale + row) * image.width + self.left + x * scale;
                image.pixels[at..at + scale].fill(colour);
            }
        });
        image
    }
}

// Snap each glyph separately so repeated letters have identical stems and
// counters. Absorb the remaining width in the four word spaces.
fn slogan_columns(mask: &Image, span: usize) -> Result<Vec<usize>> {
    let blank = |x: usize| (0..mask.height).all(|y| mask.pixels[y * mask.width + x][0] != 0);
    let source: Vec<_> = (0..mask.width).collect();
    let mut columns = Vec::with_capacity(span);
    let mut spaces = Vec::new();
    for run in source.chunk_by(|&a, &b| blank(a) == blank(b)) {
        if run.len() > 1 && blank(run[0]) {
            spaces.push((columns.len(), run[0]));
            continue;
        }
        // Bias half-pixel advances down slightly to leave air between words.
        let width = (run.len() * span + mask.width / 3) / mask.width;
        columns.extend((0..width).map(|x| run[(2 * x + 1) * run.len() / (2 * width)]));
    }
    if spaces.len() != 4 || columns.len() >= span {
        return Err("expected a five-word slogan that fits the wordmark".into());
    }
    let slack = span - columns.len();
    for (i, (at, space)) in spaces.into_iter().enumerate().rev() {
        columns.splice(at..at, std::iter::repeat_n(space, (slack + i) / 4));
    }
    Ok(columns)
}
