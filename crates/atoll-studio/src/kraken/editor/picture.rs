//! A flat item model and its texture are immutable library files. Change
//! the draft binding only when both registrations have succeeded.
use super::*;
use crate::{
    content::model::decode_png,
    library::{Source, change, send},
};
use atoll_client::Client;
use dioxus::html::{FileData, HasFileData};

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn texture(bytes: Vec<u8>) -> Result<Vec<u8>, ApiError> {
    let bad = || invalid("Choose a readable PNG picture.");
    let mut decoder = png::Decoder::new(std::io::Cursor::new(&bytes));
    let info = decoder.read_header_info().map_err(|_| bad())?;
    let (width, height) = (info.width, info.height);
    if width != height || !(16..=512).contains(&width) {
        return Err(invalid(format!(
            "This picture is {width} × {height} pixels. Choose a square PNG from 16 × 16 to 512 × 512 pixels."
        )));
    }
    let image = decode_png(&bytes).ok_or_else(bad)?;
    if width.is_power_of_two() {
        return Ok(bytes);
    }
    // Item textures need power-of-two dimensions in the pack. Keep hard
    // pixel edges for square pictures of intermediate sizes.
    let side = width.next_power_of_two();
    let mut rgba = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let at = ((y * width / side * width + x * width / side) * 4) as usize;
            rgba.extend_from_slice(image.rgba.get(at..at + 4).ok_or_else(bad)?);
        }
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, side, side);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|_| bad())?;
        writer.write_image_data(&rgba).map_err(|_| bad())?;
    }
    Ok(out)
}

fn parent(material: &str) -> &'static str {
    let name = material.strip_prefix("minecraft:").unwrap_or(material);
    if ["_sword", "_axe", "_shovel", "_hoe", "_pickaxe", "_spear"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        || matches!(
            name,
            "mace" | "trident" | "fishing_rod" | "brush" | "shears" | "flint_and_steel"
        )
    {
        "minecraft:item/handheld"
    } else {
        "minecraft:item/generated"
    }
}

/// Store a file under a path of the asset library, once. The same file under
/// the same path is found again and not sent twice.
pub(crate) async fn register(
    client: &Client,
    path: &str,
    name: &str,
    kind: &str,
    data: Vec<u8>,
) -> Result<Value, ApiError> {
    let hash = blake3::hash(&data).to_hex().to_string();
    let existing = async || {
        let row = client
            .read::<Value>("asset.get", &json!({"path":path}))
            .await?
            .output;
        if row["asset"]["hash"] != hash {
            return Err(invalid(
                "Another file uses this picture’s name. Choose a different picture.",
            ));
        }
        Ok(json!({"path":path,"hash":hash}))
    };
    match existing().await {
        Err(error) if error.code == ErrorCode::NotFound => {}
        result => return result,
    }
    let receipt = send(
        client,
        "asset",
        name,
        data.len() as u64,
        &Source::Bytes(Rc::new(data)),
        |_| {},
    )
    .await?;
    let upload = &receipt["upload"];
    let result = change(
        client,
        "asset.register",
        json!({"upload":upload,"path":path,"used_as":kind,"replace":false}),
    )
    .await;
    if result.is_err() {
        let _ = change(client, "upload.abort", json!({"upload":upload})).await;
    }
    match result {
        Ok(entry) => Ok(json!({"path":entry["path"],"hash":entry["hash"]})),
        // Somebody else may have stored the same file in the meantime. If
        // not, the first reason counts, such as a full library.
        Err(error) if error.code == ErrorCode::Conflict => match existing().await {
            Err(other) if other.code == ErrorCode::NotFound => Err(error),
            result => result,
        },
        Err(error) => Err(error),
    }
}

