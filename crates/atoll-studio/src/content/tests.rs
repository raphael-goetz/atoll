//! Fixtures are generated here: a solid-color PNG and a one-cube project.
//! No game assets are involved.
#![allow(clippy::unwrap_used, reason = "test fixtures")]

use atoll_model::rig::{Affine, Easing, Motion, Sampler};
use base64_fixture::encode;
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    Shared, Upload,
    model::Loaded,
    raster::{Camera, render, shade},
    rig::{Timeline, evaluate},
};

#[test]
fn discovery_changes_only_wake_a_content_read_when_its_permission_changes() {
    fn probe() -> Element {
        use dioxus::dioxus_core::ReactiveContext;
        use futures_util::{FutureExt, StreamExt};
        let item = serde_json::from_value(json!({
            "name":"game.list","version":1,"summary":"","description":"",
            "capability":"game.read","risk":"read","idempotent":true,
            "supports_plan":false,"input_schema":{},"output_schema":{}
        }))
        .unwrap();
        let mut catalog = Signal::new(vec![item]);
        let allowed = super::use_allowed(catalog, &["game.list"]);
        let (page, mut reads) = ReactiveContext::new();
        page.run_in(|| assert!(allowed()));
        catalog.write()[0].output_schema = json!({"type":"array"});
        assert!(allowed());
        assert_eq!(reads.next().now_or_never(), None);
        catalog.write().clear();
        assert!(!allowed());
        assert_eq!(reads.next().now_or_never(), Some(Some(())));
        rsx! {}
    }
    VirtualDom::new(probe).rebuild_in_place();
}

mod base64_fixture {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub(crate) fn encode(bytes: &[u8]) -> String {
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }
}

const RED: [u8; 4] = [200, 40, 40, 255];

fn png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let data: Vec<u8> = (0..width * height).flat_map(|_| color).collect();
        writer.write_image_data(&data).unwrap();
    }
    bytes
}

/// One 16-unit cube on a bone pivoting at its center, all six faces painted
/// from one embedded texture, and a clip that turns the bone about Y.
fn project() -> Value {
    let face = json!({"texture":0,"uv":[0,0,16,16]});
    let faces: serde_json::Map<String, Value> = ["north", "south", "east", "west", "up", "down"]
        .into_iter()
        .map(|d| (d.to_owned(), face.clone()))
        .collect();
    json!({
        "meta": {"format_version": "5.0"},
        "name": "crate",
        "resolution": {"width": 16, "height": 16},
        "textures": [{"name": "red", "source": format!("data:image/png;base64,{}", encode(&png(16, 16, RED)))}],
        "outliner": [{"uuid": "body", "name": "body", "origin": [0, 8, 0], "children": ["cube"]}],
        "elements": [{"uuid": "cube", "name": "cube", "from": [-8, 0, -8], "to": [8, 16, 8],
            "origin": [0, 8, 0], "faces": faces}],
        "animations": [
            {"uuid": "spin", "name": "spin", "length": 1.0, "loop": "loop", "animators": {
                "body": {"name": "body", "keyframes": [
                    {"channel": "rotation", "time": 0, "interpolation": "linear", "data_points": [{"x": 0, "y": 0, "z": 0}]},
                    {"channel": "rotation", "time": 1, "interpolation": "linear", "data_points": [{"x": 0, "y": 90, "z": 0}]}
                ]}
            }},
            {"uuid": "bob", "name": "bob", "length": 1.0, "loop": "loop", "animators": {
                "body": {"name": "body", "keyframes": [
                    {"channel": "position", "time": 0, "interpolation": "linear", "data_points": [{"x": 0, "y": 0, "z": 0}]},
                    {"channel": "position", "time": 1, "interpolation": "linear", "data_points": [{"x": 0, "y": 16, "z": 0}]}
                ]}
            }}
        ]
    })
}

fn loaded() -> Loaded {
    Loaded::from_bbmodel(&serde_json::to_vec(&project()).unwrap()).unwrap()
}

