//! Shared kit definitions, saved inventory layouts and bounded reward grants.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use atoll_content::{EquipmentSlot, Item, Key};
use atoll_types::ContentId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    BLOCK, ITEM, Problem,
    validation::{Targets, decode},
};
use crate::Dependency;

/// A collection of equipped and carried stacks.
pub const KIT: &str = "atoll.kit";
/// A bounded list of grants for the game host to settle.
pub const REWARD: &str = "atoll.reward";

atoll_types::define_id!(KitEntryId, "kitentry");

/// The same kit may contain several copies of one item. Give each copy its
/// own permanent [KitEntryId] even when the name, item and quantity match.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Kit {
    /// Number of ordinary player inventory slots available to this game.
    #[schemars(range(min = 1, max = 36))]
    pub inventory_slots: u8,
    /// At most 36 carried stacks and five fixed equipment slots.
    #[schemars(length(min = 1, max = 41))]
    pub entries: Vec<KitEntry>,
    /// Shortest time in seconds before a menu gives the same player this kit
    /// again, up to one hour. Absent means no waiting time. This is a brake
    /// against repeated clicks only: it starts again with the server process
    /// and does not follow the player to another server. To give something
    /// once, wait for the `give_reward` action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 3600))]
    pub cooldown_seconds: Option<u32>,
}

/// One server-owned stack. Only its inventory position is customizable.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KitEntry {
    /// Retain through edits and reordering. Never reuse a retired ID.
    pub id: KitEntryId,
    /// Default inventory position or fixed equipment slot.
    pub slot: KitSlot,
    /// Permanent custom item ID.
    pub item: ContentId,
    /// Number of items in this stack.
    #[schemars(range(min = 1, max = 99))]
    pub quantity: u8,
    /// Optional logical block placed by this stack under the game's rules.
    pub places: Option<ContentId>,
}

/// Numbered inventory slots and named equipment slots never overlap.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum KitSlot {
    /// Zero-based index below [Kit::inventory_slots].
    Inventory(#[schemars(range(max = 35))] u8),
    /// Fixed slot on a player, independent of layout preferences.
    Equipment(
        #[schemars(extend("enum" = ["head", "chest", "legs", "feet", "off_hand"]))] EquipmentSlot,
    ),
}

impl Kit {
    /// Validate the kit and return all of its typed release edges.
    pub fn validate(&self) -> Result<Vec<Dependency>, Problem> {
        if !(1..=36).contains(&self.inventory_slots) {
            return Err(Problem::new(
                "/inventory_slots",
                "provide 1 to 36 inventory slots",
            ));
        }
        if !(1..=41).contains(&self.entries.len()) {
            return Err(Problem::new("/entries", "provide 1 to 41 stacks"));
        }
        if self
            .cooldown_seconds
            .is_some_and(|seconds| !(1..=3600).contains(&seconds))
        {
            return Err(Problem::new(
                "/cooldown_seconds",
                "use 1 to 3600 seconds or leave it out",
            ));
        }
        let mut edges = Vec::new();
        let mut ids = BTreeSet::new();
        let mut slots = Vec::new();
        for (i, entry) in self.entries.iter().enumerate() {
            let path = format!("/entries/{i}");
            if !ids.insert(entry.id) {
                return Err(Problem::new(
                    format!("{path}/id"),
                    "assign a distinct permanent entry ID",
                ));
            }
            let valid = match entry.slot {
                KitSlot::Inventory(slot) => slot < self.inventory_slots,
                KitSlot::Equipment(slot) => {
                    if entry.quantity != 1 {
                        return Err(Problem::new(
                            format!("{path}/quantity"),
                            "equip exactly one item",
                        ));
                    }
                    matches!(
                        slot,
                        EquipmentSlot::Head
                            | EquipmentSlot::Chest
                            | EquipmentSlot::Legs
                            | EquipmentSlot::Feet
                            | EquipmentSlot::OffHand
                    )
                }
            };
            if !valid || slots.contains(&entry.slot) {
                return Err(Problem::new(
                    format!("{path}/slot"),
                    "choose a free inventory or player equipment slot",
                ));
            }
            slots.push(entry.slot);
            stack_edges(&mut edges, &path, entry.item, entry.quantity, entry.places)?;
        }
        Ok(edges)
    }

