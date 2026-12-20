//! Inert game text. Only palette entries and validated RGB values produce CSS.

use dioxus::prelude::*;
use std::borrow::Cow;

// Indexed by the legacy hexadecimal color code. The second value is the
// percentage of white needed for AA on the darkest Studio game panels.
const PALETTE: [(&str, u8); 16] = [
    ("black", 56),
    ("dark-blue", 54),
    ("dark-green", 0),
    ("dark-aqua", 0),
    ("dark-red", 48),
    ("dark-purple", 45),
    ("gold", 0),
    ("gray", 0),
    ("dark-gray", 35),
    ("blue", 30),
    ("green", 0),
    ("aqua", 0),
    ("red", 0),
    ("light-purple", 0),
    ("yellow", 0),
    ("white", 0),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ink {
    Named(usize),
    Rgb(u32),
}

impl Ink {
    fn css(self) -> String {
        let (base, white) = match self {
            Self::Named(index) => {
                let (name, white) = PALETTE[index];
                (format!("var(--chat-{name})"), white)
            }
            Self::Rgb(rgb) => (format!("#{rgb:06X}"), lift(rgb)),
        };
        if white == 0 {
            base
        } else {
            format!("color-mix(in srgb, {base}, var(--chat-white) {white}%)")
        }
    }
}

fn luminance(rgb: u32, white: u8) -> f64 {
    let channel = |shift: u32| {
        let byte = f64::from((rgb >> shift) & 255);
        let c = (byte + (255.0 - byte) * f64::from(white) / 100.0).round() / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

// Match the lightest supported background (the dark theme's raised row).
fn lift(rgb: u32) -> u8 {
    let minimum = (luminance(0x262626, 0) + 0.05) * 4.5 - 0.05;
    (0..=56)
        .step_by(4)
        .find(|&white| luminance(rgb, white) >= minimum)
        .unwrap_or(56)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Color(Ink),
    Bold,
    Italic,
    Underlined,
    Strikethrough,
    Obfuscated,
    Reset,
}

impl Format {
    fn legacy(code: char) -> Option<Self> {
        Some(match code.to_ascii_lowercase() {
            'k' => Self::Obfuscated,
            'l' => Self::Bold,
            'm' => Self::Strikethrough,
            'n' => Self::Underlined,
            'o' => Self::Italic,
            'r' => Self::Reset,
            _ => Self::Color(Ink::Named(code.to_digit(16)? as usize)),
        })
    }

    fn tag(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        Some(match lower.as_str() {
            "bold" => Self::Bold,
            "italic" => Self::Italic,
            "underlined" => Self::Underlined,
            "strikethrough" => Self::Strikethrough,
            "obfuscated" => Self::Obfuscated,
            "reset" => Self::Reset,
            _ => {
                if let Some(hex) = name.strip_prefix('#') {
                    if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                        return None;
                    }
                    Self::Color(Ink::Rgb(u32::from_str_radix(hex, 16).ok()?))
                } else {
                    let token = lower.replace('_', "-");
                    let index = PALETTE.iter().position(|&(color, _)| color == token)?;
                    Self::Color(Ink::Named(index))
                }
            }
        })
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Style {
    ink: Option<Ink>,
    bold: bool,
    italic: bool,
    underlined: bool,
    strikethrough: bool,
    obfuscated: bool,
}

impl Style {
    fn apply(&mut self, format: Format) {
        match format {
            Format::Color(ink) => self.ink = Some(ink),
            Format::Bold => self.bold = true,
            Format::Italic => self.italic = true,
            Format::Underlined => self.underlined = true,
            Format::Strikethrough => self.strikethrough = true,
            Format::Obfuscated => self.obfuscated = true,
            Format::Reset => *self = Self::default(),
        }
    }

    pub(crate) fn render(self, part: &str) -> Element {
        if self == Self::default() {
            return rsx! { "{part}" };
        }
        rsx! {
            span {
                class: "ui-chat-run",
                class: if self.ink.is_some() { "ui-chat-color" },
                class: if self.bold { "ui-chat-bold" },
                class: if self.italic { "ui-chat-italic" },
                class: if self.underlined { "ui-chat-underlined" },
                class: if self.strikethrough { "ui-chat-strikethrough" },
                color: self.ink.map(Ink::css),
                if self.obfuscated {
                    span { class: "ui-sr-only", "{part}" }
                    span { class: "ui-chat-obfuscated", aria_hidden: "true",
                        "data-first": scramble(part, 0), "data-second": scramble(part, 5) }
                } else {
                    "{part}"
                }
            }
        }
    }
}

fn scramble(part: &str, offset: usize) -> String {
    const GLYPHS: &[u8] = b"8ZQ53KX7HM29";
    part.chars()
        .enumerate()
        .map(|(i, c)| {
            if c.is_whitespace() {
                c
            } else {
                char::from(GLYPHS[(i + offset) % GLYPHS.len()])
            }
        })
        .collect()
}

// Iterate rather than recursing. Restrict lookahead to the longest valid tag
// so a long line of unmatched '<' characters still takes linear time.
fn runs(text: &str, transcript: bool) -> impl Iterator<Item = (&str, Style)> {
    let mut stack: Vec<(Format, Style)> = Vec::new();
    let mut style = Style::default();
    let mut start = 0;
    let markers = text.match_indices(['§', '<']).chain([(text.len(), "")]);
    markers.filter_map(move |(at, marker)| {
        let previous = style;
        let after = at + marker.len();
        let rest = &text[after..];
        let end = match marker {
            "§" => {
                let code = rest.chars().next()?;
                let format = Format::legacy(code)?;
                // Legacy colors replace decorations. A full reset also ends
                // all open tag scopes, so a later close cannot revive them.
                if matches!(format, Format::Color(_)) {
                    style = Style::default();
                } else if format == Format::Reset {
                    stack.clear();
                }
                if !transcript || matches!(format, Format::Color(_) | Format::Reset) {
                    style.apply(format);
                }
                after + code.len_utf8()
            }
            "<" if !transcript => {
                let len = rest.bytes().take(15).position(|byte| byte == b'>')?;
                let name = &rest[..len];
                if let Some(close) = name.strip_prefix('/') {
                    let format = Format::tag(close)?;
                    if stack.last()?.0 != format {
                        return None;
                    }
                    style = stack.pop()?.1;
                } else {
                    let format = Format::tag(name)?;
                    if format == Format::Reset {
                        stack.clear();
                    } else {
                        stack.push((format, style));
                    }
                    style.apply(format);
                }
                after + len + 1
            }
            "" => at,
            _ => return None,
        };
        let part = &text[start..at];
        start = end;
        (!part.is_empty()).then_some((part, previous))
    })
}

/// Visible text for accessible names and copying. Unknown markers remain
/// literal. Obfuscated runs retain their original text for assistive tools.
pub fn chat_plain_text(text: &str) -> Cow<'_, str> {
    if text.contains(['§', '<']) {
        Cow::Owned(runs(text, false).map(|(part, _)| part).collect())
    } else {
        Cow::Borrowed(text)
    }
}

pub(crate) fn transcript_runs(text: &str) -> impl Iterator<Item = (&str, Style)> {
    runs(text, true)
}

/// Game text with legacy section-sign codes and nested color and decoration
/// tags. Set `integrated` on an existing dark game panel to inherit its ink and
/// backdrop. Set `transcript` for terminal output with legacy colors only,
/// literal tags, inherited wrapping and no text obfuscation.
#[component]
pub fn ChatText(
    #[props(into)] text: String,
    #[props(default)] integrated: bool,
    #[props(default)] transcript: bool,
) -> Element {
    rsx! {
        span {
            class: "ui-chat-text",
            class: if !integrated { "ui-chat-bed" },
            class: if !transcript { "ui-chat-preview" },
            for (part, style) in runs(&text, transcript) { {style.render(part)} }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-chat-bed { background:var(--chat-black); color:var(--chat-white) }
.ui-chat-preview { white-space:pre-wrap; overflow-wrap:anywhere; font-synthesis:weight style }
.ui-chat-bold { font-weight:700 }
.ui-chat-italic { font-style:italic }
.ui-chat-underlined { text-decoration-line:underline }
.ui-chat-strikethrough { text-decoration-line:line-through }
.ui-chat-underlined.ui-chat-strikethrough { text-decoration-line:underline line-through }
.ui-chat-obfuscated::before {
  content:attr(data-first); font-family:var(--font-mono);
  animation:ui-chat-scramble var(--motion-slow) steps(1,end) 8;
}
@keyframes ui-chat-scramble { 50% { content:attr(data-second) } }
@media (prefers-reduced-motion: reduce) {
  .ui-chat-obfuscated::before { animation:none }
}
.ui-chat-samples {
  color:var(--text); background:var(--surface); padding:var(--space-6);
  border:var(--stroke-hairline) solid var(--card-edge);
}
.ui-chat-samples dl { display:grid; gap:var(--space-2) }
.ui-chat-samples dl > div { display:flex; flex-wrap:wrap; gap:var(--space-2); align-items:baseline }
.ui-chat-samples dt { flex:0 0 8rem }
.ui-chat-samples dd { flex:1 1 22rem; margin:0 }
.ui-chat-palette {
  display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,7.75rem),1fr));
  gap:var(--space-2); border-top:var(--stroke-hairline) solid var(--border);
  padding-top:var(--space-4);
  font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:uppercase;
}
"#;

#[cfg(feature = "gallery")]
#[component]
pub(super) fn ChatGallery() -> Element {
    rsx! {
        h3 { "Chat formatting" }
        div { class: "ui-chat-samples ui-stack", "data-theme": "dark",
            dl {
                for (kind, message) in [
                    ("Legacy", "§6§lCheckpoint §r· §a+12 shells §r· §bNext stop, the east pier"),
                    ("Nested tags", "<#82EECE>Follow the <bold>coral <italic>trail</italic></bold> to the <underlined>cove</underlined>.</#82EECE>"),
                    ("Clue", "<gray><strikethrough>Low tide</strikethrough></gray>  <gold>High tide<reset> reveals <obfuscated>Hidden Bay</obfuscated>."),
                    ("Literal input", "<unknown> and §? stay visible."),
                ] {
                    div {
                        dt { class: "ui-caption", "{kind}" }
                        dd { ChatText { text: message, integrated: true } }
                    }
                }
            }
            div { class: "ui-chat-palette",
                for (index, (token, _)) in PALETTE.iter().enumerate() {
                    ChatText { text: format!("§{index:x}{}", token.replace('-', " ")), integrated: true }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_codes_and_named_tags_share_the_palette() {
        let message = "§00§11§22§33§44§55§66§77§88§99§Aa§Bb§Cc§Dd§Ee§Ff§r.";
        assert_eq!(chat_plain_text(message), "0123456789abcdef.");
        for (index, (name, _)) in PALETTE.iter().enumerate() {
            let code = format!("§{index:x}ink");
            let tag = format!("<{}>ink</{name}>", name.replace('-', "_"));
            assert_eq!(
                runs(&code, false).collect::<Vec<_>>(),
                runs(&tag, false).collect::<Vec<_>>()
            );
            assert_eq!(
                runs(&code, false).next().unwrap().1.ink,
                Some(Ink::Named(index))
            );
        }
    }

    #[test]
    fn nested_tags_restore_outer_ink_and_decorations() {
        let text = "<gold>A<bold>B<#87eE50><italic>C</italic></#87ee50>D</bold>E</gold>F";
        let parts = runs(text, false).collect::<Vec<_>>();
        assert_eq!(chat_plain_text(text), "ABCDEF");
        let gold = Style {
            ink: Some(Ink::Named(6)),
            ..Style::default()
        };
        let bold = Style { bold: true, ..gold };
        let inner = Style {
            ink: Some(Ink::Rgb(0x87ee50)),
            italic: true,
            ..bold
        };
        assert_eq!(
            parts,
            [
                ("A", gold),
                ("B", bold),
                ("C", inner),
                ("D", bold),
                ("E", gold),
                ("F", Style::default())
            ]
        );
    }

    #[test]
    fn reset_ends_all_scopes_and_legacy_colors_clear_decorations() {
        for reset in ["§R", "<reset>"] {
            let text = format!("<gold><bold>§k§m§n§oA{reset}B");
            let parts = runs(&text, false).collect::<Vec<_>>();
            assert_eq!(parts.len(), 2);
            let style = parts[0].1;
            assert!(
                style.bold
                    && style.obfuscated
                    && style.strikethrough
                    && style.underlined
                    && style.italic
            );
            assert_eq!(parts[1], ("B", Style::default()));
        }
        let style = runs("§l§m§cRed", false).next().unwrap().1;
        assert_eq!(
            style,
            Style {
                ink: Some(Ink::Named(12)),
                ..Style::default()
            }
        );
    }

    #[test]
    fn malformed_markers_and_mismatched_closers_remain_literal() {
        for text in [
            "<#abc> <#+12345> <#GGGGGG> <#00000000>",
            "§?§🚀§ <plain> </red> </reset> <bold",
            "<script> 🌊 <#000000;background:red> §",
        ] {
            assert_eq!(chat_plain_text(text), text);
        }
        assert_eq!(chat_plain_text("<bold>A</italic>B</bold>"), "A</italic>B");
        assert_eq!(chat_plain_text("<strikethrough>X</strikethrough>Y"), "XY");
        assert_eq!(chat_plain_text("§a§r<reset>"), "");
    }

    #[test]
    fn chat_ink_meets_aa_on_terminal_and_selected_row() {
        let css = include_str!("../../../../design/tokens.css");
        let rgb = |palette: &str, name: &str| {
            let prefix = format!("--{name}: #");
            let hex = palette.split_once(&prefix).unwrap().1;
            u32::from_str_radix(&hex[..6], 16).unwrap()
        };
        let dark = css.split_once("[data-theme=\"dark\"] {").unwrap().1;
        for background in ["canvas", "raised"].map(|name| luminance(rgb(dark, name), 0)) {
            for (name, white) in PALETTE {
                let ink = luminance(rgb(css, &format!("chat-{name}")), white);
                let ratio = (ink + 0.05) / (background + 0.05);
                assert!(ratio >= 4.5, "{name} has contrast {ratio}");
            }
            for color in [0, 0x102316, 0x5555ff, 0xff0000, 0x92e3ad, 0xffffff] {
                let ink = luminance(color, lift(color));
                assert!((ink + 0.05) / (background + 0.05) >= 4.5);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn preview_escapes_markup_and_exposes_a_static_obfuscation_alternative() {
        let html = dioxus::ssr::render_element(rsx! {
            ChatText { text: "<red><bold><img></bold></red> <#44ffdd>§n§mwave§r §kCove" }
        });
        assert!(html.contains("&#60;img&#62;") && !html.contains("<img>"));
        assert!(html.contains("var(--chat-red)") && html.contains("#44FFDD"));
        for class in ["bold", "underlined", "strikethrough", "obfuscated"] {
            assert!(html.contains(&format!("ui-chat-{class}")));
        }
        assert!(html.contains("aria-hidden=\"true\"") && html.contains("ui-sr-only\">Cove"));
        let reduced = CSS.split_once("prefers-reduced-motion: reduce").unwrap().1;
        assert!(reduced.contains(".ui-chat-obfuscated::before { animation:none }"));
    }
}
