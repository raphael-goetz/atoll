//! Sparse custom blocks in one chunk. The caller owns the physical world,
//! pins a release and holds the chunk write guard through a prepared mutation.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{BlockFallback, BlockRegistry, CarrierState, LogicalBlockState, RegisteredBlock};

/// A chunk-local horizontal position and absolute block height. The engine
/// checks height against the current dimension. Each horizontal axis occupies
/// four bits, so decoding a save cannot address a neighboring chunk.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalBlockPos {
    y: i32,
    xz: u8,
}

impl LocalBlockPos {
    /// Reject out-of-chunk coordinates instead of wrapping.
    pub fn new(x: u8, y: i32, z: u8) -> Option<Self> {
        (x < 16 && z < 16).then_some(Self { y, xz: z << 4 | x })
    }

    /// Coordinates in (local X, world Y, local Z) order.
    pub fn coordinates(self) -> (u8, i32, u8) {
        (self.xz & 15, self.y, self.xz >> 4)
    }
}

/// The indivisible save unit. Its presence marks custom ownership, even if a
/// vanilla neighbor happens to have exactly the same physical carrier.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredBlock {
    /// Permanent ID, authored schema and complete property assignment.
    pub logical: LogicalBlockState,
    /// Physical state at the time of commit, never a viewer substitution.
    pub carrier: CarrierState,
}

/// Requested final state of one position in an atomic edit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockEdit {
    /// Unique within the batch.
    pub position: LocalBlockPos,
    /// Place or replace a resolved block, or remove a custom block with `None`.
    pub replacement: Option<LogicalBlockState>,
}

/// Conditional world write and, after success, the record for effect dispatch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockChange {
    /// Cell affected by this change.
    pub position: LocalBlockPos,
    /// Compare this carrier with the physical cell. For an ordinary vanilla
    /// cell the engine compares its own expected vanilla state.
    pub before: Option<StoredBlock>,
    /// Write this carrier, or the engine's intended vanilla replacement.
    pub after: Option<StoredBlock>,
}

/// A final viewer decision for one cell. Never feed an encoded value back into
/// the encoder or store it as physical world data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlockView {
    /// Forward the engine's original vanilla state.
    Unchanged,
    /// Send this exact family-local selector using the matching target profile.
    Carrier(CarrierState),
    /// Use the definition's collision-compatible ordinary vanilla state.
    Fallback(BlockFallback),
    /// Hold delivery until the viewer can safely see this block.
    Unavailable,
}

/// A rejected transaction or an inconsistent pair at the engine boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum BlockMutationError {
    /// A competing transaction has already committed.
    #[error("Chunk revision changed")]
    StaleRevision,
    /// A batch must specify one final value per touched position.
    #[error("Duplicate block position")]
    DuplicatePosition,
    /// An absent, incompatible or stale definition cannot grant behavior.
    #[error("Block is unresolved or needs rebinding")]
    Inactive,
    /// A missing removal target, identical replacement or empty transaction.
    #[error("Block edit would have no effect")]
    NoChange,
    /// The physical state disagrees with the committed pair.
    #[error("Physical carrier differs from the saved block")]
    BackingMismatch,
    /// Revision numbers must never wrap and admit stale edits.
    #[error("Chunk revision exhausted")]
    RevisionExhausted,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
enum Format {
    #[default]
    #[serde(rename = "atoll:blocks/v1")]
    V1,
}

/// Sparse sidecar of a single chunk. Serialize this together with its physical
/// chunk in one save generation. Only load from trusted world storage. Unknown
/// logical IDs and definition schema versions survive round trips unchanged.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockChunk {
    format: Format,
    revision: u64,
    #[serde(with = "cells")]
    cells: BTreeMap<LocalBlockPos, StoredBlock>,
}

// JSON object keys cannot represent structured positions. Use ordered pairs
// and reject duplicate cells instead of letting the last row silently win.
mod cells {
    use super::*;
    use serde::{Deserializer, Serializer, de::Error};

    pub(super) fn serialize<S: Serializer>(
        cells: &BTreeMap<LocalBlockPos, StoredBlock>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(cells)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<LocalBlockPos, StoredBlock>, D::Error> {
        let rows = Vec::<(LocalBlockPos, StoredBlock)>::deserialize(deserializer)?;
        let mut cells = BTreeMap::new();
        for (position, stored) in rows {
            if !stored.carrier.is_custom_slot() {
                return Err(D::Error::custom("invalid saved block carrier"));
            }
            if cells.insert(position, stored).is_some() {
                return Err(D::Error::custom("duplicate saved block position"));
            }
        }
        Ok(cells)
    }
}

impl BlockChunk {
    /// Compare this against the revision taken with the engine's read snapshot.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Read raw storage, including unresolved blocks. Use [Self::active] before
    /// dispatching behavior or checking tool requirements.
    pub fn get(&self, position: LocalBlockPos) -> Option<&StoredBlock> {
        self.cells.get(&position)
    }

    /// All custom pairs in deterministic height, Z, X order for reconciliation.
    pub fn iter(&self) -> impl Iterator<Item = (LocalBlockPos, &StoredBlock)> {
        self.cells
            .iter()
            .map(|(&position, stored)| (position, stored))
    }

