//! Ability deadlines belong to seats, so changing a player handle cannot
//! refresh a cooldown. Only effects that need a callback get a host timer.

mod cast;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_game_sdk::{Ctx, Dust, HostError, ItemUse, PlayerId, Rng, Sound, Status, Vec3};

use super::{Seat, assets, check, gear::Gear, manor::distance2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Runner,
    Shade,
    Medium,
    Locksmith,
    Medic,
    Trapper,
}

const KINDS: [&str; 6] = ["Runner", "Shade", "Medium", "Locksmith", "Medic", "Trapper"];
// Label, setting and default cooldown in seconds, in kit order.
const GIFTS: [(&str, &str, u32); 6] = [
    ("Dash", "runner_cooldown", 20),
    ("Vanish", "shade_cooldown", 45),
    ("Sense", "medium_cooldown", 40),
    ("Trail", "locksmith_cooldown", 45),
    ("Mend", "medic_cooldown", 60),
    ("Snare", "trapper_cooldown", 50),
];
pub(super) const POWERS: [(&str, &str, u32); 4] = [
    ("Shriek", "shriek_cooldown", 30),
    ("Soul sight", "sight_cooldown", 60),
    ("Frenzy", "frenzy_cooldown", 45),
    ("Phantom step", "step_cooldown", 35),
];

impl Kind {
    pub(super) const ALL: [Self; 6] = [
        Self::Runner,
        Self::Shade,
        Self::Medium,
        Self::Locksmith,
        Self::Medic,
        Self::Trapper,
    ];

    pub(super) fn random(rng: &mut Rng) -> Self {
        Self::ALL[rng.below(Self::ALL.len() as u64) as usize]
    }

    pub(super) fn pick(used: &ItemUse, gear: &Gear) -> Option<Self> {
        Self::ALL
            .get(usize::from(used.slot))
            .copied()
            .filter(|kind| used.item == gear.item(kind.item()))
    }

    pub(super) fn item(self) -> &'static str {
        assets::KIND_ITEMS[self as usize]
    }

    pub(super) fn name(self) -> &'static str {
        KINDS[self as usize]
    }

    pub(super) fn label(self) -> String {
        format!("{} · {}", self.name(), GIFTS[self as usize].0)
    }
}

