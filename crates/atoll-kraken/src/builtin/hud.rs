use std::collections::BTreeMap;

use atoll_content::{AssetHash, ContentId, ContentSet, Font, Hud, Key};
use atoll_store::Storage;
use serde::Deserialize;
use serde_json::Value;

use super::{FURNITURE, NPC, PACK_SCHEMAS, content};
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

fn pack_roots() -> Vec<&'static str> {
    let mut roots = PACK_SCHEMAS.to_vec();
    roots.extend([NPC, FURNITURE]);
    roots
}

impl<S: Storage> Kraken<S> {
    /// Install the two pack-dependent schemas atomically. Safe to repeat on startup.
    pub fn register_huds(&self) -> Result<()> {
        self.install_schemas(&[super::font_schema(), super::hud_schema()], true)
    }

    /// Resolve fonts, HUDs, blocks, items, rigs, mobs, sounds, scenes, furniture,
    /// NPC skins and their dependencies together from
    /// [Self::submit_with] or a [crate::ReleaseManifest]. The frozen asset catalog
    /// and exact font revisions determine which glyph references are valid.
    pub fn hud_content(
        &self,
        graph: &BTreeMap<ContentId, RevisionMetadata>,
        assets: BTreeMap<Key, AssetHash>,
    ) -> Result<ContentSet> {
        self.frozen_content(graph, assets, &pack_roots())
    }

    /// The same entries as [Self::hud_content], before anybody chose their
    /// files. The set has no assets and is not validated, which the pack
    /// compiler does once they are set.
    pub fn pack_content(
        &self,
        graph: &BTreeMap<ContentId, RevisionMetadata>,
    ) -> Result<ContentSet> {
        self.decode_content(graph, &pack_roots())
    }
}
