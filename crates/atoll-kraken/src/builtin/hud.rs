use std::collections::BTreeMap;

use atoll_content::{AssetHash, ContentId, ContentSet, Font, Hud, Key};
use atoll_store::Storage;
use serde::Deserialize;
use serde_json::Value;

use super::{BLOCK, FONT, HUD, ITEM, SOUND, SOUND_EMITTER, content};
use crate::{Dependency, Kraken, Result, RevisionMetadata, schema::field_error};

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
        self.install_schemas(&[super::font_schema(), super::hud_schema()], true)
    }

    /// Resolve fonts, HUDs, blocks, items, sounds and their dependencies together from
    /// [Self::submit_with] or a [crate::ReleaseManifest]. The frozen asset catalog
    /// and exact font revisions determine which glyph references are valid.
    pub fn hud_content(
        &self,
        graph: &BTreeMap<ContentId, RevisionMetadata>,
        assets: BTreeMap<Key, AssetHash>,
    ) -> Result<ContentSet> {
        self.frozen_content(
            graph,
            assets,
            &[FONT, HUD, BLOCK, ITEM, SOUND, SOUND_EMITTER],
        )
    }
}
