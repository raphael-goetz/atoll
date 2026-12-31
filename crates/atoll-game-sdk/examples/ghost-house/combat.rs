//! Pumpkin checks sides before applying attacks and knockback. The guest
//! keeps round health in points, independent of the weapon carrier and charge.

use super::{Life, Phase, Round, SECOND, Seat, abilities, check, gear::Gear};
use atoll_game_sdk::{
    Ctx, DownInfo, HitInfo, PlayerId, Restrictions, Status, Weather, progress::Outcome,
};

const GHOST: u8 = 1;
const HAUNTED: u8 = 2;
const MIST: u8 = 3;

pub(super) fn begin(ctx: &Ctx) {
    check(
        ctx,
        ctx.restrict(Restrictions {
            no_hunger: true,
            no_healing: true,
            no_drops: true,
            no_breaking: true,
            no_placing: true,
        }),
    );
    check(ctx, ctx.sky(18_000, Weather::Thunder));
    check(ctx, ctx.intercept(true));
    // Include late arrivals on the default side, even while a watch request waits.
    for from in 0..=HAUNTED {
        for to in 0..=HAUNTED {
            check(ctx, ctx.allow_damage(from, to, false));
        }
    }
}

pub(super) fn night(ctx: &Ctx, r: &mut Round, gear: &Gear) {
    for from in 0..=MIST {
        check(ctx, ctx.allow_damage(from, MIST, false));
        check(ctx, ctx.allow_damage(MIST, from, false));
    }
    for s in &mut r.seats {
        if s.kind.is_none() {
            s.kind = Some(abilities::Kind::random(s.ghost, &mut r.rng));
            if s.active() {
                s.equipped = gear.equip(ctx, s, r.phase);
            }
        }
        if s.ghost && s.active() {
            check(ctx, ctx.hold(s.id, false));
            check(ctx, ctx.effect(s.id, Status::Blindness, 0, 1));
            vision(ctx, s, false);
        }
    }
    check(ctx, ctx.allow_damage(GHOST, HAUNTED, true));
}

// Only retry a change that the host refused. Replaying a successful
// health change after a later hit would heal the player a second time.
#[derive(Default)]
pub(super) struct LightChange {
    combat: bool,
    vision: u16,
    health: u16,
}

pub(super) fn lights(ctx: &Ctx, r: &mut Round, gear: &Gear) {
    // At most 48 changes here. Leave the other effects for the last turn,
    // a house strike, weather and the title. Kits can follow on the next tick.
    let mut budget = 48_usize;
    // Global visibility costs eight units per viewer. Save 128 units for
    // the announcement and weather. Ghost seats come first in the draw.
    let mut reveals = 896 / (8 * ctx.player_count().max(1));
    r.change.combat = true;
    for (i, s) in r.seats.iter_mut().enumerate() {
        if abilities::revealing(s) {
            if reveals == 0 {
                abilities::expire_hide(s);
            } else {
                reveals -= 1;
                budget = budget.saturating_sub(if s.ghost { 3 } else { 1 });
                abilities::reveal(ctx, s);
            }
        }
        if s.active() {
            r.change.vision |= 1 << i;
            r.change.health |= 1 << i;
            budget = budget.saturating_sub(2);
            if !s.ghost {
                s.equipped = false;
            }
        }
    }
    sync_light(ctx, r, gear, budget);
    if r.seats.len() <= 8 {
        outlines(ctx, r, 14);
    }
}

pub(super) fn sync_light(ctx: &Ctx, r: &mut Round, gear: &Gear, mut kits: usize) {
    let change = &mut r.change;
    if change.combat {
        change.combat = ctx.allow_damage(HAUNTED, GHOST, true).is_err();
    }
    for (i, s) in r.seats.iter_mut().enumerate() {
        let bit = 1 << i;
        if !s.active() {
            change.vision &= !bit;
            change.health &= !bit;
            continue;
        }
        let status = if s.ghost {
            Status::Resistance
        } else {
            Status::Darkness
        };
        if change.vision & bit != 0 && ctx.effect(s.id, status, 0, 1).is_ok() {
            change.vision &= !bit;
        }
        // A house strike in this callback is still absent from the sample.
        if change.health & bit != 0 && ctx.set_health(s.id, s.hp).is_ok() {
            change.health &= !bit;
        }
        if !s.ghost && !s.equipped && kits > 0 {
            kits -= 1;
            s.equipped = gear.equip(ctx, s, r.phase);
        }
    }
}

