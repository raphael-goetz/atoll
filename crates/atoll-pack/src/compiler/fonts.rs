//! Lower active glyphs in name order. Each Java bitmap provider has one
//! cell. Its visible width ends at the last column with nonzero alpha.

use std::{collections::BTreeMap, io::Cursor};

use atoll_content::{
    AssetRef, ContentId, Definition, Entry, Font, Glyph, HudRegistry, Key, SCENE_FADE_FONT,
    SCENE_FADE_GLYPH, SPACE_FONT, Track, bitmap_advance, shifted_font, space_advances,
};
use atoll_store::BlobId;
use serde_json::json;

use super::{
    Diagnostic, DiagnosticCode, PackManifest, escape,
    render::{Renderer, file, location},
};
use crate::assets::TexturePurpose;

// Java's FontTexture places each complete source cell in a 256×256 atlas.
const ATLAS: u32 = 256;

// The two pinned clients' default/uniform providers and their transitive
// dependencies. Other fonts in the same directories remain available.
pub(super) fn vanilla_font(path: &str) -> bool {
    matches!(
        path,
        "assets/minecraft/font/default.json"
            | "assets/minecraft/font/uniform.json"
            | "assets/minecraft/font/include/default.json"
            | "assets/minecraft/font/include/space.json"
            | "assets/minecraft/font/include/unifont.json"
            | "assets/minecraft/font/unifont.zip"
            | "assets/minecraft/font/unifont_jp.zip"
            | "assets/minecraft/textures/font/ascii.png"
            | "assets/minecraft/textures/font/accented.png"
            | "assets/minecraft/textures/font/nonlatin_european.png"
    )
}

#[derive(Clone, Copy)]
pub(super) struct Bitmap {
    hash: BlobId,
    ink: u32,
    height: u32,
}

impl PackManifest {
    // A runtime can load the private registry without opening the ZIPs again.
    // Require base resources for every measured definition in that projection.
    pub(super) fn valid_fonts(&self, hud: &HudRegistry) -> bool {
        let owns_font = |key: &str| self.files.contains_key(&file(key, "font", ".json"));
        if !owns_font(SPACE_FONT) && (hud.fonts().next().is_some() || hud.huds().next().is_some()) {
            return false;
        }
        for font in hud.fonts() {
            if !owns_font(font.key.as_str()) {
                return false;
            }
            for metrics in font.glyphs.values() {
                if let Glyph::Bitmap { source, .. } = &metrics.glyph {
                    let name = file(
                        &location(&source.path, "textures/", ".png"),
                        "textures",
                        ".png",
                    );
                    if self
                        .files
                        .get(&name)
                        .is_none_or(|value| value.blake3.to_string() != source.hash.to_string())
                    {
                        return false;
                    }
                }
            }
        }
        hud.huds()
            .flat_map(|entry| entry.hud.glyph_offsets())
            .all(|(glyph, y, _)| {
                y == 0
                    || !self
                        .glyph_advances
                        .get(&glyph.font)
                        .is_some_and(|metrics| metrics.contains_key(&glyph.glyph))
                    || owns_font(&shifted_font(glyph.font, y))
            })
    }
}

// The asset pipeline has already checked dimensions, stream length, palette,
// bit depth and expansion limits. Expand tRNS and deinterlace before measuring.
fn decode(bytes: &[u8], path: &str) -> Result<(png::OutputInfo, Vec<u8>), Diagnostic> {
    let bad = || {
        Diagnostic::error(
            DiagnosticCode::InvalidAsset,
            path,
            "Cannot decode glyph pixels",
        )
    };
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::ALPHA | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|_| bad())?;
    if reader.info().width > ATLAS || reader.info().height > ATLAS {
        return Err(too_large(path));
    }
    let mut pixels = vec![0; reader.output_buffer_size().ok_or_else(bad)?];
    let frame = reader.next_frame(&mut pixels).map_err(|_| bad())?;
    Ok((frame, pixels))
}

fn too_large(path: &str) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::LimitExceeded,
        path,
        "Bitmap including vertical padding must fit the 256 by 256 font atlas",
    )
}

fn measure(bytes: &[u8], path: &str) -> Result<Bitmap, Diagnostic> {
    let (frame, pixels) = decode(bytes, path)?;
    let stride = frame.color_type.samples();
    let ink = pixels
        .chunks_exact(frame.line_size)
        .filter_map(|row| {
            row.chunks_exact(stride)
                .rposition(|pixel| pixel[stride - 1] != 0)
        })
        .max()
        .map_or(0, |x| x as u32 + 1);
    Ok(Bitmap {
        hash: BlobId::digest(bytes),
        ink,
        height: frame.height,
    })
}