#[derive(Clone, Copy, Debug)]
struct Wisp {
    start: Vec3,
    end: Vec3,
    launched: u64,
    flight: u32,
    timer: u32,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Power {
    ready: [u64; 4],
    path_checked: [Option<u64>; 2],
    pub(super) frenzy_until: u64,
    hindered_until: u64,
    // At most one timer for the current shade or sight effect.
    visibility: Option<(u64, u32)>,
    // Seat bits survive a handle change. A Shade has only its own bit.
    clearing: u16,
    wisp: Option<Wisp>,
    hint_until: u64,
    sensed: Option<Vec3>,
    trap: Option<Vec3>,
    alert: Option<(u64, Vec3)>,
    healed_at: Option<u64>,
    pending_heal: f32,
}

const VISIBILITY: u32 = 1_000;
const IMPACT: u32 = 2_000;

fn duration(ctx: &Ctx, key: &str, seconds: u32) -> u32 {
    ctx.setting_or(key, seconds).clamp(1, 30) * 20
}

fn strength(ctx: &Ctx, key: &str, default: u8) -> u8 {
    ctx.setting_or(key, default).clamp(1, 5)
}

fn blocks(ctx: &Ctx, key: &str, default: u8, max: u8) -> f64 {
    f64::from(ctx.setting_or(key, default).clamp(1, max))
}

fn remaining(until: u64, now: u64) -> u32 {
    until.saturating_sub(now).min(72_000) as u32
}

fn bearing(at: Vec3, ghost: Vec3) -> String {
    const COMPASS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    let angle = (ghost.x - at.x).atan2(at.z - ghost.z).to_degrees();
    let direction = COMPASS[((angle + 360.0) / 45.0).round() as usize % 8];
    let floor = if ghost.y - at.y > 2.0 {
        " above"
    } else if at.y - ghost.y > 2.0 {
        " below"
    } else {
        ""
    };
    format!(
        "Ghost {direction}{floor} · {:.0} blocks",
        distance2(at, ghost).sqrt()
    )
}

pub(super) fn status(seat: &Seat, now: u64) -> String {
    let power = &seat.power;
    let mut line = String::new();
    if let Some((until, pos)) = power.alert
        && until > now
    {
        line = format!(
            "Snare at {:.0}, {:.0}, {:.0} · ",
            pos.x.floor(),
            pos.y.floor(),
            pos.z.floor()
        );
    }
    if power.hint_until > now
        && let Some(ghost) = power.sensed
    {
        line.push_str(&bearing(seat.pos, ghost));
        return line;
    }
    let mut label = |name: &str, slot: usize| {
        if slot != 0 {
            line.push_str(" · ");
        }
        line.push_str(name);
        let seconds = remaining(power.ready[slot], now).div_ceil(20);
        if seconds == 0 {
            line.push_str(" ready");
        } else {
            line.push(' ');
            line.push_str(&seconds.to_string());
            line.push('s');
        }
    };
    if seat.ghost {
        for (i, (name, _, _)) in POWERS.iter().enumerate() {
            label(name, i);
        }
    } else if let Some(kind) = seat.kind {
        label(GIFTS[kind as usize].0, 0);
    }
    line
}

fn frenzy(ctx: &Ctx, id: PlayerId, ticks: u32) -> Result<(), HostError> {
    ctx.effect(
        id,
        Status::Strength,
        ticks,
        strength(ctx, "frenzy_strength", 1),
    )?;
    ctx.effect(id, Status::Speed, ticks, strength(ctx, "frenzy_speed", 1))
}

fn hinder(ctx: &Ctx, seat: &Seat, ticks: u32) {
    let level = if seat.ghost {
        strength(ctx, "trap_slow", 3)
    } else {
        check(ctx, ctx.effect(seat.id, Status::Blindness, ticks, 1));
        strength(ctx, "shriek_slow", 2)
    };
    check(ctx, ctx.effect(seat.id, Status::Slowness, ticks, level));
}

fn reveal(ctx: &Ctx, seats: &[Seat], viewer: PlayerId) {
    for subject in seats.iter().filter(|s| !s.ghost && s.active()) {
        check(ctx, ctx.glow(subject.id, viewer, true));
    }
}

/// The host clears player effects on departure. Restore only unexpired
/// ones, including both ends of a private glow when either player returns.
pub(super) fn restore(ctx: &Ctx, seats: &[Seat], player: PlayerId, gear: &Gear) {
    let Some(seat) = seats.iter().find(|s| s.id == player && s.active()) else {
        return;
    };
    let now = ctx.tick();
    let power = &seat.power;
    for (i, &ready) in power.ready.iter().enumerate() {
        if ready > now {
            let item = if seat.ghost {
                assets::GHOST_ITEMS[i]
            } else if let Some(kind) = seat.kind {
                kind.item()
            } else {
                continue;
            };
            check(
                ctx,
                ctx.item_cooldown(player, gear.item(item), remaining(ready, now)),
            );
        }
    }
    if power.frenzy_until > now {
        check(ctx, frenzy(ctx, player, remaining(power.frenzy_until, now)));
    }
    if power.hindered_until > now {
        hinder(ctx, seat, remaining(power.hindered_until, now));
    }
    if power.visibility.is_some_and(|(until, _)| until > now) {
        if seat.ghost {
            reveal(ctx, seats, player);
        } else {
            check(ctx, ctx.hide(player, None, true));
        }
    }
    if !seat.ghost {
        for viewer in seats.iter().filter(|s| s.ghost && s.active()) {
            if viewer
                .power
                .visibility
                .is_some_and(|(until, _)| until > now)
            {
                check(ctx, ctx.glow(player, viewer.id, true));
            }
        }
    }
}

/// The host owns the hand. Check the slot, item, role and deadline as well
/// so a queued second click cannot use an old kit or spend an ability twice.
pub(super) fn use_item(ctx: &Ctx, seats: &mut [Seat], used: &ItemUse, gear: &Gear) {
    let Some(i) = seats.iter().position(|s| s.id == used.player && s.active()) else {
        return;
    };
    let seat = &seats[i];
    let (slot, (_, key, seconds)) = if seat.ghost {
        let Some(slot) = used.slot.checked_sub(1).map(usize::from) else {
            return;
        };
        if assets::GHOST_ITEMS.get(slot).map(|name| gear.item(name)) != Some(used.item.as_str()) {
            return;
        }
        (slot, POWERS[slot])
    } else if let Some(kind) = seat.kind
        && used.slot == 0
        && used.item == gear.item(kind.item())
    {
        if kind == Kind::Locksmith && seat.opened {
            return;
        }
        (0, GIFTS[kind as usize])
    } else {
        return;
    };
    if seat.power.ready[slot] > ctx.tick() {
        return;
    }
    let result = if seat.ghost {
        cast::ghost(ctx, seats, i, slot)
    } else if let Some(kind) = seat.kind {
        cast::haunted(ctx, seats, i, kind).map(|()| true)
    } else {
        return;
    };
    match result {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            check(ctx, Err(error));
            return;
        }
    }
    let ticks = ctx.setting_or(key, seconds).clamp(1, 120) * 20;
    seats[i].power.ready[slot] = ctx.tick().saturating_add(u64::from(ticks));
    check(ctx, ctx.item_cooldown(used.player, &used.item, ticks));
}