async fn store(client: &Client, material: &str, bytes: Vec<u8>) -> Result<Value, ApiError> {
    let png = texture(bytes)?;
    let name = format!("picture_{}", blake3::hash(&png).to_hex());
    register(
        client,
        &format!("studio:textures/item/{name}.png"),
        "picture.png",
        "item_texture",
        png,
    )
    .await?;
    let model =
        json!({"parent":parent(material),"textures":{"layer0":format!("studio:item/{name}")}})
            .to_string()
            .into_bytes();
    let path = format!(
        "studio:models/item/picture_{}.json",
        blake3::hash(&model).to_hex()
    );
    register(client, &path, "picture.json", "model", model).await
}

#[derive(Clone, Copy)]
pub(super) struct Picker {
    enabled: Memo<bool>,
    pub busy: Signal<bool>,
    error: Signal<String>,
    choose: Callback<Vec<FileData>>,
}

pub(super) fn use_picker(mut body: Signal<Body>, writable: bool) -> Picker {
    let cms = use_context::<Cms>();
    let enabled = crate::content::use_allowed(
        cms.session.catalog,
        &[
            "asset.register",
            "asset.get",
            "upload.begin",
            "upload.finish",
        ],
    );
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let choose = use_callback(move |files: Vec<FileData>| {
        if !writable || !enabled() || *busy.peek() || !cms.connected() {
            return;
        }
        let [file] = files.as_slice() else {
            error.set("Choose one PNG picture.".into());
            return;
        };
        if file.size() > crate::content::MAX_MODEL_BYTES {
            error.set("Choose a PNG smaller than 16 MiB.".into());
            return;
        }
        let file = file.clone();
        let client = (cms.session.client)();
        let material = body.peek().payload["material"].clone();
        let previous = body.peek().payload["model"].clone();
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            let result = match file.read_bytes().await {
                Ok(bytes) => {
                    store(
                        &client,
                        material.as_str().unwrap_or_default(),
                        bytes.to_vec(),
                    )
                    .await
                }
                Err(_) => Err(invalid("Couldn’t read this picture. Choose it again.")),
            };
            match result {
                Ok(model)
                    if body.peek().payload["model"] == previous
                        && body.peek().payload["material"] == material =>
                {
                    body.write().set("/model", model);
                }
                Ok(_) => error
                    .set("The item’s look changed. Choose the picture again to replace it.".into()),
                Err(e) if e.code == ErrorCode::Unauthorized => cms.session.expired.call(()),
                Err(e) if e.code == ErrorCode::InvalidInput => error.set(e.message),
                Err(_) => error.set(
                    "Couldn’t store the picture. Your item kept its previous look. Try again."
                        .into(),
                ),
            }
            busy.set(false);
        });
    });
    let picker = Picker {
        enabled,
        busy,
        error,
        choose,
    };
    use_context_provider(|| picker);
    picker
}

pub(super) fn on_drop(event: DragEvent, picker: Picker) {
    event.prevent_default();
    let files = event.files();
    if !files.is_empty() {
        picker.choose.call(files);
    }
}

