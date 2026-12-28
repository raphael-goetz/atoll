use std::{collections::BTreeSet, rc::Rc};

use atoll_mapview::camera::Camera;
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::model::{Bounds, Layers, Shape};
use crate::maps::comparison::Mark;

// Clip individual edges in homogeneous coordinates. Large boxes still show
// their boundary when neither endpoint is on screen or the camera is inside.
struct Projection {
    eye: [f64; 3],
    matrix: [[f32; 4]; 4],
    width: f64,
}

impl Projection {
    fn clip_space(&self, point: [f64; 3]) -> [f64; 4] {
        std::array::from_fn(|i| {
            f64::from(self.matrix[3][i])
                + (0..3)
                    .map(|k| (point[k] - self.eye[k]) * f64::from(self.matrix[k][i]))
                    .sum::<f64>()
        })
    }

    fn line(&self, start: [f64; 3], end: [f64; 3], path: &mut String) {
        let a = self.clip_space(start);
        let b = self.clip_space(end);
        let planes = |[x, y, z, w]: [f64; 4]| [w + x, w - x, w + y, w - y, z, w - z];
        let (mut first, mut last) = (0.0_f64, 1.0_f64);
        for (u, v) in planes(a).into_iter().zip(planes(b)) {
            if u < 0. && v < 0. {
                return;
            }
            if u < 0. {
                first = first.max(u / (u - v));
            }
            if v < 0. {
                last = last.min(u / (u - v));
            }
        }
        if first > last {
            return;
        }
        for (command, t) in [('M', first), ('L', last)] {
            let at = |i: usize| a[i] + t * (b[i] - a[i]);
            let x = self.width * 0.5 * (1. + at(0) / at(3));
            let y = 300. * (1. - at(1) / at(3));
            path.push_str(&format!("{command}{x:.2} {y:.2}"));
        }
    }

    fn cuboid(&self, bounds: &Bounds, clip: Option<f64>) -> String {
        let lo = bounds.min.map(f64::from);
        let mut hi = bounds.max.map(|v| f64::from(v) + 1.);
        if let Some(y) = clip {
            hi[1] = hi[1].min(y);
            if hi[1] < lo[1] {
                return String::new();
            }
        }
        let corner = |bits: usize| {
            std::array::from_fn(|axis| {
                if bits & (1 << axis) == 0 {
                    lo[axis]
                } else {
                    hi[axis]
                }
            })
        };
        let mut path = String::new();
        for n in 0..8 {
            for axis in [1, 2, 4] {
                if n & axis == 0 {
                    self.line(corner(n), corner(n | axis), &mut path);
                }
            }
        }
        path
    }
}

fn team_ink(team: Option<&str>) -> String {
    team.map_or_else(
        || "var(--action)".into(),
        |name| {
            let hash = name
                .bytes()
                .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
            format!("var(--series-{})", 1 + hash % 6)
        },
    )
}

#[component]
pub(in crate::maps) fn Overlay(
    metadata: Rc<Value>,
    camera: Camera,
    aspect: f64,
    dimension: String,
    selected: Option<[i32; 3]>,
    changes: Option<Rc<Vec<Mark>>>,
    /// The markers to draw. Spawns and regions are few and always stand.
    #[props(default)]
    shown: Rc<BTreeSet<String>>,
) -> Element {
    let source = use_memo(use_reactive((&metadata,), |(data,)| {
        Layers::deserialize(data.as_ref()).unwrap_or_default()
    }));
    let layers = source.read();
    let width = aspect * 600.;
    let view = Projection {
        eye: camera.eye(),
        matrix: camera.matrix(aspect),
        width,
    };
    let project = |xyz| {
        camera
            .project(xyz, aspect)
            .map(|[x, y]| [x * width, y * 600.])
    };
    // Group marks by category to keep the number of SVG nodes constant.
    // Symbols remain distinct when colors are hard to distinguish.
    let mut symbols = [String::new(), String::new(), String::new()];
    for mark in changes
        .iter()
        .flat_map(|v| v.iter())
        .filter(|m| m.dimension == dimension)
    {
        let p = mark.position.map(|v| f64::from(v) + 0.5);
        if camera.clip.is_some_and(|clip| p[1] > clip) {
            continue;
        }
        if let Some([x, y]) = project(p) {
            let shape = ["m-4 0h8m-4 -4v8", "m-4 0h8", "m0 -4l4 4 -4 4 -4 -4z"][mark.kind];
            symbols[mark.kind].push_str(&format!("M{x:.2} {y:.2}{shape}"));
        }
    }
    let mut edges = String::new();
    let outline = selected.map(|block| {
        view.cuboid(
            &Bounds {
                min: block,
                max: block,
            },
            camera.clip,
        )
    });
    for region in layers.regions.values().filter(|r| r.dimension == dimension) {
        if let Shape::Cuboid { bounds } = &region.shape {
            edges.push_str(&view.cuboid(bounds, camera.clip));
        }
    }
    let markers = layers
        .markers
        .iter()
        .filter(|(id, m)| shown.contains(*id) && m.position.dimension == dimension)
        .filter_map(|(id, m)| project(m.position.xyz).map(|p| (id, p, m.public)));
    let spawns = layers
        .spawns
        .iter()
        .filter(|(_, s)| s.position.dimension == dimension)
        .filter_map(|(id, s)| {
            let [x, y] = project(s.position.xyz)?;
            let [u, v, w] = s.position.xyz;
            let (sin, cos) = f64::from(s.yaw).to_radians().sin_cos();
            let tip = project([u - sin, v, w + cos]);
            let angle = tip.map_or(0., |[tx, ty]| (ty - y).atan2(tx - x).to_degrees());
            Some((id, x, y, angle, team_ink(s.team.as_deref())))
        });
    rsx! {
        svg { class: "map-overlay", "aria-hidden": "true", view_box: "0 0 {width} 600",
            preserve_aspect_ratio: "none", fill: "none", stroke_linejoin: "round",
            if !edges.is_empty() {
                path { d: edges.clone(), stroke: "var(--canvas)", stroke_width: "4" }
                path { d: edges, stroke: "var(--accent)", stroke_width: "2", stroke_dasharray: "8 3" }
            }
            for (id, [x, y], public) in markers {
                g { key: "marker-{id}", transform: "translate({x} {y})",
                    circle { r: "7", fill: "var(--canvas)", stroke: "var(--accent)", stroke_width: "3" }
                    if public { circle { r: "3", fill: "var(--accent)" } }
                }
            }
            for (id, x, y, angle, ink) in spawns {
                path { key: "spawn-{id}", d: "M13 0 L-8 -8 L-4 0 L-8 8 Z", fill: ink,
                    stroke: "var(--canvas)", stroke_width: "2", transform: "translate({x} {y}) rotate({angle})" }
            }
            for (marks,ink) in symbols.into_iter().zip(["var(--success)","var(--danger)","var(--warning)"]) {
                if !marks.is_empty() {
                    path { d:marks.clone(),stroke:"var(--canvas)",stroke_width:"4" }
                    path { d:marks,stroke:ink,stroke_width:"2" }
                }
            }
            if let Some(path) = outline.filter(|path| !path.is_empty()) {
                path { d: path.clone(), stroke: "var(--on-action)", stroke_width: "5" }
                path { d: path, stroke: "var(--action)", stroke_width: "2" }
            }
        }
    }
}
