use std::collections::BTreeMap;

use atoll_content::{
    ContentId, ContentSet, Definition, Glyph, HudAnchor, HudError, HudPaint, HudPart, HudRegistry,
    HudSurface,
    rich_text::{Rendered, Values},
    shifted_font,
};

use super::{BedrockIndex, Builder};

/// Localized text for one stock client surface. A notice uses the action bar.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BedrockLine {
    /// Destination of this line, including sidebar rows and boss bar labels.
    pub surface: HudSurface,
    /// Text with palette colors and picture characters, in authored order.
    pub text: String,
    /// How long to show a temporary notice.
    pub duration_ticks: Option<u32>,
}

/// Shared composition with the release's global picture pages.
pub struct BedrockHud<'a> {
    registry: &'a HudRegistry,
    fonts: BTreeMap<String, ContentId>,
    pictures: BTreeMap<(ContentId, char), char>,
}

impl BedrockIndex {
    /// Bind the checked HUD registry once when loading a release.
    pub fn hud<'a>(&self, registry: &'a HudRegistry) -> Result<BedrockHud<'a>, HudError> {
        let mut fonts = BTreeMap::new();
        let mut pictures = BTreeMap::new();
        for font in registry.fonts() {
            fonts.insert(font.key.to_string(), font.id);
            for (name, metrics) in &font.glyphs {
                if matches!(metrics.glyph, Glyph::Bitmap { .. }) {
                    let picture = self
                        .pictures
                        .get(&font.id)
                        .and_then(|set| set.get(name))
                        .ok_or(HudError::Allocation)?;
                    pictures.insert((font.id, metrics.character), picture.character);
                }
            }
        }
        for (glyph, y, _) in registry.huds().flat_map(|entry| entry.hud.glyph_offsets()) {
            if y != 0 {
                fonts.insert(shifted_font(glyph.font, y), glyph.font);
            }
        }
        Ok(BedrockHud {
            registry,
            fonts,
            pictures,
        })
    }
}

impl BedrockHud<'_> {
    /// Reuse the common locale fallback, bindings, bar arithmetic and budgets.
    /// Drop cursor moves, which stock Bedrock text cannot express.
    pub fn line(
        &self,
        id: ContentId,
        locale: &str,
        values: &Values,
    ) -> Result<BedrockLine, HudError> {
        let mut preview = self.registry.preview(id, locale, values)?;
        let children = preview.component["extra"]
            .as_array_mut()
            .ok_or(HudError::Definition)?;
        for (run, child) in preview.runs.iter().zip(children) {
            match &run.paint {
                HudPaint::Space => child["text"] = "".into(),
                HudPaint::Bitmap { .. } => {
                    // Two names can share today's pixels and diverge in the next release.
                    let font = child["font"]
                        .as_str()
                        .and_then(|name| self.fonts.get(name))
                        .ok_or(HudError::Allocation)?;
                    let slot = child["text"]
                        .as_str()
                        .and_then(|s| s.chars().next())
                        .ok_or(HudError::Allocation)?;
                    let ch = self
                        .pictures
                        .get(&(*font, slot))
                        .ok_or(HudError::Allocation)?;
                    child["text"] = ch.to_string().into();
                }
                HudPaint::Text { .. } => {}
            }
        }
        let text = Rendered {
            component: preview.component,
            plain: String::new(),
            pixels: 0,
        }
        .legacy();
        Ok(BedrockLine {
            surface: preview.surface,
            text,
            duration_ticks: preview.duration_ticks,
        })
    }
}

pub(super) fn check(out: &mut Builder<'_>, content: &ContentSet) {
    let positioned = |element: &atoll_content::HudElement| {
        element.anchor != HudAnchor::Left
            || element.x != 0
            || element.parts.iter().any(|part| match part {
                HudPart::Space { .. } => true,
                HudPart::Icon { y, .. } => *y != 0,
                _ => false,
            })
    };
    for entry in &content.entries {
        match &entry.definition {
            Definition::Hud(h) if h.layers.len() + h.elements.len() > 1
                || h.layers.iter().any(|layer| layer.x != 0 || layer.y != 0)
                || h.elements.iter().any(positioned) =>
                out.warn(entry.id, "Bedrock shows these parts in one line without exact positions or overlapping pictures."),
            Definition::Menu(m) if m.background.is_some() =>
                out.warn(entry.id, "Bedrock shows the menu without its custom background."),
            _ => {}
        }
    }
}
