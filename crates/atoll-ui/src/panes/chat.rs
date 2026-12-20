//! A small allowlist for server output. Commands and drafts stay literal.

use super::highlighted;
use dioxus::prelude::*;
use std::borrow::Cow;

#[derive(Clone, Copy)]
struct Ink {
    token: &'static str,
    white: u8,
}

impl Ink {
    const fn new(token: &'static str, white: u8) -> Self {
        Self { token, white }
    }

    fn css(self) -> String {
        let Self { token, white } = self;
        if white == 0 {
            format!("var(--chat-{token})")
        } else {
            format!("color-mix(in srgb, var(--chat-{token}), var(--chat-white) {white}%)")
        }
    }
}

// Indexed by the hexadecimal color code. Lift only colors that need contrast
// on the terminal bed and its highlighted row, which stay dark in both themes.
const PALETTE: [Ink; 16] = [
    Ink::new("black", 56),
    Ink::new("dark-blue", 54),
    Ink::new("dark-green", 0),
    Ink::new("dark-aqua", 0),
    Ink::new("dark-red", 48),
    Ink::new("dark-purple", 45),
    Ink::new("gold", 0),
    Ink::new("gray", 0),
    Ink::new("dark-gray", 35),
    Ink::new("blue", 30),
    Ink::new("green", 0),
    Ink::new("aqua", 0),
    Ink::new("red", 0),
    Ink::new("light-purple", 0),
    Ink::new("yellow", 0),
    Ink::new("white", 0),
];

fn runs(text: &str) -> impl Iterator<Item = (&str, Option<Ink>)> {
    let controls = text.match_indices('§').filter_map(move |(at, marker)| {
        let after = at + marker.len();
        let code = text[after..].chars().next()?.to_ascii_lowercase();
        // Keep unknown or incomplete sequences as ordinary text.
        (code.is_ascii_hexdigit() || matches!(code, 'k'..='o' | 'r')).then_some((
            at,
            after + code.len_utf8(),
            code,
        ))
    });
    let mut start = 0;
    let mut ink = None;
    controls
        .chain(std::iter::once((text.len(), text.len(), 'r')))
        .filter_map(move |(at, after, code)| {
            let part = &text[start..at];
            let previous = ink;
            start = after;
            // Ignore decoration codes, including obfuscation. Never hide text.
            if let Some(index) = code.to_digit(16) {
                ink = Some(PALETTE[index as usize]);
            } else if code == 'r' {
                ink = None;
            }
            (!part.is_empty()).then_some((part, previous))
        })
}

pub(super) fn plain(text: &str) -> Cow<'_, str> {
    if text.contains('§') {
        Cow::Owned(runs(text).map(|(part, _)| part).collect())
    } else {
        Cow::Borrowed(text)
    }
}

fn colored(part: &str, ink: Option<Ink>) -> Element {
    match ink {
        Some(ink) => rsx! { span { class: "ui-chat-color", color: ink.css(), "{part}" } },
        None => rsx! { "{part}" },
    }
}

pub(super) fn formatted(text: &str, query: &str) -> Element {
    if !text.contains('§') {
        return highlighted(text, query);
    }
    if query.is_empty() {
        return rsx! { for (part, ink) in runs(text) { {colored(part, ink)} } };
    }

    // Work in the same byte offsets as copy and filtering. A match can extend
    // through several color changes, but should produce just one mark.
    let visible = plain(text);
    let mut matches = visible.match_indices(query).peekable();
    let mut nodes = Vec::new();
    let mut cursor = 0;
    let mut end = 0;
    for (part, ink) in runs(text) {
        end += part.len();
        while let Some(&(start, matched)) = matches.peek()
            && start < end
        {
            if cursor < start {
                nodes.push(colored(&visible[cursor..start], ink));
            }
            nodes.push(rsx! { mark { "{matched}" } });
            cursor = start + matched.len();
            matches.next();
        }
        if cursor < end {
            nodes.push(colored(&visible[cursor..end], ink));
            cursor = end;
        }
    }
    rsx! { for node in nodes { {node} } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_codes_map_to_the_chat_palette_and_reset() {
        let message = "§00§11§22§33§44§55§66§77§88§99§Aa§Bb§Cc§Dd§Ee§Ff§r.";
        assert_eq!(plain(message), "0123456789abcdef.");
        let names = runs(message)
            .map(|(_, ink)| ink.map_or("default", |ink| ink.token))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "black",
                "dark-blue",
                "dark-green",
                "dark-aqua",
                "dark-red",
                "dark-purple",
                "gold",
                "gray",
                "dark-gray",
                "blue",
                "green",
                "aqua",
                "red",
                "light-purple",
                "yellow",
                "white",
                "default",
            ]
        );
        assert_eq!(plain("§a§k🌊§lready§R §?§🚀§"), "🌊ready §?§🚀§");
        assert_eq!(plain("§r§b"), "");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn search_marks_whole_visible_matches_and_escapes_server_text() {
        let html = dioxus::ssr::render_element(formatted("§c<alert> §aSp§Bä§Rn Spän§9!", "Spän"));
        assert_eq!(html.matches("<mark>Spän</mark>").count(), 2);
        assert!(html.contains("&#60;alert&#62;"));
        assert!(html.contains("var(--chat-red)") && html.contains("var(--chat-blue)"));
        assert!(!html.contains('§'));
    }

    #[test]
    fn chat_ink_meets_aa_on_terminal_and_selected_row() {
        let css = include_str!("../../../../design/tokens.css");
        let linear = |channel: f64| {
            let value = channel / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        let luminance = |palette: &str, name: &str, white: f64| {
            let prefix = format!("--{name}: #");
            let hex = palette.split_once(&prefix).unwrap().1;
            let channel = |start: usize| {
                let byte = u8::from_str_radix(&hex[start..start + 2], 16).unwrap();
                linear((f64::from(byte) * (1.0 - white) + 255.0 * white).round())
            };
            0.2126 * channel(0) + 0.7152 * channel(2) + 0.0722 * channel(4)
        };
        let dark = css.split_once("[data-theme=\"dark\"] {").unwrap().1;
        let backgrounds = ["canvas", "raised"].map(|name| luminance(dark, name, 0.0));
        for ink in PALETTE {
            let text = luminance(
                css,
                &format!("chat-{}", ink.token),
                f64::from(ink.white) / 100.0,
            );
            for background in backgrounds {
                let ratio = (text + 0.05) / (background + 0.05);
                assert!(ratio >= 4.5, "{} has contrast {ratio}", ink.token);
            }
        }
    }
}
