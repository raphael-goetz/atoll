//! Reuse the Java importer's face projections, variable resolution and pivots.
//! Only the authored PNGs already resolved by the Java renderer are eligible.

use std::num::NonZeroU32;

use atoll_content::AssetHash;
use atoll_model::{Resolution, bedrock, import_java_model};
use atoll_store::BlobId;

use super::{AssetRef, BTreeMap, Diagnostic, DiagnosticCode, Renderer, Value, json};
use crate::{
    assets::{self, AssetMetadata, DeclaredKind, TexturePurpose},
    compiler::{
        archive::packaging,
        bedrock::media::{decode_rgba, encode_rgba},
        render::{file, location},
    },
};

pub(super) struct Appearance {
    pub(super) model: bedrock::Baked,
    pub(super) icon: Option<Vec<u8>>,
    pub(super) display: Value,
}

fn unsupported() -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::UnsupportedFeature,
        "/bedrock/model",
        "Bedrock needs a model with its own cubes or a picture from this release.",
    )
}

// A child replaces the parent's geometry as a unit, but inherits individual
// texture slots and display contexts. Java already checked cycles and depth.
fn inherit(source: &Renderer<'_>, model: &mut Value) -> Result<(), Diagnostic> {
    for _ in 0..source.profile.max_model_depth {
        let Some(bytes) = model["parent"]
            .as_str()
            .and_then(|p| source.files.get(&file(p, "models", ".json")))
        else {
            return Ok(());
        };
        let mut base: Value = serde_json::from_slice(bytes).map_err(|_| unsupported())?;
        for field in ["textures", "display"] {
            if let Some(fields) = base[field].as_object_mut() {
                if model.get(field).is_some_and(|v| !v.is_object()) {
                    return Err(unsupported());
                }
                for (key, value) in std::mem::take(fields) {
                    if model[field].get(&key).is_none() {
                        model[field][&key] = value;
                    }
                }
            }
        }
        if model.get("elements").is_none() && base.get("elements").is_some() {
            model["elements"] = base["elements"].take();
        }
        if let Some(parent) = base.get("parent") {
            model["parent"] = parent.clone();
        } else {
            model
                .as_object_mut()
                .ok_or_else(unsupported)?
                .remove("parent");
            return Ok(());
        }
    }
    Err(unsupported())
}

fn picture(
    source: &Renderer<'_>,
    resource: &str,
    animated: &mut bool,
) -> Result<(Resolution, Vec<u8>), Diagnostic> {
    let path = file(resource, "textures", ".png");
    let bytes = source.files.get(&path).ok_or_else(unsupported)?;
    let kind = DeclaredKind::Texture {
        purpose: TexturePurpose::General,
        mcmeta: source
            .files
            .get(&format!("{path}.mcmeta"))
            .map(Vec::as_slice),
    };
    let (_, AssetMetadata::Texture { image, animation }) =
        assets::image::validate(bytes, kind, &source.limits).map_err(|_| unsupported())?
    else {
        return Err(unsupported());
    };
    let Some(animation) = animation.filter(|a| a.frame_count > 1) else {
        return Ok((
            Resolution {
                width: image.width,
                height: image.height,
            },
            bytes.clone(),
        ));
    };
    *animated = true;
    // Keep the first authored frame. It need not be the top left cell.
    let index = animation.frames.first().map_or(0, |f| f.index);
    let (width, height) = (animation.frame_width, animation.frame_height);
    let (stride, _, pixels) = decode_rgba(bytes)?;
    let columns = stride / width;
    let x = index % columns * width;
    let y = index / columns * height;
    let mut frame = Vec::with_capacity((width * height * 4) as usize);
    for row in y..y + height {
        let start = ((row * stride + x) * 4) as usize;
        frame.extend_from_slice(&pixels[start..start + width as usize * 4]);
    }
    Ok((
        Resolution { width, height },
        encode_rgba(width, height, &frame)?,
    ))
}

