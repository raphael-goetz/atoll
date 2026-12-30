//! Orthographic map cards share the camera's material resolver, shading,
//! depth tests and cutouts. A checkpoint keeps both depth layers, so a later
//! tile can add terrain behind a glass pane in an earlier tile.

use super::{
    Detail, Error, Frame, Instant, Pixel, Point, Projection, Resources, Result, Sprite, Vector,
    dot, encode_png,
};

const SIDE: usize = 512;
const HEADER: &[u8] = b"ATC1";
// An occupancy bit per depth layer, then at most one f32 + RGB and one
// f32 + RGBA per sample. No float quantization between worker leases.
const MIN_BYTES: usize = HEADER.len() + 2 * SIDE * SIDE / 4;
const MAX_BYTES: usize = MIN_BYTES + 2 * SIDE * SIDE * (7 + 8);
const _: () = assert!(MAX_BYTES <= 8 << 20);

// Count projected bounding-box samples per view and per tile, so replaying
// a checkpoint on a slower worker cannot change the workload limit.
const TILE_WORK: u64 = 64 << 20;

pub(crate) struct Cards([Frame; 2]);

impl Cards {
    pub(crate) fn new(low: [f64; 3], high: [f64; 3]) -> Self {
        // Right, up and toward the eye. North is -Z in the overhead view.
        let overhead = [[1., 0., 0.], [0., 0., -1.], [0., 1., 0.]];
        let x = std::f32::consts::FRAC_1_SQRT_2;
        let y = 6_f32.sqrt().recip();
        let isometric = [[x, 0., -x], [-y, 2. * y, -y], [3_f32.sqrt().recip(); 3]];
        Self([overhead, isometric].map(|axes| Frame::card(low, high, axes)))
    }

    pub(crate) fn draw(&mut self, detail: &Detail, resources: &mut Resources) -> Result<()> {
        for frame in &mut self.0 {
            frame.work_left = TILE_WORK;
        }
        Frame::draw_views(&mut self.0, detail, resources)
    }

    pub(crate) fn png(self) -> Result<[Vec<u8>; 2]> {
        let [overhead, isometric] = self.0;
        Ok([overhead.transparent_png()?, isometric.transparent_png()?])
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(MAX_BYTES);
        bytes.extend(HEADER);
        for frame in &self.0 {
            for group in frame.pixels.as_chunks::<8>().0 {
                let masks = bytes.len();
                bytes.extend([0, 0]);
                for (i, p) in group.iter().enumerate() {
                    if p.depth > 0. {
                        bytes[masks] |= 1 << i;
                        bytes.extend(p.depth.to_le_bytes());
                        bytes.extend(p.rgb);
                    }
                    if p.sheet > 0. {
                        bytes[masks + 1] |= 1 << i;
                        bytes.extend(p.sheet.to_le_bytes());
                        bytes.extend(p.rgba);
                    }
                }
            }
        }
        bytes
    }

    pub(crate) fn decode(low: [f64; 3], high: [f64; 3], data: &[u8]) -> Result<Self> {
        if !(MIN_BYTES..=MAX_BYTES).contains(&data.len()) {
            return Err(Error::Format);
        }
        let mut bytes = data.strip_prefix(HEADER).ok_or(Error::Format)?;
        let mut cards = Self::new(low, high);
        for frame in &mut cards.0 {
            for group in frame.pixels.as_chunks_mut::<8>().0 {
                let [solid, sheet] = take::<2>(&mut bytes)?;
                for (i, p) in group.iter_mut().enumerate() {
                    if solid & (1 << i) != 0 {
                        p.depth = depth(&mut bytes)?;
                        p.rgb = take(&mut bytes)?;
                    }
                    if sheet & (1 << i) != 0 {
                        p.sheet = depth(&mut bytes)?;
                        p.rgba = take(&mut bytes)?;
                        if matches!(p.rgba[3], 0 | 255) {
                            return Err(Error::Format);
                        }
                    }
                }
            }
        }
        if !bytes.is_empty() {
            return Err(Error::Format);
        }
        Ok(cards)
    }
}

fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N]> {
    let (value, rest) = bytes.split_first_chunk().ok_or(Error::Format)?;
    *bytes = rest;
    Ok(*value)
}

fn depth(bytes: &mut &[u8]) -> Result<f32> {
    let value = f32::from_le_bytes(take(bytes)?);
    if value.is_finite() && value > 0. {
        Ok(value)
    } else {
        Err(Error::Format)
    }
}

impl Frame {
    fn card(low: [f64; 3], high: [f64; 3], axes: [Vector; 3]) -> Self {
        let eye = std::array::from_fn(|i| (low[i] + high[i]) * 0.5);
        let extent = std::array::from_fn(|i| (high[i] - low[i]) as f32);
        let [width, height, depth] = axes.map(|axis| dot(axis.map(f32::abs), extent));
        // Reserve a small border. Positive depth always wins against empty
        // samples, including faces on the far edge of the occupied bounds.
        let depth_bias = depth * 0.5 + (depth * 1e-6).max(1.);
        Self {
            eye,
            axes,
            focal: (SIDE - 16) as f32 / width.max(height).max(1e-6),
            projection: Projection::Orthographic { depth_bias },
            width: SIDE,
            height: SIDE,
            scale: 1,
            night: false,
            pixels: vec![Pixel::default(); SIDE * SIDE],
            start: Instant::now(),
            work_left: TILE_WORK,
        }
    }

    pub(super) fn orthographic(
        &mut self,
        points: [Point; 4],
        sprite: &Sprite<'_>,
        pass: usize,
        depth_bias: f32,
    ) -> Result<()> {
        let center = SIDE as f32 * 0.5;
        let [a, b, c, d] = points.map(|mut p| {
            let [x, y, z] = p.xyz;
            p.xyz = [
                center + x * self.focal,
                center - y * self.focal,
                depth_bias + z,
            ];
            p
        });
        self.triangle::<false>([a, b, c], sprite, pass)?;
        self.triangle::<false>([a, c, d], sprite, pass)
    }

    fn transparent_png(self) -> Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(SIDE * SIDE * 4);
        for p in self.pixels {
            if p.depth > 0. {
                bytes.extend(p.resolve([0; 3]));
                bytes.push(255);
            } else {
                // In front of a hole, retain the sheet's straight alpha.
                // Untouched samples default to transparent black.
                bytes.extend(p.rgba);
            }
        }
        encode_png(SIDE, SIDE, png::ColorType::Rgba, &bytes)
    }
}

#[cfg(test)]
mod tests;