    /// Use the saved positions that still fit, then authored defaults, then
    /// free slots in ascending order. Lower permanent IDs win ties regardless
    /// of the order in which the kit was authored. The result is in ID order.
    /// Removed IDs, stale preferences and requests to move equipment are ignored.
    pub fn resolve_layout(
        &self,
        saved: &BTreeMap<KitEntryId, u8>,
    ) -> Result<Vec<KitEntry>, Problem> {
        self.validate()?;
        let mut layout = self.entries.clone();
        layout.sort_by_key(|entry| entry.id);
        let mut free: BTreeSet<_> = (0..self.inventory_slots).collect();
        let mut pending = Vec::new();
        for entry in &mut layout {
            if let KitSlot::Inventory(default) = entry.slot {
                if let Some(&slot) = saved.get(&entry.id)
                    && free.remove(&slot)
                {
                    entry.slot = KitSlot::Inventory(slot);
                } else {
                    pending.push((entry, default));
                }
            }
        }
        // Reserve *all* available defaults before any fallback takes one.
        pending.retain(|(_, slot)| !free.remove(slot));
        for (entry, _) in pending {
            let slot = free
                .pop_first()
                .ok_or_else(|| Problem::new("/entries", "inventory is full"))?;
            entry.slot = KitSlot::Inventory(slot);
        }
        Ok(layout)
    }

    pub(super) fn check_resolved(&self, targets: &Targets) -> Result<(), Problem> {
        for (i, entry) in self.entries.iter().enumerate() {
            let path = format!("/entries/{i}");
            let item = check_stack(targets, &path, entry.item, entry.quantity)?;
            if let KitSlot::Equipment(slot) = entry.slot
                && item.components.equippable.as_ref().map(|equip| equip.slot) != Some(slot)
            {
                return Err(Problem::new(
                    format!("{path}/slot"),
                    "select the equipment slot declared by the pinned item",
                ));
            }
        }
        Ok(())
    }
}

/// A reviewed description of rewards. The host checks eligibility, authority
/// and idempotence separately when settling a match.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reward {
    /// Ordered, bounded grants for one settlement.
    #[schemars(length(min = 1, max = 64))]
    pub grants: Vec<RewardGrant>,
}

/// Game-local grants do not confer staff capabilities.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RewardGrant {
    /// One registered stack.
    Item {
        /// Permanent custom item ID.
        item: ContentId,
        /// Must fit the pinned item's effective stack limit.
        #[schemars(range(min = 1, max = 99))]
        quantity: u8,
        /// Optional block placed by this stack under the game's rules.
        places: Option<ContentId>,
    },
    /// A named currency for later ledger integration.
    Currency {
        /// Game-local currency key.
        #[schemars(extend("maxLength" = 128))]
        currency: Key,
        /// Positive integer in the currency's smallest unit.
        #[schemars(range(min = 1, max = 1_000_000))]
        amount: u32,
    },
    /// A temporary gameplay entitlement in the reserved `player:` namespace.
    Permission {
        /// Player permission key, separate from control-plane grants.
        #[schemars(extend("maxLength" = 128, "pattern" = "^player:"))]
        permission: Key,
        /// Lifetime from settlement, at most 365 days.
        #[schemars(range(min = 1, max = 31_536_000))]
        duration_seconds: u32,
    },
    /// Unlock exactly one cosmetic.
    Cosmetic {
        /// Game-local unlock key.
        #[schemars(extend("maxLength" = 128))]
        cosmetic: Key,
    },
}

