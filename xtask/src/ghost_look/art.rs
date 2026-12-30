//! Pixel coordinates have their origin at the top left. All colours are sRGB.
use anyhow::Result;

pub(super) type Ink = [u8; 4];
pub(super) const fn rgb(c: u32) -> Ink {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]
}

pub(super) const BONE: Ink = rgb(0xede6cb);
pub(super) const PATINA: Ink = rgb(0x50ac98);
pub(super) const CANDLE: Ink = rgb(0xffc15e);

pub(super) fn mix(a: Ink, b: Ink, weight: f64) -> Ink {
    std::array::from_fn(|i| {
        let v = f64::from(a[i]);
        (v + (f64::from(b[i]) - v) * weight.clamp(0., 1.)).round() as u8
    })
}

// One character per texel. Dots are cuts through the material. The other
// characters are hexadecimal palette indices, darkest to lightest per ramp.
pub(super) type Rows = [&'static [u8; 16]; 16];

pub(super) struct Tile {
    pub(super) name: &'static str,
    pub(super) palette: &'static [u32],
    pub(super) rows: Rows,
}

impl Tile {
    pub(super) fn pixel(&self, x: i32, y: i32) -> Ink {
        let index = match self.rows[y as usize][x as usize] {
            b'.' => return [0; 4],
            c @ b'0'..=b'9' => c - b'0',
            c => c - b'A' + 10,
        };
        rgb(self.palette[usize::from(index)])
    }

    pub(super) fn image(&self) -> Image {
        Image::draw(16, 16, |x, y| self.pixel(x, y))
    }
}

pub(super) struct Image {
    pub(super) w: i32,
    pub(super) h: i32,
    pixels: Vec<Ink>,
}

impl Image {
    pub(super) fn draw(w: i32, h: i32, mut pixel: impl FnMut(i32, i32) -> Ink) -> Self {
        let mut pixels = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                pixels.push(pixel(x, y));
            }
        }
        Self { w, h, pixels }
    }

    pub(super) fn at(&self, x: i32, y: i32) -> Ink {
        if (0..self.w).contains(&x) && (0..self.h).contains(&y) {
            self.pixels[(y * self.w + x) as usize]
        } else {
            [0; 4]
        }
    }

    pub(super) fn set(&mut self, x: i32, y: i32, ink: Ink) {
        if (0..self.w).contains(&x) && (0..self.h).contains(&y) {
            self.pixels[(y * self.w + x) as usize] = ink;
        }
    }

    pub(super) fn png(&self) -> Result<Vec<u8>> {
        let mut bytes = vec![];
        let mut encoder = png::Encoder::new(&mut bytes, self.w as u32, self.h as u32);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(self.pixels.as_flattened())?;
        writer.finish()?;
        Ok(bytes)
    }
}
