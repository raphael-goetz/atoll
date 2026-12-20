//! Composable previews of the four text layers in a player's field of view.

use super::{ChatText, chat_plain_text};
use crate::Progress;
use dioxus::prelude::*;

/// Fill colors available for a boss bar, independent of the title's chat colors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BossbarColor {
    /// Pink.
    #[default]
    Pink,
    /// Blue.
    Blue,
    /// Red.
    Red,
    /// Green.
    Green,
    /// Yellow.
    Yellow,
    /// Purple.
    Purple,
    /// White.
    White,
}

impl BossbarColor {
    fn ink(self) -> &'static str {
        match self {
            Self::Pink => "var(--chat-light-purple)",
            Self::Blue => "var(--chat-blue)",
            Self::Red => "var(--chat-red)",
            Self::Green => "var(--chat-green)",
            Self::Yellow => "var(--chat-yellow)",
            Self::Purple => "color-mix(in srgb,var(--chat-light-purple) 40%,var(--chat-blue))",
            Self::White => "var(--chat-white)",
        }
    }
}

/// Notch layout. The fill can stop partway through a segment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BossbarSegments {
    /// A single uninterrupted bar.
    #[default]
    Continuous,
    /// Six segments.
    Six,
    /// Ten segments.
    Ten,
    /// Twelve segments.
    Twelve,
    /// Twenty segments.
    Twenty,
}

impl BossbarSegments {
    fn count(self) -> u8 {
        match self {
            Self::Continuous => 1,
            Self::Six => 6,
            Self::Ten => 10,
            Self::Twelve => 12,
            Self::Twenty => 20,
        }
    }
}

/// Top-center health or event bar. `progress` is a percentage clamped to 0–100.
/// Omit it while loading. The accessible name excludes chat control codes.
#[component]
pub fn Bossbar(
    title: String,
    progress: Option<f64>,
    #[props(default)] color: BossbarColor,
    #[props(default)] segments: BossbarSegments,
) -> Element {
    let name = chat_plain_text(&title);
    let label = if name.trim().is_empty() {
        "Boss bar".to_owned()
    } else {
        name.into_owned()
    };
    let count = segments.count();
    let style = vec![
        Attribute::new("--boss-ink", color.ink(), Some("style"), false),
        Attribute::new("--boss-segments", count.to_string(), Some("style"), false),
    ];
    rsx! {
        div {
            class: "ui-bossbar", "data-segments": "{count}",
            ..style,
            span { aria_hidden: "true", ChatText { text: title, integrated: true } }
            Progress { label, value: progress }
        }
    }
}

/// Right-hand objective sidebar. Keeps the first 15 lines in source order,
/// including blank spacer lines. All text accepts chat formatting.
#[component]
pub fn Scoreboard(title: String, lines: Vec<String>) -> Element {
    rsx! {
        div { class: "ui-scoreboard", role: "group", aria_label: "Scoreboard",
            div { class: "ui-scoreboard-title", ChatText { text: title, integrated: true } }
            if !lines.is_empty() {
                ol { role: "list",
                    for line in lines.into_iter().take(15) {
                        li { ChatText { text: line, integrated: true } }
                    }
                }
            }
        }
    }
}

/// A centered announcement and optional subtitle. Both accept chat formatting.
#[component]
pub fn Title(title: String, subtitle: Option<String>) -> Element {
    rsx! {
        div { class: "ui-hud-title",
            div { ChatText { text: title, integrated: true } }
            if let Some(text) = subtitle {
                div { class: "ui-hud-subtitle", ChatText { text, integrated: true } }
            }
        }
    }
}

/// A short, chat-formatted message above the player's hotbar.
#[component]
pub fn ActionBar(text: String) -> Element {
    rsx! {
        div { class: "ui-action-bar", ChatText { text, integrated: true } }
    }
}

