//! A generated sample rig for trying the editors without a file: two bones,
//! a procedural texture and two clips. It contains no game assets.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

/// File name shown for the sample.
pub(crate) const NAME: &str = "sample-lantern.bbmodel";

fn texture() -> Option<Vec<u8>> {
    let (w, h) = (32u32, 32u32);
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let tile = (x / 4 + y / 4) % 2 == 0;
            let border = x % 16 == 0 || y % 16 == 0 || x % 16 == 15 || y % 16 == 15;
            let rgb = match (y < 16, border, tile) {
                (_, true, _) => [0x1c, 0x1c, 0x1c],
                (true, _, true) => [0xe8, 0xb3, 0x3a],
                (true, _, false) => [0xc9, 0x8a, 0x1e],
                (false, _, true) => [0x4a, 0x7f, 0xc1],
                (false, _, false) => [0x35, 0x5f, 0x96],
            };
            data.extend(rgb);
            data.push(255);
        }
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().ok()?.write_image_data(&data).ok()?;
    Some(bytes)
}

fn faces(v: f64) -> Value {
    let face = json!({"texture": 0, "uv": [0, v, 16, v + 16.]});
    ["north", "south", "east", "west", "up", "down"]
        .into_iter()
        .map(|d| (d.to_owned(), face.clone()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn key(channel: &str, time: f64, [x, y, z]: [f64; 3]) -> Value {
    json!({"channel": channel, "time": time, "interpolation": "linear",
        "data_points": [{"x": x, "y": y, "z": z}]})
}

/// Project bytes, or none if the texture cannot be encoded.
pub(crate) fn project() -> Option<Vec<u8>> {
    let png = STANDARD.encode(texture()?);
    let source = json!({
        "meta": {"format_version": "5.0"},
        "name": "sample lantern",
        "resolution": {"width": 16, "height": 32},
        "textures": [{"name": "lantern", "source": format!("data:image/png;base64,{png}")}],
        "outliner": [{"uuid": "base", "name": "base", "origin": [0, 0, 0], "children": [
            "base_cube",
            {"uuid": "head", "name": "head", "origin": [0, 8, 0], "children": ["head_cube"]}
        ]}],
        "elements": [
            {"uuid": "base_cube", "name": "base", "from": [-6, 0, -6], "to": [6, 8, 6], "origin": [0, 0, 0], "faces": faces(16.)},
            {"uuid": "head_cube", "name": "head", "from": [-4, 8, -4], "to": [4, 16, 4], "origin": [0, 8, 0], "faces": faces(0.)}
        ],
        "animations": [
            {"uuid": "nod", "name": "nod", "length": 1.0, "loop": "loop", "animators": {
                "head": {"name": "head", "keyframes": [
                    key("rotation", 0., [0., 0., 0.]), key("rotation", 0.5, [25., 0., 0.]), key("rotation", 1., [0., 0., 0.])
                ]}
            }},
            {"uuid": "spin", "name": "spin", "length": 2.0, "loop": "loop", "animators": {
                "base": {"name": "base", "keyframes": [
                    key("rotation", 0., [0., 0., 0.]), key("rotation", 2., [0., 360., 0.])
                ]}
            }}
        ]
    });
    serde_json::to_vec(&source).ok()
}
