//! Build the fixed kits once. Equipping always replaces the inventory, so
//! a spent key cannot be passed to another player or survive a death.

use super::{Phase, Seat, abilities::Kind, assets, check, rules::Wish, screen};
use atoll_game_sdk::{
    Ctx, ItemUse, PlayerId, Status,
    kits::{Kit, KitEntry},
};

pub(super) const KEY_SLOT: u8 = 8;

pub(super) struct Gear {
    pub(super) prepared: bool,
    mask: Option<String>,
    props: Vec<(&'static str, String)>,
    ghost: Kit,
    escape: Kit,
    choose: Kit,
    lost: Kit,
}

fn entry(id: &str, item: &str, slot: u32, count: u32) -> KitEntry {
    KitEntry {
        id: id.into(),
        item: item.into(),
        slot: Some(slot),
        count,
    }
}

fn kit(id: &str, entries: Vec<KitEntry>) -> Kit {
    Kit {
        id: id.into(),
        entries,
    }
}

// Resolve these two together, independently of the role kits. An older
// release may have all the gifts and the shroud but neither wish.
pub(super) struct WishKit(Kit);

impl WishKit {
    pub(super) fn read(ctx: &Ctx) -> Self {
        let [(haunt, face), (haunted, key)] = assets::WISH_ITEMS;
        let released = (ctx.released_item(face), ctx.released_item(key));
        let (haunt, haunted) = match &released {
            (Ok(Some(face)), Ok(Some(key))) => (face.as_str(), key.as_str()),
            _ => (haunt, haunted),
        };
        Self(kit(
            "wish",
            vec![
                entry("haunt", haunt, 0, 1),
                entry("be_haunted", haunted, 1, 1),
            ],
        ))
    }

    pub(super) fn offer(&self, ctx: &Ctx, id: PlayerId) -> bool {
        ctx.lock_slot(id, 0, true).is_ok()
            && ctx.lock_slot(id, 1, true).is_ok()
            && ctx.equip(id, &self.0, &[]).is_ok()
    }

    pub(super) fn pick(&self, used: &ItemUse) -> Option<Wish> {
        let item = self.0.entries.get(usize::from(used.slot))?;
        (used.item == item.item).then_some(if used.slot == 0 {
            Wish::Haunt
        } else {
            Wish::BeHaunted
        })
    }

    pub(super) fn clear(ctx: &Ctx, id: PlayerId) {
        if let Err(error) = ctx.equip(id, &kit("waiting", Vec::new()), &[]) {
            ctx.log(&format!("Could not clear the wish items. {error:?}"));
        }
        for slot in [0, 1] {
            check(ctx, ctx.lock_slot(id, slot, false));
        }
    }
}

impl Gear {
    pub(super) fn read(ctx: &Ctx) -> Result<Self, String> {
        let weapon = match ctx.setting("weapon") {
            Some("axe") => assets::WEAPON[1],
            Some("scythe") => assets::WEAPON[2],
            _ => assets::WEAPON[0],
        };
        let mut ghost = vec![entry("weapon", weapon, 0, 1)];
        for (i, item) in assets::GHOST_ITEMS.iter().enumerate() {
            ghost.push(entry(&format!("power{i}"), item, i as u32 + 1, 1));
        }
        let arrows = ctx.setting_or("arrows", 2_u32).min(5);
        let mut escape = vec![
            entry("sword", assets::SWORD, 1, 1),
            entry("bow", assets::BOW, 2, 1),
        ];
        if arrows > 0 {
            escape.push(entry("arrows", assets::ARROW, 3, arrows));
        }
        let released = |id: &str, defaults: Vec<KitEntry>| {
            let Some(spec) = ctx.setting(&format!("kit.{id}")) else {
                return Ok(kit(id, defaults));
            };
            let kit = Kit::parse(id, spec).map_err(|e| format!("Check the {id} kit. {e:?}"))?;
            let layout = kit
                .layout(&[])
                .map_err(|e| format!("Check the {id} slots. {e:?}"))?;
            if defaults.iter().any(|e| {
                !layout
                    .iter()
                    .any(|s| Some(s.slot) == e.slot && s.item == e.item && s.count == e.count)
            }) || (id == "escape"
                && layout
                    .iter()
                    .any(|s| s.slot == 0 || (s.slot == 3 && arrows == 0)))
            {
                return Err(format!("The {id} kit does not match the game settings."));
            }
            Ok(kit)
        };
        let choose = Kind::ALL
            .iter()
            .enumerate()
            .map(|(i, k)| entry(k.name(), k.item(), i as u32, 1))
            .collect();
        Ok(Self {
            prepared: false,
            mask: None,
            props: Vec::new(),
            ghost: released("ghost", ghost)?,
            escape: released("escape", escape)?,
            choose: kit("choose", choose),
            lost: kit("lost", vec![entry("knock", assets::KNOCK, 0, 1)]),
        })
    }

