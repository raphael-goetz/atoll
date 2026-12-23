//! Bounded author markup for localized messages and presentation surfaces.
//!
//! Parse once when staging a revision, then render with literal, typed values.
//! See `docs/development/rich-text.md` for the grammar and preview budgets.
//!
//! ```
//! use atoll_content::rich_text::{Template, Value, Values};
//! let greeting = Template::parse("Hello <bold><player></bold>!")?;
//! let values = Values::from([("player".into(), Value::Text("Sailor".into()))]);
//! assert_eq!(greeting.render(&values)?.plain, "Hello Sailor!");
//! # Ok::<(), atoll_content::rich_text::Diagnostic>(())
//! ```

mod metrics;
mod parse;
mod render;

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Key;

pub use metrics::{advance, advance_half_pixels};
pub use parse::valid_placeholder;
pub use render::Rendered;

/// The largest UTF-8 markup source in bytes.
pub const MAX_SOURCE_BYTES: usize = 8192;
/// Global cap on visible Unicode scalar values after substitution.
pub const MAX_CHARACTERS: usize = 4096;

/// Declared type of a placeholder.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Literal text.
    Text,
    /// Signed decimal integer.
    Int,
    /// Boolean flag.
    Bool,
}

/// Application data. Strings can never introduce markup or interactions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Value {
    /// Unformatted text.
    Text(String),
    /// Signed integer.
    Int(i64),
    /// Boolean flag.
    Bool(bool),
    /// A value of this type that is not known right now. Renders as a dash.
    /// It has no serialized form, so authored samples cannot contain it.
    #[serde(skip)]
    Unknown(Kind),
}

impl Value {
    /// Type of this binding, without implicit conversions.
    pub fn kind(&self) -> Kind {
        match self {
            Self::Text(_) => Kind::Text,
            Self::Int(_) => Kind::Int,
            Self::Bool(_) => Kind::Bool,
            Self::Unknown(kind) => *kind,
        }
    }
}

/// Named sample or runtime values.
pub type Values = BTreeMap<String, Value>;

/// A source location and safe diagnostic, without author or player data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Serialize)]
#[error("{message} at byte {offset}")]
pub struct Diagnostic {
    /// Zero-based UTF-8 byte offset into the original template.
    pub offset: usize,
    /// Explanation suitable for a field hint.
    pub message: &'static str,
}

fn error(offset: usize, message: &'static str) -> Diagnostic {
    Diagnostic { offset, message }
}

fn forbidden(c: char) -> bool {
    c == '§' || (c.is_control() && c != '\n')
}

/// A validated syntax tree. The parser bounds depth and checks all tag arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template(Vec<Node>);

/// One node at its start position in the authored string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// UTF-8 byte offset.
    pub offset: usize,
    /// Text, substitution, client token or nested style.
    pub part: Part,
}

/// Content of a syntax node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// Unescaped literal.
    Text(String),
    /// Client-side localization key.
    Translate(String),
    /// Client-side key binding identifier.
    Keybind(String),
    /// Binding identifier and declared type.
    Placeholder(String, Kind),
    /// A balanced tag and its ordered contents.
    Span(Style, Vec<Node>),
}

/// A style or interaction inherited by its children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Style {
    /// Standard named color or lowercase `#rrggbb`.
    Color(String),
    /// Start and end RGB channels.
    Gradient([u8; 3], [u8; 3]),
    /// A Java text decoration.
    Decoration(Decoration),
    /// A client resource identifier.
    Font(Key),
    /// A literal, non-interactive tooltip.
    Hover(String),
    /// One registered chat suggestion.
    Click(Action),
}

/// The complete registry of click actions. No author-provided command text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// Suggest a private support reply.
    Support,
    /// Suggest the help command.
    Help,
}

/// Java text attributes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decoration {
    /// Scramble characters.
    Obfuscated,
    /// Bold face.
    Bold,
    /// Horizontal line through text.
    Strikethrough,
    /// Underline.
    Underlined,
    /// Italic face.
    Italic,
}