// A generated item has a sequence of superimposed layers. Alpha composite
// straight RGBA with integer rounding so the icon and the held item agree.
fn composite(
    source: &Renderer<'_>,
    slots: &Value,
    animated: &mut bool,
) -> Result<(Resolution, Vec<u8>), Diagnostic> {
    let mut canvas: Option<(Resolution, Vec<u8>)> = None;
    for layer in 0..=4 {
        let Some(mut resource) = slots[format!("layer{layer}")].as_str() else {
            break;
        };
        for _ in 0..source.profile.max_model_depth {
            let Some(alias) = resource.strip_prefix('#') else {
                break;
            };
            resource = slots[alias].as_str().ok_or_else(unsupported)?;
        }
        let (size, bytes) = picture(source, resource, animated)?;
        let (_, _, pixels) = decode_rgba(&bytes)?;
        let Some((base, background)) = &mut canvas else {
            canvas = Some((size, pixels));
            continue;
        };
        for (i, dst) in background.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = i as u32 % base.width * size.width / base.width;
            let y = i as u32 / base.width * size.height / base.height;
            let offset = ((y * size.width + x) * 4) as usize;
            let src = &pixels[offset..offset + 4];
            let top = u32::from(src[3]) * 255;
            let bottom = u32::from(dst[3]) * (255 - u32::from(src[3]));
            if let Some(alpha) = NonZeroU32::new(top + bottom) {
                for channel in 0..3 {
                    let sum = u32::from(src[channel]) * top + u32::from(dst[channel]) * bottom;
                    dst[channel] = ((sum + alpha.get() / 2) / alpha) as u8;
                }
                dst[3] = ((alpha.get() + 127) / 255) as u8;
            }
        }
    }
    let (size, pixels) = canvas.ok_or_else(unsupported)?;
    Ok((size, encode_rgba(size.width, size.height, &pixels)?))
}

pub(super) fn appearance(
    source: &Renderer<'_>,
    asset: &AssetRef,
    bindings: &BTreeMap<String, AssetRef>,
    stem: &str,
) -> Result<Appearance, Diagnostic> {
    let bytes = source.read(asset, "/bedrock/model", DiagnosticCode::UnresolvedModel)?;
    let mut raw: Value = serde_json::from_slice(&bytes).map_err(|_| unsupported())?;
    if raw.get("meta").is_some() || raw.get("outliner").is_some() {
        return Ok(Appearance {
            model: super::super::bake(source, asset, bindings, stem)?,
            icon: None,
            display: raw["display"].take(),
        });
    }
    inherit(source, &mut raw)?;
    for (slot, png) in bindings {
        raw["textures"][slot] = json!(location(&png.path, "textures/", ".png"));
    }
    let display = raw["display"].take();
    let overrides = raw.get("overrides").is_some();
    let mut animated = false;
    let sprite = if raw["elements"].as_array().is_none_or(Vec::is_empty)
        && raw["textures"].get("layer0").is_some()
    {
        let image = composite(source, &raw["textures"], &mut animated)?;
        // Do not copy a game model. Give the composed item two faces,
        // separated by one model unit, with the back mirroring the front.
        raw = json!({
            "textures": {"icon": "atoll:icon"},
            "elements": [{"from":[0,0,7.5],"to":[16,16,8.5],"faces":{
                "north":{"texture":"#icon","uv":[0,0,16,16]},
                "south":{"texture":"#icon","uv":[16,0,0,16]}
            }}]
        });
        Some(image)
    } else {
        None
    };
    let mut model = import_java_model(
        &serde_json::to_vec(&raw).map_err(packaging)?,
        &BTreeMap::new(),
        |_| None,
    )
    .map_err(|_| unsupported())?
    .model;
    let mut textures = BTreeMap::new();
    let mut total = 0;
    for texture in &mut model.textures {
        let (size, data) = if let Some(image) = &sprite {
            image.clone()
        } else {
            picture(source, &texture.name, &mut animated)?
        };
        total += data.len();
        if total > source.limits.max_decoded_bytes {
            return Err(unsupported());
        }
        let hash: AssetHash = BlobId::digest(&data)
            .to_string()
            .parse()
            .map_err(packaging)?;
        texture.hash = Some(hash.clone());
        texture.size = Some(size);
        textures.insert(hash, data);
    }
    let mut baked = bedrock::bake(&model, stem, &textures).map_err(|_| unsupported())?;
    if animated {
        baked
            .warnings
            .push("Bedrock shows only the first frame of the animated texture.".into());
    }
    if overrides {
        baked
            .warnings
            .push("Bedrock shows the default model without Java item overrides.".into());
    }
    Ok(Appearance {
        model: baked,
        icon: sprite.map(|(_, bytes)| bytes),
        display,
    })
}
