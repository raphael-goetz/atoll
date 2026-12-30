//! One authenticated, report-scoped ATMA sprite set. Archive paths in tile
//! metadata never become requests. A missing sprite falls back to its swatch.

use std::{cmp::Reverse, collections::BTreeMap};

use crate::tile::parse_digest;

/// Largest accepted encoded response, including the header and sprite IDs.
pub const MAX_BYTES: usize = 5 << 20;
const MAX_TEXELS: usize = 1024 * 1024;
const MAX_SPRITES: usize = 4096;
const MAX_EDGE: usize = 128;

/// A failed atlas read never returns partially verified sprites.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AtlasError {
    /// Digest was malformed or did not match the response body.
    #[error("The map textures failed their integrity check.")]
    Digest,
    /// Invalid framing, lengths, dimensions, duplicate ID or resource budget.
    #[error("The map textures are invalid or use an unsupported format.")]
    Format,
}

use AtlasError::Format;

struct Slot {
    rect: [u16; 4],
    first: usize,
}

/// One shared GPU image and compact CPU alpha samples retained for picking.
/// Uploading it releases the temporary color and mip data on the CPU.
pub struct Atlas {
    pub(crate) size: [usize; 2],
    pub(crate) pixels: Vec<u8>,
    slots: BTreeMap<String, Slot>,
    alpha: Vec<u8>,
}

struct Sprite<'a> {
    id: &'a str,
    data: &'a [u8],
    size: [usize; 2],
    origin: [usize; 2],
}

impl Sprite<'_> {
    // Pack with the longer edge vertical. Every reduced level then fits
    // beside the base image, even for very wide or tall rectangular sprites.
    fn oriented(&self) -> [usize; 2] {
        let [w, h] = self.size;
        [w.min(h), w.max(h)]
    }

    fn extent(&self) -> [usize; 2] {
        let [w, h] = self.oriented();
        [w + if h > 1 { (w / 2).max(1) } else { 0 }, h]
    }
}

fn read<'a>(bytes: &mut &'a [u8], count: usize) -> Result<&'a [u8], AtlasError> {
    let (value, rest) = bytes.split_at_checked(count).ok_or(Format)?;
    *bytes = rest;
    Ok(value)
}

fn number(bytes: &mut &[u8]) -> Result<usize, AtlasError> {
    let (value, rest) = bytes.split_first_chunk().ok_or(Format)?;
    *bytes = rest;
    Ok(usize::from(u16::from_le_bytes(*value)))
}

impl Atlas {
    /// Verify the expected report digest, then parse only the limited ATMA
    /// v1 format. No input-sized allocation occurs before checking the limits.
    pub fn decode(digest: &str, data: &[u8]) -> Result<Self, AtlasError> {
        if data.len() > MAX_BYTES {
            return Err(Format);
        }
        if parse_digest(digest).map_err(|_| AtlasError::Digest)? != blake3::hash(data) {
            return Err(AtlasError::Digest);
        }
        let mut bytes = data.strip_prefix(b"ATMA").ok_or(Format)?;
        if number(&mut bytes)? != 1 {
            return Err(Format);
        }
        let count = number(&mut bytes)?;
        if count > MAX_SPRITES {
            return Err(Format);
        }
        let mut sprites = Vec::with_capacity(count);
        let mut texels = 0;
        for _ in 0..count {
            let id = str::from_utf8(read(&mut bytes, 64)?).map_err(|_| Format)?;
            parse_digest(id).map_err(|_| Format)?;
            let size = [number(&mut bytes)?, number(&mut bytes)?];
            if !size.iter().all(|n| (1..=MAX_EDGE).contains(n)) {
                return Err(Format);
            }
            let area = size[0] * size[1];
            texels += area;
            if texels > MAX_TEXELS {
                return Err(Format);
            }
            sprites.push(Sprite {
                id,
                data: read(&mut bytes, area * 4)?,
                size,
                origin: [0; 2],
            });
        }
        if !bytes.is_empty() {
            return Err(Format);
        }
        let [width, height] = layout(&mut sprites)?;
        let mut atlas = Self {
            size: [width, height],
            pixels: vec![0; width * height * 4],
            slots: BTreeMap::new(),
            alpha: Vec::with_capacity(texels),
        };
        for sprite in sprites {
            let [x, y] = sprite.origin;
            let [w, h] = sprite.size;
            let slot = Slot {
                rect: [x as u16, y as u16, w as u16, h as u16],
                first: atlas.alpha.len(),
            };
            if atlas.slots.insert(sprite.id.to_owned(), slot).is_some() {
                return Err(Format);
            }
            atlas.write(sprite);
        }
        Ok(atlas)
    }

