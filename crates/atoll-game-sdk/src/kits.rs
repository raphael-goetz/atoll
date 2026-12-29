//! Kits: item sets from the game definition and saved player layouts.
//!
//! A kit is defined in a setting, so it can change in the CMS without a new
//! build. Each entry has a permanent ID; a player's saved layout maps entry
//! IDs to slots and survives reordering and renaming of the kit.
//!
//! ```text
//! sword=minecraft:iron_sword@0, bow=minecraft:bow@1, arrows=minecraft:arrow*16@8
//! ```
//!
//! Each entry is `id=item[*count][@slot]`; the count defaults to 1 and the slot
//! to the first free one.

use crate::{
    HostError, PlayerId,
    bindings::atoll::game::kits::{self as host_kits, KitSlot},
};

/// Last inventory slot (offhand).
pub const LAST_SLOT: u32 = 40;
/// Slots filled automatically when an entry has no free preferred slot:
/// hotbar then main inventory.
const FREE_SLOTS: std::ops::RangeInclusive<u32> = 0..=35;

/// Why a kit could not be parsed or laid out.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KitError {
    /// An entry of the definition is malformed.
    Syntax(String),
    /// Two entries share a permanent ID.
    DuplicateEntry(String),
    /// No free slot was left for this entry.
    NoRoom(String),
    /// The host refused to equip the kit.
    Host(HostError),
}

/// One entry of a kit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KitEntry {
    /// Permanent entry ID, stable across kit edits.
    pub id: String,
    /// Vanilla registry name or permanent content ID.
    pub item: String,
    /// Stack size.
    pub count: u32,
    /// Default slot, if the definition names one.
    pub slot: Option<u32>,
}

/// A kit from the game definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Kit {
    /// Kit ID.
    pub id: String,
    /// Entries in definition order.
    pub entries: Vec<KitEntry>,
}