pub(super) fn timer(ctx: &Ctx, seats: &mut [Seat], tag: u32, released: bool) {
    if let Some(i) = tag.checked_sub(IMPACT) {
        let Some(wisp) = seats.get_mut(i as usize).and_then(|s| s.power.wisp.take()) else {
            return;
        };
        let radius = blocks(ctx, "shriek_radius", 4, 12);
        let ticks = duration(ctx, "shriek_seconds", 3);
        // Check the radius on landing. Simultaneous hits have the same
        // deadline and level, so each victim needs just one pair of effects.
        let until = ctx.tick().saturating_add(u64::from(ticks));
        for seat in seats.iter_mut().filter(|s| s.active() && !s.ghost) {
            if seat.power.hindered_until != until
                && distance2(seat.pos, wisp.end) <= radius * radius
            {
                seat.power.hindered_until = until;
                hinder(ctx, seat, ticks);
            }
        }
        check(
            ctx,
            ctx.sound(
                None,
                Sound::new(assets::sound(assets::SHRIEK, released)).at(wisp.end),
            ),
        );
    } else if let Some(i) = tag.checked_sub(VISIBILITY)
        && let Some(seat) = seats.get_mut(i as usize)
        && seat
            .power
            .visibility
            .is_some_and(|(until, _)| until <= ctx.tick())
    {
        seat.power.visibility = None;
        queue_clear(seats, i as usize);
        clear(ctx, seats, i as usize, &mut 16);
    }
}

fn queue_clear(seats: &mut [Seat], i: usize) {
    let mut bits = 0;
    for (j, subject) in seats.iter().enumerate() {
        if !subject.ghost && subject.until.is_none() && (seats[i].ghost || i == j) {
            bits |= 1 << j;
        }
    }
    seats[i].power.clearing = bits;
}

fn clear(ctx: &Ctx, seats: &mut [Seat], i: usize, left: &mut usize) {
    let viewer = &seats[i];
    let mut pending = viewer.power.clearing;
    if viewer.until.is_some() {
        // The host drops effects on departure.
        pending = 0;
    }
    for (j, subject) in seats.iter().enumerate() {
        if pending == 0 || *left == 0 {
            break;
        }
        let bit = 1 << j;
        if pending & bit == 0 {
            continue;
        }
        if subject.until.is_some() {
            pending &= !bit;
            continue;
        }
        *left -= 1;
        let result = if viewer.ghost {
            ctx.glow(subject.id, viewer.id, false)
        } else {
            ctx.hide(subject.id, None, false)
        };
        if result.is_ok() {
            pending &= !bit;
        }
    }
    seats[i].power.clearing = pending;
}

pub(super) fn retry_clears(ctx: &Ctx, seats: &mut [Seat]) {
    let mut left = 4;
    for i in 0..seats.len() {
        if seats[i].power.clearing != 0 {
            clear(ctx, seats, i, &mut left);
        }
    }
}

/// The host restores visibility at round release. Stop all callbacks now,
/// so a wisp cannot hit anyone during the results screen or the next round.
pub(super) fn end(ctx: &Ctx, seats: &mut [Seat]) {
    for i in 0..seats.len() {
        if let Some((_, id)) = seats[i].power.visibility.take() {
            check(ctx, ctx.cancel(id).map(|_| ()));
            queue_clear(seats, i);
        }
        if let Some(wisp) = seats[i].power.wisp.take() {
            check(ctx, ctx.cancel(wisp.timer).map(|_| ()));
        }
    }
}

pub(super) fn concealed(seat: &Seat, now: u64) -> bool {
    seat.kind == Some(Kind::Shade) && seat.power.visibility.is_some_and(|(until, _)| now < until)
}

// Consume overlapping snares together, with the same warning for either hunter.
fn snare_at(seats: &mut [Seat], pos: Vec3, radius: f64, until: u64) -> bool {
    let mut caught = false;
    for owner in seats.iter_mut() {
        if owner.active()
            && owner
                .power
                .trap
                .is_some_and(|p| distance2(pos, p) <= radius * radius)
        {
            owner.power.trap = None;
            caught = true;
        }
    }
    if caught {
        for ally in seats.iter_mut().filter(|s| !s.ghost && s.active()) {
            ally.power.alert = Some((until, pos));
        }
    }
    caught
}