    // The world view arrives with the first player sample. Resolve once
    // before distributing any gear, and never mix partial and vanilla sets.
    pub(super) fn prepare(&mut self, ctx: &Ctx) {
        self.prepared = true;
        self.mask = None;
        self.props.clear();
        let Ok(Some(head)) = ctx.released_item(assets::HEAD) else {
            return;
        };
        if self
            .ghost
            .entries
            .iter()
            .any(|entry| entry.slot == Some(39))
        {
            return;
        }
        for (material, key) in assets::ITEMS {
            let Ok(Some(id)) = ctx.released_item(key) else {
                self.props.clear();
                return;
            };
            self.props.push((material, id));
        }
        self.mask = Some(head);
    }

    pub(super) fn released(&self) -> bool {
        self.mask.is_some()
    }

    pub(super) fn item<'a>(&'a self, material: &'a str) -> &'a str {
        self.props
            .iter()
            .find(|(name, _)| *name == material)
            .map_or(material, |(_, id)| id.as_str())
    }

    fn put(ctx: &Ctx, seat: &Seat, kit: &Kit) -> bool {
        if let Err(error) = ctx.equip(seat.id, kit, &[]) {
            ctx.log(&format!("Could not equip {}. {error:?}", kit.id));
            return false;
        }
        true
    }

    pub(super) fn equip(&self, ctx: &Ctx, s: &Seat, phase: Phase) -> bool {
        if !s.active() {
            return Self::put(ctx, s, &self.lost);
        }
        if s.ghost {
            if let Some(head) = &self.mask {
                let mut kit = self.ghost.clone();
                for stack in &mut kit.entries {
                    stack.item = self.item(&stack.item).to_owned();
                }
                kit.entries.push(entry("mask", head, 39, 1));
                return Self::put(ctx, s, &kit);
            }
            return Self::put(ctx, s, &self.ghost);
        }
        let mut loadout = if phase == Phase::Escape {
            let mut kit = self.escape.clone();
            if s.bow_uses > 0 {
                kit.entries.retain_mut(|entry| {
                    if entry.item == assets::ARROW {
                        entry.count = entry.count.saturating_sub(s.bow_uses);
                    }
                    entry.count > 0
                });
            }
            kit
        } else if s.kind.is_none() {
            let mut kit = self.choose.clone();
            for stack in &mut kit.entries {
                stack.item = self.item(&stack.item).to_owned();
            }
            kit
        } else {
            kit("haunted", Vec::with_capacity(2))
        };
        if let Some(kind) = s.kind {
            loadout
                .entries
                .push(entry("ability", self.item(kind.item()), 0, 1));
        }
        if phase != Phase::Escape && s.has_key() {
            loadout.entries.push(entry(
                "key",
                self.item(assets::KEY[s.colour]),
                u32::from(KEY_SLOT),
                1,
            ));
        }
        Self::put(ctx, s, &loadout)
    }

    // The setup callback spreads inventories, locks and instructions across
    // the first few ticks. A returning player gets everything at once.
    pub(super) fn enter(&self, ctx: &Ctx, s: &mut Seat, phase: Phase) {
        let slots: &[u8] = if s.ghost && self.released() {
            &[0, 1, 2, 3, 4, 39]
        } else if s.ghost {
            &[0, 1, 2, 3, 4]
        } else if s.kind.is_some() {
            // A whole roster can return at once. Reserve room for restoring
            // cooldowns by omitting the two choice-only slots after selection.
            &[0, 1, 2, 3, KEY_SLOT]
        } else {
            &[0, 1, 2, 3, 4, 5, KEY_SLOT]
        };
        for &slot in slots {
            check(ctx, ctx.lock_slot(s.id, slot, true));
        }
        s.equipped = self.equip(ctx, s, phase);
        if s.equipped && s.ghost && self.released() {
            check(ctx, ctx.effect(s.id, Status::Invisibility, 72_000, 1));
        }
        if s.equipped && !s.introduced {
            s.introduced = true;
            screen::role(ctx, s, phase);
        }
    }
}