fn bounds(triangles: &[super::model::Triangle]) -> ([f64; 3], [f64; 3]) {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for p in triangles.iter().flat_map(|t| t.positions) {
        for i in 0..3 {
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    (min, max)
}

#[test]
fn a_known_cube_becomes_twelve_textured_triangles_one_block_wide() {
    let model = loaded();
    assert_eq!(model.images.len(), 1);
    assert_eq!(model.images[0].rgba[..4], RED);
    let triangles = model.triangles(Motion::Rest).unwrap();
    assert_eq!(triangles.len(), 12);
    assert!(triangles.iter().all(|t| t.image == Some(0)));
    let (min, max) = bounds(&triangles);
    for axis in 0..3 {
        assert!(
            (max[axis] - min[axis] - 1.).abs() < 1e-9,
            "axis {axis}: {min:?} {max:?}"
        );
    }
    assert!(
        (min[1] - 0.).abs() < 1e-9,
        "the cube stands on the origin: {min:?}"
    );
    assert_eq!(super::summary(&triangles), "12 triangles · 12 textured");
}

#[test]
fn the_rasterizer_draws_the_front_face_with_its_texture_and_leaves_the_background_clear() {
    let triangles = loaded().triangles(Motion::Rest).unwrap();
    let images = loaded().images;
    let camera = Camera {
        yaw: 0.,
        pitch: 0.,
        distance: 4.,
        target: [0., 0.5, 0.],
        fov: 40.,
    };
    let frame = render(&triangles, &images, &camera, 64, 48);
    // Looking down -Z from +Z, the south face fills the middle of the frame.
    let south = triangles
        .iter()
        .find(|t| t.positions.iter().all(|p| (p[2] - 0.5).abs() < 1e-9))
        .unwrap();
    let light = shade(south);
    let center = frame.pixel(32, 24);
    assert_eq!(center[3], 255);
    for k in 0..3 {
        assert_eq!(center[k], (f64::from(RED[k]) * light).round() as u8);
    }
    assert_eq!(frame.pixel(0, 0), [0, 0, 0, 0]);
    // A face one block wide at distance 3.5 spans about 2 tan-scaled units.
    let focal = 24. / (20_f64).to_radians().tan();
    let expected = (focal / 3.5).powi(2);
    let covered = frame.covered() as f64;
    assert!(
        (covered - expected).abs() / expected < 0.1,
        "{covered} vs {expected}"
    );
}

#[test]
fn orbiting_and_zooming_stay_within_bounds() {
    let mut camera = Camera::framing(&loaded().triangles(Motion::Rest).unwrap());
    camera.orbit(0., 10_000.);
    assert_eq!(camera.pitch, 89.);
    let frame = render(
        &loaded().triangles(Motion::Rest).unwrap(),
        &[],
        &camera,
        32,
        24,
    );
    assert!(
        frame.covered() > 0,
        "a missing texture still draws its checker"
    );
    camera.zoom(1e9);
    assert_eq!(camera.distance, 200.);
}

#[test]
fn the_timeline_samples_the_same_pose_as_the_server() {
    let model = loaded();
    let clip = &model.model().animations[0];
    let sampler = Sampler::new(clip, Easing::Linear).unwrap();
    let server: Vec<Affine> = model
        .rig
        .pose(Affine::IDENTITY, Motion::Clip(&sampler, 0.25))
        .unwrap()
        .worlds()
        .collect();
    let timeline = Timeline {
        clip: "spin".into(),
        time_ms: 1250,
        looping: true,
        ..Timeline::default()
    };
    let frame = evaluate(&model, &timeline).unwrap();
    assert_eq!(frame.worlds, server, "looping wraps 1.25 s to 0.25 s");
    let body = model.rig.bone_index("body").unwrap();
    let turned = frame.worlds[body].linear;
    assert!((turned[0][0] - 22.5_f64.to_radians().cos()).abs() < 1e-9);

    let blended = evaluate(
        &model,
        &Timeline {
            blend: "bob".into(),
            weight: 0,
            ..timeline.clone()
        },
    )
    .unwrap();
    assert_eq!(blended.worlds, server, "weight zero is clip A alone");
    let half = evaluate(
        &model,
        &Timeline {
            blend: "bob".into(),
            weight: 100,
            ..timeline
        },
    )
    .unwrap();
    assert!((half.worlds[body].translation[1] - (0.5 + 0.25)).abs() < 1e-9);
}

#[test]
fn an_unsupported_project_reports_its_diagnostics_with_source_pointers() {
    let mut source = project();
    source["elements"]
        .as_array_mut()
        .unwrap()
        .push(json!({"uuid":"poly","type":"mesh","vertices":{},"faces":{}}));
    let Upload::Rejected(_, rejected) = Upload::from_bytes(
        "broken.bbmodel".into(),
        &serde_json::to_vec(&source).unwrap(),
    ) else {
        panic!("a mesh must be rejected");
    };
    assert!(
        rejected.summary.contains("unsupported"),
        "{}",
        rejected.summary
    );
    assert_eq!(rejected.findings[0].path, "/elements/1");
    let html = dioxus::ssr::render_element(rsx! {
        super::Findings { findings: rejected.findings.clone(), summary: rejected.summary.clone() }
    });
    assert!(html.contains("This model cannot be imported"));
    assert!(html.contains("/elements/1"));
    assert!(html.contains("Polygon meshes are not supported"));

    let Upload::Rejected(_, json) = Upload::from_bytes("x.bbmodel".into(), b"{") else {
        panic!()
    };
    assert!(json.summary.contains("line 1"), "{}", json.summary);
}

#[test]
fn invalid_definitions_report_errors_at_their_fields() {
    let model = json!({"path":"demo:models/chair.bbmodel","hash":"ab".repeat(32)});
    let furniture = json!({"shape": {"model": model, "rotation": "cardinal",
        "display": {"scale": 9.0},
        "collision_boxes": [{"min":[0,0,0],"max":[1,0,1]}]}});
    let errors = super::errors(super::FURNITURE, &furniture);
    assert!(
        errors.contains_key("/shape/collision_boxes/0/max/1"),
        "{errors:?}"
    );
    assert!(errors.contains_key("/shape/display/scale"), "{errors:?}");
    let fixed = json!({"shape": {"model": model, "rotation": "cardinal",
        "collision_boxes": [{"min":[0,0,0],"max":[1,1,1]}]}});
    assert!(super::errors(super::FURNITURE, &fixed).is_empty());
    assert!(super::errors("game.quest", &furniture).is_empty());
}

#[test]
fn the_preview_renders_its_states_on_the_server() {
    let item = dioxus::ssr::render_element(rsx! {
        super::ContentPreview { schema: "atoll.item", payload: json!({"model":{"path":"demo:models/sword.bbmodel","hash":""}}) }
    });
    assert!(item.contains("3D preview"));
    assert!(item.contains("ce-tools-trigger"));
    assert!(item.contains("More actions for Item preview"));
    assert!(!item.contains("Preview model"));
    assert!(item.contains("No model loaded"));
    let furniture = dioxus::ssr::render_element(rsx! {
        super::ContentPreview { schema: super::FURNITURE, payload: json!({"shape":
            {"model":{"path":"demo:models/chair.bbmodel","hash":""}}}) }
    });
    assert!(furniture.contains("Choose demo:models/chair.bbmodel to preview it."));

    let model = Shared::new(loaded());
    let triangles = Shared::new(model.0.triangles(Motion::Rest).unwrap());
    let images = Shared::new(model.0.images.clone());
    let framing = Camera::framing(&triangles.0);
    let viewport = dioxus::ssr::render_element(rsx! {
        super::viewport::Viewport { id: "v", label: "Crate", framing, triangles, images }
    });
    assert!(viewport.contains(r#"role="img""#));
    assert!(viewport.contains(r#"tabindex="0""#));
    assert!(viewport.contains("12 triangles"));
}

#[test]
fn the_rig_inspector_and_timeline_render_on_the_server() {
    #[component]
    fn Fixture(model: Shared<Loaded>) -> Element {
        let selected = use_signal(|| 0usize);
        let timeline = use_signal(|| Timeline {
            clip: "spin".into(),
            ..Timeline::default()
        });
        let frame = evaluate(&model.0, &timeline.read()).unwrap();
        rsx! {
            super::rig::RigInspector { loaded: model.clone(), worlds: Shared::new(frame.worlds), selected }
            super::rig::TimelineControls { loaded: model, timeline }
        }
    }
    let mut source = project();
    source["outliner"][0]["children"] =
        json!([{"uuid":"arm","name":"arm","origin":[0,8,0],"children":["cube"]}]);
    let model = Shared::new(Loaded::from_bbmodel(&serde_json::to_vec(&source).unwrap()).unwrap());
    let html = dioxus::ssr::render_element(rsx! { Fixture { model } });
    for text in [
        "Bone tree",
        "padding-inline-start",
        "calc(0 * var(--space-4))",
        "calc(1 * var(--space-4))",
        "body",
        "Pivot (sixteenths, parent-relative)",
        "Timeline",
        "spin",
        "bob",
        "Blend with",
        "Loop",
    ] {
        assert!(html.contains(text), "missing {text}");
    }
}

#[test]
fn furniture_boxes_and_seats_are_drawn_as_guides() {
    let payload = json!({"shape":{"model":{"path":"demo:models/chair.bbmodel","hash":"ab".repeat(32)},
        "rotation":"cardinal","collision_boxes":[{"min":[-0.5,0,-0.5],"max":[0.5,0.5,0.5]}],
        "interaction_boxes":[{"min":[-0.5,0,-0.5],"max":[0.5,1,0.5]}],
        "seats":[{"position":[0,0.5,0],"yaw":0}]}});
    let (lines, legend) = super::guides(super::FURNITURE, &payload);
    assert_eq!(
        lines.len(),
        10 + 3 * 12,
        "grid, two boxes and one seat marker"
    );
    assert_eq!(
        legend[1],
        "Amber: 1 collision box, blue: 1 interaction box, green: 1 seat"
    );
    let (item, _) = super::guides("atoll.item", &payload);
    assert_eq!(item.len(), 10);
    let camera = Camera::framing(&loaded().triangles(Motion::Rest).unwrap());
    let mut frame = render(&[], &[], &camera, 64, 48);
    assert_eq!(frame.covered(), 0);
    super::raster::overlay(&mut frame, &lines, &camera);
    assert!(frame.covered() > 0);
}

#[test]
fn the_generated_sample_imports_cleanly_and_animates() {
    let bytes = super::sample::project().unwrap();
    let Upload::Loaded(_, model) = Upload::from_bytes(super::sample::NAME.into(), &bytes) else {
        panic!("the sample must import");
    };
    let model = &model.0;
    assert_eq!(model.model().bones.len(), 2);
    assert_eq!(model.model().animations.len(), 2);
    assert_eq!(model.images.len(), 1);
    assert!(model.findings().iter().all(|f| f.severity != "error"));
    let rest = evaluate(model, &Timeline::default()).unwrap();
    let nod = evaluate(
        model,
        &Timeline {
            clip: "nod".into(),
            time_ms: 500,
            ..Timeline::default()
        },
    )
    .unwrap();
    assert_eq!(rest.triangles.len(), 24);
    assert_ne!(rest.triangles, nod.triangles, "the head turns at 0.5 s");
}

#[test]
fn an_item_without_a_model_says_which_look_it_uses() {
    let text = super::base_look("atoll.item", &json!({"material":"minecraft:iron_sword"})).unwrap();
    assert_eq!(
        text,
        "This item uses the look of the iron sword until you add a model."
    );
    let custom = super::base_look("atoll.item", &json!({"material":"demo:iron_sword"})).unwrap();
    assert!(custom.contains("demo:iron_sword"));
    let new = super::base_look("atoll.item", &json!({"material":""})).unwrap();
    assert!(new.contains("the look of its base material"));
    let modeled = json!({"material":"minecraft:iron_sword","model":{"path":"a:b.json","hash":"a"}});
    assert!(super::base_look("atoll.item", &modeled).is_none());
    assert!(super::base_look("atoll.block", &json!({})).is_none());
}

#[test]
fn the_text_table_says_what_the_picture_shows() {
    let model = loaded();
    let triangles = model.triangles(Motion::Rest).unwrap();
    let row = |label: &str, value: &str| (label.to_owned(), value.to_owned());
    assert_eq!(
        super::facts::facts(&model, &triangles),
        [
            row(
                "Width × height × depth",
                "16 × 16 × 16 pixels (1 × 1 × 1 blocks)"
            ),
            row("Parts", "1 element, 1 bone"),
            row("Texture red", "16 × 16 pixels"),
            row("Clip spin", "1 s, loops"),
            row("Clip bob", "1 s, loops"),
            row("Problems found", "None"),
        ]
    );
    let html = dioxus::ssr::render_element(rsx! {
        super::facts::ModelFacts { loaded: Shared::new(model), triangles: Shared::new(triangles) }
    });
    for part in [
        "<caption>The preview as text</caption>",
        r#"<th scope="row">Texture red</th>"#,
        "<td>16 × 16 × 16 pixels (1 × 1 × 1 blocks)</td>",
    ] {
        assert!(html.contains(part), "{part} is not in {html}");
    }

    // An unused texture that the project only links to.
    let mut source = project();
    source["textures"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "gone.png", "path": "gone.png"}));
    let model = Loaded::from_bbmodel(&serde_json::to_vec(&source).unwrap()).unwrap();
    let rows = super::facts::facts(&model, &model.triangles(Motion::Rest).unwrap());
    assert!(
        rows.iter()
            .any(|(label, value)| label == "Texture gone.png" && value.starts_with("Missing"))
    );
    let (label, problems) = rows.last().unwrap();
    assert_eq!(label, "Problems found");
    assert_eq!(
        problems,
        "The texture gone.png is missing, but no side uses it."
    );
}

#[test]
fn a_texture_larger_than_allowed_is_named_in_text() {
    let mut source = project();
    let png = encode(&png(8193, 1, RED));
    source["textures"][0]["source"] = json!(format!("data:image/png;base64,{png}"));
    let rejected = Loaded::from_bbmodel(&serde_json::to_vec(&source).unwrap()).unwrap_err();
    let text = format!("{} {:?}", rejected.summary, rejected.findings);
    assert!(text.contains("exceeds 8192 pixels"), "{text}");
}

const SIDES: [&str; 6] = ["north", "south", "east", "west", "up", "down"];

/// A color that occurs once: its face and its quarter of the face, counted
/// top-left, top-right, bottom-right, bottom-left.
fn mark(side: usize, quarter: usize) -> [u8; 4] {
    [60 + 35 * side as u8, 60 + 60 * quarter as u8, 120, 255]
}

/// The one-block cube with two by two marked pixels per face, so that no
/// face looks like another one, like its mirror image or like itself turned.
fn marked(change: impl Fn(&mut Value)) -> Loaded {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 16, 16);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut data = [0u8; 16 * 16 * 4];
        for side in 0..SIDES.len() {
            for (quarter, (x, y)) in [(0, 0), (1, 0), (1, 1), (0, 1)].into_iter().enumerate() {
                let at = (y * 16 + 2 * side + x) * 4;
                data[at..at + 4].copy_from_slice(&mark(side, quarter));
            }
        }
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&data).unwrap();
    }
    let mut source = project();
    source["textures"][0]["source"] = json!(format!("data:image/png;base64,{}", encode(&bytes)));
    for (index, side) in SIDES.into_iter().enumerate() {
        source["elements"][0]["faces"][side] =
            json!({"texture": 0, "uv": [2 * index, 0, 2 * index + 2, 2]});
    }
    change(&mut source["elements"][0]["faces"]);
    Loaded::from_bbmodel(&serde_json::to_vec(&source).unwrap()).unwrap()
}

/// Colors in the four quarters of a frame that looks straight at one side,
/// and the shade of that side.
fn quarters(model: &Loaded, side: &str) -> ([[u8; 4]; 4], f64) {
    quarters_of(model, model.triangles(Motion::Rest).unwrap(), side)
}

fn quarters_of(
    model: &Loaded,
    mut triangles: Vec<super::model::Triangle>,
    side: &str,
) -> ([[u8; 4]; 4], f64) {
    // North is -Z and east is +X. The upper edge of the picture is up, north
    // when seen from above and south when seen from below.
    let (yaw, pitch, axis, plane) = match side {
        "north" => (180., 0., 2, -0.5),
        "south" => (0., 0., 2, 0.5),
        "east" => (90., 0., 0, 0.5),
        "west" => (270., 0., 0, -0.5),
        "up" => (0., 89., 1, 1.),
        _ => (0., -89., 1, 0.),
    };
    let camera = Camera {
        yaw,
        pitch,
        distance: 4.,
        target: [0., 0.5, 0.],
        fov: 40.,
    };
    if model.is_java() {
        // A Java block spans 0 to 16. Look at its center as well.
        for point in triangles.iter_mut().flat_map(|t| &mut t.positions) {
            point[0] -= 0.5;
            point[2] -= 0.5;
        }
    }
    let light = shade(
        triangles
            .iter()
            .find(|t| t.positions.iter().all(|p| (p[axis] - plane).abs() < 1e-9))
            .unwrap(),
    );
    let frame = render(&triangles, &model.images, &camera, 64, 64);
    // The face spans about 25 pixels around the center.
    let colors = [(26, 26), (38, 26), (38, 38), (26, 38)].map(|(x, y)| frame.pixel(x, y));
    (colors, light)
}

fn expect(model: &Loaded, side: &str, order: [usize; 4]) {
    let index = SIDES.iter().position(|s| *s == side).unwrap();
    let (seen, light) = quarters(model, side);
    let expected = order.map(|quarter| {
        let [r, g, b, a] = mark(index, quarter);
        let lit = |c: u8| (f64::from(c) * light).round() as u8;
        [lit(r), lit(g), lit(b), a]
    });
    assert_eq!(seen, expected, "{side} face");
}

#[test]
fn every_face_shows_its_own_texture_upright_and_not_mirrored() {
    let model = marked(|_| {});
    for side in SIDES {
        expect(&model, side, [0, 1, 2, 3]);
    }
}

#[test]
fn a_turned_or_mirrored_face_is_drawn_turned_or_mirrored() {
    for side in SIDES {
        let index = SIDES.iter().position(|s| *s == side).unwrap();
        for (rotation, order) in [(90, [3, 0, 1, 2]), (180, [2, 3, 0, 1]), (270, [1, 2, 3, 0])] {
            let model = marked(|faces| faces[side]["rotation"] = json!(rotation));
            expect(&model, side, order);
        }
        let mirrored = marked(|faces| faces[side]["uv"] = json!([2 * index + 2, 0, 2 * index, 2]));
        expect(&mirrored, side, [1, 0, 3, 2]);
    }
}

#[test]
fn a_block_variant_is_drawn_with_its_model_and_rotation() {
    let own = json!({"path":"demo:lit.bbmodel","hash":"b"});
    let payload = json!({
        "model": {"path":"demo:crate.bbmodel","hash":"a"}, "rotation": {"y": 90},
        "variants": [
            {"when": {"facing": "north", "lit": "on"}, "model": own},
            {"when": {"facing": "south", "lit": "on"}, "rotation": {"x": 270}}
        ]
    });
    let looks = super::block::appearances(&payload);
    assert_eq!(looks.len(), 3);
    assert_eq!(
        looks[0].describe(),
        "Default · turned 0° around X and 90° around Y"
    );
    assert_eq!(looks[1].label, "facing=north, lit=on");
    assert_eq!((&looks[1].model, looks[1].turns), (&own, (0, 1)));
    // A rotation of its own replaces both axes.
    assert_eq!(
        (&looks[2].model, looks[2].turns),
        (&payload["model"], (3, 0))
    );
}

#[test]
fn a_blockstate_rotation_moves_the_north_side_as_in_game() {
    // From docs/development/custom-blocks.md: a model with its front to the
    // north faces east with y 90, south with 180 and west with 270.
    for format in [None, Some("java_block")] {
        let mut source = project();
        let mut low = -0.5;
        if let Some(format) = format {
            source["meta"]["model_format"] = json!(format);
            source["elements"][0]["from"] = json!([0, 0, 0]);
            source["elements"][0]["to"] = json!([16, 16, 16]);
            low = 0.;
        }
        // Only the north side is painted.
        let north = source["elements"][0]["faces"]["north"].clone();
        source["elements"][0]["faces"] = json!({ "north": north });
        let model = Loaded::from_bbmodel(&serde_json::to_vec(&source).unwrap()).unwrap();
        for (turns, axis, plane) in [
            ((0, 0), 2, low),
            ((0, 1), 0, low + 1.),
            ((0, 2), 2, low + 1.),
            ((0, 3), 0, low),
            ((1, 0), 1, 0.),
            ((3, 0), 1, 1.),
            // X first, then Y: the bottom stays the bottom.
            ((1, 1), 1, 0.),
        ] {
            let mut triangles = model.triangles(Motion::Rest).unwrap();
            super::block::turn(&model, &mut triangles, turns);
            assert!(
                triangles
                    .iter()
                    .flat_map(|t| t.positions)
                    .all(|p| (p[axis] - plane).abs() < 1e-9),
                "{format:?} {turns:?}: {triangles:?}"
            );
            // The block turns in place.
            let (min, max) = bounds(&triangles);
            assert!(min[0] >= low - 1e-9 && max[0] <= low + 1. + 1e-9);
            assert!(min[1] >= -1e-9 && max[1] <= 1. + 1e-9);
        }
    }
}

/// The marks of one side as a texture of its own, two by two pixels.
fn painted(side: usize) -> (atoll_model::AssetHash, super::model::Image) {
    let rgba = [0, 1, 3, 2].map(|quarter| mark(side, quarter)).concat();
    let hash = blake3::hash(&rgba).to_hex().as_str().parse().unwrap();
    let image = super::model::Image {
        width: 2,
        height: 2,
        rgba,
    };
    (hash, image)
}

/// A Java model with one asymmetric texture per side.
fn java(mut source: Value) -> Loaded {
    source["textures"] = SIDES
        .iter()
        .map(|side| ((*side).to_owned(), json!(format!("demo:block/{side}"))))
        .collect();
    let textures = SIDES
        .iter()
        .enumerate()
        .map(|(index, side)| (format!("demo:block/{side}"), painted(index)))
        .collect();
    let bytes = serde_json::to_vec(&source).unwrap();
    Loaded::from_java(&bytes, &std::collections::BTreeMap::new(), &textures).unwrap()
}

#[test]
fn every_side_of_a_java_model_shows_its_own_texture_upright_and_not_mirrored() {
    let faces = |change: Value| -> Value {
        SIDES
            .iter()
            .map(|side| {
                let mut face = change.clone();
                face["texture"] = json!(format!("#{side}"));
                ((*side).to_owned(), face)
            })
            .collect()
    };
    let full = |change: Value| {
        java(json!({"elements": [{"from": [0, 0, 0], "to": [16, 16, 16], "faces": faces(change)}]}))
    };
    let upright = [0, 1, 2, 3];
    for (model, order) in [
        (java(json!({"parent": "minecraft:block/cube"})), upright),
        (full(json!({})), upright),
        (full(json!({"rotation": 90})), [3, 0, 1, 2]),
        (full(json!({"rotation": 180})), [2, 3, 0, 1]),
        (full(json!({"rotation": 270})), [1, 2, 3, 0]),
        (full(json!({"uv": [16, 0, 0, 16]})), [1, 0, 3, 2]),
        (full(json!({"uv": [0, 16, 16, 0]})), [3, 2, 1, 0]),
    ] {
        for side in SIDES {
            expect(&model, side, order);
        }
    }
}

#[test]
fn a_cut_out_overlay_covers_the_same_faces_of_an_earlier_element() {
    let cube = |texture: &str| {
        let faces: Value = SIDES
            .iter()
            .map(|side| ((*side).to_owned(), json!({ "texture": texture })))
            .collect();
        json!({"from": [0, 0, 0], "to": [16, 16, 16], "faces": faces})
    };
    let source = json!({
        "textures": {"base": "demo:block/base", "over": "demo:block/over"},
        "elements": [cube("#base"), cube("#over")]
    });
    // The overlay paints its upper half and leaves the lower half open.
    let (_, base) = painted(0);
    let (_, mut over) = painted(1);
    over.rgba[8..].fill(0);
    let hash = |text: &str| {
        blake3::hash(text.as_bytes())
            .to_hex()
            .as_str()
            .parse()
            .unwrap()
    };
    let textures = std::collections::BTreeMap::from([
        ("demo:block/base".to_owned(), (hash("base"), base)),
        ("demo:block/over".to_owned(), (hash("over"), over)),
    ]);
    let bytes = serde_json::to_vec(&source).unwrap();
    let model = Loaded::from_java(&bytes, &std::collections::BTreeMap::new(), &textures).unwrap();
    for side in SIDES {
        let (seen, light) = quarters(&model, side);
        let lit = |[r, g, b, a]: [u8; 4]| {
            let lit = |c: u8| (f64::from(c) * light).round() as u8;
            [lit(r), lit(g), lit(b), a]
        };
        let expected = [mark(1, 0), mark(1, 1), mark(0, 2), mark(0, 3)].map(lit);
        assert_eq!(seen, expected, "{side} face");
    }
}

#[test]
fn a_java_model_without_its_textures_is_drawn_and_says_so() {
    let source = br#"{"parent":"block/cube_all","textures":{"all":"minecraft:block/stone"}}"#;
    let own = br#"{"parent":"block/cube_all","textures":{"all":"demo:block/none"}}"#;
    let none = std::collections::BTreeMap::new();
    let model = Loaded::from_java(source, &none, &std::collections::BTreeMap::new()).unwrap();
    let triangles = model.triangles(Motion::Rest).unwrap();
    assert_eq!(super::summary(&triangles), "12 triangles · 0 textured");
    let rows = super::facts::facts(&model, &triangles);
    let row = |label: &str| &rows.iter().find(|(name, _)| name == label).unwrap().1;
    assert_eq!(
        row("Width × height × depth"),
        "16 × 16 × 16 pixels (1 × 1 × 1 blocks)"
    );
    assert_eq!(row("Parts"), "1 element, 0 bones");
    assert_eq!(
        row("Texture minecraft:block/stone"),
        "Part of the game. Drawn as a checkerboard"
    );
    assert!(row("Problems found").contains("minecraft:block/stone is a texture of the game"));
    assert_eq!(model.findings()[0].severity, "info");

    let model = Loaded::from_java(own, &none, &std::collections::BTreeMap::new()).unwrap();
    let rows = super::facts::facts(&model, &triangles);
    assert!(rows.contains(&(
        "Texture demo:block/none".to_owned(),
        "Missing in the asset library. No pack can be built".to_owned()
    )));
    let findings = model.findings();
    assert_eq!(
        (findings[0].severity, findings[0].path.as_str()),
        ("error", "/textures/all")
    );
    assert!(findings[0].message.contains("No pack can be built with it"));
}

#[test]
fn an_unknown_parent_is_named_in_the_refusal() {
    let source = br#"{"parent":"minecraft:item/generated","textures":{"layer0":"demo:item/a"}}"#;
    let none = std::collections::BTreeMap::new();
    let rejected =
        Loaded::from_java(source, &none, &std::collections::BTreeMap::new()).unwrap_err();
    assert!(
        rejected
            .summary
            .contains("The parent minecraft:item/generated is not supported"),
        "{}",
        rejected.summary
    );
    assert!(rejected.summary.contains("cube_all"));
}

#[test]
fn the_block_preview_offers_its_variants_and_warns_about_a_blockbench_project() {
    let hash = "ab".repeat(32);
    let render = |path: &str| {
        let payload = json!({
            "model": {"path": path, "hash": hash},
            "variants": [{"when": {"lit": "on"}}, {"when": {"lit": "off"}, "rotation": {"y": 180}}]
        });
        dioxus::ssr::render_element(rsx! {
            super::ContentPreview { schema: "atoll.block", payload }
        })
    };
    let html = render("demo:models/crate.json");
    for part in [
        "Appearance",
        "Default",
        "lit=on",
        "lit=off",
        ".bbmodel,.json",
    ] {
        assert!(html.contains(part), "missing {part}");
    }
    assert!(!html.contains("cannot be built into a pack"));
    assert!(render("demo:models/crate.bbmodel").contains("cannot be built into a pack"));
}

/// A block of the library, as its editor shows it: one texture bound in the
/// definition, one found by its name.
#[tokio::test]
async fn a_block_with_a_java_model_is_previewed_from_the_library() {
    use crate::{
        library::{Source, send},
        route_tests::{change, interact, serve_raw, settle},
    };
    use dioxus_history::{History, MemoryHistory};
    use std::rc::Rc;

    let dir = tempfile::tempdir().unwrap();
    let store = atoll_store::Store::open(dir.path()).unwrap();
    let limits = atoll_api::Limits {
        requests_per_minute: 5000,
        ..Default::default()
    };
    let (base, server, _, _) = serve_raw(&store, limits).await;
    let network = change(
        &base,
        "network.create",
        json!({"name":"blocks","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let n: atoll_types::NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let staff = base.clone().with_scope(atoll_types::Scope::Network(n));
    change(&staff, "kraken.schema.install_packs", json!({})).await;
    let register = async |file: &str, bytes: Vec<u8>, path: &str, used_as: &str| {
        let size = bytes.len() as u64;
        let source = Source::Bytes(Rc::new(bytes));
        let receipt = send(&staff, "asset", file, size, &source, |_| {})
            .await
            .unwrap();
        let input = json!({"upload":receipt["upload"],"path":path,"used_as":used_as});
        let asset = change(&staff, "asset.register", input).await;
        json!({"path":asset["path"],"hash":asset["hash"]})
    };
    let side = register(
        "side.png",
        png(16, 16, RED),
        "demo:textures/block/side.png",
        "block_texture",
    )
    .await;
    register(
        "end.png",
        png(32, 32, RED),
        "demo:textures/block/end.png",
        "block_texture",
    )
    .await;
    let model = br#"{"parent":"minecraft:block/cube_column","textures":{"side":"demo:block/none","end":"demo:block/end"}}"#;
    let model = register(
        "pillar.json",
        model.to_vec(),
        "demo:models/pillar.json",
        "model",
    )
    .await;
    let draft = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Pillar"}),
    )
    .await["draft_id"]
        .clone();
    let entry = change(
        &staff,
        "kraken.draft.add",
        json!({"draft_id":draft,"expected":0,"key":"demo:pillar","schema":"atoll.block","version":1,
            "payload":{"model":model,"textures":{"side":side},"carrier":"note_block",
                "collision":"full","hardness":1.0,"properties":{"lit":["off","on"]},
                "variants":[{"when":{"lit":"off"}},{"when":{"lit":"on"},"rotation":{"y":90}}]}}),
    )
    .await["entry_id"]
        .clone();
    let page = crate::Route::Kraken {
        network: Some(n.to_string()),
        environment: None,
        screen: Some("entry".into()),
        schema: Some("atoll.block".into()),
        version: Some("1".into()),
        entry: entry.as_str().map(str::to_owned),
        draft: draft.as_str().map(str::to_owned),
    }
    .to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&page));
    let mut dom = VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(base.clone());
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the text table", |html| {
        html.contains("Texture demo:block/side")
    })
    .await;
    for part in [
        "<td>16 × 16 pixels</td>",
        "Texture demo:block/end",
        "<td>32 × 32 pixels</td>",
        "12 triangles · 12 textured",
        "Default · turned 0° around X and 0° around Y",
        "Matches the selected model",
    ] {
        assert!(html.contains(part), "missing {part}");
    }
    interact(&mut dom, "ce-appearance", Some("2"));
    settle(&mut dom, "the turned variant", |html| {
        html.contains("lit=on · turned 0° around X and 90° around Y")
    })
    .await;
    server.abort();
}