/// A responsive game viewport over a decorative harbor at dusk. Supply at most
/// one each of [`Bossbar`], [`Title`], [`Scoreboard`] and [`ActionBar`] as children.
/// Narrow previews move the sidebar below the announcement to avoid overlap.
#[component]
pub fn HudPreview(
    #[props(default = "Heads-up display preview".to_owned())] label: String,
    children: Element,
) -> Element {
    rsx! {
        div { class: "ui-hud-preview", role: "group", aria_label: label,
            Harbor {}
            div { class: "ui-hud-layers", {children} }
        }
    }
}

// One SVG unit is one pixel of the scene. The sky and water meet at row 69.
// Anchor the crop on the ship so a narrow preview still has a focal point.
#[component]
fn Harbor() -> Element {
    rsx! {
        svg {
            class: "ui-hud-harbor", view_box: "0 0 240 120", preserve_aspect_ratio: "xMinYMid slice",
            shape_rendering: "crispEdges", "aria-hidden": "true", "focusable": "false",
            // Stars, sunset and bands of cloud.
            path { fill: "#f6d4fb", d: "M5 10h1v1H5z M16 20h1v1h-1z M37 8h1v1h-1z M62 15h1v1h-1z M77 4h1v1h-1z M154 17h1v1h-1z M201 7h1v1h-1z M211 25h1v1h-1z M233 15h1v1h-1z M181 11h1v2h2v1h-2v2h-1v-2h-2v-1h2z" }
            path { fill: "#fff2bc", d: "M46 39h9v2h4v3h2v3h2v9h-2v3h-2v3h-4v2h-9v-2h-4v-3h-2v-3h-2v-9h2v-3h2v-3h4z" }
            path { fill: "#ffa784", d: "M0 37h15v-3h7v3h6v2H0z M33 54h17v1H33z M53 58h13v-2h14v3H53z M142 45h28v-3h13v3h8v2h-49z M190 30h18v-3h14v2h18v3h-50z" }
            path { fill: "#bc76ad", d: "M0 27h10v-2h5v-2h12v3h9v2h13v1H0z M61 34h13v-2h12v-2h8v3h16v2H61z M158 26h11v-3h18v2h9v2h-38z" }
            // Distant headlands fade towards the light.
            path { fill: "#aa5a7a", d: "M0 69V51h10v4h8v3h9v5h13v3h8v3z M54 69v-2h9v-4h8v-3h8v-4h6v-3h14v6h12v3h9v3h22v-6h10v-4h14v-4h6v-5h12v6h15v-9h17v4h24v22z" }
            path { fill: "#654375", d: "M0 70V55h7v4h5v6h11v5z M75 70v-3h15v-4h8v-2h10v4h11v2h7v3z M137 70v-5h11v-3h8v-5h10v-3h13v2h12v-4h10v-9h10v-5h12v3h17v29z" }
            // Ripples and a broken column of light on the bay.
            path { fill: "#ffb382", d: "M29 70h40v1H29z M38 72h21v1H38z M40 75h25v1H40z M45 77h11v2H45z M38 80h21v1H38z M49 83h13v1H49z M41 86h12v1H41z M52 89h6v1h-6z M44 92h10v1H44z M54 95h3v1h-3z" }
            path { fill: "#cc83aa", d: "M7 72h12v1H7z M64 81h17v1H64z M83 77h24v1H83z M116 73h22v1h-22z M129 79h27v1h-27z M175 81h14v1h-14z M24 90h7v1h-7z M74 89h18v1H74z M97 92h13v1H97z M119 86h7v1h-7z M147 93h10v1h-10z" }
            path { fill: "#7080c4", d: "M0 87h17v1H0z M22 93h14v1H22z M39 101h9v1h-9z M55 96h25v1H55z M83 103h17v1H83z M104 99h10v1h-10z M124 105h19v1h-19z M161 96h24v1h-24z M179 86h22v1h-22z M204 92h7v1h-7z" }
            // A little two-sailed cutter, pennant and reflected hull.
            path { fill: "#261f47", d: "M24 37h2v41h-2z M9 76h34v2h-3v2h-4v2H15v-2h-4v-2H9z M16 84h17v1H16z M21 87h7v1h-7z" }
            path { fill: "#fb4969", d: "M14 37h11v5h-7v-2h-4z M13 77h26v1H13z" }
            path { fill: "#ffe2a6", d: "M27 44h2v4h2v4h2v4h2v4h2v4h2v4h2v4H27z M21 50h2v21H10v-3h2v-3h2v-4h3v-4h2v-4h2z" }
            path { fill: "#dc8691", d: "M27 49h2v8h2v6h2v5h3v4h-9z M10 68h5v-3h2v-4h2v-4h2v9h-2v3h-2v2h-7z" }
            // A lamp-lit fishing village on the far shore.
            path { fill: "#282652", d: "M135 76v-3h16v-4h12v-5h15v-4h9v-6h18v-6h11v-6h9v-4h15v39z" }
            path { fill: "#23516a", d: "M151 69h12v-5h15v-4h9v-6h18v3h-15v5h-9v5h-15v4h-15z M208 51v-3h8v-6h9v-4h15v4h-12v3h-9v6z" }
            for (x, y) in [(157, 69), (172, 64), (188, 54), (202, 54), (220, 42)] {
                g { transform: "translate({x} {y})",
                    path { fill: "#46315c", d: "M0 0v-8h11v8z" }
                    path { fill: "#191c41", d: "M-2 -7v-2h2v-2h2v-2h2v-2h3v2h2v2h2v2h2v2z" }
                    path { fill: "#ffbf75", d: "M1 -5h3v3H1z M7 -5h2v5H7z" }
                }
            }
            path { fill: "#f2997e", d: "M161 77h6v1h-6z M158 80h5v1h-5z M162 83h3v1h-3z M173 78h8v1h-8z M179 81h4v1h-4z M194 79h7v1h-7z M193 82h4v1h-4z" }
            // Grass-topped foreground, quay and mooring posts.
            path { fill: "#101832", d: "M0 88h13v5h12v6h13v7h20v7h15v7H0z M162 120v-6h13v-7h14v-6h19v-8h15v-6h17v33z" }
            path { fill: "#1c5158", d: "M0 88h13v5h12v6h13v7h20v3H35v-7H22v-6H9v-4H0z M175 107h14v-6h19v-8h15v-6h17v5h-13v5h-15v7h-19v6h-18z" }
            path { fill: "#30756d", d: "M0 86h6v2h7v1H0z M28 98h5v-3h2v4h3v1H28z M190 100h9v-3h2v4h-11z M225 87h4v-6h2v4h2v-7h2v8h5v2h-15z" }
            path { fill: "#191835", d: "M54 108h132v5H54z M65 100h5v20h-5z M87 100h5v20h-5z M149 100h5v20h-5z M170 100h5v20h-5z" }
            path { fill: "#70415e", d: "M54 107h132v2H54z M65 99h5v2h-5z M87 99h5v2h-5z M149 99h5v2h-5z M170 99h5v2h-5z" }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-hud-preview {
  container:ui-hud / inline-size; position:relative; isolation:isolate;
  border:var(--stroke-hairline) solid var(--card-edge);
  background:linear-gradient(#121535,#493a8a 22%,#ca6293 40%,#ffca88 57.5%,
    #955e8c 57.5%,#475194 72%,#151f47);
}
.ui-hud-harbor {
  position:absolute; inset:0; z-index:-1; inline-size:100%; block-size:100%;
  image-rendering:pixelated; pointer-events:none;
}
.ui-hud-layers {
  display:grid; min-block-size:max(22rem,50cqi); padding:clamp(var(--space-3),2cqi,var(--space-6));
  grid-template-areas:"boss boss boss" ". title score" "action action action";
  grid-template-columns:24% minmax(0,1fr) 24%; grid-template-rows:1fr auto 1fr;
  gap:var(--space-3); place-items:center;
}
.ui-hud-layers > .ui-bossbar { grid-area:boss; align-self:start; max-inline-size:26rem }
.ui-hud-layers > .ui-scoreboard { grid-area:score; justify-self:end }
.ui-hud-layers > .ui-hud-title { grid-area:title }
.ui-hud-layers > .ui-action-bar { grid-area:action; align-self:end }
.ui-bossbar,.ui-scoreboard,.ui-hud-title > div,.ui-action-bar {
  max-inline-size:100%; background:rgb(0 0 0 / 88%); color:var(--chat-white);
  font:var(--type-label); letter-spacing:var(--tracking-label);
  text-shadow:var(--shadow-pixel-text); overflow-wrap:anywhere; padding:var(--space-2) var(--space-3);
}
.ui-bossbar {
  display:grid; inline-size:100%; grid-template-columns:minmax(0,1fr) auto;
  align-items:baseline; gap:var(--space-1) var(--space-2);
}
.ui-bossbar .ui-progress { display:contents }
.ui-bossbar .ui-readout-label > :first-child { display:none }
.ui-bossbar .ui-readout-label > :last-child { color:inherit; font:inherit; letter-spacing:inherit }
.ui-bossbar .ui-readout-track {
  grid-column:1 / -1; position:relative; block-size:var(--space-3);
  background:#151526; color:var(--boss-ink); border-color:#89899b;
}
.ui-bossbar .ui-readout-track > span { border-block:var(--stroke-strong) solid rgb(255 255 255 / 35%); border-block-end-color:rgb(0 0 0 / 30%) }
.ui-bossbar:not([data-segments="1"]) .ui-readout-track::after {
  content:""; position:absolute; inset:0;
  background:linear-gradient(to right,#090910 1px,transparent 1px calc(100% - 1px),#090910 calc(100% - 1px))
    0 0 / calc(100% / var(--boss-segments)) 100%;
}
.ui-scoreboard { inline-size:fit-content; padding:0 }
.ui-scoreboard-title {
  color:var(--chat-yellow); text-align:center; background:var(--chat-black);
  padding:var(--space-1) var(--space-3); font-size:1.125rem;
}
.ui-scoreboard ol { list-style:none; margin:0; padding:var(--space-2) var(--space-3) }
.ui-scoreboard li { min-block-size:1lh }
.ui-hud-title { display:flex; flex-direction:column; align-items:center; gap:var(--space-1); text-align:center }
.ui-hud-title > :first-child {
  font:var(--type-title); font-size:clamp(2.25rem,6cqi,4.5rem); line-height:1;
  letter-spacing:var(--tracking-title); padding-inline:var(--space-4);
}
.ui-hud-subtitle,.ui-action-bar { text-align:center; font-size:clamp(1rem,2cqi,1.25rem) }
.ui-bossbar-gallery {
  display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,20rem),1fr));
  gap:var(--space-3);
}
@container ui-hud (width < 44rem) {
  .ui-hud-layers {
    grid-template-areas:"boss" "title" "score" "action";
    grid-template-columns:minmax(0,1fr); grid-template-rows:auto 1fr auto auto;
  }
}
@media (forced-colors:active) {
  .ui-hud-harbor { display:none }
  .ui-hud-preview,.ui-bossbar .ui-readout-track { border-color:CanvasText }
  .ui-bossbar .ui-readout-track > span { border:0 }
}
"#;

#[cfg(feature = "gallery")]
#[component]
pub(super) fn HudGallery() -> Element {
    use BossbarColor::*;
    use BossbarSegments::*;

    rsx! {
        h3 { "Heads-up display" }
        HudPreview { label: "Breakwater raid preview",
            Bossbar { title: "<light_purple>Reef guardian</light_purple>", progress: 68.0, segments: Ten }
            Title { title: "Breakwater", subtitle: "Defend the <gold>harbor</gold>" }
            Scoreboard { title: "Tide watch", lines: vec![
                "Wave    §e4 / 8".into(), "Crew    §a12".into(), "Beacons §b2 / 3".into(),
                String::new(), "Dusk    §602:41".into(),
            ] }
            ActionBar { text: "<aqua>Beacon lit</aqua>   +25 pearls" }
        }
        h4 { "Boss bar styles" }
        div { class: "ui-bossbar-gallery",
            for (title, color, segments, progress) in [
                ("Blue · Continuous", Blue, Continuous, Some(40.0)),
                ("Red · 6 segments", Red, Six, Some(50.0)),
                ("Green · 10 segments", Green, Ten, Some(100.0)),
                ("Yellow · 12 segments", Yellow, Twelve, Some(75.0)),
                ("Purple · 20 segments", Purple, Twenty, Some(0.0)),
                ("White · Loading", White, Continuous, None),
            ] {
                Bossbar { title, color, segments, progress }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use dioxus::ssr::render_element;

    #[test]
    fn hud_keeps_formatted_text_separate_from_the_decorative_scene() {
        let html = render_element(rsx! {
            HudPreview { label: "Raid preview",
                Bossbar { title: "§cGuardian <bold>II</bold>", progress: 137.0, segments: BossbarSegments::Twelve }
                Title { title: "Harbor", subtitle: "§bReady" }
                Scoreboard { title: "Team", lines: vec!["§eYellow".into()] }
                ActionBar { text: "<gold>Treasure</gold>" }
            }
        });
        for part in [
            "aria-label=\"Raid preview\"",
            "ui-hud-harbor",
            "aria-hidden=\"true\"",
            "data-segments=\"12\"",
            "role=\"progressbar\"",
            "aria-label=\"Guardian II\"",
            "aria-valuenow=\"100\"",
            "ui-hud-title",
            "ui-hud-subtitle",
            "ui-scoreboard",
            "ui-action-bar",
            "var(--chat-aqua)",
            "var(--chat-yellow)",
            "var(--chat-gold)",
        ] {
            assert!(html.contains(part), "missing {part} in {html}");
        }
        assert!(!html.contains('§'));
    }

    #[test]
    fn scoreboard_preserves_spacers_and_caps_rows_in_input_order() {
        let lines: Vec<_> = (1..=16)
            .map(|row| match row {
                2 => String::new(),
                _ => format!("Row {row}"),
            })
            .collect();
        let html = render_element(rsx! { Scoreboard { title: "Points", lines } });
        assert_eq!(html.matches("<li>").count(), 15);
        assert!(html.find("Row 3").unwrap() < html.find("Row 15").unwrap());
        assert!(!html.contains("Row 16"));
    }

    #[test]
    fn missing_layers_and_samples_stay_absent() {
        let html = render_element(rsx! {
            HudPreview {
                Bossbar { title: "Awaiting players" }
                Title { title: "Harbor" }
                Scoreboard { title: "Points", lines: vec![] }
            }
        });
        assert!(html.contains("In progress"));
        assert!(!html.contains("aria-valuenow"));
        assert!(!html.contains("ui-hud-subtitle"));
        assert!(!html.contains("ui-action-bar"));
        assert!(!html.contains("<ol"));
    }

    #[cfg(feature = "gallery")]
    #[test]
    fn gallery_covers_every_boss_bar_color_and_notch_count() {
        let html = render_element(rsx! { HudGallery {} });
        assert_eq!(html.matches("role=\"progressbar\"").count(), 7);
        for color in [
            BossbarColor::Pink,
            BossbarColor::Blue,
            BossbarColor::Red,
            BossbarColor::Green,
            BossbarColor::Yellow,
            BossbarColor::Purple,
            BossbarColor::White,
        ] {
            assert!(html.contains(&format!("--boss-ink:{}", color.ink())));
        }
        for count in [1, 6, 10, 12, 20] {
            assert!(html.contains(&format!("data-segments=\"{count}\"")));
        }
    }
}
