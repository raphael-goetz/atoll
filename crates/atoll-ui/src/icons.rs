//! Studio's 24-unit line icons and single-ink pixel artwork.
use dioxus::prelude::*;

macro_rules! glyphs {
    ($($name:ident => $path:literal),+ $(,)?) => {
        /// Decorative Studio pictograms. Supply a visible label or a named parent.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Glyph {
            $(#[doc = stringify!($name)] $name,)+
        }
        impl Glyph {
            /// Full catalog in presentation order.
            pub const ALL: &'static [Self] = &[$(Self::$name,)+];
            fn path(self) -> &'static str {
                match self { $(Self::$name => $path,)+ }
            }
        }
    };
}

glyphs! {
    Home => "M3 11 12 3 21 11V21H15V14H9V21H3Z",
    Overview => "M3 3h7v10H3zM14 3h7v5h-7zM14 12h7v9h-7zM3 17h7v4H3z",
    Servers => "M3 4H21V10H3zM3 14H21V20H3zM7 7h1m-1 10h1",
    Players => "M9 4a3.5 3.5 0 1 1 0 7 3.5 3.5 0 0 1 0-7ZM3 20v-1a6 5 0 0 1 12 0v1M16 5q5 3 0 6m2 4q3 1 3 5",
    Person => "M12 4a4 4 0 1 1 0 8 4 4 0 0 1 0-8ZM4 21v-1a8 6 0 0 1 16 0v1",
    Box => "M12 3 21 8v9l-9 5-9-5V8zM3 8l9 5 9-5m-9 5v9M8 5l9 5",
    Map => "M3 6l6-3 6 3 6-3v15l-6 3-6-3-6 3zM9 3v15m6-12v15",
    Files => "M6 3h8l5 5v13H6zM14 3v6h5M9 13h7m-7 4h5",
    Shield => "M12 3 4 6v5q0 7 8 10 8-3 8-10V6zM9 12l2 2 4-5",
    Chat => "M3 4h18v13H10l-6 4v-4H3zM7 9h10M7 13h6",
    Bell => "M5 11a7 7 0 0 1 14 0v3l2 3H3l2-3zM12 2v2M10 20q2 3 4 0",
    Settings => "M3 7h4m4 0h10M7 4h4v6H7zM3 17h10m4 0h4m-8-3h4v6h-4z",
    Menu => "M3 5h18M3 12h18M3 19h18",
    Search => "M4 10a6.5 6.5 0 1 1 13 0 6.5 6.5 0 1 1-13 0ZM15 15l6 6",
    More => "M4 12h.6m7.1 0h.6m7.1 0h.6",
    Assistant => "M10 5q1 7 7 8-6 1-7 8-1-7-7-8 6-1 7-8ZM18 3v6m-3-3h6",
    Activity => "M3 13h4l3-9 4 16 3-10 2 3h2",
    Sun => "M8 12a4 4 0 1 1 8 0 4 4 0 1 1-8 0ZM12 2v2m0 16v2M2 12h2m16 0h2M5 5l1 1m12 12 1 1M5 19l1-1M18 6l1-1",
    Moon => "M21 14A9 9 0 0 1 10 3a9 9 0 1 0 11 11Z",
    Check => "M4 12l5 5L20 6",
    Warning => "M12 3 2 20h20zM12 9v4m0 3v.2",
    Close => "M5 5l14 14M5 19 19 5",
    Clock => "M3 12a9 9 0 1 0 18 0 9 9 0 1 0-18 0ZM12 6v6l4 2",
    Circle => "M4 12a8 8 0 1 0 16 0 8 8 0 1 0-16 0Z",
    Lock => "M5 10h14v11H5zM8 10V7a4 4 0 0 1 8 0v3M12 14v3",
    Plus => "M4 12h16M12 4v16",
    Trash => "M3 6h18M6 6l1 15h10l1-15M9 6V3h6v3m-5 4v7m4-7v7",
    Retry => "M4 11a8 8 0 1 1 2 7M4 5v6h6",
    ArrowUp => "M12 20V4m-7 7 7-7 7 7",
    ArrowDown => "M12 4v16m-7-7 7 7 7-7",
    ArrowLeft => "M20 12H4m7-7-7 7 7 7",
    ArrowRight => "M4 12h16m-7-7 7 7-7 7",
    ChevronDown => "M5 9l7 7 7-7",
    ChevronUp => "M5 15l7-7 7 7",
    ChevronRight => "M9 5l7 7-7 7",
    Pause => "M7 4v16M17 4v16",
    Play => "M6 4l14 8-14 8z",
    Copy => "M9 8h11v13H9zM5 16H4V3h11v1",
    Download => "M12 3v12m-5-5 5 5 5-5M4 16v5h16v-5",
    FullScreen => "M4 9V4h5M15 4h5v5M20 15v5h-5M9 20H4v-5",
    ExitFullScreen => "M9 4v5H4M15 4v5h5M20 15h-5v5M4 15h5v5",
    Terminal => "M4 6l6 6-6 6m9 0h7",
}

/// A stroke icon in control (16), navigation (20) or feature (24) size.
#[component]
pub fn Icon(glyph: Glyph, #[props(default = 16)] size: u16) -> Element {
    let directional = matches!(
        glyph,
        Glyph::ArrowLeft | Glyph::ArrowRight | Glyph::ChevronRight
    );
    rsx! {
        svg { class: "ui-icon", "data-directional": "{directional}", "aria-hidden": "true",
            width: "{size}", height: "{size}", view_box: "0 0 24 24", fill: "none",
            stroke: "currentColor", stroke_width: if glyph == Glyph::More { "3.6" } else { "1.8" }, stroke_linecap: "round", stroke_linejoin: "round",
            path { d: glyph.path() }
        }
    }
}