#[test]
fn a_rescaled_element_reaches_the_sides_of_its_block_again() {
    let mut source = project();
    let element = &mut source["elements"][0];
    element["from"] = json!([-8, 0, 0]);
    element["to"] = json!([8, 16, 0]);
    element["rotation"] = json!([0, 45, 0]);
    for (rescale, half) in [(false, 0.5 * 0.5_f64.sqrt()), (true, 0.5)] {
        source["elements"][0]["rescale"] = json!(rescale);
        let model = Loaded::from_bbmodel(&serde_json::to_vec(&source).unwrap()).unwrap();
        let (min, max) = bounds(&model.triangles(Motion::Rest).unwrap());
        for axis in [0, 2] {
            assert!((min[axis] + half).abs() < 1e-9 && (max[axis] - half).abs() < 1e-9);
        }
        assert!((max[1] - min[1] - 1.).abs() < 1e-9);
    }
}

#[test]
fn a_turned_java_block_shows_the_right_side_the_right_way_up() {
    let model = java(json!({"parent": "minecraft:block/cube"}));
    // Turns, seen side, the side of the model that is there and its quarters
    // from the top left, clockwise.
    let cases = [
        ((0, 1), "east", "north", [0, 1, 2, 3]),
        ((0, 1), "south", "east", [0, 1, 2, 3]),
        // The top turns clockwise with the block, seen from above.
        ((0, 1), "up", "up", [3, 0, 1, 2]),
        ((1, 0), "down", "north", [2, 3, 0, 1]),
        ((1, 0), "south", "down", [0, 1, 2, 3]),
        ((1, 0), "north", "up", [2, 3, 0, 1]),
        // Seen from the east, up went to the north, on the right.
        ((1, 0), "east", "east", [3, 0, 1, 2]),
    ];
    for (turns, seen_from, source, order) in cases {
        let mut triangles = model.triangles(Motion::Rest).unwrap();
        super::block::turn(&model, &mut triangles, turns);
        let (seen, light) = quarters_of(&model, triangles, seen_from);
        let index = SIDES.iter().position(|s| *s == source).unwrap();
        let expected = order.map(|quarter| {
            let [r, g, b, a] = mark(index, quarter);
            let lit = |c: u8| (f64::from(c) * light).round() as u8;
            [lit(r), lit(g), lit(b), a]
        });
        assert_eq!(seen, expected, "{turns:?} seen from {seen_from}");
    }
}

