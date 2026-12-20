//! Release-bound font metrics and single-line Java HUD composition.
//! See `docs/development/fonts-and-hud.md` for coordinate and delivery rules.

mod handles;
mod layout;
mod registry;

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    GlyphRef, Inspect, escape,
    rich_text::{Kind, Node, Part, Style, Template, normalize_locale, valid_placeholder},
};

pub use handles::*;
pub use layout::*;
pub use registry::*;

/// Destination for a single localized component. Titles and subtitles are
/// independent lines. One sidebar component represents one display row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HudSurface {
    /// Ordinary action bar.
    #[default]
    ActionBar,
    /// Title of a boss bar.
    BossBar,
    /// Large title line.
    Title,
    /// Smaller second title line.
    Subtitle,
    /// One scoreboard sidebar line.
    Sidebar,
    /// Temporary action bar overlay with a positive lifetime.
    Notice,
}

fn default_width() -> u16 {
    182
}

/// Ordered canvas, in unscaled font pixels. Existing glyph-only documents
/// use an action bar and a 182-pixel canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("anyOf" = [
    {"required":["layers"],"properties":{"layers":{"minItems":1}}},
    {"required":["elements"],"properties":{"elements":{"minItems":1}}}
]))]
pub struct Hud {
    /// Destination for all layers.
    #[serde(default)]
    pub surface: HudSurface,
    /// Reported line advance, independent of the widths of its overlays.
    #[serde(default = "default_width")]
    #[schemars(range(min = 1, max = 4096))]
    pub width: u16,
    /// Lifetime of a notice in simulation ticks. Absent for persistent lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub duration_ticks: Option<u32>,
    /// Absolute glyph layers drawn first, back to front.
    #[serde(default)]
    #[schemars(length(max = 256))]
    pub layers: Vec<HudLayer>,
    /// Independently anchored groups drawn over those layers.
    #[serde(default)]
    #[schemars(length(max = 256))]
    pub elements: Vec<HudElement>,
}

/// Placement of a HUD glyph relative to the display origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HudLayer {
    /// Font and glyph to render.
    pub glyph: GlyphRef,
    /// Horizontal pixel offset.
    pub x: i16,
    /// Vertical pixel offset, positive down.
    pub y: i16,
}

/// Which edge of a measured run aligns with the same edge of the canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HudAnchor {
    /// Start at the left edge.
    #[default]
    Left,
    /// Center the run, rounding towards the left on a tie.
    Center,
    /// End at the right edge.
    Right,
}

/// A single group. Relative spacing applies inside the group only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HudElement {
    /// Horizontal alignment after localization and substitution.
    #[serde(default)]
    pub anchor: HudAnchor,
    /// Adjustment to the aligned position, positive right.
    #[serde(default)]
    pub x: i16,
    /// Ordered sequence to measure and draw as one unit.
    #[schemars(length(min = 1, max = 256))]
    pub parts: Vec<HudPart>,
}

/// An integer known at publication or supplied per viewer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum HudNumber {
    /// Signed decimal value.
    Literal(i64),
    /// Name of an integer in the viewer's rich text bindings.
    Binding(String),
}

/// Atomic content in a measured group.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HudPart {
    /// One line of bounded rich text. Every locale uses the same typed slots.
    Text {
        /// Markup to use if neither the locale nor its language matches.
        packaged: String,
        /// Canonical language or locale tags to alternative markup.
        #[serde(default)]
        #[schemars(extend("maxProperties" = 64))]
        translations: BTreeMap<String, String>,
    },
    /// A named bitmap or authored signed space.
    Icon {
        /// Stable reference resolved before emission.
        glyph: GlyphRef,
        /// Baseline displacement in pixels, positive down.
        #[serde(default)]
        y: i16,
    },
    /// A row of bitmap cells. The filled fraction is value divided by maximum.
    Bar {
        /// Bitmap used for each completed cell.
        filled: GlyphRef,
        /// Bitmap used for the remaining cells.
        empty: GlyphRef,
        /// Number of cells.
        #[schemars(range(min = 1, max = 128))]
        segments: u8,
        /// Current amount, between zero and maximum.
        value: HudNumber,
        /// Positive denominator.
        maximum: HudNumber,
    },
    /// A signed decimal integer in the vanilla font.
    Number {
        /// Literal or viewer binding.
        value: HudNumber,
    },
    /// Move the cursor in either direction without painting.
    Space {
        /// Signed pixel count.
        advance: i16,
    },
}

type Signature = BTreeMap<String, Kind>;

fn check_nodes(nodes: &[Node]) -> bool {
    nodes.iter().all(|node| match &node.part {
        Part::Text(text) => !text.contains('\n'),
        Part::Placeholder(..) => true,
        // A client token or arbitrary font has no fixed release-local width.
        Part::Span(Style::Font(_), _) | Part::Keybind(_) | Part::Translate(_) => false,
        Part::Span(_, children) => check_nodes(children),
    })
}