pub(super) fn snare_house(ctx: &Ctx, seats: &mut [Seat], pos: Vec3) -> u64 {
    let radius = blocks(ctx, "trap_radius", 1, 4);
    let ticks = u64::from(duration(ctx, "trap_seconds", 3));
    if snare_at(seats, pos, radius, ctx.tick() + ticks) {
        ticks
    } else {
        0
    }
}

fn snares(ctx: &Ctx, seats: &mut [Seat]) -> usize {
    if !seats.iter().any(|s| s.power.trap.is_some() && s.active()) {
        return 0;
    }
    let radius = blocks(ctx, "trap_radius", 1, 4);
    let ticks = duration(ctx, "trap_seconds", 3);
    let until = ctx.tick().saturating_add(u64::from(ticks));
    let mut hits = 0;
    for i in 0..seats.len() {
        if !seats[i].ghost || !seats[i].active() || seats[i].camp.fading() {
            continue;
        }
        let pos = seats[i].pos;
        if snare_at(seats, pos, radius, until) {
            seats[i].power.hindered_until = until;
            hinder(ctx, &seats[i], ticks);
            hits += 1;
        }
    }
    hits
}

impl Wisp {
    fn at(self, now: u64) -> Vec3 {
        let elapsed = now
            .saturating_sub(self.launched)
            .min(u64::from(self.flight));
        let t = elapsed as f64 / f64::from(self.flight);
        Vec3 {
            x: self.start.x + (self.end.x - self.start.x) * t,
            y: self.start.y + (self.end.y - self.start.y) * t + 0.9 + t * (1.0 - t),
            z: self.start.z + (self.end.z - self.start.z) * t,
        }
    }
}

pub(super) fn following_trail(seat: &Seat, now: u64) -> bool {
    seat.kind == Some(Kind::Locksmith) && !seat.opened && now < seat.power.hint_until
}

fn trail(seat: &Seat) -> Dust {
    let target = seat.target();
    // Only the first few blocks need to be bright. A fresh segment
    // follows the locksmith as they walk, even across a large house.
    let start = Vec3 {
        y: seat.pos.y + 0.6,
        ..seat.pos
    };
    let length = distance2(start, target).sqrt();
    let fraction = 1.0_f64.min(6.0 / length.max(1.0));
    Dust::point(start, 12, 0xffdf83).line_to(Vec3 {
        x: start.x + (target.x - start.x) * fraction,
        y: start.y + (target.y - start.y) * fraction,
        z: start.z + (target.z - start.z) * fraction,
    })
}

/// Reserve 12 effects in the main tick. Traps come first. Overlapping heal
/// pulses carry forward, while a skipped trail gets a fresh segment next time.
/// Three wisps and three private trails together cost 48 dust samples.
pub(super) fn tick(ctx: &Ctx, seats: &mut [Seat], house: Option<Vec3>) {
    let now = ctx.tick();
    let mut left = 12 - snares(ctx, seats);
    for seat in seats.iter_mut() {
        if seat.power.pending_heal > 0.0 && left > 0 {
            let hp = std::mem::take(&mut seat.power.pending_heal);
            if seat.active() {
                check(ctx, ctx.heal(seat.id, hp));
                left -= 1;
            }
        }
    }

    let mut samples = 48;
    for i in 0..seats.len() {
        let seat = &seats[i];
        if seat.ghost {
            if let Some(wisp) = seat.power.wisp
                && left > 0
                && samples >= 4
            {
                check(
                    ctx,
                    ctx.particles(None, Dust::point(wisp.at(now), 4, 0x8befea)),
                );
                samples -= 4;
                left -= 1;
            }
        } else if seat.active() && seat.power.hint_until > now {
            if seat.kind == Some(Kind::Medium) {
                let nearest = seats
                    .iter()
                    .filter(|s| s.ghost && s.active() && !s.camp.fading())
                    .map(|s| s.pos)
                    .min_by(|a, b| distance2(seat.pos, *a).total_cmp(&distance2(seat.pos, *b)));
                seats[i].power.sensed = nearest.or(house);
            } else if !seat.opened && now % 5 == i as u64 % 5 && left > 0 && samples >= 12 {
                check(ctx, ctx.particles(Some(seat.id), trail(seat)));
                samples -= 12;
                left -= 1;
            }
        }
    }
}

pub(super) fn lights_on(seat: &mut Seat) {
    if seat.kind == Some(Kind::Locksmith) {
        seat.power.hint_until = 0;
    }
}
