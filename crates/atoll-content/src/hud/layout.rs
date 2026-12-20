use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value as Json, json};

use super::{
    HudAnchor, HudError, HudNumber, HudPart, HudRegistry, HudSurface, SPACE_FONT,
    registry::spacing, shifted_font,
};
use crate::{
    AssetRef, ContentId, Glyph, GlyphRef,
    rich_text::{MAX_CHARACTERS, Value, Values, advance_half_pixels, normalize_locale},
};

/// A line ready to send and the corresponding Studio drawing instructions.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct HudPreview {
    /// Destination of this line.
    pub surface: HudSurface,
    /// Normalized requested locale. Each text part falls back independently.
    pub locale: String,
    /// Exact final client cursor in font pixels.
    pub width: u16,
    /// Temporary overlay lifetime, if any.
    pub duration_ticks: Option<u32>,
    /// Java component with a neutral root and ordered children in `extra`.
    pub component: Json,
    /// One instruction per child in that same order, including cursor moves.
    pub runs: Vec<HudRun>,
}

/// A positioned chunk of a line, in the unscaled coordinates of its surface.
/// Pixel values are integral or exact halves, including bold Unihex runs.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct HudRun {
    /// Cursor before drawing, measured from the canvas's left edge.
    pub x: f32,
    /// Cursor displacement after drawing.
    pub advance: f32,
    /// What Studio should draw at this position.
    pub paint: HudPaint,
}

/// Drawing data without image bytes. Component styles remain in the
/// corresponding child of [HudPreview::component].
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HudPaint {
    /// Cursor movement, including authored spaces.
    Space,
    /// Localized, substituted text in logical Unicode order.
    Text {
        /// Plain content for selection and accessibility.
        plain: String,
    },
    /// One image positioned relative to the line's baseline.
    Bitmap {
        /// Asset path and frozen digest for Studio's texture cache.
        source: AssetRef,
        /// Original image height in font pixels.
        height: u16,
        /// Pixels above the baseline, including the authored displacement.
        ascent: i32,
    },
}

// All internal coordinates are signed half-pixels. Bound intermediate
// movement as well as output before constructing potentially long strings.
const MAX_OFFSET: i32 = 1 << 20;
const MAX_COMPONENT_BYTES: usize = 65_536;

struct Piece {
    advance: i32,
    paint: HudPaint,
    component: Json,
}

impl Piece {
    fn space(delta: i32) -> Result<Self, HudError> {
        if delta.unsigned_abs() > MAX_OFFSET as u32 {
            return Err(HudError::Limit);
        }
        let mut text = String::new();
        let magnitude = delta.abs();
        for (step, positive, negative) in spacing() {
            let count = if step == 16384 {
                magnitude / step
            } else {
                (magnitude / step) % 2
            };
            let ch = if delta < 0 { negative } else { positive };
            text.extend(std::iter::repeat_n(ch, count as usize));
        }
        Ok(Self {
            advance: delta,
            paint: HudPaint::Space,
            component: json!({"font":SPACE_FONT, "text":text}),
        })
    }

    fn characters(&self) -> usize {
        match &self.paint {
            HudPaint::Text { plain } => plain.chars().count(),
            HudPaint::Bitmap { .. } => 1,
            HudPaint::Space => self.component["text"]
                .as_str()
                .map_or(0, |s| s.chars().count()),
        }
    }
}

#[derive(Default)]
struct Line {
    cursor: i32,
    characters: usize,
    bytes: usize,
    parts: Vec<Piece>,
}

impl Line {
    fn push(&mut self, part: Piece) -> Result<(), HudError> {
        self.characters += part.characters();
        self.bytes += serde_json::to_vec(&part.component)
            .map_err(|_| HudError::Definition)?
            .len()
            + usize::from(!self.parts.is_empty());
        self.cursor = self
            .cursor
            .checked_add(part.advance)
            .ok_or(HudError::Limit)?;
        if self.cursor.unsigned_abs() > MAX_OFFSET as u32
            || self.characters > MAX_CHARACTERS
            || self.bytes + r#"{"text":"","extra":[]}"#.len() > MAX_COMPONENT_BYTES
        {
            return Err(HudError::Limit);
        }
        self.parts.push(part);
        Ok(())
    }

    fn move_by(&mut self, delta: i32) -> Result<(), HudError> {
        if delta != 0 {
            self.push(Piece::space(delta)?)?;
        }
        Ok(())
    }

    fn seek(&mut self, x: i32) -> Result<(), HudError> {
        self.move_by(x - self.cursor)
    }
}

impl HudNumber {
    fn resolve(&self, values: &Values) -> Result<i64, HudError> {
        match self {
            Self::Literal(value) => Ok(*value),
            Self::Binding(name) => match values.get(name) {
                Some(Value::Int(value)) => Ok(*value),
                _ => Err(HudError::Values),
            },
        }
    }
}

