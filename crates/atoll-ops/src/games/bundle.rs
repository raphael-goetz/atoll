//! Optional ready-made items, sounds and HUDs. All references use the same
//! permanent IDs as the scaffold. A copy of the game shares the original
//! namespace so model textures and sound events keep their authored names.

use std::collections::{BTreeMap, BTreeSet};

use atoll_kraken::{
    ContentKey,
    builtin::{FONT, GameDependency, GameResource, HUD, ITEM, SOUND, VERSION},
};
use atoll_store::BlobId;
use atoll_types::{ApiError, ErrorCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Template,
    definition::{Entry, content_id},
};

const FILES: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/game_assets.rs"));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    key: ContentKey,
    schema: String,
    version: u32,
    payload: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Title {
    key: ContentKey,
    font: ContentKey,
    glyph: String,
    width: u16,
}

#[derive(Default)]
pub(super) struct Bundle {
    pub(super) entries: Vec<Entry>,
    pub(super) dependencies: Vec<GameDependency>,
    pub(super) files: BTreeMap<String, &'static [u8]>,
}

fn invalid(path: &str) -> ApiError {
    ApiError::new(
        ErrorCode::Internal,
        format!("Check the game's bundled file {path}"),
    )
}

fn file(template: Template, name: &str) -> Option<&'static [u8]> {
    let path = format!("{}/look/{name}", template.name());
    let index = FILES
        .binary_search_by(|(name, _)| (*name).cmp(path.as_str()))
        .ok()?;
    Some(FILES[index].1)
}

pub(super) fn available(template: Template) -> bool {
    file(template, "entries.json").is_some()
}

/// Read author-supplied data from the same package as the game assets.
pub(super) fn data<T: serde::de::DeserializeOwned>(
    template: Template,
    name: &str,
) -> Result<T, ApiError> {
    serde_json::from_slice(file(template, name).ok_or_else(|| invalid(name))?)
        .map_err(|_| invalid(name))
}

pub(super) fn load(template: Template) -> Result<Bundle, ApiError> {
    let Some(entries) = file(template, "entries.json") else {
        return Ok(Bundle::default());
    };
    let assets: BTreeMap<String, BlobId> = data(template, "assets.json")?;
    let mut bundle = Bundle::default();
    for (key, digest) in assets {
        let (_, path) = key.split_once(':').ok_or_else(|| invalid(&key))?;
        let bytes = file(template, path).ok_or_else(|| invalid(&key))?;
        if BlobId::digest(bytes) != digest {
            return Err(invalid(&key));
        }
        bundle.files.insert(key, bytes);
    }
    let mut rows: Vec<Row> =
        serde_json::from_slice(entries).map_err(|_| invalid("entries.json"))?;
    if let Some(titles) = file(template, "titles.json") {
        let titles: Vec<Title> =
            serde_json::from_slice(titles).map_err(|_| invalid("titles.json"))?;
        for title in titles {
            if !rows
                .iter()
                .any(|row| row.schema == FONT && row.key == title.font)
            {
                return Err(invalid("titles.json"));
            }
            rows.push(Row {
                key: title.key,
                schema: HUD.into(),
                version: VERSION,
                payload: json!({
                    "surface": "title", "width": title.width,
                    "layers": [{"x": 0, "y": 0, "glyph": {
                        "font": content_id(&title.font), "glyph": title.glyph
                    }}]
                }),
            });
        }
    }
    let mut ids = BTreeSet::new();
    for row in rows {
        let id = content_id(&row.key);
        if !ids.insert(id) || row.version != VERSION {
            return Err(invalid("entries.json"));
        }
        let (schema, kind) = match row.schema.as_str() {
            ITEM => (ITEM, GameResource::Item),
            SOUND => (SOUND, GameResource::Sound),
            FONT => (FONT, GameResource::Font),
            HUD => (HUD, GameResource::Hud),
            _ => return Err(invalid("entries.json")),
        };
        bundle.dependencies.push(GameDependency { id, kind });
        bundle.entries.push(Entry {
            id,
            key: row.key,
            schema,
            payload: row.payload,
        });
    }
    Ok(bundle)
}
