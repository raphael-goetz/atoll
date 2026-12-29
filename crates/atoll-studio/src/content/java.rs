//! A Java model JSON in the preview. The file only names its textures, so
//! they come from the asset library, as they do when the pack is built.

use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_model::AssetHash;
use atoll_types::{ApiError, ErrorCode};
use serde_json::{Value, json};

use super::{
    Shared, Upload,
    model::{Image, Loaded, Rejected, decode_png, java_textures},
};

/// Texture variables that a definition binds: resource name and hash.
pub(crate) type Bound = BTreeMap<String, (String, String)>;

/// The `textures` of a definition.
pub(crate) fn bound(payload: &Value) -> Bound {
    payload["textures"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(slot, asset)| {
            let path = asset["path"].as_str().filter(|path| !path.is_empty())?;
            let hash = asset["hash"].as_str().filter(|hash| hash.len() == 64)?;
            Some((slot.clone(), (resource(path), hash.to_owned())))
        })
        .collect()
}

/// The name a pack gives a texture: `demo:textures/block/a.png` is `demo:block/a`.
pub(crate) fn resource(path: &str) -> String {
    let (namespace, name) = path.split_once(':').unwrap_or(("minecraft", path));
    let name = name.strip_prefix("textures/").unwrap_or(name);
    format!("{namespace}:{}", name.strip_suffix(".png").unwrap_or(name))
}

/// Whether the bytes are a Java model instead of a Blockbench project. The
/// pack compiler makes the same distinction.
pub(crate) fn is_model(bytes: &[u8]) -> bool {
    serde_json::from_slice::<Value>(bytes).is_ok_and(|value| {
        value.is_object() && value.get("meta").is_none() && value.get("outliner").is_none()
    })
}

/// Library digest of a texture resource, looked up like the pack compiler.
async fn find(client: &Client, resource: &str) -> Result<Option<String>, ApiError> {
    let Some((namespace, name)) = resource.split_once(':') else {
        return Ok(None);
    };
    // The library cannot hold files of the game's own namespace.
    if namespace == "minecraft" {
        return Ok(None);
    }
    // The library stores a PNG only under a path that ends in .png.
    for folder in ["textures/", ""] {
        let path = json!({"path": format!("{namespace}:{folder}{name}.png")});
        match client.read::<Value>("asset.get", &path).await {
            Ok(answer) => {
                return Ok(answer.output["asset"]["hash"].as_str().map(str::to_owned));
            }
            Err(error) if error.code == ErrorCode::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

pub(crate) async fn texture(
    client: &Client,
    resource: &str,
    bound: &Bound,
) -> Result<Option<(AssetHash, Image)>, ApiError> {
    let hash = match bound.values().find(|(name, _)| name == resource) {
        Some((_, hash)) => Some(hash.clone()),
        None => find(client, resource).await?,
    };
    let Some(hash) = hash else { return Ok(None) };
    match client.asset_bytes(&hash).await {
        Ok(png) => Ok(hash.parse().ok().zip(decode_png(&png))),
        Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Import a Java model with the textures of the library. A texture that is
/// not there is reported and drawn as a checkerboard.
pub(crate) async fn load(
    client: Option<&Client>,
    name: String,
    bytes: &[u8],
    bound: &Bound,
) -> Upload {
    let slots = bound
        .iter()
        .map(|(slot, (resource, _))| (slot.clone(), resource.clone()))
        .collect();
    let wanted: BTreeSet<String> = match java_textures(bytes, &slots) {
        Ok(names) => names,
        Err(rejected) => return Upload::Rejected(name, rejected),
    };
    let mut found = BTreeMap::new();
    if let Some(client) = client {
        for resource in wanted {
            match texture(client, &resource, bound).await {
                Ok(Some(texture)) => {
                    found.insert(resource, texture);
                }
                Ok(None) => {}
                Err(error) => {
                    let rejected = Rejected {
                        summary: error.message,
                        findings: Vec::new(),
                    };
                    return Upload::Rejected(name, rejected);
                }
            }
        }
    }
    match Loaded::from_java(bytes, &slots, &found) {
        Ok(loaded) => Upload::Loaded(name, Shared::new(loaded)),
        Err(rejected) => Upload::Rejected(name, rejected),
    }
}
