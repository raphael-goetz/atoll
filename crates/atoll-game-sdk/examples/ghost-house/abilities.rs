//! Each seat has one power. Its deadlines follow the seat across reconnects.

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use super::manor::Bounds;
use super::{Gear, Haunting, Phase, Round, SECOND, Seat, assets, check, manor::distance2};
use atoll_game_sdk::{Ctx, Dust, HostError, ItemUse, Rng, Sound, Status, Vec3};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Sprint,
    Leap,
    Vanish,
    Smoke,
    Dash,
    Rush,
    Mist,
    Shriek,
}

impl Kind {
    pub(super) fn choices(ghost: bool) -> [Self; 4] {
        if ghost {
            [Self::Dash, Self::Rush, Self::Mist, Self::Shriek]
        } else {
            [Self::Sprint, Self::Leap, Self::Vanish, Self::Smoke]
        }
    }

    pub(super) fn random(ghost: bool, rng: &mut Rng) -> Self {
        Self::choices(ghost)[rng.below(4) as usize]
    }

    pub(super) fn item(self) -> &'static str {
        assets::POWERS[self as usize].0
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Sprint => "Agility · Sprint",
            Self::Leap => "Agility · Leap",
            Self::Vanish => "Escape · Vanish",
            Self::Smoke => "Escape · Smoke",
            Self::Dash => "Agility · Dash",
            Self::Rush => "Agility · Rush",
            Self::Mist => "Escape · Mist",
            Self::Shriek => "Escape · Shriek",
        }
    }

    fn rest(self, percent: u64) -> u64 {
        let seconds = match self {
            Self::Sprint => 20,
            Self::Leap | Self::Dash => 14,
            Self::Vanish | Self::Smoke | Self::Mist => 35,
            Self::Rush => 28,
            Self::Shriek => 30,
        };
        (seconds * SECOND * percent).div_ceil(100)
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Power {
    pub(super) ready: u64,
    until: u64,
    hindered: u64,
    hit_until: u64,
    delayed: bool,
    hidden: bool,
    checked_at: Option<u64>,
    glide: Option<Vec3>,
}

pub(super) fn status(seat: &Seat, now: u64) -> String {
    let Some(kind) = seat.kind else {
        return String::new();
    };
    let seconds = seat.power.ready.saturating_sub(now).div_ceil(SECOND);
    if seconds == 0 {
        format!("{} ready", kind.name())
    } else {
        format!("{} · {seconds}s", kind.name())
    }
}

pub(super) fn concealed(s: &Seat, now: u64) -> bool {
    s.power.hidden && now < s.power.until
}

pub(super) fn immune(s: &Seat, now: u64) -> bool {
    s.ghost && concealed(s, now)
}

pub(super) fn rushing(s: &Seat, now: u64) -> bool {
    s.kind == Some(Kind::Rush) && now < s.power.until
}

// Global hiding removes the tracked body, including worn and held items.
// The third side also denies outgoing attacks while in mist.
fn hide(ctx: &Ctx, seat: &mut Seat) -> Result<(), HostError> {
    if seat.ghost {
        ctx.side(seat.id, 3)?;
    }
    seat.power.hidden = true;
    if let Err(error) = ctx.hide(seat.id, None, true) {
        reveal(ctx, seat);
        return Err(error);
    }
    Ok(())
}

pub(super) fn expire_hide(seat: &mut Seat) {
    seat.power.until = 0;
}

pub(super) fn reveal(ctx: &Ctx, seat: &mut Seat) {
    if !seat.power.hidden {
        return;
    }
    expire_hide(seat);
    // Keep retrying a refused clear, including the side change.
    if !seat.active() {
        // Release already cleared the disconnected body. Never replay a
        // concealment that ended while that player was away.
        seat.power.hidden = false;
        return;
    }
    if seat.ghost
        && (ctx.effect(seat.id, Status::Speed, 0, 1).is_err() || ctx.side(seat.id, 1).is_err())
    {
        return;
    }
    seat.power.hidden = ctx.hide(seat.id, None, false).is_err();
}

pub(super) fn revealing(seat: &Seat) -> bool {
    seat.power.hidden
}

fn hinder(ctx: &Ctx, seat: &Seat, ticks: u32) {
    check(ctx, ctx.effect(seat.id, Status::Blindness, ticks, 1));
    check(ctx, ctx.effect(seat.id, Status::Slowness, ticks, 3));
}

// The host replaces a potion of the same kind. Keep the stronger one
// until it expires, then apply any time left from the hit.
fn after_hit(ctx: &Ctx, seat: &Seat) -> bool {
    let remaining = seat.power.hit_until.saturating_sub(ctx.tick());
    if remaining == 0 {
        return true;
    }
    let (effect, blocked) = if seat.ghost {
        (Status::Slowness, seat.power.hindered > ctx.tick())
    } else {
        (
            Status::Speed,
            seat.kind == Some(Kind::Sprint) && seat.power.until > ctx.tick(),
        )
    };
    !blocked && ctx.effect(seat.id, effect, remaining as u32, 2).is_ok()
}

pub(super) fn hit_speed(ctx: &Ctx, seat: &mut Seat) {
    seat.power.hit_until = ctx.tick() + 30;
    seat.power.delayed = !after_hit(ctx, seat);
}

pub(super) fn hit_slow(ctx: &Ctx, seat: &mut Seat) {
    seat.power.hit_until = ctx.tick() + 15;
    seat.power.delayed = !after_hit(ctx, seat);
}

pub(super) fn restore(ctx: &Ctx, seat: &Seat) {
    let now = ctx.tick();
    after_hit(ctx, seat);
    if seat.power.hindered > now {
        hinder(ctx, seat, (seat.power.hindered - now) as u32);
    }
    if seat.power.until <= now {
        return;
    }
    let left = (seat.power.until - now) as u32;
    if concealed(seat, now) {
        if seat.ghost {
            check(ctx, ctx.side(seat.id, 3));
        }
        check(ctx, ctx.hide(seat.id, None, true));
    }
    match seat.kind {
        Some(Kind::Sprint) => check(ctx, ctx.effect(seat.id, Status::Speed, left, 4)),
        Some(Kind::Rush | Kind::Mist) => check(ctx, ctx.effect(seat.id, Status::Speed, left, 2)),
        _ => {}
    }
}

fn cloud(ctx: &Ctx, r: &mut Round, caster: usize, shriek: bool) {
    let origin = r.seats[caster].pos;
    let id = r.seats[caster].id;
    let (radius, ticks) = if shriek { (8., 40) } else { (6., 60) };
    let eye = |p: Vec3| Vec3 { y: p.y + 1.5, ..p };
    let reached = |p| {
        distance2(origin, p) <= radius * radius
            && ctx.line_clear(eye(origin), eye(p)).unwrap_or(false)
    };
    let until = ctx.tick() + u64::from(ticks);
    if !shriek
        && let Some(hunter) = &mut r.hunter
        && hunter.at.is_some_and(reached)
    {
        hunter.smoke_until = until;
    }
    for target in r.seats.iter_mut().filter(|s| {
        s.active()
            && s.id != id
            && if shriek {
                !s.ghost || (r.lights && !immune(s, ctx.tick()))
            } else {
                s.ghost
            }
    }) {
        if !target.sample_position(ctx) || !reached(target.pos) {
            continue;
        }
        if target.power.hindered != until {
            target.power.hindered = until;
            hinder(ctx, target, ticks);
        }
        if shriek {
            let (dx, dz) = (target.pos.x - origin.x, target.pos.z - origin.z);
            let d = dx.hypot(dz);
            let (x, z) = if d > 0.001 {
                (dx / d, dz / d)
            } else {
                (0., 1.)
            };
            check(ctx, ctx.push(target.id, Vec3 { x, y: 0.35, z }));
        }
    }
    if !shriek {
        let mut dust = Dust::point(eye(origin), 32, 0x777777);
        dust.spread = 1.3;
        check(ctx, ctx.particles(None, dust));
    }
}

// Predict the unobstructed arc with the player's airborne drag and gravity.
// A balcony may catch the descent before it reaches the launch floor.
// The engine still resolves collisions and the next sample checks bounds.
fn landing(ctx: &Ctx, bounds: Bounds, start: Vec3, mut v: Vec3) -> Result<bool, HostError> {
    let mut at = start;
    for _ in 0..40 {
        let previous = at;
        at.x += v.x;
        at.y += v.y;
        at.z += v.z;
        if !bounds.contains(at) || at.y < start.y - 16. {
            return Ok(false);
        }
        if v.y < 0. {
            // Check half-block levels too. Interpolate the horizontal
            // position at the actual crossing rather than the next tick.
            let mut y = (previous.y * 2.).floor() / 2.;
            while y >= at.y {
                let fraction = (y - previous.y) / v.y;
                let floor = Vec3 {
                    x: previous.x + v.x * fraction,
                    y,
                    z: previous.z + v.z * fraction,
                };
                if ctx.can_stand(floor)? {
                    return Ok(true);
                }
                y -= 0.5;
            }
        }
        v.x *= 0.91;
        v.y = (v.y - 0.08) * 0.98;
        v.z *= 0.91;
    }
    Ok(false)
}

// Sweep a standing player's box before moving. Velocity leaves collision
// to the engine during the arc, even if a door slams after the sweep.
fn move_player(ctx: &Ctx, bounds: Bounds, s: &mut Seat, leap: bool) -> Result<bool, HostError> {
    if s.power.checked_at.replace(ctx.tick()) == Some(ctx.tick()) {
        return Ok(false);
    }
    let look = ctx.look(s.id)?;
    if leap {
        let velocity = Vec3 {
            x: 1.15 * look.x,
            y: 1.08 + 0.18 * look.y,
            z: 1.15 * look.z,
        };
        if ctx.free_way(s.pos, velocity, 1.0)? == s.pos || !landing(ctx, bounds, s.pos, velocity)? {
            return Ok(false);
        }
        ctx.leap(s.id, velocity)?;
    } else {
        let mut end = ctx.free_way(s.pos, look, 10.)?;
        if end == s.pos && look.y < 0. && look.x.hypot(look.z) > 0.001 {
            // A slight downward glance otherwise catches the floor at once.
            end = ctx.free_way(s.pos, Vec3 { y: 0., ..look }, 10.)?;
        }
        // Aiming slightly above the horizon can leave the endpoint in
        // mid-air. Try the floor under it, but never cross a solid block.
        if !bounds.contains(end) {
            return Ok(false);
        }
        if !ctx.can_stand(end)? {
            let floor = Vec3 { y: s.pos.y, ..end };
            if floor == end || !ctx.can_stand(floor)? {
                return Ok(false);
            }
            let direction = Vec3 {
                x: floor.x - s.pos.x,
                y: 0.,
                z: floor.z - s.pos.z,
            };
            let distance = direction.x.hypot(direction.z);
            if distance < 0.01
                || distance2(ctx.free_way(s.pos, direction, distance)?, floor) > 0.0001
            {
                return Ok(false);
            }
            end = floor;
        }
        if end == s.pos {
            return Ok(false);
        }
        let ticks = (distance2(s.pos, end).sqrt() / 2.).ceil();
        let velocity = Vec3 {
            x: (end.x - s.pos.x) / ticks,
            y: (end.y - s.pos.y) / ticks,
            z: (end.z - s.pos.z) / ticks,
        };
        ctx.push(s.id, velocity)?;
        s.power.glide = Some(velocity);
        // The host delivers this input and the next tick in one batch.
        // Movement starts when that batch reaches the engine.
        s.power.until = ctx.tick() + 1 + ticks as u64;
    }
    Ok(true)
}

fn cast(
    ctx: &Ctx,
    r: &mut Round,
    i: usize,
    kind: Kind,
    haunting: &mut Haunting,
    gear: &Gear,
) -> Result<bool, HostError> {
    let seat = &mut r.seats[i];
    let now = ctx.tick();
    match kind {
        Kind::Leap | Kind::Dash => return move_player(ctx, r.bounds, seat, kind == Kind::Leap),
        Kind::Sprint | Kind::Rush => {
            let (ticks, level) = if seat.ghost { (120, 2) } else { (80, 4) };
            ctx.effect(seat.id, Status::Speed, ticks, level)?;
            seat.power.until = now + u64::from(ticks);
        }
        Kind::Vanish | Kind::Mist => {
            hide(ctx, seat)?;
            if seat.ghost
                && let Err(error) = ctx.effect(seat.id, Status::Speed, 100, 2)
            {
                reveal(ctx, seat);
                return Err(error);
            }
            seat.power.until = now + 100;
        }
        Kind::Smoke | Kind::Shriek => {
            let at = seat.pos;
            cloud(ctx, r, i, kind == Kind::Shriek);
            if kind == Kind::Shriek {
                check(
                    ctx,
                    ctx.sound(
                        None,
                        Sound::new(assets::sound(assets::SHRIEK, gear.released())).at(at),
                    ),
                );
                haunting.shriek(ctx, at);
            }
        }
    }
    Ok(true)
}

pub(super) fn use_item(
    ctx: &Ctx,
    r: &mut Round,
    gear: &Gear,
    haunting: &mut Haunting,
    used: ItemUse,
) {
    let Some(i) = r.seat(used.player) else { return };
    let seat = &mut r.seats[i];
    if !seat.active() || !seat.equipped || ctx.tick() < seat.resume_at || ctx.tick() >= r.deadline {
        return;
    }
    if r.phase == Phase::Hiding {
        if seat.kind.is_none()
            && let Some(&kind) = Kind::choices(seat.ghost).get(usize::from(used.slot))
            && used.item == gear.item(kind.item())
        {
            seat.kind = Some(kind);
            seat.equipped = gear.equip(ctx, seat, r.phase);
            seat.alert_until = ctx.tick() + 2 * SECOND;
            check(ctx, ctx.action_bar(Some(seat.id), kind.name()));
        }
        return;
    }
    let Some(kind) = seat.kind else { return };
    if !matches!(r.phase, Phase::Night | Phase::Lights)
        || used.slot != u8::from(seat.ghost)
        || used.item != gear.item(kind.item())
        || seat.power.ready > ctx.tick()
        || !seat.sample_position(ctx)
    {
        return;
    }
    match cast(ctx, r, i, kind, haunting, gear) {
        Ok(true) => {
            let ticks = kind.rest(r.settings.rest_percent);
            r.seats[i].power.ready = ctx.tick() + ticks;
            super::objectives::interrupt(
                ctx,
                &mut r.seats[i],
                "Your power stopped the turn. Right-click again.",
            );
            gear.cooldown(ctx, &r.seats[i]);
        }
        Ok(false) => {}
        Err(error) => check(ctx, Err(error)),
    }
}

pub(super) fn tick(ctx: &Ctx, r: &mut Round) {
    glides(ctx, r);
    for s in r.seats.iter_mut().filter(|s| s.active()) {
        if s.power.delayed && after_hit(ctx, s) {
            s.power.delayed = false;
        }
        if ctx.tick() >= s.power.until {
            reveal(ctx, s);
        }
    }
}

// Keep moving on the lights transition too. Combat handles concealment
// separately on that tick, within its own budget for reveals.
pub(super) fn glides(ctx: &Ctx, r: &mut Round) {
    for s in &mut r.seats {
        let Some(velocity) = s.power.glide else {
            continue;
        };
        if !s.active() {
            s.power.glide = None;
        } else if ctx.tick() >= s.power.until {
            let stop = Vec3 {
                x: 0.,
                y: 0.,
                z: 0.,
            };
            if ctx.push(s.id, stop).is_ok() {
                s.power.glide = None;
            }
        } else if s
            .power
            .checked_at
            .is_some_and(|start| ctx.tick() > start + 1)
        {
            check(ctx, ctx.push(s.id, velocity));
        }
    }
}

pub(super) fn end(ctx: &Ctx, seats: &mut [Seat]) {
    for s in seats.iter_mut().filter(|s| s.active()) {
        reveal(ctx, s);
        if s.power.glide.take().is_some() {
            check(
                ctx,
                ctx.push(
                    s.id,
                    Vec3 {
                        x: 0.,
                        y: 0.,
                        z: 0.,
                    },
                ),
            );
        }
    }
}