#[test]
fn a_rescaled_java_element_reaches_the_sides_of_its_block() {
    for (rescale, half) in [(false, 0.5 * 0.5_f64.sqrt()), (true, 0.5)] {
        let model = java(json!({"elements": [{"from": [0, 0, 8], "to": [16, 16, 8],
            "rotation": {"origin": [8, 8, 8], "axis": "y", "angle": 45, "rescale": rescale},
            "faces": {"south": {"texture": "#south"}}}]}));
        let (min, max) = bounds(&model.triangles(Motion::Rest).unwrap());
        for axis in [0, 2] {
            assert!((min[axis] - 0.5 + half).abs() < 1e-9 && (max[axis] - 0.5 - half).abs() < 1e-9);
        }
        assert!((max[1] - min[1] - 1.).abs() < 1e-9);
    }
}

#[test]
fn with_reduced_motion_the_clip_moves_only_when_pressed() {
    let start = Timeline {
        clip: "bob".into(),
        ..Timeline::default()
    };
    let mut timeline = start.clone();
    timeline.press(true);
    let pressed = timeline.time_ms;
    assert!(pressed > 0 && !timeline.playing);
    for _ in 0..20 {
        assert!(!timeline.tick(true));
    }
    assert_eq!(timeline.time_ms, pressed);
    timeline.press(true);
    assert_eq!(timeline.time_ms, 2 * pressed);

    // Without the preference the clock moves a playing clip, and it stops
    // when the preference is turned on meanwhile.
    let mut timeline = start;
    assert!(!timeline.tick(false));
    timeline.press(false);
    assert!(timeline.tick(false) && timeline.time_ms > 0);
    assert!(!timeline.tick(true));
    timeline.press(false);
    assert!(!timeline.tick(false));
}