fn signature(cx: &mut Inspect<'_>, path: &str, source: &str) -> Signature {
    let mut result = Signature::new();
    match Template::parse(source) {
        Ok(template) => {
            if !check_nodes(template.nodes()) {
                cx.unsupported(
                    path,
                    "Use a single line of localized default-font text and named icons",
                );
            }
            for (name, kind) in template.placeholders() {
                if result.insert(name.into(), kind).is_some_and(|k| k != kind) {
                    cx.invalid(path, "A binding must have one type throughout the line");
                }
            }
        }
        Err(error) => cx.invalid(path, error.to_string()),
    }
    result
}

fn register(cx: &mut Inspect<'_>, slots: &mut Signature, path: &str, name: &str, kind: Kind) {
    if !valid_placeholder(name) || slots.insert(name.into(), kind).is_some_and(|k| k != kind) {
        cx.invalid(
            path,
            "Use a valid binding name with one type throughout the HUD",
        );
    }
}

impl HudPart {
    fn inspect(&self, cx: &mut Inspect<'_>, slots: &mut Signature) {
        let mut number = |cx: &mut Inspect<'_>, path: &str, value: &HudNumber| {
            if let HudNumber::Binding(name) = value {
                register(cx, slots, path, name, Kind::Int);
            }
        };
        match self {
            Self::Icon { glyph, .. } => cx.glyph("/glyph", glyph),
            Self::Bar {
                filled,
                empty,
                segments,
                value,
                maximum,
            } => {
                cx.bitmap("/filled", filled);
                cx.bitmap("/empty", empty);
                if !(1..=128).contains(segments) {
                    cx.invalid("/segments", "Use between 1 and 128 cells");
                }
                number(cx, "/value", value);
                number(cx, "/maximum", maximum);
                if matches!(maximum, HudNumber::Literal(..=0)) {
                    cx.invalid("/maximum", "The denominator must be positive");
                }
                if let HudNumber::Literal(current) = value
                    && (*current < 0 || matches!(maximum, HudNumber::Literal(max) if current > max))
                {
                    cx.invalid("/value", "Use an amount between zero and maximum");
                }
            }
            Self::Number { value } => number(cx, "/value", value),
            Self::Space { .. } => {}
            Self::Text {
                packaged,
                translations,
            } => {
                let required = signature(cx, "/packaged", packaged);
                for (name, kind) in &required {
                    register(cx, slots, "/packaged", name, *kind);
                }
                if translations.len() > 64 {
                    cx.invalid("/translations", "Use at most 64 translations");
                }
                for (tag, text) in translations {
                    let path = format!("/translations/{}", escape(tag));
                    if normalize_locale(tag).as_ref() != Some(tag) {
                        cx.invalid(&path, "Use a canonical locale such as en or de-AT");
                    }
                    if signature(cx, &path, text) != required {
                        cx.invalid(
                            &path,
                            "Translations must use the packaged binding signature",
                        );
                    }
                }
            }
        }
    }
}

impl Hud {
    /// Glyphs with adjustable baselines, their displacements and the exact
    /// payload pointers for diagnosing unsupported shifts during compilation.
    pub fn glyph_offsets(&self) -> impl Iterator<Item = (&GlyphRef, i16, String)> {
        let layers = self
            .layers
            .iter()
            .enumerate()
            .map(|(i, layer)| (&layer.glyph, layer.y, format!("/layers/{i}/y")));
        let icons = self.elements.iter().enumerate().flat_map(|(i, element)| {
            element
                .parts
                .iter()
                .enumerate()
                .filter_map(move |(j, part)| {
                    if let HudPart::Icon { glyph, y } = part {
                        Some((glyph, *y, format!("/elements/{i}/parts/{j}/y")))
                    } else {
                        None
                    }
                })
        });
        layers.chain(icons)
    }

    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        if !(1..=4096).contains(&self.width) {
            cx.invalid("/width", "Use a canvas between 1 and 4096 pixels wide");
        }
        if (self.surface == HudSurface::Notice) != self.duration_ticks.is_some()
            || self.duration_ticks == Some(0)
        {
            cx.invalid(
                "/duration_ticks",
                "Supply a positive duration only for a notice",
            );
        }
        let count = self
            .elements
            .iter()
            .fold(self.layers.len(), |sum, element| {
                sum.saturating_add(element.parts.len())
            });
        if !(1..=256).contains(&count) || self.elements.len() > 256 {
            cx.invalid("/elements", "Use 1 to 256 total layers and parts");
        }
        for (i, layer) in self.layers.iter().enumerate() {
            cx.glyph(&format!("/layers/{i}/glyph"), &layer.glyph);
        }
        let mut slots = Signature::new();
        for (i, element) in self.elements.iter().enumerate() {
            if element.parts.is_empty() {
                cx.invalid(
                    &format!("/elements/{i}/parts"),
                    "An anchored group needs content",
                );
            }
            for (j, part) in element.parts.iter().enumerate() {
                cx.at(&format!("/elements/{i}/parts/{j}"), |cx| {
                    part.inspect(cx, &mut slots)
                });
            }
        }
    }
}
