//! Terminal search and copy use the same visible runs as the game renderer.
//! Only server output reaches this adapter. Commands and drafts stay literal.

use super::highlighted;
use crate::{ChatText, game::chat::transcript_runs};
use dioxus::prelude::*;
use std::borrow::Cow;

pub(super) fn plain(text: &str) -> Cow<'_, str> {
    if text.contains('§') {
        Cow::Owned(transcript_runs(text).map(|(part, _)| part).collect())
    } else {
        Cow::Borrowed(text)
    }
}

pub(super) fn formatted(text: &str, query: &str) -> Element {
    if !text.contains('§') {
        return highlighted(text, query);
    }
    if query.is_empty() {
        return rsx! { ChatText { text, transcript: true, integrated: true } };
    }

    // Work in the same byte offsets as copy and filtering. A match can extend
    // through several color changes, but should produce just one mark.
    let visible = plain(text);
    let mut matches = visible.match_indices(query).peekable();
    let mut nodes = Vec::new();
    let mut cursor = 0;
    let mut end = 0;
    for (part, style) in transcript_runs(text) {
        end += part.len();
        while let Some(&(start, matched)) = matches.peek()
            && start < end
        {
            if cursor < start {
                nodes.push(style.render(&visible[cursor..start]));
            }
            nodes.push(rsx! { mark { "{matched}" } });
            cursor = start + matched.len();
            matches.next();
        }
        if cursor < end {
            nodes.push(style.render(&visible[cursor..end]));
            cursor = end;
        }
    }
    rsx! { for node in nodes { {node} } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_ignores_decorations_and_keeps_angle_brackets_literal() {
        assert_eq!(plain("§a§k🌊§lready§R §?§🚀§"), "🌊ready §?§🚀§");
        assert_eq!(plain("§r§b"), "");
        assert_eq!(plain("<red>§cLog§r</red>"), "<red>Log</red>");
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

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn server_output_cannot_hide_text() {
        let html = dioxus::ssr::render_element(formatted("§a<red>§kSecret§l!</red>", ""));
        assert!(html.contains("ui-chat-text") && html.contains("var(--chat-green)"));
        assert!(html.contains("&#60;red&#62;") && html.contains("Secret"));
        assert!(!html.contains("ui-chat-obfuscated") && !html.contains("ui-chat-bold"));
    }
}