fn mob(change: impl FnOnce(&mut Value)) -> atoll_content::Mob {
    let mut source = json!({
        "model": atoll_types::ContentId::generate(),
        "stats": {"max_health": 20, "movement_speed": 0.2, "attack_damage": 3},
        "hitboxes": [
            {"min": [-0.5, 0, -0.25], "max": [0.5, 1, 0.25], "bone": "body", "damage": 2},
            {"min": [-1, 0, -1], "max": [1, 0.5, 1]}
        ]
    });
    change(&mut source);
    serde_json::from_value(source).unwrap()
}

#[test]
fn hitboxes_follow_their_bone_through_the_clip_and_the_others_stay() {
    let model = loaded();
    let mob = mob(|_| {});
    let at = |time_ms| {
        let timeline = Timeline {
            clip: "spin".into(),
            time_ms,
            looping: false,
            ..Timeline::default()
        };
        let worlds = evaluate(&model, &timeline).unwrap().worlds;
        super::mob::boxes(&mob, &model, &worlds)
    };
    let near = |seen: [f64; 3], expected: [f64; 3]| {
        let far = seen.iter().zip(expected).any(|(a, b)| (a - b).abs() > 1e-9);
        assert!(!far, "{seen:?} is not {expected:?}");
    };
    // The bone's pivot is half a block above the origin.
    let start = at(0);
    near(start[0][0], [-0.5, 0.5, -0.25]);
    near(start[0][7], [0.5, 1.5, 0.25]);
    // A quarter turn about Y takes X to -Z and Z to X.
    let end = at(1000);
    near(end[0][0], [-0.25, 0.5, 0.5]);
    near(end[0][1], [-0.25, 0.5, -0.5]);
    near(end[0][7], [0.25, 1.5, -0.5]);
    for pose in [&start, &end] {
        near(pose[1][0], [-1., 0., -1.]);
        near(pose[1][7], [1., 0.5, 1.]);
    }
    let rest = evaluate(&model, &Timeline::default()).unwrap().worlds;
    let (lines, legend) = super::mob::outlines(&mob, &model, &rest);
    assert_eq!((lines.len(), legend.as_str()), (24, "Pink: 2 hitboxes"));
}

