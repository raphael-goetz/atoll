//! Original 24-unit line drawings. The island uses the project's specimen master.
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
    Overview => "M3 3h7v10H3zM14 3h7v5h-7zM14 12h7v9h-7zM3 17h7v4H3z",
    Servers => "M3 4H21V10H3zM3 14H21V20H3zM7 7h1m-1 10h1",
    Players => "M9 4a3.5 3.5 0 1 1 0 7 3.5 3.5 0 0 1 0-7ZM3 20v-1a6 5 0 0 1 12 0v1M16 5q5 3 0 6m2 4q3 1 3 5",
    Box => "M12 3 21 8v9l-9 5-9-5V8zM3 8l9 5 9-5m-9 5v9M8 5l9 5",
    Map => "M3 6l6-3 6 3 6-3v15l-6 3-6-3-6 3zM9 3v15m6-12v15",
    Files => "M6 3h8l5 5v13H6zM14 3v6h5M9 13h7m-7 4h5",
    Shield => "M12 3 4 6v5q0 7 8 10 8-3 8-10V6zM9 12l2 2 4-5",
    Chat => "M3 4h18v13H10l-6 4v-4H3zM7 9h10M7 13h6",
    Settings => "M3 7h4m4 0h10M7 4h4v6H7zM3 17h10m4 0h4m-8-3h4v6h-4z",
    Menu => "M3 5h18M3 12h18M3 19h18",
    Search => "M4 10a6.5 6.5 0 1 1 13 0 6.5 6.5 0 1 1-13 0ZM15 15l6 6",
    More => "M4 12h.6m7.1 0h.6m7.1 0h.6",
    Copilot => "M10 5q1 7 7 8-6 1-7 8-1-7-7-8 6-1 7-8ZM18 3v6m-3-3h6",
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
    ArrowRight => "M4 12h16m-7-7 7 7-7 7",
    ChevronDown => "M5 9l7 7 7-7",
    ChevronUp => "M5 15l7-7 7 7",
    ChevronRight => "M9 5l7 7-7 7",
    Pause => "M7 4v16M17 4v16",
    Play => "M6 4l14 8-14 8z",
    Copy => "M9 8h11v13H9zM5 16H4V3h11v1",
    Download => "M12 3v12m-5-5 5 5 5-5M4 16v5h16v-5",
    Terminal => "M4 6l6 6-6 6m9 0h7",
}

/// A stroke icon in control (16), navigation (20) or feature (24) size.
#[component]
pub fn Icon(glyph: Glyph, #[props(default = 16)] size: u16) -> Element {
    let directional = matches!(glyph, Glyph::ArrowRight | Glyph::ChevronRight);
    rsx! {
        svg { class: "ui-icon", "data-directional": "{directional}", "aria-hidden": "true",
            width: "{size}", height: "{size}", view_box: "0 0 24 24", fill: "none",
            stroke: "currentColor", stroke_width: "1.8", stroke_linecap: "round", stroke_linejoin: "round",
            path { d: glyph.path() }
        }
    }
}

/// Atoll's 32-unit island. The tiny silhouette omits the interior ripple.
#[component]
pub fn IslandMark(#[props(default = 32)] size: u16) -> Element {
    rsx! {
        svg { class: "ui-mark", "aria-hidden": "true", view_box: "0 0 32 32", width: "{size}", height: "{size}",
            fill: "currentColor", shape_rendering: "crispEdges",
            path { d: "M12 2h8v6h-8zM6 10h5v4H7v2H4v2h4v2h5v4H7v-2H3v-2H0v-6h3v-2h3zM21 10h5v2h3v2h3v6h-3v2h-4v2h-9v-4h8v-2h4v-2h-3v-2h-4zM8 26h15v3H8z" }
            if size > 16 { path { d: "M12 14h8v2h-8z" } }
        }
    }
}
