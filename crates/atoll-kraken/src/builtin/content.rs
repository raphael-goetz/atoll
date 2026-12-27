use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{
    AssetHash, ContentId, ContentSet, Definition, Dependencies, Diagnostic, Entry, Key, Kind,
    SCHEMA_VERSION, Severity,
};
use atoll_store::{BlobId, Storage};
use atoll_types::{ApiError, ErrorCode};
use serde_json::json;

use super::{
    BLOCK, FONT, FURNITURE, FURNITURE_VERSION, HUD, ITEM, MOB, NPC, Npc, RIG, SCENE, SOUND,
    SOUND_EMITTER, in_pack,
};
use crate::{Dependency, Kraken, Result, RevisionMetadata, schema::field_error};

fn key(row: &RevisionMetadata) -> Result<Key> {
    row.key
        .as_str()
        .parse()
        .map_err(|_| field_error(row.id, "/key", "use a valid namespaced content key"))
}

// Content keys also forbid segments made up entirely of dots.
pub(crate) fn check_key(row: &RevisionMetadata) -> Result<()> {
    if matches!(
        row.schema.as_str(),
        ITEM | BLOCK | FONT | HUD | RIG | MOB | SOUND | SOUND_EMITTER | SCENE
    ) || in_pack(&row.schema, row.schema_version)
    {
        key(row)?;
    }
    Ok(())
}

// Nullable references and references nested in lists cannot all be expressed
// by the schema's list of fixed, non-null JSON Pointers.
pub(super) fn dependencies(
    id: ContentId,
    (deps, diagnostics): (Dependencies, Vec<Diagnostic>),
) -> Result<Vec<Dependency>> {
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
                Kind::Rig => RIG,
                Kind::Mob => MOB,
                Kind::Npc => NPC,
                _ => {
                    return Err(field_error(
                        id,
                        &edge.path,
                        "unsupported content dependency",
                    ));
                }
            };
            Ok(Dependency {
                path: edge.path,
                id: edge.target,
                schema: schema.into(),
            })
        })
        .collect()
}

// Build needs both the placing item and its furniture's placement rule.
// Only the server runs the action on use.
fn shape(bytes: &[u8]) -> serde_json::Result<Definition> {
    serde_json::from_slice::<super::Furniture>(bytes).map(|piece| {
        Definition::Furniture(atoll_content::Furniture {
            item: Some(piece.item),
            permission: Some(piece.permission),
            ..piece.shape
        })
    })
}

// Only the look of an NPC goes into the pack. Its text, places and actions
// stay with the authored entry, which the server reads.
fn figure(bytes: &[u8]) -> serde_json::Result<Definition> {
    let npc: Npc = serde_json::from_slice(bytes)?;
    Ok(Definition::Npc(atoll_content::Npc {
        skin: npc.skin,
        slim: npc.slim,
    }))
}

impl<S: Storage> Kraken<S> {
    /// Read the entries without a look at their files. The set has no assets.
    pub(super) fn decode_content(
        &self,
        graph: &BTreeMap<ContentId, RevisionMetadata>,
        roots: &[&str],
    ) -> Result<ContentSet> {
        let mut pending: Vec<_> = graph
            .values()
            .filter(|row| {
                roots.contains(&row.schema.as_str())
                    && (!matches!(row.schema.as_str(), NPC | FURNITURE)
                        || in_pack(&row.schema, row.schema_version))
            })
            .map(|row| row.id)
            .collect();
        let mut selected = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if selected.insert(id) {
                let row = graph
                    .get(&id)
                    .filter(|row| row.id == id && !row.tombstone)
                    .ok_or_else(|| field_error(id, "/id", "select a live release entry"))?;
                // What a click on an NPC or furniture leads to is no part of
                // its look.
                pending.extend(
                    row.dependencies
                        .iter()
                        .filter(|edge| match row.schema.as_str() {
                            NPC => false,
                            FURNITURE => edge.schema == ITEM,
                            _ => true,
                        })
                        .map(|edge| edge.id),
                );
            }
        }

        let mut content = ContentSet::default();
        for id in selected {
            let row = &graph[&id];
            let known = match row.schema.as_str() {
                NPC => row.schema_version,
                SOUND_EMITTER
                    if (super::VERSION..=super::SOUND_EMITTER_VERSION)
                        .contains(&row.schema_version) =>
                {
                    row.schema_version
                }
                SCENE if (super::VERSION..=super::SCENE_VERSION).contains(&row.schema_version) => {
                    row.schema_version
                }
                FURNITURE => FURNITURE_VERSION,
                _ => SCHEMA_VERSION,
            };
            if row.schema_version != known {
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
                    "invalid content revision digest",
                ));
            }
            let definition = match row.schema.as_str() {
                ITEM => serde_json::from_slice(&bytes).map(Definition::Item),
                BLOCK => serde_json::from_slice(&bytes).map(Definition::Block),
                FONT => serde_json::from_slice(&bytes).map(Definition::Font),
                HUD => serde_json::from_slice(&bytes).map(Definition::Hud),
                RIG => serde_json::from_slice(&bytes).map(Definition::Rig),
                MOB => serde_json::from_slice(&bytes).map(Definition::Mob),
                SOUND => serde_json::from_slice(&bytes).map(Definition::Sound),
                SOUND_EMITTER => serde_json::from_slice(&bytes).map(Definition::SoundEmitter),
                SCENE => serde_json::from_slice(&bytes).map(Definition::Scene),
                FURNITURE => shape(&bytes),
                NPC => figure(&bytes),
                _ => return Err(field_error(id, "/schema", "unsupported content dependency")),
            }
            .map_err(|_| field_error(id, "/payload", "invalid release payload"))?;
            content.entries.push(Entry {
                id,
                key: key(row)?,
                schema_version: SCHEMA_VERSION,
                definition,
            });
        }
        Ok(content)
    }

    pub(super) fn frozen_content(
        &self,
        graph: &BTreeMap<ContentId, RevisionMetadata>,
        assets: BTreeMap<Key, AssetHash>,
        roots: &[&str],
    ) -> Result<ContentSet> {
        let mut content = self.decode_content(graph, roots)?;
        content.assets = assets;
        if let Some(problem) = content
            .validate()
            .into_iter()
            .find(|d| d.severity == Severity::Error)
        {
            let mut error = ApiError::new(ErrorCode::InvalidInput, problem.message);
            let id = problem
                .path
                .strip_prefix("/entries/")
                .and_then(|path| path.split('/').next())
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| content.entries.get(index))
                .map(|entry| entry.id);
            error.details = json!({"path": problem.path, "code": problem.code,"id":id});
            return Err(error);
        }
        Ok(content)
    }
}