#[component]
pub(super) fn Choices(mut body: Signal<Body>) -> Element {
    let Some(picker) = try_use_context::<Picker>() else {
        return rsx! {};
    };
    let busy = (picker.busy)();
    let label = if busy {
        "Adding picture…"
    } else {
        "Use a picture"
    };
    let mut selection = use_signal(|| 0u64);
    rsx! {
        div { class:"ui-row",
            if (picker.enabled)() {
                span { class:"ui-file-pick ce-picture-pick",
                    "{label}"
                    // A new input takes the same file again after a repair.
                    for visit in [selection()] {
                        input { key:"{visit}", id:"kr-picture", r#type:"file", accept:".png", aria_label:label, disabled:busy,
                            onchange:move |event| {
                                let files = event.files();
                                selection += 1;
                                if !files.is_empty() { picker.choose.call(files); }
                            }
                        }
                    }
                }
            }
            if body.read().payload["model"].is_null() {
                Button { id:"kr-use-model",label:"Use a model (.bbmodel or .json)",disabled:busy,
                    on_press:move |_|body.write().add("/model",json!({"path":"","hash":""})) }
            }
        }
        if !(picker.error)().is_empty() {
            p { role:"alert",class:"ui-field-error", {(picker.error)()} }
        }
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;
    use crate::route_tests::{change as apply, sample_network, serve_raw};
    use atoll_api::Limits;
    use atoll_store::Store;
    use atoll_types::Scope;

    fn png(width: u32, height: u32, red: u8) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&[red, 20, 80, 255].repeat((width * height) as usize))
                .unwrap();
        }
        bytes
    }

    #[test]
    fn pictures_explain_dimensions_and_fit_the_item_texture_grid() {
        for (w, h) in [(15, 15), (16, 32), (513, 513)] {
            let error = texture(png(w, h, 0)).unwrap_err();
            assert!(error.message.contains(&format!("{w} × {h}")));
            assert!(error.message.contains("16 × 16 to 512 × 512"));
        }
        assert!(texture(vec![1, 2, 3]).is_err());
        let resized = texture(png(24, 24, 90)).unwrap();
        let image = decode_png(&resized).unwrap();
        assert_eq!((image.width, image.height), (32, 32));
        assert_eq!(&image.rgba[..4], &[90, 20, 80, 255]);
        assert_eq!(parent("minecraft:paper"), "minecraft:item/generated");
        assert_eq!(parent("minecraft:iron_pickaxe"), "minecraft:item/handheld");
    }

    #[tokio::test]
    async fn a_second_picture_changes_the_preview_and_passes_the_pack_check() {
        let dir = tempfile::tempdir().unwrap();
        let database = Store::open(dir.path()).unwrap();
        let (base, server, _, _) = serve_raw(&database, Limits::default()).await;
        let network = sample_network(&base, &database).await;
        let client = base.clone().with_scope(Scope::Network(network));
        apply(&client, "kraken.schema.install_packs", json!({})).await;
        let material = "minecraft:iron_sword";
        let first = store(&client, material, png(16, 16, 5)).await.unwrap();
        assert_eq!(
            store(&client, material, png(16, 16, 5)).await.unwrap(),
            first
        );
        let draft = apply(
            &client,
            "kraken.draft.create",
            json!({"environment":"dev","name":"Coin"}),
        )
        .await;
        let id = &draft["draft_id"];
        let added = apply(
            &client,
            "kraken.draft.add",
            json!({"draft_id":id,"expected":0,"key":"studio:coin","schema":"atoll.item","version":1,
            "payload":{"display_name":[{"text":"Coin"}],"material":material,"model":first}}),
        )
        .await;
        let second = store(&client, material, png(16, 16, 180)).await.unwrap();
        assert_ne!(first["path"], second["path"]);
        let bytes = client
            .asset_bytes(second["hash"].as_str().unwrap())
            .await
            .unwrap();
        let model: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(model["parent"], "minecraft:item/handheld");
        let frame = crate::kraken::picture::load(&client, "atoll.item", &json!({"model":second}))
            .await
            .unwrap();
        assert!(frame.rgba.starts_with(&[180, 20, 80, 255]));
        apply(&client,"kraken.draft.patch",json!({"draft_id":id,"expected":1,"id":added["entry_id"],"edits":[{"path":"/model","value":second}]})).await;
        let checked = client
            .read::<Value>("pack.check", &json!({"source":{"draft":id}}))
            .await
            .unwrap()
            .output;
        assert!(
            checked["summary"]["bytes"].as_u64().is_some_and(|n| n > 0),
            "{checked}"
        );
        let route = View::Entry {
            schema: "atoll.item".into(),
            version: 1,
            id: added["entry_id"].as_str().unwrap().into(),
            draft: id.as_str().unwrap().into(),
        }
        .route(Some(network), "dev");
        crate::route_tests::open(
            &base,
            &route.to_string(),
            &["<canvas", "kr-picture-", "Item picture"],
        )
        .await;
        server.abort();
    }
}