impl Reward {
    /// Bound each effect and return all its typed release references.
    pub fn validate(&self) -> Result<Vec<Dependency>, Problem> {
        if !(1..=64).contains(&self.grants.len()) {
            return Err(Problem::new("/grants", "provide 1 to 64 grants"));
        }
        let mut edges = Vec::new();
        for (i, grant) in self.grants.iter().enumerate() {
            let path = format!("/grants/{i}");
            match grant {
                RewardGrant::Item {
                    item,
                    quantity,
                    places,
                } => {
                    stack_edges(&mut edges, &path, *item, *quantity, *places)?;
                }
                RewardGrant::Currency { currency, amount } => {
                    check_key(&path, "currency", currency)?;
                    if !(1..=1_000_000).contains(amount) {
                        return Err(Problem::new(
                            format!("{path}/amount"),
                            "grant 1 to 1000000 currency units",
                        ));
                    }
                }
                RewardGrant::Permission {
                    permission,
                    duration_seconds,
                } => {
                    check_key(&path, "permission", permission)?;
                    if permission.namespace() != "player" {
                        return Err(Problem::new(
                            format!("{path}/permission"),
                            "select a player: entitlement",
                        ));
                    }
                    if !(1..=31_536_000).contains(duration_seconds) {
                        return Err(Problem::new(
                            format!("{path}/duration_seconds"),
                            "choose a lifetime of 1 second to 365 days",
                        ));
                    }
                }
                RewardGrant::Cosmetic { cosmetic } => check_key(&path, "cosmetic", cosmetic)?,
            }
        }
        Ok(edges)
    }

    pub(super) fn check_resolved(&self, targets: &Targets) -> Result<(), Problem> {
        for (i, grant) in self.grants.iter().enumerate() {
            if let RewardGrant::Item { item, quantity, .. } = grant {
                check_stack(targets, &format!("/grants/{i}"), *item, *quantity)?;
            }
        }
        Ok(())
    }
}

fn check_key(path: &str, field: &str, key: &Key) -> Result<(), Problem> {
    if key.as_str().len() > 128 {
        return Err(Problem::new(
            format!("{path}/{field}"),
            "limit the key to 128 bytes",
        ));
    }
    Ok(())
}

fn stack_edges(
    edges: &mut Vec<Dependency>,
    path: &str,
    item: ContentId,
    quantity: u8,
    places: Option<ContentId>,
) -> Result<(), Problem> {
    if !(1..=99).contains(&quantity) {
        return Err(Problem::new(
            format!("{path}/quantity"),
            "use a stack of 1 to 99 items",
        ));
    }
    edges.push(Dependency {
        path: format!("{path}/item"),
        id: item,
        schema: ITEM.into(),
    });
    if let Some(id) = places {
        edges.push(Dependency {
            path: format!("{path}/places"),
            id,
            schema: BLOCK.into(),
        });
    }
    Ok(())
}

fn check_stack(
    targets: &Targets,
    path: &str,
    id: ContentId,
    quantity: u8,
) -> Result<Item, Problem> {
    let bad_item = || Problem::new(format!("{path}/item"), "select a supported item revision");
    let target = targets.get(&id).ok_or_else(bad_item)?;
    let item: Item = decode(&target.payload).map_err(|_| bad_item())?;
    let limit = match (item.components.max_stack_size, item.components.durability) {
        (Some(limit), _) => limit,
        (None, Some(_)) => 1,
        (None, None) => material_limit(&item.material).ok_or_else(bad_item)?,
    };
    if quantity > limit {
        return Err(Problem::new(
            format!("{path}/quantity"),
            format!("the pinned item stacks to at most {limit}"),
        ));
    }
    Ok(item)
}

