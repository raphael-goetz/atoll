//! Inventory pictures, drawn on a sixteen-unit grid. Each layer has one ink.

use dioxus::prelude::*;

pub(super) fn item(name: &str) -> Element {
    let layers: &[(&str, &str)] = match name {
        "title" => &[
            ("#080641", "M2 1h12v12h1v3H1v-3h1z"),
            ("#8E7CEE", "M3 2h10v12H3z"),
            ("#463ED8", "M4 3h8v11H4z"),
            ("#DEAFF3", "M3 2h4v1H3zM9 2h4v1H9zM3 5h1v3H3zM3 10h1v3H3z"),
            ("#3385FF", "M5 4h6v9H5z"),
            ("#39EBEE", "M6 4h4v1h1v7H9v1H6v-2H5V6h1z"),
            ("#0187C5", "M7 6h3v4H7V8h1v1h1V7H7v1H6V7h1z"),
            (
                "#E6FFFF",
                "M7 1h2v2H7zM5 6h1v2H5zM10 10h1v2h-1zM0 5h2v1H0zM14 8h2v1h-2z",
            ),
            ("#B166E3", "M2 13h12v2H2z"),
            ("#FAD65C", "M6 13h4v1H6zM7 14h2v1H7z"),
        ],
        "arena" => &[
            ("#080641", "M2 0h4v1h5v1h5v8h-5V9H6v6H2z"),
            ("#B9774F", "M3 2h2v13H3z"),
            ("#FCEAA3", "M3 2h1v11H3z"),
            ("#97273F", "M5 2h5v1h5v6h-4V8H5z"),
            ("#FF3346", "M5 2h5v2h4v3h-3V6H9v1H5z"),
            ("#F86A7B", "M5 2h4v1H5zM11 3h4v1h-4z"),
            ("#FFF7E3", "M6 3h2v1h1v1H8v1H6z"),
            ("#FFB900", "M2 1h3v2H2zM3 0h1v1H3z"),
            ("#FCEAA3", "M2 1h2v1H2z"),
            ("#47C38F", "M1 13h6v1h2v1H0v-1h1z"),
            ("#ADCE24", "M1 13h2v1H1zM4 13h3v1H4z"),
        ],
        "workshop" => &[
            (
                "#080641",
                "M12 0h3v1h1v3h-1v1h-1v1h-1v1h-1v1h-1v1h-1v3H9v2H7v1H5v1H0v-3h1v-2h1V9h2V8h2V6h2V5h1V4h1V3h1V2h1z",
            ),
            ("#E66530", "M12 2h3v2h-1v1h-1v1h-1v1h-1v1H9V6h1V5h1V4h1z"),
            (
                "#FAD65C",
                "M13 1h2v2h-2v1h-1v1h-1v1h-1v1H9V5h1V4h1V3h1V2h1z",
            ),
            ("#A2F2FF", "M7 6h2v1h1v1h1v2h-1v1H8V9H6V7h1z"),
            ("#3385FF", "M9 8h1v1h1v1h-1v1H8v-1h1z"),
            ("#EE5392", "M4 9h3v1h1v1h1v1H8v1H6v1H4v1H1v-1h1v-3h1v-1h1z"),
            ("#F8B7D9", "M4 9h2v1H5v1H4v1H3v-2h1z"),
            ("#B166E3", "M5 13h2v-1h2v1H8v1H6v1H3v-1h2zM1 6h2v2H1z"),
            ("#39EBEE", "M11 13h2v2h-2zM13 10h1v1h-1z"),
        ],
        "map" => &[
            (
                "#080641",
                "M0 3h3V2h2V1h3v1h3v1h2V2h3v12h-3v1h-3v-1H7v-1H4v1H0z",
            ),
            (
                "#FCEAA3",
                "M1 4h2V3h2V2h2v1h3v1h3V3h2v10h-3v1h-2v-1H7v-1H4v1H1z",
            ),
            ("#F6CFA6", "M6 3h2v1h2v8H8v-1H6z"),
            ("#2ED4E5", "M1 8h2V7h2v3H4v2H1zM8 5h3v1h3v2h-2V7H9V6H8z"),
            ("#47C38F", "M2 5h2V4h2v2H5v1H2zM7 9h2v2H7zM11 4h3v2h-3z"),
            ("#B9774F", "M3 10h1v1H3zM5 8h1v1H5zM7 7h1v1H7zM9 8h1v1H9z"),
            (
                "#E2253A",
                "M10 9h1v1h1V9h1v1h-1v1h1v1h-1v-1h-1v1h-1v-1h1v-1h-1z",
            ),
            ("#FFF7E3", "M4 3h2v1H4zM1 4h1v4H1zM14 3h1v9h-1z"),
        ],
        "tern" => &[
            (
                "#080641",
                "M10 1h6v6h-1v2h-2v2h-2v1H8v1H5v1H4v1H3v1H0v-3h1v-1h1v-1h1V8h1V6h1V5h1V4h1V3h1V2h2z",
            ),
            (
                "#8E7CEE",
                "M10 2h5v5h-2v1h1v1h-2v1h-2v1H7v1H4V8h1V6h2V4h1V3h2z",
            ),
            ("#A2F2FF", "M8 4h6v2h-1v1h-2v1h1v1H9v1H6v1H4V8h1V6h2V5h1z"),
            (
                "#FFF7E3",
                "M10 2h5v1h-2v1h-2v1h-1v1H9v1H8v1H7v1H6v1H5V7h1V6h2V5H7V4h1V3h2z",
            ),
            ("#FFB900", "M1 14h1v-1h1v-1h1v-1h1v-1h1v2H5v1H4v1H3v1H1z"),
            ("#DEAFF3", "M1 4h1V3h1v1h1v1H3v1H2V5H1zM12 12h2v2h-2z"),
        ],
        "deep" => &[
            ("#032478", "M5 3h5v1h2v2h2v6h-2v2h-2v1H4v-1H2v-2H1V6h2V4h2z"),
            ("#3385FF", "M5 4h5v1h2v2h1v5h-2v1H9v1H5v-1H3v-2H2V7h1V5h2z"),
            ("#1045B3", "M5 6h5v1h1v4H9v1H5v-1H4V8h1z"),
            (
                "#39EBEE",
                "M4 4h6v1H5v1H4v2H3v3H2V6h2zM12 7h1v4h-1v2h-2v1H6v-1h3v-1h2v-2h1zM12 0h3v1h1v3h-3V3h-1z",
            ),
            (
                "#E6FFFF",
                "M5 5h3v1H6v2H4V6h1zM3 9h1v1H3zM12 1h2v1h-2zM10 11h1v1h-1z",
            ),
            ("#B166E3", "M5 12h2v1H5zM9 10h1v1H9zM0 1h2v2H0z"),
        ],
        "ring" => &[
            ("#97273F", "M2 2h8v1h2v3h3v4h-2v2h-2v3H3v-4H2V9H1V4h1z"),
            ("#FF3346", "M3 2h6v1h2v5H9v2H4V9H2V4h1zM12 6h2v3h-2z"),
            ("#F86A7B", "M3 3h6v1H4v2H3z"),
            ("#FFF7E3", "M4 11h6v3H4zM4 4h2v1H4z"),
            ("#FAD65C", "M5 12h4v1H5z"),
        ],
        _ => &[
            ("#8A5138", "M0 11h5v4H0zM6 7h4v4H6zM11 3h5v4h-5z"),
            ("#DDA175", "M1 13h2v1H1zM7 9h1v1H7zM13 5h2v1h-2z"),
            ("#47C38F", "M0 10h5v2H2v1H1v-1H0zM6 6h4v2H6zM11 2h5v2h-5z"),
            ("#ADCE24", "M0 10h5v1H0zM6 6h4v1H6zM11 2h5v1h-5z"),
            ("#FAD65C", "M2 2h2v3H2zM13 10h2v3h-2z"),
        ],
    };
    rsx! {
        svg { class: "item", view_box: "0 0 16 16", width: "32", height: "32",
            "shape-rendering": "crispEdges", "aria-hidden": "true",
            for &(fill, d) in layers { path { fill, d } }
        }
    }
}
