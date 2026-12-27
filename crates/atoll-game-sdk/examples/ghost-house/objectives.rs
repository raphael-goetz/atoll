//! A click belongs to the player named by the host. A plate can accept
//! several keys of the same colour, but every key counts only once.

use super::{
    Life, Manor, Phase, Round, Seat, Settings, abilities, assets, check, combat,
    combat::Score,
    gear::{Gear, KEY_SLOT},
    manor::distance2,
    rules::{COLOURS, Gate},
};
use atoll_game_sdk::{Ctx, Dust, ItemUse, Vec3};

// Test the exposed surface, never the centre of a solid block. The same
// ray governs hints, pickup, the first click and every tick of a turn.
fn visible(ctx: &Ctx, s: &Seat) -> Option<Vec3> {
    if s.sampled_at != Some(ctx.tick()) {
        return None;
    }
    let eye = Vec3 {
        y: s.pos.y + 1.62,
        ..s.pos
    };
    let mut at = s.target();
    if distance2(s.pos, at) > 36.0 {
        return None;
    }
    if s.found {
        let (dx, dz) = (eye.x - at.x, eye.z - at.z);
        let [x, z] = s.lock_face.unwrap_or_else(|| {
            if dx.abs() > dz.abs() {
                [dx.signum(), 0.]
            } else {
                [0., dz.signum()]
            }
        });
        if dx * x + dz * z < 0.5 {
            return None;
        }
        at.x += x * 0.68;
        at.z += z * 0.68;
    } else {
        at.y += 0.15;
    }
    ctx.line_clear(eye, at).unwrap_or(false).then_some(at)
}

fn lock_view(ctx: &Ctx, s: &Seat) -> Option<Vec3> {
    let look = ctx.look(s.id).ok()?;
    if !s.aiming(look) {
        return None;
    }
    visible(ctx, s).map(|_| look)
}

pub(super) fn take(ctx: &Ctx, s: &mut Seat, gear: &Gear) {
    if !s.near_key() || visible(ctx, s).is_none() {
        return;
    }
    s.found = true;
    if !gear.equip(ctx, s, Phase::Hunt) {
        s.found = false;
        return;
    }
    s.picked_at = Some(ctx.tick());
    s.pickups += 1;
    check(
        ctx,
        ctx.sound(
            Some(s.id),
            atoll_game_sdk::Sound::new(assets::sound(assets::PICKUP, gear.released())),
        ),
    );
    combat::stat(ctx, s.id, "keys", 1);
    combat::score(ctx, s.id, Score::Keys, s.pickups as i32);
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
    if !s.active()
        || s.camp.fading()
        || !s.equipped
        || round.phase == Phase::End
        || ctx.tick() < s.resume_at
    {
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
            if let Some(look) = lock_view(ctx, s) {
                s.start_opening(ctx.tick(), settings.open, look);
            } else {
                s.missed_until = ctx.tick() + 2 * super::SECOND;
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
    // The bell closes the hunt before any turn on this tick can score.
    if round.phase == Phase::Hunt && ctx.tick() >= round.deadline {
        let mut late = false;
        for s in &mut round.seats {
            if s.opening.take().is_some() && s.active() {
                late = true;
                check(ctx, ctx.send(s.id, "Too late. The lock has sealed."));
            }
        }
        if late {
            check(
                ctx,
                ctx.sound(None, atoll_game_sdk::Sound::new(assets::SLAM)),
            );
        }
        return 0;
    }
    let mut changed = 0_u16;
    for (i, s) in round
        .seats
        .iter_mut()
        .enumerate()
        .filter(|(_, s)| s.active() && !s.ghost)
    {
        match round.phase {
            Phase::Hunt if s.opening.is_some() && s.work_lock(ctx.tick(), lock_view(ctx, s)) => {
                combat::score(ctx, s.id, Score::Locks, s.completed as i32);
                round.route.advance(s, manor);
                changed |= 1 << i;
            }
            Phase::Escape if s.sampled_at != Some(ctx.tick()) => {}
            Phase::Escape if !manor.at_exit(s.pos) => s.gate = Gate::Outside,
            Phase::Escape if s.gate != Gate::Outside => {
                if s.gate == Gate::AlreadyInside
                    && ctx
                        .send(s.id, "Step back out of the exit, then go through.")
                        .is_ok()
                {
                    s.gate = Gate::Warned;
                }
            }
            Phase::Escape => {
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
pub(super) fn glint(ctx: &Ctx, s: &Seat) -> bool {
    if s.ghost || s.opened {
        return false;
    }
    let Some(at) = visible(ctx, s) else {
        return false;
    };
    let mut dust = Dust::point(at, 4, COLOURS[s.colour].1);
    dust.spread = 0.13;
    check(ctx, ctx.particles(Some(s.id), dust));
    true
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
