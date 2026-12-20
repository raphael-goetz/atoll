use std::collections::BTreeMap;

use atoll_content::{AssetHash, ContentId, ContentSet, Font, Hud, Key, SCHEMA_VERSION};
use atoll_store::Storage;
use schemars::schema_for;
use serde::Deserialize;
use serde_json::Value;

use super::{BLOCK, ITEM, content};
use crate::{Dependency, Kraken, Result, RevisionMetadata, Schema, schema::field_error};

/// A [Font] with named glyphs. The pack build assigns their characters.
pub const FONT: &str = "atoll.font";
/// A [Hud] that refers to fonts by permanent ID and glyphs by local name.
pub const HUD: &str = "atoll.hud";

pub(super) fn font_dependencies(id: ContentId, payload: &Value) -> Result<Vec<Dependency>> {
    let font = Font::deserialize(payload)
        .map_err(|_| field_error(id, "", "use the fields in the font schema"))?;
    content::dependencies(id, font.analyze())
}

pub(super) fn hud_dependencies(id: ContentId, payload: &Value) -> Result<Vec<Dependency>> {
    let hud = Hud::deserialize(payload)
        .map_err(|_| field_error(id, "", "use the fields in the HUD schema"))?;
    content::dependencies(id, hud.analyze())
}

impl<S: Storage> Kraken<S> {
    /// Install the two pack-dependent schemas atomically. Safe to repeat on startup.
    pub fn register_huds(&self) -> Result<()> {
        let mut font = Schema::new(FONT, SCHEMA_VERSION, schema_for!(Font).into());
        font.editor.label = "Bitmap font".into();
        let mut hud = Schema::new(HUD, SCHEMA_VERSION, schema_for!(Hud).into());
        hud.editor.label = "HUD".into();
        self.install_schemas(&[font, hud], true)
    }

    /// Resolve fonts, HUDs, blocks, items and their dependencies together from
    /// [Self::submit_with] or a [crate::ReleaseManifest]. The frozen asset catalog
    /// and exact font revisions determine which glyph references are valid.
    pub fn hud_content(
        &self,
        graph: &BTreeMap<ContentId, RevisionMetadata>,
        assets: BTreeMap<Key, AssetHash>,
    ) -> Result<ContentSet> {
        self.frozen_content(graph, assets, &[FONT, HUD, BLOCK, ITEM])
    }
}
