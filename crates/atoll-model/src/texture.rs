use std::{collections::BTreeSet, io::Cursor, num::NonZeroU32};

use atoll_content::AssetHash;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{CompatibilityReport, DiagnosticCode, ImportError, Resolution, read};

/// Input to the caller's asset resolver. Return the digest of the original
/// PNG, or `None` if the texture is unavailable or fails asset validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextureSource<'a> {
    /// Base64-decoded PNG bytes, still in their original compressed form.
    Embedded(&'a [u8]),
    /// Relative, slash-separated lookup key. Resolve against an allowlisted
    /// asset map. The importer never opens a file or follows a link.
    Path(&'a str),
}

/// One slot in the source texture array. Faces refer to the array index,
/// which remains stable even when the asset could not be resolved.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Texture {
    /// Editor identity when present.
    pub uuid: Option<String>,
    /// Texture variable, defaulting to the decimal array index.
    pub id: String,
    /// Authored display name.
    pub name: String,
    /// Optional Java resource namespace for external assets.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub namespace: String,
    /// Optional Java texture directory, relative to the namespace.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    /// UV coordinate grid, independent of the actual pixel dimensions.
    pub uv_resolution: Resolution,
    /// Decoded PNG dimensions or, for external files, the editor's size hint.
    pub size: Option<Resolution>,
    /// External lookup key. Local editor paths are discarded for embedded PNGs.
    pub path: Option<String>,
    /// Resolved BLAKE3 address. An absent hash always produces a diagnostic.
    pub hash: Option<AssetHash>,
}

#[derive(Deserialize)]
struct Input<'a> {
    uuid: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    namespace: String,
    #[serde(default)]
    folder: String,
    width: Option<NonZeroU32>,
    height: Option<NonZeroU32>,
    uv_width: Option<NonZeroU32>,
    uv_height: Option<NonZeroU32>,
    #[serde(borrow)]
    source: Option<&'a str>,
    #[serde(borrow)]
    relative_path: Option<&'a str>,
    #[serde(borrow)]
    path: Option<&'a str>,
}

