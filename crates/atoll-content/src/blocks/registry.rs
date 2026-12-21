//! Release-local, engine-independent lookup for one world's block states.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AllocationManifest, AssetRef, Block, BlockRotation, BlockVariant, CarrierAssignment,
    CarrierFamily, CarrierPools, CarrierState, ContentId, ContentSet, Definition, Diagnostic,
    DiagnosticCode, Key, Severity,
};

/// Persistent state. Only a compatible active definition may grant behavior.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogicalBlockState {
    /// Permanent logical ID, independent of either resource name.
    pub id: ContentId,
    /// Payload version present when this block was written.
    pub schema_version: u32,
    /// Complete property assignment, including orientation when applicable.
    pub properties: BTreeMap<String, String>,
}

/// An active definition with only its live appearance reservations.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RegisteredBlock {
    /// Permanent logical ID.
    pub id: ContentId,
    /// Editable namespaced key.
    pub key: Key,
    /// Compatible payload version.
    pub schema_version: u32,
    /// Gameplay rules and authored appearances, ordered by selector.
    pub block: Block,
    /// Default first, then explicit overrides in selector order.
    pub assignments: Vec<CarrierAssignment>,
}

impl RegisteredBlock {
    // All supported property combinations occur exactly once in a valid block.
    // Lookup on the simulation path needs neither allocation nor a product scan.
    fn select(
        &self,
        properties: &BTreeMap<String, String>,
    ) -> Option<(CarrierState, Option<&BlockVariant>)> {
        if properties.is_empty() && self.block.properties.is_empty() {
            return Some((self.assignments.first()?.state(), None));
        }
        let variants = &self.block.variants;
        let index = variants.binary_search_by(|v| v.when.cmp(properties)).ok()?;
        let variant = &variants[index];
        let assignment = if variant.has_override() {
            self.assignments
                .binary_search_by(|a| a.when.cmp(properties))
                .ok()?
        } else {
            0
        };
        Some((self.assignments.get(assignment)?.state(), Some(variant)))
    }
}

/// Resolved model and bindings for one complete property assignment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, JsonSchema)]
pub struct BlockPreview {
    /// Frozen geometry selected by the variant, or the default geometry.
    pub model: AssetRef,
    /// Authored texture substitutions.
    pub textures: BTreeMap<String, AssetRef>,
    /// Effective Java blockstate rotations in degrees.
    pub rotation: BlockRotation,
    /// The release's presentation slot.
    pub carrier: CarrierState,
}

/// Usage of one configured family, excluding vanilla-only slots.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, JsonSchema)]
pub struct PoolStatus {
    /// Family in the world's selected profile.
    pub family: CarrierFamily,
    /// Configured number of eligible slots.
    pub capacity: usize,
    /// Slots occupied by active appearances.
    pub active: usize,
    /// Inactive reservations retained for rollback or restoration.
    pub retired: usize,
    /// Slots available for new appearances.
    pub free: usize,
}

/// Validated lookup for one immutable world and target build. Never resolve a
/// logical ID by looking up a carrier in reverse.
#[derive(Clone, Debug)]
pub struct BlockRegistry {
    world: Key,
    blocks: BTreeMap<ContentId, RegisteredBlock>,
    vanilla: BTreeMap<CarrierState, CarrierState>,
    usage: Vec<PoolStatus>,
    sounds: BTreeMap<ContentId, Key>,
    placing: BTreeMap<ContentId, ContentId>,
}

impl BlockRegistry {
    /// Validate a standalone overworld projection against its allocation table.
    pub fn compile(
        content: &ContentSet,
        pools: &CarrierPools,
        allocations: &AllocationManifest,
    ) -> Result<Self, Diagnostic> {
        Self::compile_for_world(Key::overworld(), content, pools, allocations)
    }