#[test]
fn hitboxes_are_listed_in_numbers_and_unknown_names_are_errors() {
    let html = dioxus::ssr::render_element(rsx! {
        super::mob::HitboxTable { mob: Shared::new(mob(|_| {})) }
    });
    for row in [
        "<td>Bone body</td><td>1 × 1 × 0.5</td><td>-0.5, 0, -0.25</td><td>× 2</td>",
        "<td>The mob</td><td>2 × 0.5 × 2</td><td>-1, 0, -1</td><td>× 1</td>",
    ] {
        assert!(html.contains(row), "{row} is not in {html}");
    }

    let model = loaded();
    let good = mob(|source| source["animations"] = json!({"walk": "bob"}));
    assert!(super::mob::problems(&good, &model).is_empty());
    let bad = mob(|source| {
        source["hitboxes"][1]["bone"] = json!("tail");
        source["animations"] = json!({"idle": "sleep"});
    });
    let found = super::mob::problems(&bad, &model);
    let paths: Vec<_> = found.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["/hitboxes/1/bone", "/animations/idle"]);
    assert!(found[0].message.contains("tail") && found[1].message.contains("sleep"));
    let rest = evaluate(&model, &Timeline::default()).unwrap().worlds;
    assert_eq!(super::mob::boxes(&bad, &model, &rest).len(), 1);
}

