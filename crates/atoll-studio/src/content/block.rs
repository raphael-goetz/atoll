//! Appearances of a block in the preview: the default one or one variant,
//! with the model and the blockstate rotation that the pack would use.

use serde_json::Value;

use super::model::{Loaded, Triangle};

/// What one choice in the appearance list shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Appearance {
    pub label: String,
    /// The bound `{path, hash}`.
    pub model: Value,
    /// Quarter turns around X, then around Y.
    pub turns: (u8, u8),
}

impl Appearance {
    pub(crate) fn describe(&self) -> String {
        format!(
            "{} · turned {}° around X and {}° around Y",
            self.label,
            u16::from(self.turns.0) * 90,
            u16::from(self.turns.1) * 90
        )
    }
}

/// An unfinished rotation counts as none. The form reports it.
fn turns(rotation: &Value) -> (u8, u8) {
    let quarter = |axis: &str| match rotation[axis].as_u64() {
        Some(90) => 1,
        Some(180) => 2,
        Some(270) => 3,
        _ => 0,
    };
    (quarter("x"), quarter("y"))
}

/// The default first, then every variant in the order of the form. A variant
/// inherits the model and the rotation independently.
pub(crate) fn appearances(payload: &Value) -> Vec<Appearance> {
    let default = Appearance {
        label: "Default".into(),
        model: payload["model"].clone(),
        turns: turns(&payload["rotation"]),
    };
    let variants = payload["variants"].as_array().into_iter().flatten();
    let variants = variants.map(|variant| {
        let when: Vec<String> = variant["when"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, value)| format!("{name}={}", value.as_str().unwrap_or_default()))
            .collect();
        Appearance {
            label: if when.is_empty() {
                "Variant without properties".into()
            } else {
                when.join(", ")
            },
            model: if variant["model"].is_object() {
                variant["model"].clone()
            } else {
                default.model.clone()
            },
            turns: if variant["rotation"].is_object() {
                turns(&variant["rotation"])
            } else {
                default.turns
            },
        }
    });
    std::iter::once(default.clone()).chain(variants).collect()
}

/// Turn the drawn block around its center as a blockstate does: `y: 90`
/// moves the north side to the east, `x: 90` moves it to the bottom.
pub(crate) fn turn(loaded: &Loaded, triangles: &mut [Triangle], (x, y): (u8, u8)) {
    // Java block projects span 0 to 16. All others stand on their origin.
    let java = loaded.model().meta.model_format.as_deref() == Some("java_block");
    let center = if java { [0.5; 3] } else { [0., 0.5, 0.] };
    for point in triangles.iter_mut().flat_map(|t| &mut t.positions) {
        let mut p: [f64; 3] = std::array::from_fn(|i| point[i] - center[i]);
        for _ in 0..x {
            p = [p[0], p[2], -p[1]];
        }
        for _ in 0..y {
            p = [-p[2], p[1], p[0]];
        }
        *point = std::array::from_fn(|i| p[i] + center[i]);
    }
}
