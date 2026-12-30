//! Small stills from the actual library files. Keep only the rendered pixels
//! mounted, never the source project, large textures or an arbitrary image URL.

use atoll_client::Client;
use atoll_model::rig::Motion;
use dioxus::prelude::*;
use serde_json::Value;

use super::Cms;
use crate::content::{
    self, Shared, block, java,
    model::{Image, Loaded, decode_png},
    project,
    raster::{self, Camera, Frame},
};

const SIZE: usize = 96;

fn visual<'a>(schema: &str, payload: &'a Value) -> Option<&'a Value> {
    let file = match schema {
        "atoll.font" => payload["glyphs"]
            .as_object()?
            .values()
            .find(|glyph| glyph["kind"] == "bitmap")?
            .get("source")?,
        "atoll.furniture" => &payload["shape"]["model"],
        "atoll.item" | "atoll.block" | "atoll.rig" => &payload["model"],
        "atoll.server_list" => &payload["normal"]["icon"],
        _ => return None,
    };
    file["hash"]
        .as_str()
        .filter(|s| s.len() == 64)
        .map(|_| file)
}

pub(super) fn available(schema: &str, payload: &Value) -> bool {
    visual(schema, payload).is_some()
}

/// Cards need only their visible file, texture bindings and transform. Do
/// not keep entire fonts, behavior lists or translated text for every result.
pub(super) fn card(schema: &str, mut payload: Value) -> Option<Value> {
    let file = visual(schema, &payload)?;
    if schema == "atoll.font" {
        return Some(serde_json::json!({"glyphs":{"sample":{"kind":"bitmap","source":file}}}));
    }
    if schema == "atoll.server_list" {
        return Some(serde_json::json!({"normal":{"icon":file}}));
    }
    payload
        .as_object_mut()?
        .retain(|key, _| matches!(key.as_str(), "model" | "shape" | "textures" | "rotation"));
    Some(payload)
}

// Keep a bitmap's aspect ratio and use whole pixel steps on small sprites.
fn bitmap(image: Image) -> Option<Frame> {
    let w = image.width as usize;
    let h = image.height as usize;
    let max = w.max(h);
    if w == 0 || h == 0 || image.rgba.len() != w.checked_mul(h)?.checked_mul(4)? {
        return None;
    }
    let scale = if max <= SIZE {
        (SIZE / max) as f64
    } else {
        SIZE as f64 / max as f64
    };
    let width = ((w as f64 * scale) as usize).max(1);
    let height = ((h as f64 * scale) as usize).max(1);
    let mut rgba = vec![0; SIZE * SIZE * 4];
    for y in 0..height {
        for x in 0..width {
            let from = (y * h / height * w + x * w / width) * 4;
            let to = ((y + (SIZE - height) / 2) * SIZE + x + (SIZE - width) / 2) * 4;
            rgba[to..to + 4].copy_from_slice(&image.rgba[from..from + 4]);
        }
    }
    Some(Frame {
        width: SIZE,
        height: SIZE,
        rgba,
    })
}

fn still(schema: &str, payload: &Value, loaded: &Loaded) -> Option<Frame> {
    let mut triangles = loaded.triangles(Motion::Rest).ok()?;
    if triangles.is_empty() || !triangles.iter().any(|t| t.image.is_some()) {
        return None;
    }
    if schema == content::FURNITURE
        && let Some(transform) = content::furniture_transform(payload)
    {
        for triangle in &mut triangles {
            triangle.positions = triangle.positions.map(|p| transform.transform_point(p));
        }
    }
    if schema == "atoll.block"
        && let Some(look) = block::appearances(payload).first()
    {
        block::turn(loaded, &mut triangles, look.turns);
    }
    let camera = Camera::framing(&triangles);
    let camera = if loaded.is_java() {
        camera.inventory()
    } else {
        camera
    };
    Some(raster::render(
        &triangles,
        &loaded.images,
        &camera,
        SIZE,
        SIZE,
    ))
}