impl Renderer<'_> {
    fn bitmap(&mut self, source: &AssetRef, path: &str) -> Result<(String, Bitmap), Diagnostic> {
        let resource = location(&source.path, "textures/", ".png");
        let name = file(&resource, "textures", ".png");
        if let Some(bitmap) = self.font_textures.get(&name)
            && bitmap.hash.to_string() == source.hash.to_string()
        {
            return Ok((resource, *bitmap));
        }
        self.texture(source, path, TexturePurpose::General)?;
        let bitmap = measure(&self.files[&name], path)?;
        self.font_textures.insert(name, bitmap);
        Ok((resource, bitmap))
    }

    pub(super) fn font(
        &mut self,
        id: ContentId,
        key: &Key,
        font: &Font,
        path: &str,
    ) -> Result<(), Diagnostic> {
        let mut providers = Vec::new();
        let mut spaces = BTreeMap::new();
        for (name, glyph) in &font.glyphs {
            let ch = self.plan.allocations.glyphs[&id][name];
            match glyph {
                Glyph::Bitmap {
                    source,
                    ascent,
                    height,
                    ..
                } => {
                    let pointer = format!("{path}/glyphs/{}/source", escape(name));
                    let (resource, bitmap) = self.bitmap(source, &pointer)?;
                    let advance =
                        bitmap_advance(bitmap.ink, bitmap.height, *height).map_err(|err| {
                            Diagnostic::error(
                                DiagnosticCode::InvalidAsset,
                                &pointer,
                                err.to_string(),
                            )
                        })?;
                    self.glyph_advances
                        .entry(id)
                        .or_default()
                        .insert(name.clone(), advance);
                    providers.push(json!({"type":"bitmap", "file":format!("{resource}.png"),
                        "height":height, "ascent":ascent, "chars":[ch]}));
                }
                Glyph::Space { advance } => {
                    spaces.insert(ch, *advance);
                }
            }
        }
        if !spaces.is_empty() {
            providers.push(json!({"type":"space","advances":spaces}));
        }
        self.json(
            file(key.as_str(), "font", ".json"),
            &json!({"providers":providers}),
            path,
        )
    }

    pub(super) fn hud_fonts(
        &mut self,
        entries: &BTreeMap<ContentId, (usize, &Entry)>,
    ) -> Result<(), Diagnostic> {
        if entries.values().any(|(_, entry)| {
            matches!(&entry.definition, Definition::Scene(scene)
                if scene.tracks.iter().any(|track| matches!(track, Track::Fade { .. })))
        }) {
            self.fade_font()?;
        }
        let mut shifts = BTreeMap::<_, BTreeMap<_, _>>::new();
        let mut needs_space = false;
        for (index, entry) in entries.values() {
            needs_space |= matches!(entry.definition, Definition::Font(_) | Definition::Hud(_));
            if let Definition::Hud(hud) = &entry.definition {
                for (glyph, y, field) in hud.glyph_offsets() {
                    if y != 0 {
                        shifts.entry((glyph.font, y)).or_default().insert(
                            glyph.glyph.as_str(),
                            format!("/entries/{index}/definition/data{field}"),
                        );
                    }
                }
            }
        }
        if needs_space {
            self.json(
                file(SPACE_FONT, "font", ".json"),
                &json!({"providers":[{"type":"space", "advances":space_advances()}]}),
                "/entries",
            )?;
        }
        for ((id, y), names) in shifts {
            let mut providers = Vec::new();
            for (name, path) in names {
                // All dependencies and glyph names were checked during planning.
                let Definition::Font(font) = &entries[&id].1.definition else {
                    continue;
                };
                let Glyph::Bitmap {
                    source,
                    ascent,
                    height,
                    ..
                } = &font.glyphs[name]
                else {
                    continue;
                };
                let ascent = i32::from(*ascent) - i32::from(y);
                let height = u32::from(*height);
                let (resource, height) = if ascent > height as i32 {
                    let factor = (ascent as u32).div_ceil(height);
                    (self.padded(source, factor, &path)?, height * factor)
                } else {
                    (location(&source.path, "textures/", ".png"), height)
                };
                let ch = self.plan.allocations.glyphs[&id][name];
                providers.push(json!({"type":"bitmap","file":format!("{resource}.png"),
                    "height":height, "ascent":ascent, "chars":[ch]}));
            }
            if !providers.is_empty() {
                self.json(
                    file(&shifted_font(id, y), "font", ".json"),
                    &json!({"providers":providers}),
                    "/entries",
                )?;
            }
        }
        Ok(())
    }

    // The pinned client draws titles at 4x scale. One opaque pixel enlarged
    // by the bitmap provider covers up to 8192 GUI pixels without shaders.
    fn fade_font(&mut self) -> Result<(), Diagnostic> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().map_err(super::archive::packaging)?;
        writer
            .write_image_data(&[0, 0, 0, 255])
            .map_err(super::archive::packaging)?;
        writer.finish().map_err(super::archive::packaging)?;
        let name = file(SCENE_FADE_FONT, "textures", ".png");
        let bitmap = measure(&bytes, "/entries")?;
        self.put(name.clone(), bytes, "/entries")?;
        self.font_textures.insert(name, bitmap);
        self.json(
            file(SCENE_FADE_FONT, "font", ".json"),
            &json!({"providers":[{"type":"bitmap","file":format!("{SCENE_FADE_FONT}.png"),
                "chars":[SCENE_FADE_GLYPH], "height":2048, "ascent":1024}]}),
            "/entries",
        )
    }

    // Java rejects ascent > height. Pad below the image by whole cells, scaling
    // both heights by the same factor to keep all advances and visible pixels.
    fn padded(&mut self, source: &AssetRef, factor: u32, path: &str) -> Result<String, Diagnostic> {
        let resource = format!("atoll:font/padded/{}_{}", source.hash, factor);
        let name = file(&resource, "textures", ".png");
        let original = file(
            &location(&source.path, "textures/", ".png"),
            "textures",
            ".png",
        );
        let bitmap = self.font_textures[&original];
        let height = bitmap.height * factor;
        if height > ATLAS {
            return Err(too_large(path));
        }
        let (frame, mut pixels) = decode(&self.files[&original], path)?;
        pixels.resize(frame.line_size * height as usize, 0);
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, frame.width, height);
        encoder.set_color(frame.color_type);
        let mut writer = encoder.write_header().map_err(super::archive::packaging)?;
        writer
            .write_image_data(&pixels)
            .map_err(super::archive::packaging)?;
        writer.finish().map_err(super::archive::packaging)?;
        let hash = BlobId::digest(&bytes);
        self.put(name.clone(), bytes, path)?;
        self.font_textures.insert(
            name,
            Bitmap {
                hash,
                height,
                ..bitmap
            },
        );
        Ok(resource)
    }
}