pub(super) fn end(ctx: &Ctx) {
    check(ctx, ctx.allow_damage(HAUNTED, GHOST, false));
    check(ctx, ctx.allow_damage(GHOST, HAUNTED, false));
}

pub(super) fn vision(ctx: &Ctx, s: &Seat, dark: bool) {
    if s.ghost {
        check(ctx, ctx.effect(s.id, Status::NightVision, 1200, 1));
    } else if dark {
        check(ctx, ctx.effect(s.id, Status::Darkness, 1200, 1));
    }
}

pub(super) fn spawn(ctx: &Ctx, s: &Seat, r: &Round) {
    check(ctx, ctx.side(s.id, if s.ghost { GHOST } else { HAUNTED }));
    check(ctx, ctx.teleport(s.id, s.pos));
    if s.ghost && r.phase == Phase::Hiding {
        check(ctx, ctx.hold(s.id, true));
        check(
            ctx,
            ctx.effect(
                s.id,
                Status::Blindness,
                r.deadline.saturating_sub(ctx.tick()) as u32,
                1,
            ),
        );
    } else {
        vision(ctx, s, !r.lights && r.settings.darkness);
        if r.lights && !s.ghost {
            check(ctx, ctx.effect(s.id, Status::Darkness, 0, 1));
        }
    }
}

// Only human ghosts have player outlines. A large roster can need 39
// viewer changes. Keep unsent differences for the following tick.
pub(super) fn outlines(ctx: &Ctx, r: &mut Round, mut budget: usize) {
    let elapsed = ctx.tick() - r.since;
    let pulse =
        r.phase == Phase::Lights && (elapsed < 3 * SECOND || elapsed % (15 * SECOND) < SECOND);
    for i in 0..r.seats.len() {
        let ghost = &r.seats[i];
        if !ghost.ghost || ghost.until.is_some() {
            continue;
        }
        let show = pulse && ghost.active() && !abilities::revealing(ghost);
        let mut sent = ghost.glow;
        for (j, viewer) in r.seats.iter().enumerate() {
            if budget == 0 {
                break;
            }
            if viewer.ghost || viewer.until.is_some() {
                continue;
            }
            let mask = 1 << j;
            if (sent & mask != 0) != show {
                budget -= 1;
                if ctx.glow(ghost.id, viewer.id, show).is_ok() {
                    sent ^= mask;
                }
            }
        }
        r.seats[i].glow = sent;
    }
}

fn protected(r: &Round, i: usize, attacker: Option<PlayerId>, now: u64) -> bool {
    let s = &r.seats[i];
    !matches!(r.phase, Phase::Night | Phase::Lights)
        || (s.ghost && !r.lights)
        || abilities::immune(s, now)
        || match attacker {
            Some(id) => r.seat(id).is_none_or(|j| {
                let a = &r.seats[j];
                !a.active() || s.ghost == a.ghost || abilities::immune(a, now)
            }),
            None => false,
        }
}

pub(super) fn hit(ctx: &Ctx, r: &mut Round, gear: &Gear, hit: HitInfo) {
    let Some(i) = r.seat(hit.player) else { return };
    if !r.seats[i].active() {
        return;
    }
    let now = ctx.tick();
    if protected(r, i, hit.attacker, now) {
        check(ctx, ctx.set_health(hit.player, r.seats[i].hp));
        return;
    }
    let damage = if let Some(j) = hit.attacker.and_then(|id| r.seat(id)) {
        let attacker = &mut r.seats[j];
        abilities::reveal(ctx, attacker);
        if attacker.ghost {
            abilities::hit_slow(ctx, attacker);
            abilities::hit_speed(ctx, &mut r.seats[i]);
            r.settings.damage
        } else {
            6.
        }
    } else {
        hit.damage
    };
    let s = &mut r.seats[i];
    if damage >= s.hp.current {
        catch(
            ctx,
            r,
            gear,
            DownInfo {
                player: hit.player,
                attacker: hit.attacker,
            },
        );
    } else {
        super::objectives::interrupt(ctx, s, super::objectives::HIT);
        s.hp.current -= damage;
        s.corrected_hit = Some(now);
        check(ctx, ctx.set_health(s.id, s.hp));
    }
}

