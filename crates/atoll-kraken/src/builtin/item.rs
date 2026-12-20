use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{
    AssetHash, ContentId, ContentSet, Definition, Entry, Item, Key, Kind, SCHEMA_VERSION, Severity,
};
use atoll_store::{BlobId, Storage};
use atoll_types::{ApiError, ErrorCode};
use schemars::schema_for;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Dependency, Kraken, Result, RevisionMetadata, Schema, schema::field_error};

/// Custom item family. The payload is an [Item]. Kraken supplies the permanent
/// ID, current key and schema version independently of the payload.
pub const ITEM: &str = "atoll.item";
const FONT: &str = "atoll.font";
const SOUND: &str = "atoll.sound";

fn key(row: &RevisionMetadata) -> Result<Key> {
    row.key
        .as_str()
        .parse()
        .map_err(|_| field_error(row.id, "/key", "use a valid namespaced content key"))
}

// Content keys also forbid segments made up entirely of dots.
pub(crate) fn check_key(row: &RevisionMetadata) -> Result<()> {
    if row.schema == ITEM {
        key(row)?;
    }
    Ok(())
}

// Nullable component references and fonts in localized text cannot all be
// expressed by the schema's list of fixed, non-null JSON Pointers.
pub(super) fn dependencies(id: ContentId, payload: &Value) -> Result<Vec<Dependency>> {
    let item = Item::deserialize(payload)
        .map_err(|_| field_error(id, "", "use the fields in the item schema"))?;
    let (deps, diagnostics) = item.analyze();
    if let Some(problem) = diagnostics
        .into_iter()
        .find(|d| d.severity == Severity::Error)
    {
        return Err(super::Problem::new(problem.path, problem.message).api(id));
    }
    deps.references
        .into_iter()
        .map(|edge| {
            let schema = match edge.expected {
                Kind::Item => ITEM,
                Kind::Font => FONT,
                Kind::Sound => SOUND,
                _ => return Err(field_error(id, &edge.path, "unsupported item dependency")),
            };
            Ok(Dependency {
                path: edge.path,
                id: edge.target,
                schema: schema.into(),
            })
        })
        .collect()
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
        let mut pending: Vec<_> = graph
            .values()
            .filter(|row| row.schema == ITEM)
            .map(|row| row.id)
            .collect();
        let mut selected = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if selected.insert(id) {
                let row = graph
                    .get(&id)
                    .filter(|row| row.id == id && !row.tombstone)
                    .ok_or_else(|| field_error(id, "/id", "select a live release entry"))?;
                pending.extend(row.dependencies.iter().map(|edge| edge.id));
            }
        }

        let mut content = ContentSet {
            assets,
            ..ContentSet::default()
        };
        for id in selected {
            let row = &graph[&id];
            if row.schema_version != SCHEMA_VERSION {
                return Err(field_error(
                    id,
                    "/schema_version",
                    "unsupported content version",
                ));
            }
            let bytes = self
                .store
                .blobs()
                .get(row.digest)
                .map_err(atoll_store::Error::from)?;
            if BlobId::digest(&bytes) != row.digest {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "invalid item revision digest",
                ));
            }
            let definition = match row.schema.as_str() {
                ITEM => serde_json::from_slice(&bytes).map(Definition::Item),
                FONT => serde_json::from_slice(&bytes).map(Definition::Font),
                SOUND => serde_json::from_slice(&bytes).map(Definition::Sound),
                _ => return Err(field_error(id, "/schema", "unsupported item dependency")),
            }
            .map_err(|_| field_error(id, "/payload", "invalid release payload"))?;
            content.entries.push(Entry {
                id,
                key: key(row)?,
                schema_version: row.schema_version,
                definition,
            });
        }
        if let Some(problem) = content
            .validate()
            .into_iter()
            .find(|d| d.severity == Severity::Error)
        {
            let mut error = ApiError::new(ErrorCode::InvalidInput, problem.message);
            error.details = json!({"path": problem.path, "code": problem.code});
            return Err(error);
        }
        Ok(content)
    }
}
