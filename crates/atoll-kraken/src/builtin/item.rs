use std::collections::BTreeMap;

use atoll_content::{AssetHash, ContentId, ContentSet, Item, Key, SCHEMA_VERSION};
use atoll_store::Storage;
use schemars::schema_for;
use serde::Deserialize;
use serde_json::Value;

use crate::{Dependency, Kraken, Result, RevisionMetadata, Schema, schema::field_error};

/// Custom item family. The payload is an [Item]. Kraken supplies the permanent
/// ID, current key and schema version independently of the payload.
pub const ITEM: &str = "atoll.item";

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
        let mut schema = Schema::new(ITEM, SCHEMA_VERSION, schema_for!(Item).into());
        schema.editor.label = "Custom item".into();
        self.install_schemas(&[schema], true)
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
