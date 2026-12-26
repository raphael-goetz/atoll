//! Font metrics and localized component previews from a single published pack.

use atoll_content::{
    GlyphPreview, HudError, HudPreview, HudRegistry, HudSurface, Key, RegisteredFont,
    RegisteredHud, rich_text::Values,
};
use atoll_pack::host::PackHost;
use atoll_types::{ApiError, ContentId, ErrorCode, ReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Context, Operation, ReadOperation, RegistrationError, Registry, Risk, packs};

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(ListFonts)?;
    registry.register_read(GetFont)?;
    registry.register_read(PreviewFont)?;
    registry.register_read(ListHuds)?;
    registry.register_read(GetHud)?;
    registry.register_read(PreviewHud)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    release: ReleaseId,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetInput {
    release: ReleaseId,
    id: ContentId,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GlyphInput {
    release: ReleaseId,
    id: ContentId,
    /// Authored name in this font, independent of the allocated character.
    glyph: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HudInput {
    release: ReleaseId,
    id: ContentId,
    /// Viewer locale such as de-AT or de_at.
    locale: String,
    /// Literal sample values for the HUD's placeholders.
    #[serde(default)]
    values: Values,
}

#[derive(Serialize, JsonSchema)]
struct FontSummary {
    id: ContentId,
    key: Key,
    glyph_count: usize,
}

#[derive(Serialize, JsonSchema)]
struct HudSummary {
    id: ContentId,
    key: Key,
    surface: HudSurface,
    width: u16,
}

fn rejection(error: HudError) -> ApiError {
    let code = match error {
        HudError::Unknown => ErrorCode::NotFound,
        _ => ErrorCode::InvalidInput,
    };
    ApiError::new(code, error.to_string())
}

macro_rules! query {
    ($handler:ident, $name:literal, $summary:literal, $input:ty, $output:ty) => {
        struct $handler;

        impl Operation for $handler {
            type Input = $input;
            type Output = $output;
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str = $summary;
            const CAPABILITY: &'static str = "content.read";
            const RISK: Risk = Risk::Read;
            const IDEMPOTENT: bool = true;
        }

        impl ReadOperation for $handler {
            async fn execute(&self, ctx: &Context, input: $input) -> Result<$output, ApiError> {
                packs::query_registry(
                    ctx,
                    input.release,
                    PackHost::hud_registry,
                    move |registry| Self::read(registry, input),
                )
                .await
            }
        }
    };
}

query!(
    ListFonts,
    "font.list",
    "List fonts and glyph counts in a published content release in permanent ID order",
    ListInput,
    Vec<FontSummary>
);
query!(
    GetFont,
    "font.get",
    "Inspect a published font with its glyph assignments and measured advances",
    GetInput,
    RegisteredFont
);
query!(
    PreviewFont,
    "font.preview",
    "Render a named glyph as a Java component with its drawing metrics",
    GlyphInput,
    GlyphPreview
);
query!(
    ListHuds,
    "hud.list",
    "List published HUD surfaces and widths in permanent ID order",
    ListInput,
    Vec<HudSummary>
);
query!(
    GetHud,
    "hud.get",
    "Read the layers and localized elements of one published HUD",
    GetInput,
    RegisteredHud
);
query!(
    PreviewHud,
    "hud.preview",
    "Render a localized HUD as a Java component and positioned drawing runs",
    HudInput,
    HudPreview
);

impl ListFonts {
    fn read(registry: &HudRegistry, _: ListInput) -> Result<Vec<FontSummary>, ApiError> {
        Ok(registry
            .fonts()
            .map(|entry| FontSummary {
                id: entry.id,
                key: entry.key.clone(),
                glyph_count: entry.glyphs.len(),
            })
            .collect())
    }
}

impl GetFont {
    fn read(registry: &HudRegistry, input: GetInput) -> Result<RegisteredFont, ApiError> {
        registry
            .font(input.id)
            .cloned()
            .ok_or_else(|| rejection(HudError::Unknown))
    }
}

impl PreviewFont {
    fn read(registry: &HudRegistry, input: GlyphInput) -> Result<GlyphPreview, ApiError> {
        registry
            .preview_glyph(input.id, &input.glyph)
            .map_err(rejection)
    }
}

impl ListHuds {
    fn read(registry: &HudRegistry, _: ListInput) -> Result<Vec<HudSummary>, ApiError> {
        Ok(registry
            .huds()
            .map(|entry| HudSummary {
                id: entry.id,
                key: entry.key.clone(),
                surface: entry.hud.surface,
                width: entry.hud.width,
            })
            .collect())
    }
}

impl GetHud {
    fn read(registry: &HudRegistry, input: GetInput) -> Result<RegisteredHud, ApiError> {
        registry
            .hud(input.id)
            .cloned()
            .ok_or_else(|| rejection(HudError::Unknown))
    }
}

impl PreviewHud {
    fn read(registry: &HudRegistry, input: HudInput) -> Result<HudPreview, ApiError> {
        registry
            .preview(input.id, &input.locale, &input.values)
            .map_err(rejection)
    }
}
