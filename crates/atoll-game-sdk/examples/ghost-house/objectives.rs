//! A click belongs to the player named by the host. A plate can accept
//! several keys of the same colour, but every key counts only once.

use super::{
    Life, Manor, Phase, Round, Seat, Settings, abilities, assets, check, combat,
    combat::Score,
    gear::{Gear, KEY_SLOT},
    manor::distance2,
    rules::COLOURS,
};
use atoll_game_sdk::{Ctx, Dust, ItemUse, Vec3};

pub(super) fn take(ctx: &Ctx, s: &mut Seat, gear: &Gear) {
    if !s.near_key() {
        return;
    }
    s.found = true;
    if !gear.equip(ctx, s, Phase::Hunt) {
        s.found = false;
        return;
    }
    s.picked_at = Some(ctx.tick());
    check(
        ctx,
        ctx.sound(
            Some(s.id),
            atoll_game_sdk::Sound::new(assets::sound(assets::PICKUP, gear.released())),
        ),
    );
    combat::stat(ctx, s.id, "keys", 1);
    combat::score(ctx, s.id, Score::Keys, s.completed as i32 + 1);
    check(
        ctx,
        ctx.send(
            s.id,
            "Key found · Use slot 9 and keep looking at your lock.",
        ),
    );
}

pub(super) fn use_item(
    ctx: &Ctx,
    round: &mut Round,
    settings: &Settings,
    gear: &Gear,
    used: &ItemUse,
) {
    let Some(i) = round.seat(used.player) else {
        return;
    };
    let s = &mut round.seats[i];
    if !s.active() || !s.equipped || round.phase == Phase::End || ctx.tick() < s.resume_at {
        return;
    }
    if round.phase == Phase::Hiding {
        if !s.ghost
            && s.kind.is_none()
            && ctx.tick() < round.choice_end
            && let Some(kind) = abilities::Kind::pick(used, gear)
        {
            s.kind = Some(kind);
            s.equipped = gear.equip(ctx, s, round.phase);
            check(ctx, ctx.send(s.id, kind.name()));
        }
        return;
    }
    // The host samples movement, then dispatches clicks before the next
    // tick callback. Validate pickup, aim and ability origin at that sample.
    if !s.sample_position(ctx) {
        return;
    }
    if round.lights && !s.ghost && used.slot == 2 && used.item == assets::BOW {
        // The host reports the start of a draw, but not its release.
        // Count draws conservatively so returning cannot refill arrows.
        s.bow_uses = s.bow_uses.saturating_add(1);
        return;
    }
    if round.lights && s.kind == Some(abilities::Kind::Locksmith) {
        return;
    }
    if round.phase == Phase::Hunt && !s.ghost {
        if used.slot == KEY_SLOT && used.item == gear.item(assets::KEY[s.colour]) && s.has_key() {
            if let Ok(look) = ctx.look(s.id) {
                s.start_opening(ctx.tick(), settings.open, look);
            }
            return;
        }
        s.opening = None;
        // A single click on a block can also deliver an item event.
        if s.picked_at == Some(ctx.tick()) {
            return;
        }
        if s.near_key()
            && used.slot == 0
            && s.kind
                .is_some_and(|kind| gear.item(kind.item()) == used.item)
        {
            take(ctx, s, gear);
            return;
        }
    }
    abilities::use_item(ctx, &mut round.seats, used, gear);
}

pub(super) fn progress(ctx: &Ctx, round: &mut Round, manor: &Manor) -> u16 {
    let mut changed = 0_u16;
    for (i, s) in round
        .seats
        .iter_mut()
        .enumerate()
        .filter(|(_, s)| s.active() && !s.ghost)
    {
        match round.phase {
            Phase::Hunt if s.opening.is_some() && s.work_lock(ctx.tick(), ctx.look(s.id).ok()) => {
                combat::score(ctx, s.id, Score::Locks, s.completed as i32);
                round.route.advance(s);
                changed |= 1 << i;
            }
            Phase::Escape if manor.at_exit(s.pos) => {
                s.life = Life::Escaped;
                combat::stat(ctx, s.id, "escapes", 1);
                combat::score(ctx, s.id, Score::Escapes, 1);
                // Record every escape now, then batch spectator changes.
                s.pending_body = true;
                changed |= 1 << i;
            }
            _ => {}
        }
    }
    changed
}

// Stagger by seat, not by player handle. Fresh handles after a reconnect
// cannot put all fifteen glints in the same frame.
pub(super) fn glint(ctx: &Ctx, s: &Seat) {
    if s.ghost || s.opened {
        return;
    }
    let mut at = if s.found { s.lock_at } else { s.key_at };
    if distance2(s.pos, at) > 36.0 {
        return;
    }
    if s.found {
        // The plate is solid copper. Dust at its centre is occluded.
        // Place the glint just outside the face nearest the viewer.
        let dx = s.pos.x - at.x;
        let dz = s.pos.z - at.z;
        if dx.abs() > dz.abs() {
            at.x += dx.signum() * 0.68;
        } else {
            at.z += dz.signum() * 0.68;
        }
    } else {
        at.y += 0.65;
    }
    let mut dust = Dust::point(at, 4, COLOURS[s.colour].1);
    dust.spread = 0.13;
    check(ctx, ctx.particles(Some(s.id), dust));
}

pub(super) fn block(ctx: &Ctx, s: &mut Seat, gear: &Gear, at: atoll_game_sdk::BlockPos) {
    if !s.active() || s.ghost || !s.equipped || ctx.tick() < s.resume_at || !s.sample_position(ctx)
    {
        return;
    }
    let top = Vec3 {
        x: f64::from(at.x) + 0.5,
        y: f64::from(at.y) + 1.0,
        z: f64::from(at.z) + 0.5,
    };
    if distance2(s.key_at, top) <= 1.0 {
        take(ctx, s, gear);
    }
}