#[test]
fn the_behavior_of_a_mob_reads_as_a_table() {
    let coin = atoll_types::ContentId::generate();
    let mob = mob(|source| {
        source["goals"] = json!([
            {"kind": "melee", "reach": 1, "cooldown_ticks": 20, "range": 16},
            {"kind": "wander", "radius": 8.5}
        ]);
        source["animations"] = json!({"walk": "bob"});
        source["drops"] = json!([{"item": coin, "min": 1, "max": 2, "chance": 0.5}]);
        source["spawn_rules"] = json!([
            {"biome": "minecraft:plains", "min_light": 0, "max_light": 7, "weight": 3}
        ]);
    });
    let items = std::collections::BTreeMap::from([(coin.to_string(), "demo:coin".to_owned())]);
    let expected = [
        ("Health", "20"),
        ("Movement speed", "0.2 blocks per tick (4 per second)"),
        ("Attack damage", "3"),
        ("Protected after a hit", "10 ticks (0.5 s)"),
        ("Body, width × height", "0.6 × 1.8 blocks"),
        ("While it stands", "The bind pose"),
        ("While it walks", "Clip bob"),
        (
            "Goal 1",
            "Melee: walks to a player within 16 blocks and strikes within 1 block, at most every 20 ticks (1 s)",
        ),
        ("Goal 2", "Wander: walks within 8.5 blocks of its home"),
        ("Drop 1", "1 to 2 of demo:coin, chance 50 %"),
        (
            "Spawn rule 1",
            "minecraft:plains, light 0 to 7, weight 3, at most 4 alive",
        ),
    ]
    .map(|(label, value)| (label.to_owned(), value.to_owned()));
    assert_eq!(super::mob::behavior(&mob, &items), expected);
}