    /// Validate the complete frozen graph and all active and retired reservations.
    /// A target-specific compiler must additionally check the target's slot limits.
    pub fn compile_for_world(
        world: Key,
        content: &ContentSet,
        pools: &CarrierPools,
        allocations: &AllocationManifest,
    ) -> Result<Self, Diagnostic> {
        let mismatch = || {
            Diagnostic::error(
                DiagnosticCode::CarrierConflict,
                "/allocations/blocks",
                "The allocation table does not match the active block appearances",
            )
        };
        let planned = content
            .plan_carriers(pools, allocations)
            .map_err(|errors| {
                errors
                    .into_iter()
                    .find(|d| d.severity == Severity::Error)
                    .unwrap_or_else(mismatch)
            })?;
        if planned != *allocations {
            return Err(mismatch());
        }

        let mut usage: BTreeMap<_, _> = pools
            .slots
            .iter()
            .map(|(&family, slots)| {
                (
                    family,
                    PoolStatus {
                        family,
                        capacity: slots.len(),
                        active: 0,
                        retired: 0,
                        free: slots.len(),
                    },
                )
            })
            .collect();
        let mut blocks = BTreeMap::new();
        let mut sounds = BTreeMap::new();
        let mut placing = BTreeMap::new();
        for (index, entry) in content.entries.iter().enumerate() {
            match &entry.definition {
                Definition::Block(block) => {
                    if let Some(item) = block.item
                        && placing.insert(item, entry.id).is_some()
                    {
                        return Err(Diagnostic::error(
                            DiagnosticCode::DuplicateId,
                            format!("/entries/{index}/definition/data/item"),
                            "Another block is already placed by this item",
                        ));
                    }
                    let mut block = block.clone();
                    block.variants.sort_by(|a, b| a.when.cmp(&b.when));
                    blocks.insert(
                        entry.id,
                        RegisteredBlock {
                            id: entry.id,
                            key: entry.key.clone(),
                            schema_version: entry.schema_version,
                            block,
                            assignments: Vec::new(),
                        },
                    );
                }
                Definition::Sound(_) => {
                    sounds.insert(entry.id, entry.key.clone());
                }
                _ => {}
            }
        }
        for assignment in &allocations.assignments {
            let status = usage.get_mut(&assignment.family).ok_or_else(mismatch)?;
            status.free -= 1;
            if assignment.retired {
                status.retired += 1;
            } else {
                status.active += 1;
                blocks
                    .get_mut(&assignment.id)
                    .ok_or_else(mismatch)?
                    .assignments
                    .push(assignment.clone());
            }
        }
        Ok(Self {
            world,
            blocks,
            sounds,
            placing,
            usage: usage.into_values().collect(),
            vanilla: allocations.vanilla_mappings(),
        })
    }

    /// Exactly one world owns this set of reservations.
    pub fn world(&self) -> &Key {
        &self.world
    }

    /// Active blocks in permanent ID order.
    pub fn iter(&self) -> impl Iterator<Item = &RegisteredBlock> {
        self.blocks.values()
    }

    /// Look up the active definition. For saved state also check [Self::resolve].
    pub fn get(&self, id: ContentId) -> Option<&RegisteredBlock> {
        self.blocks.get(&id)
    }

    /// Resolve a sound event in this release.
    pub fn sound(&self, id: ContentId) -> Option<&Key> {
        self.sounds.get(&id)
    }

    /// The active block placed by a custom item, from its validated identity.
    pub fn placed_by(&self, item: ContentId) -> Option<&RegisteredBlock> {
        self.get(*self.placing.get(&item)?)
    }

    /// Reject removed blocks, incompatible schemas, unsupported properties and
    /// display-only reservations. No editable name or client state grants access.
    pub fn resolve(&self, state: &LogicalBlockState) -> Option<CarrierState> {
        let entry = self.get(state.id)?;
        if entry.schema_version != state.schema_version
            || entry.block.carrier == CarrierFamily::DisplayEntity
        {
            return None;
        }
        Some(entry.select(&state.properties)?.0)
    }

    /// Apply exactly one substitution for a genuine vanilla state. Never call
    /// this on a resolved custom appearance or an already encoded value.
    pub fn vanilla(&self, state: CarrierState) -> CarrierState {
        self.vanilla.get(&state).copied().unwrap_or(state)
    }

    /// Resolve an exact property assignment for authoring and inspection.
    pub fn preview(
        &self,
        id: ContentId,
        properties: &BTreeMap<String, String>,
    ) -> Option<BlockPreview> {
        let entry = self.get(id)?;
        let (carrier, variant) = entry.select(properties)?;
        Some(BlockPreview {
            model: variant
                .and_then(|v| v.model.as_ref())
                .unwrap_or(&entry.block.model)
                .clone(),
            textures: entry.block.textures.clone(),
            rotation: variant
                .and_then(|v| v.rotation)
                .unwrap_or(entry.block.rotation),
            carrier,
        })
    }

    /// Counts include retained slots for absent IDs and removed overrides.
    pub fn pool_status(&self) -> Vec<PoolStatus> {
        self.usage.clone()
    }
}