    /// Resolve behavior only when the complete logical state still binds to
    /// the committed carrier. Unknown IDs, properties and versions are inert.
    pub fn active<'a>(
        &self,
        position: LocalBlockPos,
        registry: &'a BlockRegistry,
    ) -> Option<&'a RegisteredBlock> {
        let stored = self.get(position)?;
        if registry.resolve(&stored.logical) != Some(stored.carrier) {
            return None;
        }
        registry.get(stored.logical.id)
    }

    /// Validate every change against one snapshot without writing anything.
    /// A piston move, for example, supplies the final state of every source and
    /// destination once. Resolve gameplay permissions before attempting writes.
    pub fn prepare(
        &mut self,
        expected_revision: u64,
        edits: impl IntoIterator<Item = BlockEdit>,
        registry: &BlockRegistry,
    ) -> Result<PreparedBlocks<'_>, BlockMutationError> {
        if self.revision != expected_revision {
            return Err(BlockMutationError::StaleRevision);
        }
        let mut touched = BTreeSet::new();
        let mut changes = Vec::new();
        for BlockEdit {
            position,
            replacement,
        } in edits
        {
            if !touched.insert(position) {
                return Err(BlockMutationError::DuplicatePosition);
            }
            let before = self.get(position);
            if before.is_some() && self.active(position, registry).is_none() {
                return Err(BlockMutationError::Inactive);
            }
            let after = replacement
                .map(|logical| {
                    let carrier = registry
                        .resolve(&logical)
                        .ok_or(BlockMutationError::Inactive)?;
                    Ok(StoredBlock { logical, carrier })
                })
                .transpose()?;
            if before == after.as_ref() {
                return Err(BlockMutationError::NoChange);
            }
            changes.push(BlockChange {
                position,
                before: before.cloned(),
                after,
            });
        }
        if changes.is_empty() {
            return Err(BlockMutationError::NoChange);
        }
        self.stage(changes)
    }

    /// At load or release switch, stage changes to compatible blocks' physical
    /// carriers. Incompatible blocks retain both original fields. `None` means
    /// no physical writes are needed. Rebinding never triggers gameplay effects.
    pub fn prepare_rebind(
        &mut self,
        registry: &BlockRegistry,
    ) -> Result<Option<PreparedBlocks<'_>>, BlockMutationError> {
        let changes: Vec<_> = self
            .iter()
            .filter_map(|(position, stored)| {
                let carrier = registry.resolve(&stored.logical)?;
                (carrier != stored.carrier).then(|| BlockChange {
                    position,
                    before: Some(stored.clone()),
                    after: Some(StoredBlock {
                        logical: stored.logical.clone(),
                        carrier,
                    }),
                })
            })
            .collect();
        if changes.is_empty() {
            return Ok(None);
        }
        self.stage(changes).map(Some)
    }

    fn stage(
        &mut self,
        changes: Vec<BlockChange>,
    ) -> Result<PreparedBlocks<'_>, BlockMutationError> {
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(BlockMutationError::RevisionExhausted)?;
        Ok(PreparedBlocks {
            chunk: self,
            revision,
            changes,
        })
    }

    /// The only visual substitution, shared by initial chunks, single changes
    /// and section deltas. Supply the original physical carrier (`None` for a
    /// vanilla block outside the carrier families) and the viewer's readiness
    /// for the exact release. Inert cells use the genuine vanilla path.
    pub fn encode(
        &self,
        position: LocalBlockPos,
        actual: Option<CarrierState>,
        registry: &BlockRegistry,
        pack_applied: bool,
    ) -> Result<BlockView, BlockMutationError> {
        if let Some(stored) = self.get(position) {
            if actual != Some(stored.carrier) {
                return Err(BlockMutationError::BackingMismatch);
            }
            if let Some(carrier) = registry.resolve(&stored.logical) {
                if carrier != stored.carrier {
                    return Err(BlockMutationError::Inactive);
                }
                if pack_applied {
                    return Ok(BlockView::Carrier(carrier));
                }
                return Ok(registry
                    .get(stored.logical.id)
                    .and_then(|entry| entry.block.fallback)
                    .map_or(BlockView::Unavailable, BlockView::Fallback));
            }
        }
        Ok(match actual {
            Some(state) if pack_applied => BlockView::Carrier(registry.vanilla(state)),
            _ => BlockView::Unchanged,
        })
    }
}

/// Validated batch holding exclusive access to its chunk. Dropping this value
/// cancels the entire operation. For multi-chunk edits, hold all guards and
/// prepare every participating chunk before committing any of them.
#[must_use = "drop to cancel or commit after the conditional world write succeeds"]
pub struct PreparedBlocks<'a> {
    chunk: &'a mut BlockChunk,
    revision: u64,
    changes: Vec<BlockChange>,
}

impl PreparedBlocks<'_> {
    /// Compare all expected states and stage every physical write together.
    pub fn changes(&self) -> &[BlockChange] {
        &self.changes
    }

    /// Apply all pairs under the same world guard, then return the committed
    /// changes in request order. Dispatch any effects only after success.
    pub fn commit(self) -> Vec<BlockChange> {
        for change in &self.changes {
            if let Some(stored) = &change.after {
                self.chunk.cells.insert(change.position, stored.clone());
            } else {
                self.chunk.cells.remove(&change.position);
            }
        }
        self.chunk.revision = self.revision;
        self.changes
    }
}
