use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::{Hud, HudPart};
use crate::{
    ContentId, ContentSet, Definition, Entry, Font, Glyph, GlyphRef, Key, SCHEMA_VERSION, Severity,
    rich_text::Template,
};

/// Signed cursor movements live in a separate font from authored images.
pub const SPACE_FONT: &str = "atoll:space";

/// Active bitmap advances by permanent font ID and local name. Authored
/// space providers already carry their own exact advances.
pub type GlyphAdvances = BTreeMap<ContentId, BTreeMap<String, i32>>;

/// Match the Java bitmap provider's single-precision scale and nearest
/// integer rounding. `ink_width` includes transparent columns on the left,
/// ending just past the last nonzero alpha. A blank image advances one.
pub fn bitmap_advance(ink_width: u32, image_height: u32, height: u16) -> Result<i32, HudError> {
    if height == 0 || !(1..=256).contains(&image_height) || ink_width > 256 {
        return Err(HudError::Metrics);
    }
    let scale = f32::from(height) / image_height as f32;
    Ok((f64::from(ink_width as f32 * scale) + 0.5) as i32 + 1)
}

/// Client resource for a bitmap whose baseline is shifted down by `y`.
pub fn shifted_font(font: ContentId, y: i16) -> String {
    format!("atoll:shift/{font}/{y}").to_ascii_lowercase()
}

// Each pair represents one power of two in half-pixels, from 0.5 to 8192 px.
// The same mapping drives both the resource pack and cursor serialization.
pub(super) fn spacing() -> impl Iterator<Item = (i32, char, char)> {
    ('\u{e000}'..='\u{e00e}')
        .zip('\u{e010}'..='\u{e01e}')
        .enumerate()
        .map(|(bit, (positive, negative))| (1 << bit, positive, negative))
}

/// Signed advances for the shared Java space provider, in pixels.
pub fn space_advances() -> BTreeMap<char, f32> {
    spacing()
        .flat_map(|(step, positive, negative)| {
            let pixels = step as f32 / 2.0;
            [(positive, pixels), (negative, -pixels)]
        })
        .collect()
}

/// Safe, data-free diagnostics suitable for a per-viewer preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HudError {
    /// Invalid release input.
    #[error("The HUD or its content dependencies failed validation")]
    Definition,
    /// Reused, missing or invalid character.
    #[error("Invalid or conflicting private-use glyph assignment")]
    Allocation,
    /// Missing, stale or invalid bitmap information.
    #[error("Bitmap metrics do not match the active font definitions")]
    Metrics,
    /// No active definition or glyph with this identity.
    #[error("Unknown HUD, font or glyph")]
    Unknown,
    /// Malformed viewer language.
    #[error("Use a locale such as en or de-AT")]
    Locale,
    /// The rendered form cannot be measured or violates a binding declaration.
    #[error("Supply matching typed bindings and single-line text")]
    Values,
    /// Invalid numerator or denominator.
    #[error("Use a positive maximum and a value between zero and maximum")]
    Ratio,
    /// Output or cursor budget exceeded.
    #[error("HUD output exceeds the line budget")]
    Limit,
}

/// One allocated glyph and the exact client movement for this release.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GlyphMetrics {
    /// Private-use character scoped to the owning font.
    pub character: char,
    /// Authoritative pixel advance. This supersedes any legacy bitmap hint in `glyph`.
    pub advance: i32,
    /// Source, ascent and height for an image, or the authored signed space.
    pub glyph: Glyph,
}

/// One active font and its release-bound assignments.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RegisteredFont {
    /// Permanent logical identity.
    pub id: ContentId,
    /// Client font resource.
    pub key: Key,
    /// Live glyphs only.
    pub glyphs: BTreeMap<String, GlyphMetrics>,
}

/// A named HUD in a frozen release.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RegisteredHud {
    /// Permanent logical identity.
    pub id: ContentId,
    /// Editable name at this revision.
    pub key: Key,
    /// All layers and localized alternatives.
    pub hud: Hud,
}

/// A single Java glyph and its PNG-free drawing information.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct GlyphPreview {
    /// Isolated font and character as one Java text component.
    pub component: Json,
    /// Assigned character, image reference or spacing, and exact advance.
    pub metrics: GlyphMetrics,
}

/// Immutable projection for the server and Studio. All markup is parsed
/// before serving viewers. Retired reservations never appear in lookups.
#[derive(Clone, Debug, Default)]
pub struct HudRegistry {
    fonts: BTreeMap<ContentId, RegisteredFont>,
    huds: BTreeMap<ContentId, RegisteredHud>,
    pub(super) templates: BTreeMap<String, Template>,
}

