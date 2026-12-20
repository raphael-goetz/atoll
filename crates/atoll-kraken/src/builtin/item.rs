use std::collections::BTreeMap;

use atoll_content::{AssetHash, ContentId, ContentSet, Item, Key};
use atoll_store::Storage;
use serde::Deserialize;
use serde_json::Value;

use super::ITEM;
use crate::{Dependency, Kraken, Result, RevisionMetadata, schema::field_error};

pub(super) fn dependencies(id: ContentId, payload: &Value) -> Result<Vec<Dependency>> {
    let item = Item::deserialize(payload)
        .map_err(|_| field_error(id, "", "use the fields in the item schema"))?;
    super::content::dependencies(id, item.analyze())
}

impl<S: Storage> Kraken<S> {
    /// Install the custom item schema on this network. Safe to repeat on startup.
    /// The standard draft operations then accept the [ITEM] family. Custom font
    /// and sound references require registered `atoll.font` and `atoll.sound`
    /// families with the matching content payloads.
    pub fn register_items(&self) -> Result<()> {
        self.install_schemas(&[super::item_schema()], true)
    }

    /// Read item definitions and their dependencies from the trusted graph
    /// passed to [Self::submit_with] or a [crate::ReleaseManifest] in this
    /// network. This also handles proposed revisions without authoring heads.
    /// Pass the frozen asset catalog for this build, including model and texture
    /// bindings. The pack compiler verifies the corresponding blob bytes.
    pub fn item_content(
        &self,
        graph: &BTreeMap<ContentId, RevisionMetadata>,
        assets: BTreeMap<Key, AssetHash>,
    ) -> Result<ContentSet> {
        self.frozen_content(graph, assets, &[ITEM])
    }
}
