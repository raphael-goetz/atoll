use std::borrow::Cow;

use serde::Serialize;
use serde_json::{Value as Json, json};

use super::{
    Action, DECORATIONS, Decoration, Diagnostic, MAX_CHARACTERS, Node, PALETTE, Part, Style,
    Template, Value, Values, advance_half_pixels, error, forbidden, rgb,
};

/// Rendered Java component and deterministic layout measurements.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Rendered {
    /// JSON text component for the pinned Java edition.
    pub component: Json,
    /// Visible text. Client-resolved keys use their identifiers for measurement.
    pub plain: String,
    /// Widest line in estimated default-font pixels, including glyph advances.
    pub pixels: usize,
}

impl Template {
    /// Render once for the viewer. Unused sample bindings are ignored.
    pub fn render(&self, values: &Values) -> Result<Rendered, Diagnostic> {
        self.render_with_width(values).map(|(rendered, _)| rendered)
    }

    /// Also return the widest line's exact advance in half-pixels, before
    /// rounding. Bold Unihex characters can end between whole pixels.
    pub fn render_with_width(&self, values: &Values) -> Result<(Rendered, usize), Diagnostic> {
        let mut output = Layout::default();
        let component = output.group(&self.0, values, false)?;
        let rendered = Rendered {
            component,
            plain: output.plain,
            pixels: output.widest_half_pixels.div_ceil(2),
        };
        Ok((rendered, output.widest_half_pixels))
    }
}

#[derive(Default)]
struct Layout {
    plain: String,
    count: usize,
    line_half_pixels: usize,
    widest_half_pixels: usize,
}

impl Layout {
    fn group(&mut self, nodes: &[Node], values: &Values, bold: bool) -> Result<Json, Diagnostic> {
        let mut parts = Vec::with_capacity(nodes.len());
        for node in nodes {
            let (field, text): (_, Cow<'_, str>) = match &node.part {
                Part::Text(s) => ("text", s.as_str().into()),
                Part::Translate(s) => ("translate", s.as_str().into()),
                Part::Keybind(s) => ("keybind", s.as_str().into()),
                Part::Placeholder(name, kind) => {
                    let fail = |message| error(node.offset, message);
                    let value = values
                        .get(name)
                        .ok_or_else(|| fail("missing placeholder value"))?;
                    if value.kind() != *kind {
                        return Err(fail("incorrect placeholder value type"));
                    }
                    let text = match value {
                        Value::Text(s) => s.as_str().into(),
                        Value::Int(i) => i.to_string().into(),
                        Value::Bool(b) => b.to_string().into(),
                        Value::Unknown(_) => "–".into(),
                    };
                    ("text", text)
                }
                Part::Span(style, children) => {
                    let before = self.count;
                    let bold = bold || matches!(style, Style::Decoration(Decoration::Bold));
                    let mut group = self.group(children, values, bold)?;
                    apply(&mut group, style, self.count - before);
                    parts.push(group);
                    continue;
                }
            };
            for c in text.chars() {
                if forbidden(c) {
                    return Err(error(
                        node.offset,
                        "remove control characters and legacy formatting codes",
                    ));
                }
                self.count += 1;
                if self.count > MAX_CHARACTERS {
                    return Err(error(node.offset, "output exceeds 4096 characters"));
                }
                if c == '\n' {
                    self.line_half_pixels = 0;
                } else {
                    self.line_half_pixels += advance_half_pixels(c, bold);
                    self.widest_half_pixels = self.widest_half_pixels.max(self.line_half_pixels);
                }
            }
            self.plain.push_str(&text);
            parts.push(json!({ (field): text }));
        }
        Ok(group(parts))
    }
}

// A neutral parent prevents the first child's style from leaking into siblings.
fn group(mut parts: Vec<Json>) -> Json {
    if parts.len() == 1 {
        return parts.remove(0);
    }
    let mut parent = json!({"text": ""});
    if !parts.is_empty() {
        parent["extra"] = Json::Array(parts);
    }
    parent
}

fn apply(component: &mut Json, style: &Style, count: usize) {
    let (field, value) = match style {
        Style::Color(color) => ("color", json!(color)),
        Style::Decoration(d) => (DECORATIONS[*d as usize].1, Json::Bool(true)),
        Style::Font(font) => ("font", json!(font.as_str())),
        Style::Hover(s) => (
            "hover_event",
            json!({"action": "show_text", "value": {"text": s}}),
        ),
        Style::Click(action) => {
            let command = match action {
                Action::Support => "/support ",
                Action::Help => "/help",
            };
            (
                "click_event",
                json!({"action": "suggest_command", "command": command}),
            )
        }
        Style::Gradient(start, end) => {
            // The subtree has already been measured after interpolation. Keep
            // common formatting on its parent, even for long gradient runs.
            let steps = count.saturating_sub(1).max(1);
            let mut index = 0;
            colorize(component, &mut || {
                let [r, g, b] = [0, 1, 2].map(|i| {
                    let total =
                        usize::from(start[i]) * (steps - index) + usize::from(end[i]) * index;
                    (total + steps / 2) / steps
                });
                index += 1;
                format!("#{r:02x}{g:02x}{b:02x}")
            });
            return;
        }
    };
    // A more specific inner style wins when the group has just one child.
    if component.get(field).is_none() {
        component[field] = value;
    }
}

fn colorize(component: &mut Json, next: &mut impl FnMut() -> String) {
    if let Some(children) = component.get_mut("extra").and_then(Json::as_array_mut) {
        for child in children {
            colorize(child, next);
        }
    } else if let Some(text) = component["text"].as_str().filter(|s| !s.is_empty()) {
        let letters = text
            .chars()
            .map(|c| json!({"text": c, "color": next()}))
            .collect();
        component["text"] = json!("");
        component["extra"] = Json::Array(letters);
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Legacy {
    color: Option<char>,
    flags: [bool; DECORATIONS.len()],
}

impl Rendered {
    /// Lossy fallback for fields that accept only legacy section codes. Uses
    /// nearest palette colors and drops interactions and font overrides.
    pub fn legacy(&self) -> String {
        let mut output = String::new();
        let mut previous = Legacy::default();
        let mut stack = vec![(&self.component, previous)];
        while let Some((component, mut style)) = stack.pop() {
            if let Some(color) = component["color"].as_str().and_then(rgb) {
                style.color = nearest(color);
            }
            for (flag, (_, field, _)) in style.flags.iter_mut().zip(DECORATIONS) {
                *flag |= component[field] == true;
            }
            if let Some(text) = ["text", "translate", "keybind"]
                .iter()
                .find_map(|field| component[*field].as_str())
                .filter(|s| !s.is_empty())
            {
                if style != previous {
                    if let Some(color) = style.color {
                        output.extend(['§', color]);
                    } else if previous != Legacy::default() {
                        output.push_str("§r");
                    }
                    for (flag, (_, _, code)) in style.flags.into_iter().zip(DECORATIONS) {
                        if flag {
                            output.extend(['§', code]);
                        }
                    }
                    previous = style;
                }
                output.push_str(text);
            }
            if let Some(children) = component["extra"].as_array() {
                stack.extend(children.iter().rev().map(|child| (child, style)));
            }
        }
        output
    }
}

fn nearest(rgb: [u8; 3]) -> Option<char> {
    PALETTE
        .iter()
        .enumerate()
        .min_by_key(|(_, (_, candidate))| {
            rgb.iter()
                .zip(candidate)
                .map(|(&a, &b)| u32::from(a.abs_diff(b)).pow(2))
                .sum::<u32>()
        })
        .and_then(|(i, _)| char::from_digit(i as u32, 16))
}
