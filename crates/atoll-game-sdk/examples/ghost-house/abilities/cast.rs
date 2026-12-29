//! Translate a validated ability choice to player effects. Swept paths and
//! timers are reserved before a move or a lasting visibility change.

use super::{
    IMPACT, Kind, Seat, VISIBILITY, Wisp, blocks, check, distance2, duration, frenzy, reveal,
};
use atoll_game_sdk::{Ctx, HostError, Vec3};

fn visibility(ctx: &Ctx, seats: &mut [Seat], i: usize) -> Result<(), HostError> {
    let seat = &seats[i];
    let ticks = if seat.ghost {
        duration(ctx, "sight_seconds", 3)
    } else {
        duration(ctx, "shade_seconds", 5)
    };
    // Reserve cleanup before applying an effect that cannot expire by itself.
    let id = ctx.after(ticks, VISIBILITY + i as u32)?;
    if seat.ghost {
        reveal(ctx, seats, seat.id);
    } else if let Err(error) = ctx.hide(seat.id, None, true) {
        check(ctx, ctx.cancel(id).map(|_| ()));
        return Err(error);
    }
    let expiry = ctx.tick().saturating_add(u64::from(ticks));
    // A previous expiry must never clear a fresh cast.
    seats[i].power.clearing = 0;
    if let Some((_, prior)) = seats[i].power.visibility.replace((expiry, id)) {
        check(ctx, ctx.cancel(prior).map(|_| ()));
    }
    Ok(())
}

fn mend(ctx: &Ctx, seats: &mut [Seat], origin: Vec3) {
    let radius = blocks(ctx, "heal_radius", 5, 16);
    let hp = f32::from(ctx.setting_or("heal_hearts", 4_u8).clamp(1, 10)) * 2.0;
    for ally in seats.iter_mut().filter(|s| s.active() && !s.ghost) {
        if ctx.tick() >= ally.resume_at
            && ally.sample_position(ctx)
            && distance2(ally.pos, origin) <= radius * radius
        {
            // Fifteen medics can overlap. Apply the first pulse immediately
            // and combine further pulses into one heal per recipient.
            if ally.power.healed_at.replace(ctx.tick()) != Some(ctx.tick()) {
                check(ctx, ctx.heal(ally.id, hp));
            } else {
                ally.power.pending_heal += hp;
            }
        }
    }
}

pub(super) fn haunted(
    ctx: &Ctx,
    seats: &mut [Seat],
    i: usize,
    kind: Kind,
) -> Result<(), HostError> {
    let seat = &seats[i];
    let id = seat.id;
    let pos = seat.pos;
    match kind {
        Kind::Runner => {
            let dir = ctx.look(id)?;
            let speed = f64::from(ctx.setting_or("dash_speed", 15_u8).clamp(5, 30)) / 10.0;
            ctx.push(
                id,
                Vec3 {
                    x: dir.x * speed,
                    y: dir.y * speed,
                    z: dir.z * speed,
                },
            )?;
        }
        Kind::Shade => visibility(ctx, seats, i)?,
        Kind::Medium | Kind::Locksmith => {
            let setting = if kind == Kind::Medium {
                "medium_seconds"
            } else {
                "locksmith_seconds"
            };
            seats[i].power.hint_until = ctx
                .tick()
                .saturating_add(u64::from(duration(ctx, setting, 5)));
        }
        Kind::Medic => mend(ctx, seats, pos),
        Kind::Trapper => seats[i].power.trap = Some(pos),
    }
    Ok(())
}

// The host sweeps a standing player from their feet. Project onto the
// floor first, or even a slight downward glance would hit the floor at once.
fn forward(ctx: &Ctx, seat: &Seat, range: f64, wisp: bool) -> Result<Vec3, HostError> {
    let look = ctx.look(seat.id)?;
    let horizontal = look.x.hypot(look.z);
    if horizontal < 1e-6 {
        return Ok(seat.pos);
    }
    let distance = if wisp && look.y < 0.0 {
        range.min(1.62 * horizontal / -look.y)
    } else {
        range
    };
    ctx.free_way(seat.pos, Vec3 { y: 0.0, ..look }, distance)
}

pub(super) fn ghost(
    ctx: &Ctx,
    seats: &mut [Seat],
    i: usize,
    slot: usize,
) -> Result<bool, HostError> {
    // A blocked step has no cooldown. Even 16 queued clicks can ask for
    // just one sweep per path and ghost against this tick's world snapshot.
    if matches!(slot, 0 | 3) {
        let last = &mut seats[i].power.path_checked[usize::from(slot == 3)];
        if last.replace(ctx.tick()) == Some(ctx.tick()) {
            return Ok(false);
        }
    }
    let seat = &seats[i];
    let id = seat.id;
    let start = seat.pos;
    match slot {
        0 => {
            let end = forward(ctx, seat, blocks(ctx, "shriek_range", 12, 24), true)?;
            let flight = (distance2(start, end).sqrt() / 2.0).ceil().max(1.0) as u32;
            let timer = ctx.after(flight, IMPACT + i as u32)?;
            seats[i].power.wisp = Some(Wisp {
                start,
                end,
                launched: ctx.tick(),
                flight,
                timer,
            });
        }
        1 => visibility(ctx, seats, i)?,
        2 => {
            let ticks = duration(ctx, "frenzy_seconds", 6);
            frenzy(ctx, id, ticks)?;
            seats[i].power.frenzy_until = ctx.tick().saturating_add(u64::from(ticks));
        }
        _ => {
            let target = forward(ctx, seat, blocks(ctx, "step_range", 8, 16), false)?;
            if target == start {
                return Ok(false);
            }
            ctx.teleport(id, target)?;
        }
    }
    Ok(true)
}
