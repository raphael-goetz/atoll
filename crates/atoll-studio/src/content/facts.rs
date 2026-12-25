//! The text equivalent of the 3D preview: a short table with the size, the
//! parts, the textures and the problems of the model that is drawn. It reads
//! the imported model and the triangles of the picture, never the file.

use atoll_model::LoopMode;
use dioxus::prelude::*;

use super::{
    Shared,
    model::{Loaded, Triangle, of_the_game},
};

/// At most two decimals, without trailing zeros.
pub(crate) fn short(value: f64) -> String {
    rounded(value, 2)
}

/// At most this many decimals, without trailing zeros. A pixel is 0.0625
/// blocks, so four decimals keep it exact.
pub(crate) fn rounded(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

pub(crate) fn count(n: usize, one: &str) -> String {
    let plural = if n == 1 { "" } else { "s" };
    format!("{} {one}{plural}", atoll_ui::format_number(n))
}

/// Width, height and depth in blocks of what the preview draws.
fn size(triangles: &[Triangle]) -> Option<[f64; 3]> {
    let mut points = triangles.iter().flat_map(|t| t.positions);
    let first = points.next()?;
    let (min, max) = points.fold((first, first), |(min, max), p| {
        (
            std::array::from_fn(|i| f64::min(min[i], p[i])),
            std::array::from_fn(|i| f64::max(max[i], p[i])),
        )
    });
    Some(std::array::from_fn(|i| max[i] - min[i]))
}

/// Rows of label and value, in reading order.
pub(crate) fn facts(loaded: &Loaded, triangles: &[Triangle]) -> Vec<(String, String)> {
    let size = size(triangles).map_or_else(
        || "Nothing is drawn".to_owned(),
        |blocks| {
            let line = |scale: f64| blocks.map(|v| short(v * scale)).join(" × ");
            format!("{} pixels ({} blocks)", line(16.), line(1.))
        },
    );
    let elements: usize = loaded
        .baked
        .nodes
        .iter()
        .filter_map(|node| node.display.as_ref())
        .map(|display| display.elements.len())
        .sum();
    // Cubes outside every group sit on a root that the author never made.
    let bones = loaded
        .model()
        .bones
        .iter()
        .filter(|bone| bone.uuid.is_some())
        .count();
    let mut rows = vec![
        ("Width × height × depth".to_owned(), size),
        (
            "Parts".to_owned(),
            format!("{}, {}", count(elements, "element"), count(bones, "bone")),
        ),
    ];
    if loaded.is_java() {
        rows.push((
            "First view".to_owned(),
            "North side on the right, east side on the left, top above".to_owned(),
        ));
    }
    if loaded.model().textures.is_empty() {
        rows.push(("Textures".to_owned(), "None".to_owned()));
    }
    for texture in &loaded.model().textures {
        let name = if texture.name.is_empty() {
            &texture.id
        } else {
            &texture.name
        };
        let value = match (&texture.hash, &texture.size) {
            (None, _) if loaded.is_java() => {
                if of_the_game(name) {
                    "Part of the game. Drawn as a checkerboard".to_owned()
                } else {
                    "Missing in the asset library. No pack can be built".to_owned()
                }
            }
            (None, _) => "Missing. Drawn as a checkerboard".to_owned(),
            (Some(_), Some(size)) => format!("{} × {} pixels", size.width, size.height),
            (Some(_), None) => "Size unknown".to_owned(),
        };
        rows.push((format!("Texture {name}"), value));
    }
    for clip in &loaded.model().animations {
        let end = match clip.loop_mode {
            LoopMode::Once => "plays once",
            LoopMode::Loop => "loops",
            LoopMode::Hold => "holds its last pose",
        };
        rows.push((
            format!("Clip {}", clip.name),
            format!("{} s, {end}", short(clip.length)),
        ));
    }
    let mut problems: Vec<String> = Vec::new();
    for finding in loaded.findings() {
        if !problems.contains(&finding.message) {
            problems.push(finding.message);
        }
    }
    let problems = if problems.is_empty() {
        "None".to_owned()
    } else {
        problems.join(" ")
    };
    rows.push(("Problems found".to_owned(), problems));
    rows
}

#[component]
pub(crate) fn ModelFacts(loaded: Shared<Loaded>, triangles: Shared<Vec<Triangle>>) -> Element {
    rsx! { Rows { caption: "The preview as text", rows: facts(&loaded.0, &triangles.0) } }
}

/// A table of label and value.
#[component]
pub(crate) fn Rows(caption: String, rows: Vec<(String, String)>) -> Element {
    rsx! {
        div { class: "ui-data-scroll", role: "region", aria_label: "{caption}", tabindex: "0",
            table {
                caption { "{caption}" }
                thead { tr { th { scope: "col", "Property" } th { scope: "col", "Value" } } }
                tbody {
                    for (index, (label, value)) in rows.into_iter().enumerate() {
                        tr { key: "{index}", th { scope: "row", "{label}" } td { "{value}" } }
                    }
                }
            }
        }
    }
}
