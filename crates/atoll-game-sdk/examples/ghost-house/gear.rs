//! The seat owns the keys and the choice. A kit replaces the entire inventory
//! so a spent key, an old weapon or a choice cannot survive a change of role.

use super::{Phase, Seat, abilities::Kind, assets, check};
use atoll_game_sdk::{
    Ctx, Status,
    kits::{Kit, KitEntry},
};

pub(super) const KEY_SLOT: u8 = 8;

#[derive(Default)]
pub(super) struct Gear {
    pub(super) prepared: bool,
    items: Vec<(&'static str, String)>,
}

impl Gear {
    pub(super) fn read(ctx: &Ctx) -> Result<Self, String> {
        // Declared kits supply the two fixed weapon slots. Reject extras
        // before they can give a player another weapon or replace a key.
        for (role, weapon, slot) in [
            ("ghost", assets::SICKLE, 0),
            ("haunted", assets::CANDLESTICK, 1),
        ] {
            if let Some(spec) = ctx.setting(&format!("kit.{role}")) {
                let kit = Kit::parse(role, spec).map_err(|_| format!("Check the {role} kit."))?;
                if !matches!(&kit.entries[..], [e] if e.slot == Some(slot) && e.item == weapon && e.count == 1)
                {
                    return Err(format!(
                        "Give the {role} kit just one {weapon} in slot {}.",
                        slot + 1
                    ));
                }
            }
        }
        Ok(Self::default())
    }

    // The catalog arrives with the first world sample. Fall back as a set
    // if this is a vanilla game or a release missing part of the kit.
    pub(super) fn prepare(&mut self, ctx: &Ctx) {
        self.prepared = true;
        self.items.clear();
        for (material, key) in assets::ITEMS.into_iter().chain(assets::POWERS) {
            let Ok(Some(id)) = ctx.released_item(key) else {
                self.items.clear();
                break;
            };
            self.items.push((material, id));
        }
    }

    pub(super) fn released(&self) -> bool {
        !self.items.is_empty()
    }

    pub(super) fn item<'a>(&'a self, material: &'a str) -> &'a str {
        self.items
            .iter()
            .find(|(name, _)| *name == material)
            .map_or(material, |(_, id)| id.as_str())
    }

    pub(super) fn equip(&self, ctx: &Ctx, seat: &Seat, phase: Phase) -> bool {
        let mut entries = Vec::new();
        let mut add = |name: &str, item: &str, slot: u8, count| {
            entries.push(KitEntry {
                id: name.into(),
                item: self.item(item).into(),
                slot: Some(u32::from(slot)),
                count,
            })
        };
        let id = if seat.active() {
            if seat.ghost {
                add("head", assets::SKULL, 39, 1);
                // Leave slots 1–4 free for the choice while the ghost is held.
                add(
                    "sickle",
                    assets::SICKLE,
                    if seat.kind.is_some() { 0 } else { 4 },
                    1,
                );
            } else if phase == Phase::Lights {
                add("candlestick", assets::CANDLESTICK, 1, 1);
            } else if seat.keys > 0 {
                add("key", assets::KEY, KEY_SLOT, seat.keys as u32);
            }
            if let Some(kind) = seat.kind {
                add("power", kind.item(), u8::from(seat.ghost), 1);
                if seat.ghost { "ghost" } else { "haunted" }
            } else {
                for (slot, kind) in (0..).zip(Kind::choices(seat.ghost)) {
                    add(kind.name(), kind.item(), slot, 1);
                }
                "choose"
            }
        } else {
            "watch"
        };
        let kit = Kit {
            id: id.into(),
            entries,
        };
        if let Err(error) = ctx.equip(seat.id, &kit, &[]) {
            ctx.log(&format!("Could not equip {id}. {error:?}"));
            return false;
        }
        true
    }

    pub(super) fn enter(&self, ctx: &Ctx, seat: &mut Seat, phase: Phase) {
        let weapon = if seat.ghost {
            assets::SICKLE
        } else {
            assets::CANDLESTICK
        };
        let slots: &[u8] = match (seat.ghost, seat.kind.is_none()) {
            (true, true) => &[0, 1, 2, 3, 4, 39],
            (true, false) => &[0, 1, 39],
            (false, true) => &[0, 1, 2, 3, KEY_SLOT],
            (false, false) => &[0, 1, KEY_SLOT],
        };
        seat.equipped = ctx.require_weapon(seat.id, Some(self.item(weapon))).is_ok()
            && slots
                .iter()
                .all(|&slot| ctx.lock_slot(seat.id, slot, true).is_ok())
            && self.equip(ctx, seat, phase);
        if seat.equipped && seat.ghost {
            // Leave just the head model and hand visible. Mist hides both.
            check(ctx, ctx.effect(seat.id, Status::Invisibility, 72_000, 1));
            if matches!(phase, Phase::Hiding | Phase::Night) {
                // The side matrix stops player attacks before knockback.
                // Resistance also prevents ordinary environmental damage.
                check(ctx, ctx.effect(seat.id, Status::Resistance, 72_000, 5));
            }
        }
        self.cooldown(ctx, seat);
    }

    pub(super) fn cooldown(&self, ctx: &Ctx, seat: &Seat) {
        // A release can use the same carrier for the key and a power.
        // The engine would block both. The action bar always shows the rest.
        if !self.released()
            && let Some(kind) = seat.kind
            && seat.power.ready > ctx.tick()
        {
            check(
                ctx,
                ctx.item_cooldown(seat.id, kind.item(), (seat.power.ready - ctx.tick()) as u32),
            );
        }
    }
}