// The content crate exposes effective limits only on a compiled ItemRegistry,
// after pack allocation. Drafts must use the same pinned Java profile before
// any pack exists.
fn material_limit(material: &Key) -> Option<u8> {
    #[derive(Deserialize)]
    struct Group<'a> {
        max_stack_size: u8,
        #[serde(borrow)]
        names: Vec<&'a str>,
    }
    static GROUPS: LazyLock<Result<Vec<Group<'static>>, serde_json::Error>> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../../atoll-content/src/items/materials.json"
        ))
    });
    if material.namespace() != "minecraft" {
        return None;
    }
    GROUPS
        .as_ref()
        .ok()?
        .iter()
        .find(|group| group.names.binary_search(&material.path()).is_ok())
        .map(|group| group.max_stack_size)
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;
    use crate::builtin::{BindingCatalog, validation::Target};
    use serde_json::{Value, json};

    fn example(schema: &str) -> Value {
        let doc = include_str!("../../../../docs/development/kraken-equipment.md");
        let fence = doc
            .split("```json")
            .nth(if schema == KIT { 1 } else { 2 })
            .unwrap();
        serde_json::from_str(fence.split("```").next().unwrap()).unwrap()
    }

    fn kit() -> Kit {
        serde_json::from_value(example(KIT)).unwrap()
    }

    #[test]
    fn documented_equipment_and_grants_use_registered_schemas_and_exact_paths() {
        let all = BindingCatalog::default().schemas();
        for (family, cases) in [
            (
                KIT,
                [
                    ("/entries/1/id", example(KIT)["entries"][0]["id"].clone()),
                    ("/entries/1/slot", json!(0)),
                    ("/entries/0/slot", json!(9)),
                    ("/entries/2/quantity", json!(2)),
                    ("/entries/2/slot", json!("saddle")),
                ],
            ),
            (
                REWARD,
                [
                    ("/grants/0/quantity", json!(0)),
                    ("/grants/1/amount", json!(1_000_001)),
                    ("/grants/2/permission", json!("staff:admin")),
                    ("/grants/2/duration_seconds", json!(0)),
                    ("/grants/3/cosmetic", json!("arena:../invalid")),
                ],
            ),
        ] {
            let schema = all.iter().find(|schema| schema.id == family).unwrap();
            let id = ContentId::generate();
            let valid = example(family);
            let edges = schema.validate(id, &valid).unwrap();
            assert_eq!(edges.len(), if family == KIT { 3 } else { 1 });
            assert!(
                edges
                    .iter()
                    .all(|edge| edge.schema == ITEM && edge.path.ends_with("/item"))
            );
            for (path, value) in cases {
                let mut bad = valid.clone();
                *bad.pointer_mut(path).unwrap() = value;
                let failure = schema.validate(id, &bad).unwrap_err();
                assert_eq!(failure.details["path"], path, "{failure:?}");
            }
            let entries = if family == KIT { "entries" } else { "grants" };
            let mut block = valid.clone();
            block[entries][0]["places"] = json!(ContentId::generate());
            let edges = schema.validate(id, &block).unwrap();
            assert_eq!(edges[1].path, format!("/{entries}/0/places"));
            assert_eq!(edges[1].schema, BLOCK);
        }
    }

    #[test]
    fn layout_repairs_stale_positions_and_reserves_all_defaults_before_fallback() {
        let mut kit = kit();
        let [weapon, supplies, helmet] = kit.entries[..] else {
            panic!("expected three entries")
        };
        // A losing preference first returns to its own free default.
        let collision = BTreeMap::from([(weapon.id, 4), (supplies.id, 4)]);
        assert_eq!(
            kit.resolve_layout(&collision).unwrap(),
            vec![
                KitEntry {
                    slot: KitSlot::Inventory(4),
                    ..weapon
                },
                supplies,
                helmet
            ]
        );
        let removed = "kitentry_01J00000000000000000000004".parse().unwrap();
        let saved = BTreeMap::from([
            (weapon.id, 2),
            (supplies.id, 2),
            (helmet.id, 3),
            (removed, 0),
        ]);
        // Both existing stacks want slot 2. The new stack has first claim on
        // its own default 0. The losing stack must therefore move to 1.
        let added = KitEntry {
            id: "kitentry_01J00000000000000000000005".parse().unwrap(),
            quantity: 3,
            slot: KitSlot::Inventory(0),
            ..supplies
        };
        kit.entries[0].slot = KitSlot::Inventory(1);
        kit.entries.push(added);
        kit.inventory_slots = 3;
        let expected = vec![
            KitEntry {
                slot: KitSlot::Inventory(2),
                ..weapon
            },
            KitEntry {
                slot: KitSlot::Inventory(1),
                ..supplies
            },
            helmet,
            added,
        ];
        assert_eq!(kit.resolve_layout(&saved).unwrap(), expected);
        kit.entries.reverse();
        assert_eq!(kit.resolve_layout(&saved).unwrap(), expected);
        kit.entries.remove(0);
        let saved = BTreeMap::from([(weapon.id, 99), (supplies.id, 0), (added.id, 2)]);
        let layout = kit.resolve_layout(&saved).unwrap();
        assert_eq!(
            layout,
            vec![
                KitEntry {
                    slot: KitSlot::Inventory(1),
                    ..weapon
                },
                KitEntry {
                    slot: KitSlot::Inventory(0),
                    ..supplies
                },
                helmet,
            ]
        );
        kit.inventory_slots = 2;
        assert_eq!(
            kit.resolve_layout(&saved).unwrap_err().path,
            "/entries/1/slot"
        );
    }

    #[test]
    fn equipment_and_quantities_must_fit_the_actual_pinned_items() {
        let kit = kit();
        let reward: Reward = serde_json::from_value(example(REWARD)).unwrap();
        let mut targets = Targets::new();
        for (entry, material, components) in [
            (kit.entries[0], "minecraft:iron_sword", json!({})),
            (kit.entries[1], "minecraft:bread", json!({})),
            (
                kit.entries[2],
                "minecraft:iron_helmet",
                json!({"equippable":{"slot":"head"}}),
            ),
        ] {
            targets.insert(
                entry.item,
                Target {
                    schema: ITEM.into(),
                    schema_version: 1,
                    revision: 1,
                    payload: json!({
                        "display_name":[{"text":"Arena kit"}],
                        "material":material, "components":components,
                        "model":{"path":"arena:models/kit.json","hash":"a".repeat(64)}
                    }),
                },
            );
        }
        kit.check_resolved(&targets).unwrap();
        reward.check_resolved(&targets).unwrap();
        let schemas = BindingCatalog::default().schemas();
        let schema = schemas.iter().find(|schema| schema.id == KIT).unwrap();
        let check = |payload: &Value, targets: &Targets| {
            crate::builtin::validation::check(schema, payload, targets, &|_| false)
        };
        let mut payload = example(KIT);
        check(&payload, &targets).unwrap();
        let weapon = kit.entries[0].item;
        // A placement ID cannot point to an item, even a live one.
        payload["entries"][1]["places"] = json!(weapon);
        assert_eq!(
            check(&payload, &targets).unwrap_err().path,
            "/entries/1/places"
        );
        payload["entries"][1]["places"] = json!(ContentId::generate());
        assert_eq!(
            check(&payload, &targets).unwrap_err().path,
            "/entries/1/places"
        );
        let mut duplicate = kit.clone();
        duplicate.entries[1].quantity = 1;
        duplicate.entries[1].slot = KitSlot::Equipment(EquipmentSlot::Head);
        assert_eq!(duplicate.validate().unwrap_err().path, "/entries/2/slot");
        let supply = kit.entries[1].item;
        targets.get_mut(&supply).unwrap().payload["components"] = json!({"max_stack_size":1});
        assert_eq!(
            kit.check_resolved(&targets).unwrap_err().path,
            "/entries/1/quantity"
        );
        assert_eq!(
            reward.check_resolved(&targets).unwrap_err().path,
            "/grants/0/quantity"
        );
        targets.get_mut(&supply).unwrap().payload["components"] = json!({});
        targets.get_mut(&kit.entries[2].item).unwrap().payload["components"] =
            json!({"equippable":{"slot":"feet"}});
        assert_eq!(
            kit.check_resolved(&targets).unwrap_err().path,
            "/entries/2/slot"
        );
    }
}
