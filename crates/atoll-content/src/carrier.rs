use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ContentId, ContentSet, Definition, Diagnostic, DiagnosticCode, Severity};

/// Visual representation requested by a custom block.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CarrierFamily {
    /// Instrument, note and power combinations.
    NoteBlock,
    /// Mushroom cap or stem face combinations.
    Mushroom,
    /// Thin, non-solid decorations.
    Tripwire,
    /// Dry bottom slabs with a visually identical vanilla counterpart.
    Slab,
    /// A separately rendered display with a profile-defined backing.
    DisplayEntity,
}

/// Family-local state in the Java carrier catalog. Never a protocol state ID.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct CarrierState {
    /// Determines collision and how to interpret the slot.
    pub family: CarrierFamily,
    /// Stable index, including genuine vanilla states outside the custom pool.
    pub slot: u32,
}

// Each mushroom face combination needs a distinct full cube. Both Java targets
// have these spare, visually identical note variants. Keep the range fixed so
// the same genuine state never moves when another block is retired.
const MUSHROOM_BASE: u32 = 950;
const MUSHROOM_END: u32 = MUSHROOM_BASE + 192;

impl CarrierState {
    /// Check the pinned Java domain before narrower world and target limits.
    /// Displays have no Java block state.
    pub fn is_custom_slot(self) -> bool {
        match self.family {
            CarrierFamily::NoteBlock => {
                (1..1350).contains(&self.slot)
                    && !(MUSHROOM_BASE..MUSHROOM_END).contains(&self.slot)
            }
            CarrierFamily::Mushroom => self.slot < 192 && !self.slot.is_multiple_of(64),
            CarrierFamily::Tripwire => (64..128).contains(&self.slot),
            CarrierFamily::Slab => self.slot < 5,
            CarrierFamily::DisplayEntity => false,
        }
    }

    /// The reserved visual for a genuine vanilla state displaced by this
    /// custom appearance. The server retains the original vanilla simulation.
    pub fn vanilla_replacement(self) -> Option<Self> {
        if !self.is_custom_slot() {
            return None;
        }
        let (family, slot) = match self.family {
            CarrierFamily::NoteBlock => (self.family, 0),
            CarrierFamily::Mushroom => (CarrierFamily::NoteBlock, MUSHROOM_BASE + self.slot),
            CarrierFamily::Tripwire => (self.family, self.slot - 64),
            CarrierFamily::Slab => (self.family, self.slot + 5),
            CarrierFamily::DisplayEntity => return None,
        };
        Some(Self { family, slot })
    }
}

/// Safe candidates for one target and world profile, including occupied slots.
///
/// The compiler supplies stable, family-local slot numbers and excludes vanilla
/// reservations. A missing family has no capacity. Changing the order of the
/// candidates or adding a lower number never shifts an existing assignment.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CarrierPools {
    /// Eligible slots, which need not form a contiguous range.
    pub slots: BTreeMap<CarrierFamily, BTreeSet<u32>>,
}

/// A persistent reservation for one logical block appearance.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CarrierAssignment {
    /// Permanent identity, independent of the block's editable key.
    pub id: ContentId,
    /// Empty for the block's default appearance, otherwise the complete
    /// property selector of an explicit model or rotation override.
    #[serde(default)]
    pub when: BTreeMap<String, String>,
    /// Family in which the slot is reserved.
    pub family: CarrierFamily,
    /// Stable index within the family, independent of declaration order.
    pub slot: u32,
    /// The block or override is absent from this release. Its slot stays reserved.
    pub retired: bool,
}

/// Reservations retained across successive builds of a single target profile.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AllocationManifest {
    /// Active and retired mappings ordered by permanent ID, then selector.
    pub assignments: Vec<CarrierAssignment>,
}

impl CarrierAssignment {
    /// The assigned appearance, independent of the block's name and properties.
    pub fn state(&self) -> CarrierState {
        CarrierState {
            family: self.family,
            slot: self.slot,
        }
    }
}

impl AllocationManifest {
    /// One-hop encoding table for genuine vanilla states. Never feed an
    /// encoded result back through the table. In particular a mushroom face
    /// uses a note variant whose *own* vanilla model is the ordinary note cube.
    pub fn vanilla_mappings(&self) -> BTreeMap<CarrierState, CarrierState> {
        let mut table = BTreeMap::new();
        for entry in self.assignments.iter().filter(|a| !a.retired) {
            let state = entry.state();
            if let Some(replacement) = state.vanilla_replacement() {
                table.insert(state, replacement);
                if state.family == CarrierFamily::Mushroom {
                    table.insert(
                        replacement,
                        CarrierState {
                            family: CarrierFamily::NoteBlock,
                            slot: 0,
                        },
                    );
                }
            }
        }
        table
    }
}

