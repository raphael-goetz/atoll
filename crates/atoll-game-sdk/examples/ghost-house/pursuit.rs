//! Translate a boundary sample into one step for the house. No synthetic
//! player handles cross the host boundary.

use super::{
    Gear, Manor, Phase, Round, SECOND, Seat, abilities, assets, check, combat,
    house::{Hunter, Noise, Person},
    manor::distance2,
};
use atoll_game_sdk::{Ctx, PlayerId, Sound, Vec3};

fn eye(at: Vec3) -> Vec3 {
    Vec3 {
        y: at.y + 1.62,
        ..at
    }
}

fn aimed(ctx: &Ctx, player: PlayerId, from: Vec3, at: Vec3) -> bool {
    let d2 = distance2(from, at);
    // The figure can overlap the player. A close swing still needs a
    // clear ray, but there may no longer be a direction to look in.
    if d2 <= 1.5 * 1.5 {
        return true;
    }
    if d2 > 3. * 3. {
        return false;
    }
    let Ok(v) = ctx.look(player) else {
        return false;
    };
    let dot = (at.x - from.x) * v.x + (at.y - from.y) * v.y + (at.z - from.z) * v.z;
    dot >= 0. && d2 - dot * dot <= 0.7 * 0.7
}

fn hit(ctx: &Ctx, hunter: &mut Hunter, seat: &mut Seat) {
    abilities::reveal(ctx, seat);
    hunter.hit(ctx.tick(), seat.id);
    check(ctx, ctx.broadcast(&format!("Hit {} of 3", hunter.hits)));
}

// Display props have no attack hitbox. The candlestick's use action
// works even on clients that cannot report a main-hand swing.
pub(super) fn strike(ctx: &Ctx, r: &mut Round, player: PlayerId) {
    if r.phase != Phase::Lights || ctx.tick() > r.deadline {
        return;
    }
    let Some(i) = r.seat(player) else { return };
    let Some(hunter) = &mut r.hunter else { return };
    if let Some(at) = hunter.at
        && r.seats[i].active()
        && let Ok(pos) = ctx.position(player)
        && aimed(ctx, player, pos, at)
        && ctx.line_clear(eye(pos), eye(at)).unwrap_or(false)
    {
        hit(ctx, hunter, &mut r.seats[i]);
    }
}

fn sample(ctx: &Ctx, s: &mut Seat, at: Option<Vec3>, lights: bool) -> Person {
    let step = (s.pos.x - s.previous.x).hypot(s.pos.z - s.previous.z);
    s.previous = s.pos;
    // Leave motion query units for checking the aim of players turning keys.
    let mut blow = false;
    let noise = if s.opening.is_some() {
        Noise::Turn
    } else {
        let (sneak, run) = match ctx.motion(s.id) {
            Ok(Some((sneak, run, count))) => {
                let swing = s.swings.replace(count).is_some_and(|last| count != last);
                blow = lights && swing && at.is_some_and(|p| aimed(ctx, s.id, s.pos, p));
                (sneak, run)
            }
            Ok(None) => (step < 0.08, step >= 0.24),
            Err(_) => (true, false),
        };
        if step < 0.001 || sneak {
            Noise::Quiet
        } else if run {
            Noise::Run
        } else {
            Noise::Walk
        }
    };
    Person {
        id: s.id,
        pos: s.pos,
        noise,
        hidden: abilities::concealed(s, ctx.tick()),
        clear: false,
        blow,
    }
}

// One point test and four rays cost at most 13 world-view units. Keep
// the nearest player in reach and rotate the remaining sight samples.
fn sight(ctx: &Ctx, at: Vec3, people: &mut [Person]) {
    if people.is_empty() {
        return;
    }
    let start = ctx.tick() as usize % people.len();
    people.rotate_left(start);
    people.sort_by_key(|p| {
        let d = distance2(at, p.pos);
        if d <= 1. && !p.hidden {
            (0, d.to_bits(), p.id)
        } else if p.blow {
            (1, 0, 0)
        } else {
            (2, 0, 0)
        }
    });
    for p in people
        .iter_mut()
        .filter(|p| distance2(at, p.pos) <= 16. * 16.)
        .take(4)
    {
        p.clear = ctx.line_clear(eye(at), eye(p.pos)).unwrap_or(false);
    }
}

fn touch(ctx: &Ctx, r: &mut Round, gear: &Gear, player: PlayerId, from: Vec3) {
    let Some(i) = r.seat(player) else { return };
    let s = &mut r.seats[i];
    let health = s.hp.current - r.settings.damage;
    if health <= 0. {
        combat::caught(ctx, r, gear, i, Some("The house".into()));
        return;
    }
    super::objectives::interrupt(ctx, s, super::objectives::HIT);
    s.hp.current = health;
    check(ctx, ctx.set_health(player, s.hp));
    abilities::hit_speed(ctx, s);
    let (dx, dz) = (s.pos.x - from.x, s.pos.z - from.z);
    let length = dx.hypot(dz);
    let (x, z) = if length > 0.001 {
        (dx / length, dz / length)
    } else {
        (0., 1.)
    };
    check(
        ctx,
        ctx.push(
            player,
            Vec3 {
                x: 0.55 * x,
                y: 0.28,
                z: 0.55 * z,
            },
        ),
    );
    check(
        ctx,
        ctx.sound(
            Some(player),
            Sound::new(assets::sound(assets::SCREAM, gear.released())),
        ),
    );
}

pub(super) fn tick(ctx: &Ctx, r: &mut Round, manor: &Manor, gear: &Gear, people: &mut Vec<Person>) {
    let Some(hunter) = &mut r.hunter else { return };
    let now = ctx.tick();
    let elapsed = now.saturating_sub(r.since);
    hunter.bright = r.lights && (elapsed < 3 * SECOND || elapsed % (15 * SECOND) < SECOND);
    let at = hunter.at;
    people.clear();
    for s in r.seats.iter_mut().filter(|s| s.active()) {
        people.push(sample(ctx, s, at, r.lights));
    }
    let mut solid = false;
    if let Some(at) = at {
        solid = !ctx.line_clear(eye(at), eye(at)).unwrap_or(false);
        if solid {
            hunter.warned.clear();
            if now.is_multiple_of(SECOND) {
                check(ctx, ctx.sound(None, Sound::new(assets::RAP).at(eye(at))));
            }
        } else {
            sight(ctx, at, people);
            if r.lights && now <= r.deadline {
                if let Some(p) = people.iter().find(|p| p.clear && p.blow)
                    && let Some(s) = r.seats.iter_mut().find(|s| s.id == p.id)
                {
                    hit(ctx, hunter, s);
                    return;
                }
                let in_reach = |p: &Person| p.clear && distance2(at, p.pos) <= 1.5 * 1.5;
                hunter
                    .warned
                    .retain(|id| people.iter().any(|p| p.id == *id && in_reach(p)));
                for p in people.iter().filter(|p| in_reach(p)) {
                    if hunter.warned.contains(&p.id) {
                        if now.is_multiple_of(SECOND) {
                            check(ctx, ctx.action_bar(Some(p.id), "Strike now"));
                        }
                    } else if ctx.action_bar(Some(p.id), "Strike now").is_ok() {
                        hunter.warned.push(p.id);
                    }
                }
            }
        }
    }
    // The final sample accepts the same strike as the last input batch.
    // The house gets no extra step after the clock runs out.
    if now < r.deadline
        && let (Some(player), Some(from)) = (hunter.step(manor, now, r.lights, solid, people), at)
    {
        touch(ctx, r, gear, player, from);
    }
}