    /// Retained GPU and CPU cost including index nodes and the largest
    /// temporary tile-to-atlas rectangle table used during mesh upload.
    pub fn bytes(&self) -> usize {
        self.size[0] * self.size[1] * 4
            + self.pixels.capacity()
            + self.alpha.capacity()
            + self.slots.len() * 256
            + MAX_SPRITES * size_of::<[u16; 4]>()
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn rect(&self, id: &str) -> Option<[u16; 4]> {
        self.slots.get(id).map(|s| s.rect)
    }

    pub(crate) fn alpha(&self, id: &str, uv: [f64; 2]) -> Option<u8> {
        let slot = self.slots.get(id)?;
        let [_, _, width, height] = slot.rect.map(usize::from);
        let sample = |u: f64, n: usize| ((u.rem_euclid(1.) * n as f64) as usize).min(n - 1);
        let idx = sample(uv[1], height) * width + sample(uv[0], width);
        self.alpha.get(slot.first + idx).copied()
    }

    fn write(&mut self, sprite: Sprite<'_>) {
        let [x, y] = sprite.origin;
        let [width, height] = sprite.size;
        let stride = self.size[0];
        let index = |i, j| ((y + j) * stride + x + i) * 4;
        // Filter premultiplied colors to avoid dark halos around leaves.
        // Keep only the original alpha on the CPU after the GPU upload.
        for (i, texel) in sprite.data.as_chunks::<4>().0.iter().enumerate() {
            let (mut u, mut v) = (i % width, i / width);
            if width > height {
                std::mem::swap(&mut u, &mut v);
            }
            let start = index(u, v);
            let dst = &mut self.pixels[start..start + 4];
            self.alpha.push(texel[3]);
            for c in 0..3 {
                dst[c] = ((u16::from(texel[c]) * u16::from(texel[3]) + 127) / 255) as u8;
            }
            dst[3] = texel[3];
        }
        let [w, h] = sprite.oriented();
        let [mut prev_x, mut prev_y] = [0, 0];
        let [mut pw, mut ph] = [w, h];
        while ph > 1 {
            let [nw, nh] = [(pw / 2).max(1), ph / 2];
            // Same address calculation as the shader. Rounding down on odd
            // heights may leave an unused row between adjacent mip levels.
            let row = h - ph;
            for j in 0..nh {
                for i in 0..nw {
                    let mut sum = [0_u16; 4];
                    let mut count = 0;
                    for v in j * ph / nh..(j + 1) * ph / nh {
                        for u in i * pw / nw..(i + 1) * pw / nw {
                            let src = index(prev_x + u, prev_y + v);
                            for (c, value) in sum.iter_mut().enumerate() {
                                *value += u16::from(self.pixels[src + c]);
                            }
                            count += 1;
                        }
                    }
                    let dst = index(w + i, row + j);
                    let color = sum.map(|v| ((v + count / 2) / count) as u8);
                    self.pixels[dst..dst + 4].copy_from_slice(&color);
                }
            }
            [prev_x, prev_y] = [w, row];
            [pw, ph] = [nw, nh];
        }
    }
}

// Largest shelves first. A slot is at most 192 pixels wide and all slots
// together cover at most twice the accepted texel count. Every full shelf
// uses more than width - 192 pixels. Stay within WebGL2's guaranteed size.
fn layout(sprites: &mut [Sprite<'_>]) -> Result<[usize; 2], AtlasError> {
    sprites.sort_unstable_by_key(|s| Reverse(s.extent()[1]));
    let area: usize = sprites
        .iter()
        .map(|s| s.extent().into_iter().product::<usize>())
        .sum();
    let mut width = 256;
    while width * width < area {
        width *= 2;
    }
    let [mut x, mut y] = [0, 0];
    let [mut right, mut bottom] = [1, 1];
    for sprite in sprites {
        let [w, h] = sprite.extent();
        if x + w > width {
            x = 0;
            y = bottom;
        }
        sprite.origin = [x, y];
        x += w;
        right = right.max(x);
        bottom = bottom.max(y + h);
    }
    if right > 2048 || bottom > 2048 {
        return Err(Format);
    }
    Ok([right, bottom])
}

#[cfg(test)]
pub(crate) mod tests;