/// A palm above a stepped shore. Pair this decorative mark with a named link,
/// visible text or [`AtollWordmark`]. The default size is 32 CSS pixels.
#[component]
pub fn IslandMark(#[props(default = 32)] size: u16) -> Element {
    rsx! {
        svg { class: "ui-mark", "aria-hidden": "true", view_box: "0 0 16 16", width: "{size}", height: "{size}",
            fill: "currentColor", shape_rendering: "crispEdges",
            // Sun
            rect { x: "2", y: "4", width: "2", height: "4" }
            rect { x: "1", y: "5", width: "4", height: "2" }
            // Palm
            rect { x: "8", y: "0", width: "2", height: "1" }
            rect { x: "13", y: "0", width: "2", height: "1" }
            rect { x: "9", y: "1", width: "2", height: "1" }
            rect { x: "12", y: "1", width: "2", height: "1" }
            rect { x: "7", y: "2", width: "8", height: "1" }
            rect { x: "6", y: "3", width: "2", height: "1" }
            rect { x: "6", y: "4", width: "1", height: "1" }
            rect { x: "14", y: "3", width: "2", height: "1" }
            rect { x: "15", y: "4", width: "1", height: "1" }
            rect { x: "10", y: "3", width: "2", height: "1" }
            rect { x: "9", y: "4", width: "2", height: "1" }
            rect { x: "8", y: "5", width: "2", height: "1" }
            rect { x: "8", y: "6", width: "1", height: "1" }
            rect { x: "11", y: "4", width: "2", height: "3" }
            rect { x: "10", y: "7", width: "2", height: "1" }
            // Shore and breaking waves
            rect { x: "6", y: "8", width: "5", height: "1" }
            rect { x: "3", y: "9", width: "10", height: "1" }
            rect { x: "1", y: "10", width: "14", height: "1" }
            rect { x: "0", y: "11", width: "16", height: "1" }
            rect { x: "0", y: "13", width: "4", height: "1" }
            rect { x: "6", y: "13", width: "4", height: "1" }
            rect { x: "12", y: "13", width: "4", height: "1" }
            rect { x: "4", y: "15", width: "8", height: "1" }
        }
    }
}

/// Atoll lettering on an eight-row pixel grid. `size` sets the height in CSS
/// pixels. Set `decorative` when nearby text already supplies the name.
#[component]
pub fn AtollWordmark(
    #[props(default = 24)] size: u16,
    #[props(default)] decorative: bool,
) -> Element {
    let width = f32::from(size) * 4.5;
    rsx! {
        svg { class: "ui-wordmark", view_box: "0 0 36 8", width: "{width}", height: "{size}",
            fill: "currentColor", shape_rendering: "crispEdges",
            role: (!decorative).then_some("img"),
            "aria-label": (!decorative).then_some("Atoll"),
            "aria-hidden": decorative.then_some("true"),
            // A
            rect { x: "1", y: "0", width: "6", height: "2" }
            rect { x: "0", y: "1", width: "2", height: "7" }
            rect { x: "5", y: "2", width: "2", height: "6" }
            rect { x: "2", y: "4", width: "3", height: "2" }
            // T
            rect { x: "8", y: "0", width: "6", height: "2" }
            rect { x: "10", y: "2", width: "2", height: "6" }
            // O
            rect { x: "15", y: "0", width: "6", height: "2" }
            rect { x: "15", y: "2", width: "2", height: "5" }
            rect { x: "20", y: "1", width: "2", height: "5" }
            rect { x: "16", y: "6", width: "6", height: "2" }
            // L L
            rect { x: "23", y: "0", width: "2", height: "8" }
            rect { x: "25", y: "6", width: "4", height: "2" }
            rect { x: "30", y: "0", width: "2", height: "8" }
            rect { x: "32", y: "6", width: "4", height: "2" }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn brand_pair_scales_without_a_font_or_a_duplicate_name() {
        for size in [16_u16, 24, 32, 48] {
            let html = dioxus::ssr::render_element(rsx! {
                IslandMark { size }
                AtollWordmark { size }
            });
            let width = size * 9 / 2;
            assert!(html.contains("class=\"ui-mark\" aria-hidden=\"true\""));
            assert!(html.contains("class=\"ui-wordmark\""));
            assert!(html.contains(&format!("width=\"{size}\" height=\"{size}\"")));
            assert!(html.contains(&format!("width=\"{width}\" height=\"{size}\"")));
            assert_eq!(html.matches("role=\"img\"").count(), 1);
            assert_eq!(html.matches("aria-label=\"Atoll\"").count(), 1);
            assert_eq!(html.matches("aria-hidden=\"true\"").count(), 1);
            assert_eq!(html.matches("shape-rendering=\"crispEdges\"").count(), 2);
            assert_eq!(html.matches("fill=\"currentColor\"").count(), 2);
            assert!(!html.contains("<text"));
            assert_eq!(
                html.split("</svg>").filter(|s| s.contains("<rect")).count(),
                2
            );
        }
    }

    #[test]
    fn decorative_wordmark_leaves_naming_to_its_parent() {
        let html = dioxus::ssr::render_element(rsx! { AtollWordmark { decorative: true } });
        assert!(html.contains("aria-hidden=\"true\""));
        assert!(!html.contains("aria-label="));
        assert!(!html.contains("role="));
    }
}
