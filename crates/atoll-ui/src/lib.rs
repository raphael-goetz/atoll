//! Shared Studio components. Mount [`UiRoot`] once around the app, or serve
//! [`stylesheet`] yourself and give the application root class `ui`.
//! Owners supply authorized data, route destinations and operation handlers.
//! Prefer stable, document-unique IDs and keep drafts keyed by [`Scope`].

mod comms;
mod controls;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod css_audit;
mod data;
mod display;
mod editor;
mod forms;
mod game;
mod icons;
mod media;
mod motion;
mod network;
mod overlay;
pub mod page;
mod palette;
mod panes;
pub mod preferences;
mod sections;
mod shell;
mod state;
mod theme;
mod toast;
mod toolbar;

pub use comms::*;
pub(crate) use controls::focus as focus_id;
pub use controls::*;
pub use data::*;
pub use display::*;
pub use editor::*;
pub use forms::*;
pub use game::*;
pub use icons::*;
pub use media::*;
pub use motion::*;
pub use network::*;
pub use overlay::*;
pub use palette::*;
pub use panes::*;
pub use sections::*;
pub use shell::*;
pub use state::*;
pub use theme::*;
pub use toast::*;
pub use toolbar::*;

use dioxus::prelude::*;

/// Current connection and last confirmed time, announced independently of telemetry.
#[component]
pub fn ConnectionStatus(connection: Connection) -> Element {
    let (status, label, time) = match connection {
        Connection::Connected => (Status::Healthy, "Connected", None),
        Connection::Reconnecting { last_updated } => {
            (Status::Stale, "Reconnecting", Some(last_updated))
        }
        Connection::Offline { last_updated } => (Status::Offline, "Offline", Some(last_updated)),
    };
    rsx! {
        span { class: "ui-row ui-connection", role: "status", aria_atomic: "true",
            StatusPill { status, label }
            if let Some(time) = time { span { class: "ui-caption", "Last updated {time}" } }
        }
    }
}

const TOKENS: &str = include_str!("../../../design/tokens.css");

/// Tokens, fonts, base typography, focus, icons and static button links.
/// For server-rendered pages that do not mount the Studio shell or widgets.
pub fn static_page_stylesheet() -> String {
    [TOKENS, theme::CSS, controls::BUTTON_CSS].join("\n")
}

/// Generated tokens, local font faces and shared component rules.
///
/// Serve `design/fonts/` as `fonts/` next to this sheet (or next to the
/// document when using [`UiRoot`]). Studio rewrites these URLs at build time.
pub fn stylesheet() -> String {
    [
        TOKENS,
        theme::PICKER_CSS,
        theme::CSS,
        toast::CSS,
        overlay::CSS,
        overlay::MENU_CSS,
        palette::CSS,
        shell::CSS,
        shell::frame::CSS,
        shell::pagination::CSS,
        shell::progress::CSS,
        shell::switching::CSS,
        controls::BUTTON_CSS,
        controls::CSS,
        toolbar::CSS,
        controls::TREE_CSS,
        controls::checks::CSS,
        controls::slider::CSS,
        &forms::stylesheet(),
        data::CSS,
        &display::stylesheet(),
        data::TABLE_CSS,
        data::CHART_CSS,
        &network::stylesheet(),
        panes::CSS,
        panes::EDITOR_CSS,
        panes::SPLIT_CSS,
        &editor::stylesheet(),
        &sections::stylesheet(),
        &game::stylesheet(),
        &comms::stylesheet(),
        &motion::stylesheet(),
        &media::stylesheet(),
        page::CSS,
    ]
    .join("\n")
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::{fs, path::Path};

    #[test]
    fn static_pages_keep_focus_and_game_links_without_editor_controls() {
        let css = super::static_page_stylesheet();
        assert!(css.contains(".ui :focus-visible") && css.contains(".ui-btn.ui-game-frame"));
        assert!(css.contains(".ui-icon") && css.contains("prefers-reduced-motion"));
        assert!(!css.contains(".ui-theme-picker") && !css.contains(".ui-input-row"));
    }

    #[test]
    fn every_scroll_container_is_a_containing_block() {
        assert_eq!(
            crate::css_audit::violations(&super::stylesheet()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn stylesheet_uses_only_bundled_font_faces() -> std::io::Result<()> {
        let sheet = super::stylesheet();
        let design = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design");
        let mut bytes = 0;
        let mut families = Vec::new();
        for rule in sheet.split("@font-face {").skip(1) {
            let face = rule.split_once('}').unwrap().0;
            assert!(face.contains("font-display: swap;"));
            assert_eq!(face.matches("url(").count(), 1);
            let url = face
                .split_once("url(\"")
                .unwrap()
                .1
                .split_once('"')
                .unwrap()
                .0;
            assert!(url.starts_with("fonts/") && url.ends_with(".woff2"));
            let path = design.join(url);
            let font = fs::read(&path)?;
            assert!(font.starts_with(b"wOF2"));
            bytes += font.len();
            let license = fs::read_to_string(path.with_file_name("OFL.txt"))?;
            assert!(license.contains("SIL OPEN FONT LICENSE"));
            families.push(
                face.split_once("font-family: \"")
                    .unwrap()
                    .1
                    .split_once('"')
                    .unwrap()
                    .0,
            );
        }
        assert_eq!(
            families,
            ["Jersey 10", "Tiny5", "Noto Sans", "Noto Sans Mono"]
        );
        assert!(bytes < 600_000, "{bytes} bytes of web fonts");
        Ok(())
    }
}