impl HudRegistry {
    fn icon(&self, reference: &GlyphRef, y: i16) -> Result<Piece, HudError> {
        let font = self.font(reference.font).ok_or(HudError::Unknown)?;
        let metrics = self.metrics(reference)?;
        let mut key = font.key.to_string();
        let paint = match &metrics.glyph {
            Glyph::Space { .. } => HudPaint::Space,
            Glyph::Bitmap {
                source,
                ascent,
                height,
                ..
            } => {
                if y != 0 {
                    key = shifted_font(reference.font, y);
                }
                HudPaint::Bitmap {
                    source: source.clone(),
                    height: *height,
                    ascent: i32::from(*ascent) - i32::from(y),
                }
            }
        };
        Ok(Piece {
            advance: metrics.advance * 2,
            paint,
            component: json!({"font":key,"text":metrics.character}),
        })
    }

    fn draw(
        &self,
        line: &mut Line,
        part: &HudPart,
        locale: &str,
        values: &Values,
    ) -> Result<(), HudError> {
        match part {
            HudPart::Text {
                packaged,
                translations,
            } => {
                let source = translations
                    .get(locale)
                    .or_else(|| {
                        locale
                            .split_once('-')
                            .and_then(|(lang, _)| translations.get(lang))
                    })
                    .unwrap_or(packaged);
                let template = self.templates.get(source).ok_or(HudError::Definition)?;
                let (text, width) = template
                    .render_with_width(values)
                    .map_err(|_| HudError::Values)?;
                if text.plain.contains('\n') {
                    return Err(HudError::Values);
                }
                line.push(Piece {
                    advance: i32::try_from(width).map_err(|_| HudError::Limit)?,
                    paint: HudPaint::Text { plain: text.plain },
                    component: text.component,
                })
            }
            HudPart::Number { value } => {
                let plain = value.resolve(values)?.to_string();
                let width: usize = plain.chars().map(|c| advance_half_pixels(c, false)).sum();
                line.push(Piece {
                    advance: width as i32,
                    component: json!({"text":plain}),
                    paint: HudPaint::Text { plain },
                })
            }
            HudPart::Icon { glyph, y } => line.push(self.icon(glyph, *y)?),
            HudPart::Space { advance } => line.move_by(i32::from(*advance) * 2),
            HudPart::Bar {
                filled,
                empty,
                segments,
                value,
                maximum,
            } => {
                let current = value.resolve(values)?;
                let max = maximum.resolve(values)?;
                if max <= 0 || !(0..=max).contains(&current) {
                    return Err(HudError::Ratio);
                }
                let complete =
                    (i128::from(current) * i128::from(*segments) / i128::from(max)) as u8;
                let stride = 2 * self
                    .metrics(filled)?
                    .advance
                    .max(self.metrics(empty)?.advance);
                for i in 0..*segments {
                    let piece = self.icon(if i < complete { filled } else { empty }, 0)?;
                    let pad = stride - piece.advance;
                    line.push(piece)?;
                    line.move_by(pad)?;
                }
                Ok(())
            }
        }
    }

    /// Compose one line from a validated HUD definition and the matching
    /// release metrics. This pure function performs no asset or engine I/O.
    /// The client positions the resulting fixed-width canvas on its surface.
    pub fn preview(
        &self,
        id: ContentId,
        locale: &str,
        values: &Values,
    ) -> Result<HudPreview, HudError> {
        let hud = &self.hud(id).ok_or(HudError::Unknown)?.hud;
        let locale = normalize_locale(locale).ok_or(HudError::Locale)?;
        let width = i32::from(hud.width) * 2;
        let mut line = Line::default();
        for layer in &hud.layers {
            line.seek(i32::from(layer.x) * 2)?;
            line.push(self.icon(&layer.glyph, layer.y)?)?;
        }
        for element in &hud.elements {
            let mut group = Line::default();
            for part in &element.parts {
                self.draw(&mut group, part, &locale, values)?;
            }
            let remaining = width - group.cursor;
            let origin = match element.anchor {
                HudAnchor::Left => 0,
                HudAnchor::Center => remaining.div_euclid(2),
                HudAnchor::Right => remaining,
            };
            line.seek(origin + i32::from(element.x) * 2)?;
            for part in group.parts {
                line.push(part)?;
            }
        }
        line.seek(width)?;

        let mut x = 0;
        let mut runs = Vec::with_capacity(line.parts.len());
        let mut components = Vec::with_capacity(line.parts.len());
        for piece in line.parts {
            runs.push(HudRun {
                x: x as f32 / 2.0,
                advance: piece.advance as f32 / 2.0,
                paint: piece.paint,
            });
            x += piece.advance;
            components.push(piece.component);
        }
        Ok(HudPreview {
            surface: hud.surface,
            locale,
            width: hud.width,
            duration_ticks: hud.duration_ticks,
            component: json!({"text":"", "extra":components}),
            runs,
        })
    }
}