impl Kit {
    /// Parse a kit definition (see the module documentation).
    pub fn parse(id: &str, spec: &str) -> Result<Self, KitError> {
        let mut entries: Vec<KitEntry> = Vec::new();
        for raw in spec.split(',').map(str::trim).filter(|raw| !raw.is_empty()) {
            let syntax = || KitError::Syntax(raw.to_owned());
            let (entry, rest) = raw.split_once('=').ok_or_else(syntax)?;
            let (rest, slot) = match rest.split_once('@') {
                Some((rest, slot)) => (rest, Some(slot.trim().parse().map_err(|_| syntax())?)),
                None => (rest, None),
            };
            let (item, count) = match rest.split_once('*') {
                Some((item, count)) => (item, count.trim().parse().map_err(|_| syntax())?),
                None => (rest, 1),
            };
            let (entry, item) = (entry.trim(), item.trim());
            let content = item.strip_prefix("cnt_").is_some_and(|id| {
                id.len() == 26
                    && id.as_bytes()[0] <= b'7'
                    && id
                        .bytes()
                        .all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b))
            });
            if entry.is_empty()
                || !(item.contains(':') || content)
                || !(1..=99).contains(&count)
                || slot.is_some_and(|slot| slot > LAST_SLOT)
            {
                return Err(syntax());
            }
            if entries.iter().any(|known| known.id == entry) {
                return Err(KitError::DuplicateEntry(entry.to_owned()));
            }
            entries.push(KitEntry {
                id: entry.to_owned(),
                item: item.to_owned(),
                count,
                slot,
            });
        }
        Ok(Self {
            id: id.to_owned(),
            entries,
        })
    }

    /// Resolve the slots for a saved layout (entry ID to slot). Saved slots
    /// win, earlier entries first; unknown entries and out-of-range slots are
    /// ignored. An entry whose saved slot is taken falls back to its default
    /// slot, then to the first free hotbar or main slot.
    pub fn layout(&self, saved: &[(&str, u32)]) -> Result<Vec<KitSlot>, KitError> {
        let mut taken = [false; LAST_SLOT as usize + 1];
        let mut placed: Vec<Option<u32>> = vec![None; self.entries.len()];
        fn claim(slot: u32, taken: &mut [bool]) -> bool {
            let free = slot <= LAST_SLOT && !taken[slot as usize];
            if free {
                taken[slot as usize] = true;
            }
            free
        }
        for (index, entry) in self.entries.iter().enumerate() {
            if entry.slot.is_some_and(|slot| slot > 35) {
                continue;
            }
            if let Some((_, slot)) = saved.iter().find(|(id, _)| *id == entry.id)
                && *slot <= 35
                && claim(*slot, &mut taken)
            {
                placed[index] = Some(*slot);
            }
        }
        for (index, entry) in self.entries.iter().enumerate() {
            if placed[index].is_none()
                && let Some(slot) = entry.slot
                && claim(slot, &mut taken)
            {
                placed[index] = Some(slot);
            }
        }
        for (index, entry) in self.entries.iter().enumerate() {
            if placed[index].is_none() {
                let slot = FREE_SLOTS
                    .clone()
                    .find(|slot| claim(*slot, &mut taken))
                    .ok_or_else(|| KitError::NoRoom(entry.id.clone()))?;
                placed[index] = Some(slot);
            }
        }
        let mut slots: Vec<KitSlot> = self
            .entries
            .iter()
            .zip(placed)
            .filter_map(|(entry, slot)| {
                slot.map(|slot| KitSlot {
                    slot,
                    item: entry.item.clone(),
                    count: entry.count,
                })
            })
            .collect();
        slots.sort_by_key(|slot| slot.slot);
        Ok(slots)
    }

    /// Lay out the kit for a player's saved layout and equip it through the
    /// host (capability `kits`). Replaces the player's previous loadout.
    pub fn equip(&self, player: PlayerId, saved: &[(&str, u32)]) -> Result<(), KitError> {
        let slots = self.layout(saved)?;
        host_kits::equip(player, &self.id, &slots).map_err(KitError::Host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kit() -> Result<Kit, KitError> {
        Kit::parse(
            "duel",
            "sword=minecraft:iron_sword@0, bow=minecraft:bow@1, arrows=minecraft:arrow*16@8, bread=minecraft:bread*4",
        )
    }

    fn slots(layout: &[KitSlot]) -> Vec<(u32, &str, u32)> {
        layout
            .iter()
            .map(|slot| (slot.slot, slot.item.as_str(), slot.count))
            .collect()
    }

    #[test]
    fn a_definition_parses_into_entries() -> Result<(), KitError> {
        let kit = kit()?;
        assert_eq!(kit.entries.len(), 4);
        assert_eq!(kit.entries[2].count, 16);
        assert_eq!(kit.entries[3].slot, None);
        assert!(matches!(
            Kit::parse("bad", "sword=iron_sword"),
            Err(KitError::Syntax(_))
        ));
        assert!(matches!(
            Kit::parse("bad", "a=minecraft:stone, a=minecraft:dirt"),
            Err(KitError::DuplicateEntry(_))
        ));
        Ok(())
    }

    #[test]
    fn saved_layouts_win_and_collisions_fall_back() -> Result<(), KitError> {
        let kit = kit()?;
        assert_eq!(
            slots(&kit.layout(&[])?),
            [
                (0, "minecraft:iron_sword", 1),
                (1, "minecraft:bow", 1),
                (2, "minecraft:bread", 4),
                (8, "minecraft:arrow", 16),
            ]
        );
        // Bow and sword swapped; arrows saved onto the sword's slot lose to
        // the earlier entry and fall back to their default; unknown ignored.
        let saved = [("bow", 0), ("sword", 1), ("arrows", 1), ("shield", 40)];
        assert_eq!(
            slots(&kit.layout(&saved)?),
            [
                (0, "minecraft:bow", 1),
                (1, "minecraft:iron_sword", 1),
                (2, "minecraft:bread", 4),
                (8, "minecraft:arrow", 16),
            ]
        );
        Ok(())
    }

    #[test]
    fn saved_layout_moves_released_items_but_leaves_armor_in_place() -> Result<(), KitError> {
        let id = "cnt_01J00000000000000000000002";
        let kit = Kit::parse("hall", &format!("key={id}@2,mask={id}@39"))?;
        let saved = [("mask", 1), ("key", 7)];
        assert_eq!(slots(&kit.layout(&saved)?), [(7, id, 1), (39, id, 1)]);
        assert!(Kit::parse("hall", "key=cnt_unknown").is_err());
        Ok(())
    }

    #[test]
    fn a_kit_that_cannot_fit_is_rejected() -> Result<(), KitError> {
        let spec: Vec<String> = (0..37).map(|i| format!("e{i}=minecraft:stone")).collect();
        let kit = Kit::parse("big", &spec.join(","))?;
        assert_eq!(kit.layout(&[]), Err(KitError::NoRoom("e36".into())));
        Ok(())
    }
}