impl HudRegistry {
    /// Stage an editor preview from `hud.get` and the referenced `font.get`
    /// responses for one release. Edits can reuse these measured glyphs
    /// without exposing the private registry or decoding any images.
    pub fn for_preview(
        hud: RegisteredHud,
        fonts: impl IntoIterator<Item = RegisteredFont>,
    ) -> Result<Self, HudError> {
        let mut content = ContentSet::default();
        let mut allocations = BTreeMap::new();
        let mut advances = GlyphAdvances::new();
        content.entries.push(Entry {
            id: hud.id,
            key: hud.key,
            schema_version: SCHEMA_VERSION,
            definition: Definition::Hud(hud.hud),
        });
        for font in fonts {
            let mut glyphs = BTreeMap::new();
            let mut characters = BTreeMap::new();
            for (name, metrics) in font.glyphs {
                if let Glyph::Bitmap { source, .. } = &metrics.glyph {
                    content
                        .assets
                        .insert(source.path.clone(), source.hash.clone());
                    advances
                        .entry(font.id)
                        .or_default()
                        .insert(name.clone(), metrics.advance);
                }
                characters.insert(name.clone(), metrics.character);
                glyphs.insert(name, metrics.glyph);
            }
            allocations.insert(font.id, characters);
            content.entries.push(Entry {
                id: font.id,
                key: font.key,
                schema_version: SCHEMA_VERSION,
                definition: Definition::Font(Font { glyphs }),
            });
        }
        Self::compile(&content, &allocations, &advances)
    }

    /// Validate the complete graph, retained allocations and exact set of
    /// active measurements. The pack compiler supplies the alpha scan.
    pub fn compile(
        content: &ContentSet,
        allocations: &BTreeMap<ContentId, BTreeMap<String, char>>,
        advances: &GlyphAdvances,
    ) -> Result<Self, HudError> {
        if content
            .validate()
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return Err(HudError::Definition);
        }
        for reservations in allocations.values() {
            let mut used = BTreeSet::new();
            for (name, &ch) in reservations {
                if name.trim().is_empty()
                    || !('\u{e000}'..='\u{f8ff}').contains(&ch)
                    || !used.insert(ch)
                {
                    return Err(HudError::Allocation);
                }
            }
        }
        let mut registry = Self::default();
        let mut bitmaps = 0;
        for entry in &content.entries {
            let id = entry.id;
            match &entry.definition {
                Definition::Font(font) => {
                    let key = entry.key.clone();
                    if key.as_str() == SPACE_FONT || key.as_str().starts_with("atoll:shift/") {
                        return Err(HudError::Allocation);
                    }
                    let mut glyphs = BTreeMap::new();
                    for (name, glyph) in &font.glyphs {
                        let character = *allocations
                            .get(&id)
                            .and_then(|f| f.get(name))
                            .ok_or(HudError::Allocation)?;
                        let advance = match glyph {
                            Glyph::Space { advance } => i32::from(*advance),
                            Glyph::Bitmap { height, .. } => {
                                bitmaps += 1;
                                let measured = *advances
                                    .get(&id)
                                    .and_then(|f| f.get(name))
                                    .ok_or(HudError::Metrics)?;
                                if !(1..=bitmap_advance(256, 1, *height)?).contains(&measured) {
                                    return Err(HudError::Metrics);
                                }
                                measured
                            }
                        };
                        glyphs.insert(
                            name.clone(),
                            GlyphMetrics {
                                character,
                                advance,
                                glyph: glyph.clone(),
                            },
                        );
                    }
                    registry
                        .fonts
                        .insert(id, RegisteredFont { id, key, glyphs });
                }
                Definition::Hud(hud) => {
                    for part in hud.elements.iter().flat_map(|element| &element.parts) {
                        if let HudPart::Text {
                            packaged,
                            translations,
                        } = part
                        {
                            for source in std::iter::once(packaged).chain(translations.values()) {
                                if !registry.templates.contains_key(source) {
                                    let template = Template::parse(source)
                                        .map_err(|_| HudError::Definition)?;
                                    registry.templates.insert(source.clone(), template);
                                }
                            }
                        }
                    }
                    registry.huds.insert(
                        id,
                        RegisteredHud {
                            id,
                            key: entry.key.clone(),
                            hud: hud.clone(),
                        },
                    );
                }
                _ => {}
            }
        }
        if advances.values().any(BTreeMap::is_empty)
            || advances.values().map(BTreeMap::len).sum::<usize>() != bitmaps
        {
            return Err(HudError::Metrics);
        }
        Ok(registry)
    }

    /// Active fonts in permanent ID order.
    pub fn fonts(&self) -> impl Iterator<Item = &RegisteredFont> {
        self.fonts.values()
    }

    /// Active HUDs in permanent ID order.
    pub fn huds(&self) -> impl Iterator<Item = &RegisteredHud> {
        self.huds.values()
    }

    /// Find a published font.
    pub fn font(&self, id: ContentId) -> Option<&RegisteredFont> {
        self.fonts.get(&id)
    }

    /// Find a published HUD.
    pub fn hud(&self, id: ContentId) -> Option<&RegisteredHud> {
        self.huds.get(&id)
    }

    pub(super) fn metrics(&self, glyph: &GlyphRef) -> Result<&GlyphMetrics, HudError> {
        self.font(glyph.font)
            .and_then(|f| f.glyphs.get(&glyph.glyph))
            .ok_or(HudError::Unknown)
    }

    /// Render one named glyph without emitting or reading a PNG.
    pub fn preview_glyph(&self, id: ContentId, glyph: &str) -> Result<GlyphPreview, HudError> {
        let font = self.font(id).ok_or(HudError::Unknown)?;
        let metrics = font.glyphs.get(glyph).ok_or(HudError::Unknown)?;
        Ok(GlyphPreview {
            component: json!({"font":font.key, "text":metrics.character}),
            metrics: metrics.clone(),
        })
    }
}
