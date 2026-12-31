//! A client entity binds one texture. Pack just the referenced sprites in
//! digest order, keeping a separate copy when two cubes light the same texel
//! differently. Never trust a project's texture dimensions as a decode bound.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
};

use super::{AssetHash, BakeError, invalid};

const SIDE: u32 = 4096;

pub(super) struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

fn bad_png(_: impl std::fmt::Display) -> BakeError {
    invalid("/textures", "Could not read the Bedrock model texture")
}

fn too_big() -> BakeError {
    invalid(
        "/textures",
        "Bedrock model textures must fit a 4096 by 4096 pixel image",
    )
}

fn decoder(bytes: &[u8]) -> png::Decoder<Cursor<&[u8]>> {
    let mut options = png::DecodeOptions::default();
    options.set_ignore_text_chunk(true);
    options.set_ignore_iccp_chunk(true);
    options.set_ignore_adler32(false);
    let mut decoder = png::Decoder::new_with_options(Cursor::new(bytes), options);
    decoder.set_transformations(png::Transformations::ALPHA | png::Transformations::STRIP_16);
    decoder
}

impl Image {
    pub(super) fn decode(bytes: &[u8]) -> Result<Self, BakeError> {
        let mut reader = decoder(bytes).read_info().map_err(bad_png)?;
        let info = reader.info();
        if info.width > SIDE || info.height > SIDE {
            return Err(too_big());
        }
        if info.animation_control.is_some() {
            return Err(invalid("/textures", "Use a still PNG for a Bedrock model"));
        }
        let mut pixels = vec![0; reader.output_buffer_size().ok_or_else(too_big)?];
        let frame = reader.next_frame(&mut pixels).map_err(bad_png)?;
        reader.finish().map_err(bad_png)?;
        let pixels = match frame.color_type {
            png::ColorType::Rgba => pixels,
            png::ColorType::GrayscaleAlpha => pixels
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|&[gray, alpha]| [gray, gray, gray, alpha])
                .collect(),
            _ => return Err(bad_png("color")),
        };
        Ok(Self {
            width: frame.width,
            height: frame.height,
            pixels,
        })
    }

    pub(super) fn encode(&self) -> Result<Vec<u8>, BakeError> {
        let error = |_| invalid("/textures", "Could not write the Bedrock model texture");
        let mut bytes = vec![];
        let mut encoder = png::Encoder::new(&mut bytes, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().map_err(error)?;
        writer.write_image_data(&self.pixels).map_err(error)?;
        writer.finish().map_err(error)?;
        Ok(bytes)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Slot {
    pub offset: [u32; 2],
    pub size: [u32; 2],
}

type Sprite<'a> = (&'a AssetHash, u8);

pub(super) struct Atlas<'a> {
    pub slots: BTreeMap<Sprite<'a>, Slot>,
    pub image: Image,
    pub emissive: bool,
    pub cutout: bool,
}

// Shelves ordered by decreasing height. Pick the narrowest of equally
// compact layouts. The width used for fitting need not appear in the PNG.
fn layout(sizes: &[[u32; 2]], width: u32) -> Option<([u32; 2], Vec<Slot>)> {
    let [mut x, mut y, mut height, mut used] = [0; 4];
    let mut slots = Vec::with_capacity(sizes.len());
    for &[w, h] in sizes {
        if w > width {
            return None;
        }
        if x + w > width {
            x = 0;
            y = height;
        }
        slots.push(Slot {
            offset: [x, y],
            size: [w, h],
        });
        x += w;
        used = used.max(x);
        height = height.max(y + h);
        if height > SIDE {
            return None;
        }
    }
    Some(([used.max(1), height.max(1)], slots))
}

impl<'a> Atlas<'a> {
    pub(super) fn pack(
        sprites: BTreeSet<Sprite<'a>>,
        sources: &BTreeMap<AssetHash, Vec<u8>>,
    ) -> Result<Self, BakeError> {
        let mut rectangles = Vec::with_capacity(sprites.len());
        let mut emissive = false;
        for (hash, light) in sprites {
            let bytes = sources.get(hash).ok_or_else(|| BakeError::MissingTexture {
                path: "/textures".to_owned(),
            })?;
            let mut reader = decoder(bytes);
            let info = reader.read_header_info().map_err(bad_png)?;
            if info.width > SIDE || info.height > SIDE {
                return Err(too_big());
            }
            rectangles.push(((hash, light), [info.width, info.height], bytes));
            emissive |= light != 0;
        }
        rectangles.sort_by_key(|(_, [w, h], _)| std::cmp::Reverse((*h, *w)));
        let sizes: Vec<_> = rectangles.iter().map(|(_, size, _)| *size).collect();
        let ([width, height], layout) = (0..=SIDE.ilog2())
            .filter_map(|i| layout(&sizes, 1 << i))
            .min_by_key(|([w, h], _)| (w * h, *w))
            .ok_or_else(too_big)?;
        let mut image = Image {
            width,
            height,
            pixels: vec![0; (width * height * 4) as usize],
        };
        let mut slots = BTreeMap::new();
        let mut cutout = false;
        for ((key, _, bytes), slot) in rectangles.into_iter().zip(layout) {
            let sprite = Image::decode(bytes)?;
            let [x, y] = slot.offset;
            for (row, data) in sprite
                .pixels
                .chunks_exact(sprite.width as usize * 4)
                .enumerate()
            {
                let start = ((y as usize + row) * width as usize + x as usize) * 4;
                let dst = &mut image.pixels[start..start + data.len()];
                dst.copy_from_slice(data);
                if emissive {
                    // entity_emissive_alpha reserves alpha zero for holes.
                    // Decreasing nonzero alpha raises the minimum brightness.
                    for alpha in dst.iter_mut().skip(3).step_by(4) {
                        cutout |= !matches!(*alpha, 0 | 255);
                        *alpha = if *alpha < 128 {
                            0
                        } else {
                            255 - (u16::from(key.1) * 254 / 15) as u8
                        };
                    }
                }
            }
            slots.insert(key, slot);
        }
        Ok(Self {
            slots,
            image,
            emissive,
            cutout,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_oversized_sprites_and_overfull_atlases_before_allocating_pixels() {
        assert!(layout(&[[SIDE + 1, 1]], SIDE).is_none());
        assert!(layout(&[[SIDE, SIDE], [1, 1]], SIDE).is_none());
        assert_eq!(
            layout(&[[2048, 4096], [2048, 4096]], SIDE).map(|(size, _)| size),
            Some([SIDE, SIDE])
        );
    }
}