pub(super) async fn load(client: &Client, schema: &str, payload: &Value) -> Option<Frame> {
    let file = visual(schema, payload)?;
    let bytes = client.asset_bytes(file["hash"].as_str()?).await.ok()?;
    if matches!(schema, "atoll.font" | "atoll.server_list") {
        return bitmap(decode_png(&bytes)?);
    }
    let path = file["path"].as_str()?.to_owned();
    let textures = java::bound(payload);
    let state = if java::is_model(&bytes) {
        // Flat Java item models use a sprite instead of cube geometry.
        if schema == "atoll.item"
            && let Ok(model) = serde_json::from_slice::<Value>(&bytes)
            && let Some(resource) = model["textures"]["layer0"].as_str()
            && matches!(
                model["parent"].as_str(),
                Some(
                    "item/generated"
                        | "minecraft:item/generated"
                        | "item/handheld"
                        | "minecraft:item/handheld"
                )
            )
        {
            let (_, image) = java::texture(client, resource, &textures).await.ok()??;
            return bitmap(image);
        }
        java::load(Some(client), path, &bytes, &textures).await
    } else {
        let hashes = textures
            .into_iter()
            .map(|(slot, (_, hash))| (slot, hash))
            .collect();
        project::load(client, path, &bytes, &hashes).await
    };
    still(schema, payload, &state.loaded()?.0)
}

#[component]
pub(super) fn Picture(schema: String, payload: Value) -> Element {
    let cms = use_context::<Cms>();
    let supported = available(&schema, &payload);
    let picture = use_resource(use_reactive!(|schema, payload| async move {
        load(&(cms.session.client)(), &schema, &payload)
            .await
            .map(Shared::new)
    }));
    if !supported {
        return rsx! {};
    }
    rsx! {
        span { class: "k-picture",
            match picture() {
                None => rsx! { span { class: "ui-field-help ui-loading", "Loading picture…" } },
                Some(None) => rsx! { span { class: "ui-field-help", "Picture unavailable" } },
                Some(Some(frame)) => rsx! { Pixels { frame } },
            }
        }
    }
}

#[component]
pub(super) fn Pixels(frame: Shared<Frame>) -> Element {
    let id = format!("kr-picture-{}", dioxus::core::current_scope_id().0);
    let drawn = use_signal(|| true);
    #[cfg(target_arch = "wasm32")]
    {
        let id = id.clone();
        let mut drawn = drawn;
        use_effect(use_reactive((&frame,), move |(frame,)| {
            drawn.set(content::viewport::paint(&id, &frame.0));
        }));
    }
    rsx! {
        canvas { id, width: "{frame.0.width}", height: "{frame.0.height}", class: "ui-pixelated", aria_hidden: "true", hidden:!drawn() }
        if !drawn() {
            span { class: "ui-field-help", "Picture unavailable" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_real_bitmap_has_a_picture_and_keeps_its_shape() {
        let font = json!({"glyphs":{"gap":{"kind":"space","advance":3},
            "star":{"kind":"bitmap", "source":{"hash":"a".repeat(64)}}}});
        assert!(available("atoll.font", &font));
        let sample = card("atoll.font", font.clone()).unwrap();
        assert_eq!(visual("atoll.font", &sample), visual("atoll.font", &font));
        assert_eq!(sample["glyphs"].as_object().unwrap().len(), 1);
        assert!(!available(
            "atoll.item",
            &json!({"material":"minecraft:paper"})
        ));
        let image = Image {
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 255, 4, 5, 6, 255],
        };
        let frame = bitmap(image).unwrap();
        assert_eq!(frame.pixel(0, 0), [0; 4]);
        assert_eq!(frame.pixel(47, 24), [1, 2, 3, 255]);
        assert_eq!(frame.pixel(48, 71), [4, 5, 6, 255]);
        assert_eq!(frame.covered(), SIZE * SIZE / 2);
    }

    #[test]
    fn a_server_list_entry_shows_the_icon_of_its_normal_listing() {
        let icon = json!({"path":"studio:textures/list.png","hash":"a".repeat(64)});
        let listing = json!({"refresh_ticks":20,
            "normal":{"lines":[{"translations":{},"packaged":"Harbor"}],"icon":icon},
            "maintenance":{"lines":[]}});
        assert_eq!(visual("atoll.server_list", &listing), Some(&icon));
        let sample = card("atoll.server_list", listing).unwrap();
        assert_eq!(sample, json!({"normal":{"icon":icon}}));
        assert_eq!(visual("atoll.server_list", &sample), Some(&icon));
        assert!(!available("atoll.server_list", &json!({"normal":{}})));
    }

    #[test]
    fn model_card_draws_the_shared_rest_pose() {
        let source = content::sample::project().unwrap();
        let model = Loaded::from_bbmodel(&source).unwrap();
        let frame = still("atoll.rig", &Value::Null, &model).unwrap();
        assert!(frame.covered() > 0);
        assert!(frame.covered() < SIZE * SIZE);
    }
}