// A vanilla critical blow may have reached zero when the normalized hit
// did not. Release interception in that case, never for a retired seat.
pub(super) fn down(ctx: &Ctx, r: &mut Round, gear: &Gear, down: DownInfo) {
    let Some(i) = r.seat(down.player) else { return };
    if !r.seats[i].active() {
        return;
    }
    if protected(r, i, down.attacker, ctx.tick()) || r.seats[i].corrected_hit == Some(ctx.tick()) {
        let s = &mut r.seats[i];
        s.pending_body = true;
        resume(ctx, s, gear, r.phase);
    } else {
        catch(ctx, r, gear, down);
    }
}

fn catch(ctx: &Ctx, r: &mut Round, gear: &Gear, down: DownInfo) {
    let Some(i) = r.seat(down.player) else { return };
    if !r.seats[i].active() {
        return;
    }
    let killer = if let Some(j) = down.attacker.and_then(|id| r.seat(id)) {
        let a = &r.seats[j];
        stat(ctx, a.id, "kills", 1);
        Some(a.name.clone())
    } else {
        None
    };
    caught(ctx, r, gear, i, killer);
}

pub(super) fn caught(ctx: &Ctx, r: &mut Round, gear: &Gear, i: usize, killer: Option<String>) {
    let s = &mut r.seats[i];
    s.sample_position(ctx);
    s.caught_by = killer;
    s.retire(Life::Dead);
    s.pending_body = true;
    stat(ctx, s.id, "deaths", 1);
    resume(ctx, s, gear, r.phase);
    if !s.ghost {
        super::haunting::caught(ctx, s.id, gear.released());
    }
}

pub(super) fn resume(ctx: &Ctx, s: &mut Seat, gear: &Gear, phase: Phase) {
    if ctx.health(s.id).is_ok_and(|hp| hp.current <= 0.) {
        return;
    }
    if s.life == Life::Alive {
        if ctx.revive(s.id, s.pos).is_ok() {
            s.pending_body = false;
            check(ctx, ctx.set_health(s.id, s.hp));
        }
    } else if ctx.watch(s.id, true).is_ok() {
        s.pending_body = false;
        gear.equip(ctx, s, phase);
        check(ctx, ctx.effect(s.id, Status::Darkness, 0, 1));
        check(ctx, ctx.send(s.id, "You can watch the rest of the round."));
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) fn stat(ctx: &Ctx, id: PlayerId, name: &str, value: i64) {
    check(
        ctx,
        atoll_game_sdk::progress::add_stat(id, name, value).map(|_| ()),
    );
}
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn stat(_: &Ctx, _: PlayerId, _: &str, _: i64) {}

pub(super) fn settle(ctx: &Ctx, round: &mut Round) {
    let Some(v) = round.verdict else {
        return;
    };
    let mut result = Outcome::team(v.winner()).summary(v.reason());
    for seat in round.seats.iter().filter(|s| s.until.is_none()) {
        let won = seat.ghost == v.ghost_won();
        result = result.place(seat.id, if won { 1 } else { 2 }, i32::from(won));
    }
    match ctx.commit(result) {
        Ok(()) => {
            round.committed = true;
            for seat in round
                .seats
                .iter()
                .filter(|s| s.until.is_none() && s.ghost == v.ghost_won())
            {
                stat(
                    ctx,
                    seat.id,
                    if seat.ghost {
                        "ghost_wins"
                    } else {
                        "haunted_wins"
                    },
                    1,
                );
            }
        }
        Err(error) => check(ctx, Err(error)),
    }
}