type Selector = BTreeMap<String, String>;
type Requests<'a> = BTreeMap<(ContentId, &'a Selector), (CarrierFamily, String)>;

impl ContentSet {
    /// Validate the complete snapshot and plan all block appearances.
    ///
    /// Each block gets a default slot. Each variant with a model or rotation
    /// gets its own slot keyed by the complete property selector, even if its
    /// current model matches another appearance. Variants that inherit the
    /// default share its slot. Editing a model or reordering variants leaves
    /// reservations unchanged. Removing an override retires its slot until the
    /// same selector is restored on the same block.
    ///
    /// Errors point into this set or, for invalid prior reservations, into
    /// the manifest under `/previous`. No partial allocation is returned.
    pub fn plan_carriers(
        &self,
        pools: &CarrierPools,
        previous: &AllocationManifest,
    ) -> Result<AllocationManifest, Vec<Diagnostic>> {
        let diagnostics = self.validate();
        if diagnostics.iter().any(|d| d.severity == Severity::Error) {
            return Err(diagnostics);
        }
        let default = Selector::new();
        let mut requests = Requests::new();
        for (index, entry) in self.entries.iter().enumerate() {
            let Definition::Block(block) = &entry.definition else {
                continue;
            };
            let path = format!("/entries/{index}/definition/data");
            requests.insert(
                (entry.id, &default),
                (block.carrier, format!("{path}/carrier")),
            );
            for (i, variant) in block.variants.iter().enumerate() {
                if variant.has_override() {
                    let field = if variant.model.is_some() {
                        "model"
                    } else {
                        "rotation"
                    };
                    requests.insert(
                        (entry.id, &variant.when),
                        (block.carrier, format!("{path}/variants/{i}/{field}")),
                    );
                }
            }
        }
        allocate(requests, pools, previous)
    }
}