#[test]
fn a_mob_with_only_an_idle_clip_plays_it_while_it_walks() {
    let mob = mob(|source| source["animations"] = json!({"idle": "bob"}));
    let rows = super::mob::behavior(&mob, &std::collections::BTreeMap::new());
    for label in ["While it stands", "While it walks"] {
        assert!(
            rows.contains(&(label.to_owned(), "Clip bob".to_owned())),
            "{label}"
        );
    }
}

#[test]
fn small_numbers_of_a_mob_do_not_round_to_another_value() {
    let coin = atoll_types::ContentId::generate();
    let mob = mob(|source| {
        source["hitboxes"][0]["max"] = json!([-0.4375, 1, 0.25]);
        source["drops"] = json!([
            {"item": coin, "min": 1, "max": 1, "chance": 0.00004},
            {"item": coin, "min": 1, "max": 1, "chance": 0}
        ]);
    });
    let rows = super::mob::behavior(&mob, &std::collections::BTreeMap::new());
    let chance = |label: &str| rows.iter().find(|row| row.0 == label).unwrap().1.clone();
    assert!(chance("Drop 1").ends_with("chance less than 0.01 %"));
    assert!(chance("Drop 2").ends_with("chance 0 %"));
    let html = dioxus::ssr::render_element(rsx! {
        super::mob::HitboxTable { mob: Shared::new(mob) }
    });
    assert!(html.contains("<td>0.0625 × 1 × 0.5</td>"), "{html}");
}

/// The one-cube project with its texture outside the file.
fn linked() -> Vec<u8> {
    let mut source = project();
    source["textures"] =
        json!([{"id": "skin", "name": "fur.png", "relative_path": "textures/fur.png"}]);
    serde_json::to_vec(&source).unwrap()
}

#[test]
fn a_library_texture_is_drawn_and_replaces_an_embedded_one() {
    let blue = [20, 40, 200, 255];
    let library = super::model::Library {
        textures: std::collections::BTreeMap::from([(
            0,
            (
                "ab".repeat(32).parse().unwrap(),
                super::model::decode_png(&png(16, 16, blue)).unwrap(),
            ),
        )]),
        findings: Vec::new(),
    };
    for bytes in [linked(), serde_json::to_vec(&project()).unwrap()] {
        let model = Loaded::from_project(&bytes, Some(&library)).unwrap();
        assert!(model.findings().is_empty(), "{:?}", model.findings());
        let triangles = model.triangles(Motion::Rest).unwrap();
        let used = triangles[0].image.unwrap();
        assert_eq!(model.images[used].rgba[..4], blue);
        assert!(triangles.iter().all(|t| t.image == Some(used)));
        assert!(
            super::facts::facts(&model, &triangles)
                .iter()
                .any(|row| row.1 == "16 × 16 pixels")
        );
    }
}

#[test]
fn a_project_without_its_library_texture_keeps_its_shape() {
    let library = super::model::Library::default();
    for (library, severity, words) in [
        (
            Some(&library),
            "error",
            "The asset library has no texture fur.png",
        ),
        (None, "info", "The texture fur.png is not in this file"),
    ] {
        let model = Loaded::from_project(&linked(), library).unwrap();
        let triangles = model.triangles(Motion::Rest).unwrap();
        assert_eq!(triangles.len(), 12);
        assert!(triangles.iter().all(|t| t.image.is_none()));
        let findings = model.findings();
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].severity, severity);
        assert!(findings[0].message.contains(words));
        assert!(!findings[0].message.contains("Embed"));
    }
}

#[test]
fn a_linked_texture_is_looked_up_where_the_pack_compiler_looks() {
    let texture = |change: Value| {
        let mut source = project();
        source["textures"][0] = change;
        let bytes = serde_json::to_vec(&source).unwrap();
        super::model::project_textures(&bytes).unwrap().remove(0)
    };
    let paths = |change| super::project::candidates("demo:models/wolf.bbmodel", &texture(change));
    assert_eq!(
        paths(json!({"name": "fur.png", "relative_path": "textures/fur.png"})),
        [
            "demo:models/textures/fur.png",
            "demo:textures/fur.png",
            "demo:textures/textures/fur.png"
        ]
    );
    assert_eq!(
        paths(json!({"name": "fur.png", "namespace": "other", "folder": "mob"})),
        ["other:mob/fur.png", "other:textures/mob/fur.png"]
    );
    assert_eq!(
        paths(json!({"name": "other:fur.png"})),
        ["other:fur.png", "other:textures/fur.png"]
    );
    assert!(paths(json!({"name": "Fur Texture"})).is_empty());
}

#[test]
fn a_java_block_first_shows_its_front_on_the_right_like_the_inventory() {
    let model = java(json!({"parent": "minecraft:block/cube"}));
    let triangles = model.triangles(Motion::Rest).unwrap();
    let camera = Camera::framing(&triangles).inventory();
    // The sides that face the camera at a pixel, each one drawn alone.
    let at = |x: usize, y: usize| -> Vec<&str> {
        let planes = [
            ("north", 2, 0.),
            ("south", 2, 1.),
            ("east", 0, 1.),
            ("west", 0, 0.),
            ("up", 1, 1.),
            ("down", 1, 0.),
        ];
        let visible = planes.into_iter().filter(|&(_, axis, plane)| {
            let in_plane = |p: &[f64; 3]| (p[axis] - plane).abs() < 1e-9;
            let side: Vec<_> = triangles
                .iter()
                .filter(|t| t.positions.iter().all(in_plane))
                .cloned()
                .collect();
            assert_eq!(side.len(), 2);
            render(&side, &model.images, &camera, 64, 64).pixel(x, y)[3] != 0
        });
        visible.map(|(side, ..)| side).collect()
    };
    assert_eq!(at(42, 38), ["north"]);
    assert_eq!(at(22, 38), ["east"]);
    assert_eq!(at(32, 18), ["up"]);
    let rows = super::facts::facts(&model, &triangles);
    assert!(rows.iter().any(|(label, value)| label == "First view"
        && value.starts_with("North side on the right, east side on the left")));
}
