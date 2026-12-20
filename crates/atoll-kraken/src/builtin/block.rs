use std::collections::BTreeMap;

use atoll_content::{AssetHash, Block, ContentId, ContentSet, Key};
use atoll_store::Storage;
use serde::Deserialize;
use serde_json::Value;

use super::{BLOCK, ITEM};
use crate::{Dependency, Kraken, Result, RevisionMetadata, schema::field_error};

pub(super) fn dependencies(id: ContentId, payload: &Value) -> Result<Vec<Dependency>> {
    let block = Block::deserialize(payload)
        .map_err(|_| field_error(id, "", "use the fields in the block schema"))?;
    super::content::dependencies(id, block.analyze())
}

impl<S: Storage> Kraken<S> {
    /// Install the block schema idempotently. For loot call [Self::register_items]
    /// too. Sound overrides require the matching `atoll.sound` schema.
    pub fn register_blocks(&self) -> Result<()> {
        self.install_schemas(&[super::block_schema()], true)
    }

    /// Build one set for all blocks, items and their dependencies. Supply the
    /// frozen graph from [Self::submit_with] or a [crate::ReleaseManifest] in
    /// this network and the corresponding asset catalog. Live edits cannot
    /// affect the resulting model, drop or sound bindings.
    pub fn block_content(
        &self,
        graph: &BTreeMap<ContentId, RevisionMetadata>,
        assets: BTreeMap<Key, AssetHash>,
    ) -> Result<ContentSet> {
        self.frozen_content(graph, assets, &[BLOCK, ITEM])
    }
}
