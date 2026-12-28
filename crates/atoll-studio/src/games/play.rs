//! How players reach an open game without its address.

use atoll_ui::{Button, ButtonVariant, Glyph, use_copy};
use dioxus::prelude::*;

fn command(key: &str) -> String {
    format!("/play {key}")
}

/// For the review before a game opens.
pub(super) fn sentence(key: &str, host: &str) -> String {
    format!("Players reach it with {} or at {host}.", command(key))
}

/// Follows the address of an open game.
#[component]
pub(super) fn PlayLine(game: String) -> Element {
    let command = command(&game);
    let (copy, feedback) = use_copy(command.clone());
    rsx! {
        p { class:"ui-page-detail",
            "Players can type " code { "{command}" } " in the lobby "
            Button { label:"Copy {command}",icon_only:true,variant:ButtonVariant::Quiet,
                icon:if feedback() == "Copied" { Glyph::Check } else { Glyph::Copy },on_press:copy }
            span { role:"status","{feedback}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_open_game_names_its_command_and_offers_to_copy_it() {
        let html = dioxus::ssr::render_element(rsx! { PlayLine { game:"sky-steps" } });
        let text: String = html
            .split('<')
            .filter_map(|tag| tag.split_once('>').map(|(_, text)| text))
            .collect();
        assert!(
            text.contains("Players can type /play sky-steps in the lobby"),
            "{text}"
        );
        assert!(html.contains("Copy /play sky-steps"), "{html}");
        assert_eq!(
            sentence("sky-steps", "play-sky-steps.localhost"),
            "Players reach it with /play sky-steps or at play-sky-steps.localhost."
        );
    }
}
