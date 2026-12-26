//! Furniture in a build world. The kinds and their items come from the content
//! registry that the map pins, so a later release changes nothing in it. The
//! pieces come from the map's placements and go back there with every save.

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::Arc,
};

use atoll_content::{ContentId, ItemRegistry};
use atoll_pack::compiler::{release_furniture, release_registries};
use atoll_pumpkin::{
    EngineError, RunningEngine,
    furniture::{FurnitureContent, FurnitureDefinition, FurnitureRecord, saved_furniture},
};
use atoll_store::{BlobId, Storage, Store};
use atoll_world::{MapStore, Placement, Position};
use uuid::Uuid;

use crate::{Error, OVERWORLD, Result};

/// The pieces of one open world and what they are made of.
pub(crate) struct Furniture {
    items: Arc<ItemRegistry>,
    kinds: BTreeMap<ContentId, FurnitureDefinition>,
    pieces: Vec<FurnitureRecord>,
    /// Names that the map gave its pieces. New ones are named by their ID.
    names: HashMap<Uuid, String>,
    /// Placed models that no builder could have placed as a piece. They stay
    /// in the map as they are, and the build world does not show them.
    others: BTreeMap<String, Placement>,
    /// Those of them whose model changed since they were placed.
    outdated: Vec<String>,
}

impl Furniture {
    /// Read what a revision pins and holds. `None` without any furniture in
    /// its registry: the placements of such a map are never touched.
    pub(crate) fn load(store: &Store, revision: BlobId) -> Result<Option<Self>> {
        let maps = MapStore::new(store.clone());
        let Some(registry) = maps.manifest(revision)?.dependencies.registry else {
            return Ok(None);
        };
        let bytes = store.blobs().get(registry)?;
        let read = release_furniture(&bytes)
            .and_then(|kinds| release_registries(&bytes).map(|(_, items, _)| (kinds, items)));
        let (models, items) = match read {
            Ok(read) => read,
            Err(error) => {
                tracing::warn!(
                    %revision,
                    error = %error.message,
                    "a build world opens without items and furniture, its registry is unreadable"
                );
                return Ok(None);
            }
        };
        let kinds: BTreeMap<_, _> = models
            .into_iter()
            .filter_map(|(id, model)| {
                let kind = FurnitureDefinition {
                    item: model.shape.item?,
                    // The registry names the model file and no revision.
                    revision: 0,
                    permission: model.shape.permission.clone().flatten(),
                    shape: model.shape,
                    rig: model.rig,
                    java: model.java,
                };
                Some((id, kind))
            })
            .collect();
        if kinds.is_empty() {
            return Ok(None);
        }
        let mut furniture = Self {
            items: Arc::new(items),
            kinds,
            pieces: Vec::new(),
            names: HashMap::new(),
            others: BTreeMap::new(),
            outdated: Vec::new(),
        };
        for (name, placement) in maps.metadata(revision)?.placements {
            match furniture.piece(&name, &placement) {
                Some(piece) => {
                    furniture.names.insert(piece.id, name);
                    furniture.pieces.push(piece);
                }
                None => {
                    if furniture.kinds.get(&placement.asset).is_some_and(|kind| {
                        placement.revision.to_string() != kind.shape.model.hash.to_string()
                    }) {
                        furniture.outdated.push(name.clone());
                    }
                    furniture.others.insert(name, placement);
                }
            }
        }
        if !furniture.others.is_empty() {
            tracing::warn!(
                %revision,
                hidden = furniture.others.len(),
                outdated = furniture.outdated.len(),
                "a build world does not show some models of its map"
            );
        }
        Ok(Some(furniture))
    }

    /// What a builder should know about models they cannot see.
    pub(crate) fn notice(&self) -> Option<String> {
        const NAMED: usize = 5;
        let count = self.outdated.len();
        if count == 0 {
            return None;
        }
        let mut names = self.outdated[..count.min(NAMED)].join(", ");
        if count > NAMED {
            names.push_str(&format!(" and {} more", count - NAMED));
        }
        Some(format!(
            "Not shown here, because the model changed after it was placed: {names}. Saving keeps them in the map"
        ))
    }

    fn piece(&self, name: &str, placement: &Placement) -> Option<FurnitureRecord> {
        let kind = self.kinds.get(&placement.asset)?;
        if placement.position.dimension != OVERWORLD
            || placement.item != kind.item
            || placement.revision.to_string() != kind.shape.model.hash.to_string()
        {
            return None;
        }
        // A name that is no ID still gives the same one at every start.
        let id = name.parse::<Uuid>().unwrap_or_else(|_| {
            let digest = BlobId::digest(name.as_bytes()).to_string();
            Uuid::parse_str(&digest[..32]).unwrap_or_default()
        });
        kind.from_map(
            id,
            placement.asset,
            placement.position.xyz,
            placement.transform,
        )
        .filter(|piece| !self.names.contains_key(&piece.id))
    }

    /// Before anybody joins.
    pub(crate) async fn install(&self, engine: &RunningEngine) -> Result<()> {
        engine
            .install_items(self.items.clone(), "en")
            .await
            .map_err(|error| {
                tracing::error!(%error, "cannot install the items of a build world");
                EngineError::InvalidConfig("the items of the map's registry cannot be installed")
            })?;
        let content = FurnitureContent {
            release: None,
            kinds: self.kinds.clone(),
            map: self.pieces.clone(),
        };
        // A build world has no menus, so a use does nothing.
        Ok(engine.install_furniture(content, Arc::new(|_| {}))?)
    }

    /// The map's placements after a save, from the checkpoint in this folder.
    pub(crate) fn placements(&self, checkpoint: &Path) -> Result<BTreeMap<String, Placement>> {
        let mut placements = self.others.clone();
        for piece in saved_furniture(checkpoint)? {
            let kind = self.kinds.get(&piece.definition).ok_or(Error::Recovery)?;
            let name = self
                .names
                .get(&piece.id)
                .cloned()
                .unwrap_or_else(|| piece.id.to_string());
            let placement = Placement {
                position: Position {
                    dimension: OVERWORLD.into(),
                    xyz: piece.origin(),
                },
                asset: piece.definition,
                revision: piece
                    .model
                    .to_string()
                    .parse()
                    .map_err(|_| Error::Recovery)?,
                item: piece.item,
                transform: kind.transform(piece.turn),
            };
            placements.insert(name, placement);
        }
        Ok(placements)
    }
}
