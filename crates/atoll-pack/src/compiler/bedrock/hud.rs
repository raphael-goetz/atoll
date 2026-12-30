use std::collections::BTreeMap;

use atoll_content::{
    AssetRef, ContentId, ContentSet, Definition, Glyph, HudAnchor, HudError, HudPaint, HudPart,
    HudRegistry, HudSurface,
    rich_text::{Rendered, Values},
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
    pictures: BTreeMap<&'a AssetRef, char>,
}

impl BedrockIndex {
    /// Bind the checked HUD registry once when loading a release.
    pub fn hud<'a>(&self, registry: &'a HudRegistry) -> Result<BedrockHud<'a>, HudError> {
        let mut pictures = BTreeMap::new();
        for font in registry.fonts() {
            for (name, metrics) in &font.glyphs {
                if let Glyph::Bitmap { source, .. } = &metrics.glyph {
                    let picture = self
                        .pictures
                        .get(&font.id)
                        .and_then(|set| set.get(name))
                        .ok_or(HudError::Allocation)?;
                    // Every occurrence of the same bitmap has identical pixels
                    // in Bedrock, including copies with a different baseline.
                    pictures.entry(source).or_insert(picture.character);
                }
            }
        }
        Ok(BedrockHud { registry, pictures })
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
                HudPaint::Bitmap { source, .. } => {
                    let ch = self.pictures.get(source).ok_or(HudError::Allocation)?;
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
            Definition::Hud(h) if !h.layers.is_empty() || h.elements.len() > 1 || h.elements.iter().any(positioned) =>
                out.warn(entry.id, "Bedrock shows these parts in one line without exact positions or overlapping pictures."),
            Definition::Menu(m) if m.background.is_some() =>
                out.warn(entry.id, "Bedrock shows the menu without its custom background."),
            _ => {}
        }
    }
}