// Protocol fields and legacy decoration codes, in emission order.
const DECORATIONS: [(Decoration, &str, char); 5] = [
    (Decoration::Obfuscated, "obfuscated", 'k'),
    (Decoration::Bold, "bold", 'l'),
    (Decoration::Strikethrough, "strikethrough", 'm'),
    (Decoration::Underlined, "underlined", 'n'),
    (Decoration::Italic, "italic", 'o'),
];

// The sixteen Java colors, indexed by the corresponding hexadecimal legacy code.
const PALETTE: [(&str, [u8; 3]); 16] = [
    ("black", [0, 0, 0]),
    ("dark_blue", [0, 0, 170]),
    ("dark_green", [0, 170, 0]),
    ("dark_aqua", [0, 170, 170]),
    ("dark_red", [170, 0, 0]),
    ("dark_purple", [170, 0, 170]),
    ("gold", [255, 170, 0]),
    ("gray", [170, 170, 170]),
    ("dark_gray", [85, 85, 85]),
    ("blue", [85, 85, 255]),
    ("green", [85, 255, 85]),
    ("aqua", [85, 255, 255]),
    ("red", [255, 85, 85]),
    ("light_purple", [255, 85, 255]),
    ("yellow", [255, 255, 85]),
    ("white", [255, 255, 255]),
];

fn rgb(s: &str) -> Option<[u8; 3]> {
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
        Some([r, g, b])
    } else {
        PALETTE.iter().find(|(name, _)| *name == s).map(|p| p.1)
    }
}

impl Template {
    /// Ordered, source-pointed tree for editor inspection.
    pub fn nodes(&self) -> &[Node] {
        &self.0
    }

    fn slots(&self) -> impl Iterator<Item = (usize, &str, Kind)> {
        let mut stack = vec![self.0.iter()];
        std::iter::from_fn(move || {
            loop {
                match stack.last_mut()?.next() {
                    Some(node) => match &node.part {
                        Part::Placeholder(name, kind) => {
                            return Some((node.offset, name.as_str(), *kind));
                        }
                        Part::Span(_, children) => stack.push(children.iter()),
                        _ => {}
                    },
                    None => {
                        stack.pop();
                    }
                }
            }
        })
    }

    /// All placeholder uses in source order, including repeated uses.
    pub fn placeholders(&self) -> impl Iterator<Item = (&str, Kind)> {
        self.slots().map(|(_, name, kind)| (name, kind))
    }

    /// Check every occurrence against a message signature or a binding catalog.
    /// The catalog may contain additional bindings.
    pub fn validate(&self, declarations: &BTreeMap<String, Kind>) -> Result<(), Diagnostic> {
        for (offset, name, kind) in self.slots() {
            match declarations.get(name) {
                None => return Err(error(offset, "unknown placeholder")),
                Some(expected) if *expected != kind => {
                    return Err(error(
                        offset,
                        "placeholder type differs from its declaration",
                    ));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Canonicalize a bounded Java client locale such as `de_at` to an authored tag like `de-AT`.
pub fn normalize_locale(locale: &str) -> Option<String> {
    if locale.len() > 9 {
        return None;
    }
    let (language, region) = match locale.split_once(['-', '_']) {
        Some((language, region)) => (language, Some(region)),
        None => (locale, None),
    };
    if !(2..=4).contains(&language.len()) || !language.bytes().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let mut tag = language.to_ascii_lowercase();
    if let Some(region) = region {
        if !((2..=4).contains(&region.len()) && region.bytes().all(|c| c.is_ascii_alphabetic())
            || region.len() == 3 && region.bytes().all(|c| c.is_ascii_digit()))
        {
            return None;
        }
        tag.push('-');
        if region.len() == 4 {
            tag.push_str(&region[..1].to_ascii_uppercase());
            tag.push_str(&region[1..].to_ascii_lowercase());
        } else {
            tag.push_str(&region.to_ascii_uppercase());
        }
    }
    Some(tag)
}