pub(crate) fn parse(
    textures: &[Value],
    resolution: Resolution,
    resolver: &mut impl FnMut(TextureSource<'_>) -> Option<AssetHash>,
    report: &mut CompatibilityReport,
) -> Result<Vec<Texture>, ImportError> {
    if textures.len() > 1024 {
        return Err(ImportError::invalid(
            "/textures",
            "texture count exceeds 1024",
        ));
    }
    let mut remaining = 64 * 1024 * 1024;
    let mut uuids = BTreeSet::new();
    let mut table = Vec::with_capacity(textures.len());
    for (index, value) in textures.iter().enumerate() {
        let path = format!("/textures/{index}");
        if !value.is_object() {
            return Err(ImportError::invalid(path, "expected a texture object"));
        }
        let input: Input<'_> = read(value, &path)?;
        if let Some(uuid) = &input.uuid
            && (uuid.trim().is_empty() || !uuids.insert(uuid.clone()))
        {
            return Err(ImportError::invalid(
                format!("{path}/uuid"),
                "empty or duplicate texture UUID",
            ));
        }
        let id = match value.get("id") {
            Some(Value::String(id)) => id.clone(),
            Some(Value::Number(id)) if id.is_u64() => id.to_string(),
            None => index.to_string(),
            _ => {
                return Err(ImportError::invalid(
                    format!("{path}/id"),
                    "invalid texture ID",
                ));
            }
        };
        let mut texture = Texture {
            uuid: input.uuid,
            id,
            name: input.name,
            namespace: input.namespace,
            folder: input.folder,
            uv_resolution: Resolution {
                width: input.uv_width.map_or(resolution.width, NonZeroU32::get),
                height: input.uv_height.map_or(resolution.height, NonZeroU32::get),
            },
            size: input
                .width
                .zip(input.height)
                .map(|(width, height)| Resolution {
                    width: width.get(),
                    height: height.get(),
                }),
            path: None,
            hash: None,
        };
        let source = input.source.unwrap_or_default();
        let data = source
            .strip_prefix("data:image/png;base64,")
            .or_else(|| source.starts_with("iVBORw0KGgo").then_some(source));
        if let Some(data) = data {
            let (bytes, size) = decode_png(data, &mut remaining)
                .map_err(|reason| ImportError::invalid(format!("{path}/source"), reason))?;
            texture.size = Some(size);
            texture.hash = resolver(TextureSource::Embedded(&bytes));
        } else if let Some((field, key)) = [
            ("relative_path", input.relative_path),
            ("path", input.path),
            ("source", input.source),
        ]
        .into_iter()
        .find_map(|(field, s)| Some((field, s.filter(|s| !s.is_empty())?)))
        {
            let key = key.trim_start_matches("./");
            if key.contains(['\\', ':', '%', '?', '#'])
                || key.contains(char::is_control)
                || key
                    .split('/')
                    .any(|part| matches!(part.trim(), "" | "." | ".."))
            {
                return Err(ImportError::invalid(
                    format!("{path}/{field}"),
                    "unsafe texture path",
                ));
            }
            texture.path = Some(key.to_owned());
            texture.hash = resolver(TextureSource::Path(key));
        }
        if texture.hash.is_none() {
            report.push(DiagnosticCode::MissingTexture, path);
        }
        table.push(texture);
    }
    Ok(table)
}

// Bound input before allocating, then charge at least RGBA8 per pixel across
// the entire project. Stream rows so even a large PNG needs no frame buffer.
fn decode_png(data: &str, remaining: &mut usize) -> Result<(Vec<u8>, Resolution), &'static str> {
    if data.len() > 12 * 1024 * 1024 {
        return Err("base64 PNG exceeds 12 MiB");
    }
    let bytes = STANDARD.decode(data).map_err(|_| "invalid base64 PNG")?;
    let mut options = png::DecodeOptions::default();
    options.set_ignore_adler32(false);
    options.set_skip_ancillary_crc_failures(false);
    options.set_ignore_text_chunk(true);
    options.set_ignore_iccp_chunk(true);
    let mut decoder = png::Decoder::new_with_options(Cursor::new(&bytes), options);
    decoder.set_limits(png::Limits {
        bytes: 4 * 1024 * 1024,
    });
    let bad_png = |_| "invalid or truncated PNG";
    let header = decoder.read_header_info().map_err(bad_png)?;
    let size = Resolution {
        width: header.width,
        height: header.height,
    };
    if size.width > 8192 || size.height > 8192 {
        return Err("PNG dimension exceeds 8192 pixels");
    }
    let samples = header.color_type.samples() * (header.bit_depth as usize).div_ceil(8);
    let cost = size.width as usize * size.height as usize * samples.max(4);
    *remaining = remaining
        .checked_sub(cost)
        .ok_or("decoded textures exceed 64 MiB")?;
    let mut reader = decoder.read_info().map_err(bad_png)?;
    if reader.info().animation_control.is_some() || reader.info().frame_control.is_some() {
        return Err("animated PNG is unsupported");
    }
    while reader.next_row().map_err(bad_png)?.is_some() {}
    reader.finish().map_err(bad_png)?;
    Ok((bytes, size))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const GRID: Resolution = Resolution {
        width: 16,
        height: 32,
    };

    fn png_row(width: u32) -> Result<Vec<u8>, png::EncodingError> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width, 1);
        encoder.set_color(png::ColorType::Grayscale);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&vec![128; width as usize])?;
        writer.finish()?;
        Ok(bytes)
    }

    #[test]
    fn embedded_png_overrides_editor_links_and_separates_uv_size()
    -> Result<(), Box<dyn std::error::Error>> {
        let png = png_row(2)?;
        let data = STANDARD.encode(&png);
        let asset: AssetHash = "ab".repeat(32).parse()?;
        let mut report = CompatibilityReport::default();
        let textures = parse(
            &[
                json!({"id": "leaf", "uuid": "t", "name": "leaf.png",
                "source": format!("data:image/png;base64,{data}"),
                "path": "/ignored.png", "uv_width": 8, "uv_height": 4}),
                json!({"source": data}),
            ],
            GRID,
            &mut |source| {
                assert_eq!(source, TextureSource::Embedded(&png));
                Some(asset.clone())
            },
            &mut report,
        )?;
        assert_eq!(textures[0].id, "leaf");
        assert_eq!(textures[0].path, None);
        assert_eq!(
            textures[0].uv_resolution,
            Resolution {
                width: 8,
                height: 4
            }
        );
        assert_eq!(
            textures[0].size,
            Some(Resolution {
                width: 2,
                height: 1
            })
        );
        assert_eq!(textures[1].uv_resolution, GRID);
        assert_eq!(textures[1].hash, Some(asset));
        assert!(report.diagnostics.is_empty());
        Ok(())
    }

    #[test]
    fn preserves_external_paths_and_unresolved_slots() -> Result<(), Box<dyn std::error::Error>> {
        let asset: AssetHash = "cd".repeat(32).parse()?;
        let mut report = CompatibilityReport::default();
        let textures = parse(
            &[
                json!({"relative_path": "./a/icon.png", "path": "/ignored.png"}),
                json!({"id": 7, "path": "b/icon.png"}),
                json!({"source": "icon.png"}),
                json!({}),
            ],
            GRID,
            &mut |source| {
                let TextureSource::Path(key) = source else {
                    panic!("expected an external path")
                };
                (key != "b/icon.png").then(|| asset.clone())
            },
            &mut report,
        )?;
        assert_eq!(textures[0].path.as_deref(), Some("a/icon.png"));
        assert_eq!(textures[1].path.as_deref(), Some("b/icon.png"));
        assert_eq!(textures[1].id, "7");
        assert_eq!(textures[1].hash, None);
        assert_eq!(textures[2].id, "2");
        assert_eq!(textures[2].hash, Some(asset));
        assert_eq!(report.diagnostics.len(), 2);
        assert_eq!(report.diagnostics[0].code, DiagnosticCode::MissingTexture);
        assert_eq!(report.diagnostics[0].path, "/textures/1");
        assert_eq!(report.diagnostics[1].path, "/textures/3");
        Ok(())
    }

    #[test]
    fn rejects_unsafe_paths_and_invalid_images_before_resolution() -> Result<(), png::EncodingError>
    {
        for path in [
            "/icon.png",
            "../icon.png",
            "b/../icon.png",
            "C:/icon.png",
            "b\\icon.png",
            "b//icon.png",
            "%2e%2e/icon.png",
            "https://example.invalid/icon.png",
            "data:image/png;base64,!",
            "data:image/png;base64,AA==",
        ] {
            assert!(
                parse(
                    &[json!({"source": path})],
                    GRID,
                    &mut |_| panic!("unexpected lookup"),
                    &mut CompatibilityReport::default()
                )
                .is_err()
            );
        }
        let mut png = png_row(2)?;
        png.truncate(png.len() - 12);
        assert!(decode_png(&STANDARD.encode(png), &mut 1024).is_err());
        assert!(decode_png(&STANDARD.encode(png_row(8193)?), &mut 65536).is_err());
        let mut remaining = 8;
        let encoded = STANDARD.encode(png_row(2)?);
        assert!(decode_png(&encoded, &mut remaining).is_ok());
        assert!(decode_png(&encoded, &mut remaining).is_err());
        Ok(())
    }
}