/// Plan default appearances for stateless blocks only. For authored sets with
/// model overrides, use [`ContentSet::plan_carriers`] to reserve those too.
///
/// Include every active block exactly once. Removed blocks keep their slots,
/// even across multiple releases, and restoring an ID reactivates its mapping.
/// A family change requires an explicit migration. No fallback is inferred
/// because carrier families may differ in collision or interaction behavior.
///
/// Diagnostic pointers refer to a document with `blocks` (an array of
/// `[id, family]` pairs in input order) and `previous` (the prior manifest).
pub fn plan_carriers(
    blocks: impl IntoIterator<Item = (ContentId, CarrierFamily)>,
    pools: &CarrierPools,
    previous: &AllocationManifest,
) -> Result<AllocationManifest, Vec<Diagnostic>> {
    let default = Selector::new();
    let mut requests = Requests::new();
    let mut errors = Vec::new();
    for (index, (id, family)) in blocks.into_iter().enumerate() {
        if requests
            .insert((id, &default), (family, format!("/blocks/{index}/1")))
            .is_some()
        {
            errors.push(Diagnostic::error(
                DiagnosticCode::DuplicateId,
                format!("/blocks/{index}/0"),
                format!("Multiple carrier requests for {id}"),
            ));
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    allocate(requests, pools, previous)
}

fn allocate<'a>(
    requests: Requests<'a>,
    pools: &CarrierPools,
    previous: &'a AllocationManifest,
) -> Result<AllocationManifest, Vec<Diagnostic>> {
    let mut errors = Vec::new();
    let mut free = pools.slots.clone();
    for (&family, slots) in &free {
        if let Some(slot) = slots.iter().copied().find(|&slot| {
            if family == CarrierFamily::DisplayEntity {
                slot >= 4096
            } else {
                !CarrierState { family, slot }.is_custom_slot()
            }
        }) {
            errors.push(Diagnostic::error(
                DiagnosticCode::CarrierConflict,
                "/pools",
                format!(
                    "{family:?} slot {slot} is reserved for vanilla or outside the Java profile"
                ),
            ));
        }
    }
    let mut assignments = BTreeMap::new();
    for (index, prior) in previous.assignments.iter().enumerate() {
        let CarrierAssignment {
            id, family, slot, ..
        } = *prior;
        if assignments
            .insert((id, &prior.when), prior.clone())
            .is_some()
        {
            let field = if prior.when.is_empty() { "id" } else { "when" };
            errors.push(Diagnostic::error(
                DiagnosticCode::DuplicateId,
                format!("/previous/assignments/{index}/{field}"),
                format!("More than one carrier assignment for the same appearance of {id}"),
            ));
        }
        if !free
            .get_mut(&family)
            .is_some_and(|slots| slots.remove(&slot))
        {
            let reason = if pools
                .slots
                .get(&family)
                .is_some_and(|slots| slots.contains(&slot))
            {
                "is already reserved by another assignment"
            } else {
                "is outside the target pool"
            };
            errors.push(Diagnostic::error(
                DiagnosticCode::CarrierConflict,
                format!("/previous/assignments/{index}/slot"),
                format!("{family:?} slot {slot} for {id} {reason}"),
            ));
        }
    }

    let default = Selector::new();
    for (index, prior) in previous.assignments.iter().enumerate() {
        if prior.when.is_empty() {
            continue;
        }
        if prior
            .when
            .iter()
            .any(|(k, v)| k.trim().is_empty() || v.trim().is_empty())
        {
            errors.push(Diagnostic::error(
                DiagnosticCode::CarrierConflict,
                format!("/previous/assignments/{index}/when"),
                "A carrier selector needs nonblank property names and values",
            ));
        }
        let Some(base) = assignments
            .get(&(prior.id, &default))
            .filter(|base| base.family == prior.family)
        else {
            errors.push(Diagnostic::error(
                DiagnosticCode::CarrierConflict,
                format!("/previous/assignments/{index}/family"),
                format!(
                    "An override needs a default reservation in the same family for {}",
                    prior.id
                ),
            ));
            continue;
        };
        if !prior.retired && base.retired {
            errors.push(Diagnostic::error(
                DiagnosticCode::CarrierConflict,
                format!("/previous/assignments/{index}/retired"),
                "An active override cannot belong to a retired block",
            ));
        }
    }
    for (&(id, when), (family, path)) in &requests {
        if when.is_empty()
            && let Some(entry) = assignments.get(&(id, when))
            && entry.family != *family
        {
            errors.push(Diagnostic::error(
                DiagnosticCode::CarrierConflict,
                path,
                format!(
                    "{id} already uses {:?} and cannot switch to {family:?}",
                    entry.family
                ),
            ));
        }
    }
    // Avoid reporting misleading exhaustion against an ambiguous reservation set.
    if !errors.is_empty() {
        return Err(errors);
    }

    for entry in assignments.values_mut() {
        entry.retired = true;
    }
    for ((id, when), (family, path)) in requests {
        if let Some(entry) = assignments.get_mut(&(id, when)) {
            entry.retired = false;
        } else if let Some(slot) = free.get_mut(&family).and_then(BTreeSet::pop_first) {
            assignments.insert(
                (id, when),
                CarrierAssignment {
                    id,
                    when: when.clone(),
                    family,
                    slot,
                    retired: false,
                },
            );
        } else {
            errors.push(Diagnostic::error(
                DiagnosticCode::CarrierExhausted,
                path,
                format!("No free {family:?} slots for {id} ({} eligible, including retained reservations)", pools.slots.get(&family).map_or(0, BTreeSet::len)),
            ));
        }
    }

    if errors.is_empty() {
        Ok(AllocationManifest {
            assignments: assignments.into_values().collect(),
        })
    } else {
        Err(errors)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{CarrierFamily::*, *};
    use crate::Block;
    use serde_json::json;

    fn id(n: u8) -> ContentId {
        format!("cnt_{n:026}").parse().unwrap()
    }

    fn pools() -> CarrierPools {
        CarrierPools {
            slots: BTreeMap::from([
                (NoteBlock, BTreeSet::from([5, 9, 17])),
                (Mushroom, BTreeSet::from([5])),
                (Tripwire, BTreeSet::from([64])),
                (DisplayEntity, BTreeSet::from([0])),
            ]),
        }
    }

    fn with_variants() -> ContentSet {
        let model = json!({"path": "test:base", "hash": "a".repeat(64)});
        let alternate = json!({"path": "test:alternate", "hash": "b".repeat(64)});
        serde_json::from_value(json!({
            "assets": {"test:base": model["hash"], "test:alternate": alternate["hash"]},
            "entries": [
                {"id": id(1), "key": "test:rig", "schema_version": 1,
                 "definition": {"kind": "rig", "data": {"model": model}}},
                {"id": id(2), "key": "test:block", "schema_version": 1,
                 "definition": {"kind": "block", "data": {
                     "carrier": "note_block", "hardness": 1, "model": model,
                     "properties": {"facing": ["west", "east", "south"]},
                     "variants": [
                         {"when": {"facing": "west"}, "model": alternate},
                         {"when": {"facing": "east"}, "model": alternate},
                         {"when": {"facing": "south"}}
                     ]
                 }}}
            ]
        }))
        .unwrap()
    }

    fn block(set: &mut ContentSet) -> &mut Block {
        let Definition::Block(block) = &mut set.entries[1].definition else {
            panic!("expected fixture block");
        };
        block
    }

    #[test]
    fn overrides_follow_selectors_across_edits_retirement_and_restore() {
        let mut set = with_variants();
        let empty = AllocationManifest::default();
        let first = set.plan_carriers(&pools(), &empty).unwrap();
        assert_eq!(first.assignments.len(), 3);
        assert!(first.assignments[0].when.is_empty());
        assert_eq!(first.assignments[1].when["facing"], "east");
        assert_eq!(first.assignments[2].when["facing"], "west");
        let b = block(&mut set);
        b.variants.reverse();
        b.variants[1].model = Some(b.model.clone());
        assert_eq!(set.plan_carriers(&pools(), &empty).unwrap(), first);
        assert_eq!(set.plan_carriers(&pools(), &first).unwrap(), first);

        let saved = block(&mut set).variants[1].model.take();
        let changed = set.plan_carriers(&pools(), &first).unwrap();
        assert!(changed.assignments[1].retired);
        assert_eq!(changed.assignments[2], first.assignments[2]);
        block(&mut set).variants[1].model = saved;
        assert_eq!(set.plan_carriers(&pools(), &changed).unwrap(), first);
    }

    #[test]
    fn authored_plans_validate_all_entries_and_locate_exhaustion_and_family_changes() {
        let mut set = with_variants();
        let empty = AllocationManifest::default();
        let mut limited = pools();
        limited.slots.insert(NoteBlock, BTreeSet::from([5, 9]));
        let errors = set.plan_carriers(&limited, &empty).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, DiagnosticCode::CarrierExhausted);
        assert_eq!(
            errors[0].path,
            "/entries/1/definition/data/variants/0/model"
        );
        let first = set.plan_carriers(&pools(), &empty).unwrap();
        block(&mut set).carrier = Mushroom;
        let errors = set.plan_carriers(&pools(), &first).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, DiagnosticCode::CarrierConflict);
        assert_eq!(errors[0].path, "/entries/1/definition/data/carrier");
        set.entries[0].schema_version = 0;
        let errors = set.plan_carriers(&pools(), &first).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].path, "/entries/0/schema_version");
    }

    #[test]
    fn malformed_prior_overrides_are_rejected_before_planning() {
        let set = with_variants();
        let first = set
            .plan_carriers(&pools(), &AllocationManifest::default())
            .unwrap();
        let mut prior = first.clone();
        prior.assignments[2].when = first.assignments[1].when.clone();
        let errors = set.plan_carriers(&pools(), &prior).unwrap_err();
        assert_eq!(errors[0].path, "/previous/assignments/2/when");
        prior.assignments[2].when = BTreeMap::from([("facing".into(), " ".into())]);
        let errors = set.plan_carriers(&pools(), &prior).unwrap_err();
        assert_eq!(errors[0].path, "/previous/assignments/2/when");
        let mut prior = first;
        prior.assignments[0].retired = true;
        let errors = set.plan_carriers(&pools(), &prior).unwrap_err();
        assert_eq!(errors[0].path, "/previous/assignments/1/retired");
        prior.assignments.remove(0);
        let errors = set.plan_carriers(&pools(), &prior).unwrap_err();
        assert_eq!(errors[0].path, "/previous/assignments/0/family");
    }

    #[test]
    fn sparse_slots_are_stable_across_order_and_rebuilds() {
        let blocks = [
            (id(3), NoteBlock),
            (id(2), NoteBlock),
            (id(4), Mushroom),
            (id(5), Tripwire),
            (id(6), DisplayEntity),
        ];
        let mut pools: CarrierPools =
            serde_json::from_value(serde_json::to_value(pools()).unwrap()).unwrap();
        let empty = AllocationManifest::default();
        let first = plan_carriers(blocks, &pools, &empty).unwrap();
        let reversed = plan_carriers(blocks.into_iter().rev(), &pools, &empty).unwrap();
        assert_eq!(first, reversed);
        assert_eq!(first.assignments[0].id, id(2));
        assert_eq!(first.assignments[0].slot, 5);
        assert_eq!(first.assignments[1].slot, 9);
        assert_eq!(first.assignments[2].slot, 5);
        let bytes = serde_json::to_vec(&first).unwrap();
        let mut restored: AllocationManifest = serde_json::from_slice(&bytes).unwrap();
        restored.assignments.reverse();
        pools.slots.entry(NoteBlock).or_default().insert(1);
        let rebuilt = plan_carriers(blocks, &pools, &restored).unwrap();
        assert_eq!(serde_json::to_vec(&rebuilt).unwrap(), bytes);
    }

    #[test]
    fn removed_ids_keep_slots_until_restored() {
        let blocks = [(id(2), NoteBlock), (id(3), NoteBlock)];
        let first = plan_carriers(blocks, &pools(), &AllocationManifest::default()).unwrap();
        let changed = plan_carriers([(id(1), NoteBlock), blocks[1]], &pools(), &first).unwrap();
        assert_eq!(changed.assignments[0].slot, 17);
        assert!(changed.assignments[1].retired);
        assert_eq!(changed.assignments[2], first.assignments[1]);
        let retired = plan_carriers([], &pools(), &changed).unwrap();
        assert!(retired.assignments.iter().all(|entry| entry.retired));
        let errors = plan_carriers([(id(4), NoteBlock)], &pools(), &retired).unwrap_err();
        assert_eq!(errors[0].code, DiagnosticCode::CarrierExhausted);
        assert_eq!(errors[0].path, "/blocks/0/1");
        let restored = plan_carriers(blocks, &pools(), &retired).unwrap();
        assert_eq!(restored.assignments[1..], first.assignments);
    }

    #[test]
    fn previous_conflicts_are_rejected_even_for_retired_blocks() {
        let mut previous = plan_carriers(
            [(id(1), NoteBlock), (id(2), NoteBlock)],
            &pools(),
            &AllocationManifest::default(),
        )
        .unwrap();
        previous.assignments[1].retired = true;
        previous.assignments[1].slot = 5;
        let errors = plan_carriers([], &pools(), &previous).unwrap_err();
        assert_eq!(errors[0].code, DiagnosticCode::CarrierConflict);
        assert_eq!(errors[0].path, "/previous/assignments/1/slot");
        previous.assignments[1].slot = 6;
        let errors = plan_carriers([], &pools(), &previous).unwrap_err();
        assert_eq!(errors[0].code, DiagnosticCode::CarrierConflict);
        previous.assignments[1].slot = 9;
        previous.assignments[1].id = id(1);
        let errors = plan_carriers([], &pools(), &previous).unwrap_err();
        assert_eq!(errors[0].code, DiagnosticCode::DuplicateId);
        assert_eq!(errors[0].path, "/previous/assignments/1/id");
    }

    #[test]
    fn duplicate_requests_family_changes_and_missing_pools_fail() {
        let blocks = [(id(1), Mushroom), (id(1), Tripwire)];
        let empty = AllocationManifest::default();
        let errors = plan_carriers(blocks, &pools(), &empty).unwrap_err();
        assert_eq!(errors[0].code, DiagnosticCode::DuplicateId);
        assert_eq!(errors[0].path, "/blocks/1/0");
        let previous = plan_carriers([blocks[0]], &pools(), &empty).unwrap();
        let errors = plan_carriers([blocks[1]], &pools(), &previous).unwrap_err();
        assert_eq!(errors[0].code, DiagnosticCode::CarrierConflict);
        assert_eq!(errors[0].path, "/blocks/0/1");
        let requests = [(id(2), NoteBlock), (id(1), Mushroom)];
        let errors = plan_carriers(requests, &CarrierPools::default(), &empty).unwrap_err();
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0].path, "/blocks/1/1");
        assert_eq!(errors[1].path, "/blocks/0/1");
    }
}
