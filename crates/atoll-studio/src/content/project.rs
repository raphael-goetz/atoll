//! The library textures of a Blockbench project, found like the pack compiler
//! finds them (`import_rig` in `crates/atoll-pack/src/compiler/rigs.rs`): a
//! texture that the definition binds replaces an embedded one, and a texture
//! that the project only links to comes from the asset library.

use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_content::Key;
use atoll_model::Texture;
use atoll_types::{ApiError, ErrorCode};
use serde_json::{Value, json};

use super::{
    Shared, Upload,
    model::{Finding, Library, Loaded, Rejected, decode_png, project_textures},
};

/// Most library textures of one preview, far below the request limit.
const MAX_TEXTURES: usize = 64;

/// Library paths where an unembedded texture can be, best first. `source` is
/// the path of the project itself.
pub(super) fn candidates(source: &str, texture: &Texture) -> Vec<String> {
    let (home, file) = source.split_once(':').unwrap_or_default();
    let plain = texture.namespace.is_empty() && texture.folder.is_empty();
    let namespace = if texture.namespace.is_empty() {
        home
    } else {
        &texture.namespace
    };
    let name = if texture.folder.is_empty() {
        texture.path.as_deref().unwrap_or(&texture.name).to_owned()
    } else {
        format!("{}/{}", texture.folder, texture.name)
    };
    let mut paths = Vec::new();
    if plain && let Some((namespace, path)) = name.split_once(':') {
        paths.extend([name.clone(), format!("{namespace}:textures/{path}")]);
    } else {
        if plain && let Some((folder, _)) = file.rsplit_once('/') {
            paths.push(format!("{namespace}:{folder}/{name}"));
        }
        paths.push(format!("{namespace}:{name}"));
        paths.push(format!("{namespace}:textures/{name}"));
    }
    paths.retain(|path| path.parse::<Key>().is_ok());
    paths
}

async fn find(client: &Client, paths: &[String]) -> Result<Option<String>, ApiError> {
    for path in paths {
        match client
            .read::<Value>("asset.get", &json!({ "path": path }))
            .await
        {
            Ok(answer) => return Ok(answer.output["asset"]["hash"].as_str().map(str::to_owned)),
            Err(error) if error.code == ErrorCode::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

async fn library(
    client: &Client,
    source: &str,
    textures: &[Texture],
    bound: &BTreeMap<String, String>,
) -> Result<Library, Rejected> {
    let failed = |error: ApiError| Rejected {
        summary: error.message,
        findings: Vec::new(),
    };
    let mut library = Library::default();
    for name in bound.keys() {
        if !textures.iter().any(|texture| texture.id == *name) {
            library.findings.push(Finding {
                severity: "error",
                path: format!("/textures/{name}"),
                message: format!(
                    "The model has no texture variable {name}. No pack can be built with it."
                ),
            });
        }
    }
    let wanted = |texture: &Texture| bound.contains_key(&texture.id) || texture.hash.is_none();
    if textures.iter().filter(|texture| wanted(texture)).count() > MAX_TEXTURES {
        return Err(Rejected {
            summary: format!(
                "This model takes more than {MAX_TEXTURES} textures from the asset library. The preview does not load that many."
            ),
            findings: Vec::new(),
        });
    }
    for (index, texture) in textures.iter().enumerate().filter(|(_, t)| wanted(t)) {
        let hash = match bound.get(&texture.id) {
            Some(hash) => Some(hash.clone()),
            None => find(client, &candidates(source, texture))
                .await
                .map_err(failed)?,
        };
        let Some(hash) = hash else { continue };
        let image = match client.asset_bytes(&hash).await {
            Ok(png) => hash.parse().ok().zip(decode_png(&png)),
            Err(error) if error.code == ErrorCode::NotFound => None,
            Err(error) => return Err(failed(error)),
        };
        if let Some(image) = image {
            library.textures.insert(index, image);
        }
    }
    Ok(library)
}

/// Import a project of the library. `bound` has the hashes of the textures
/// that the definition binds, by texture variable.
pub(crate) async fn load(
    client: &Client,
    path: String,
    bytes: &[u8],
    bound: &BTreeMap<String, String>,
) -> Upload {
    let loaded = async {
        let textures = project_textures(bytes)?;
        let library = library(client, &path, &textures, bound).await?;
        Loaded::from_project(bytes, Some(&library))
    };
    match loaded.await {
        Ok(loaded) => Upload::Loaded(path, Shared::new(loaded)),
        Err(rejected) => Upload::Rejected(path, rejected),
    }
}
