//! Translate the host's boundary sample into one pure step, then deliver
//! damage and private cues. None of the queries use a synthetic handle.

use super::{
    Gear, Manor, Round, SECOND, Seat, abilities, assets, check, combat,
    house::{Frame, Noise, Person},
    manor::distance2,
};
use atoll_game_sdk::{Ctx, DownInfo, Dust, PlayerId, Sound, Status, Vec3};

fn eye(at: Vec3) -> Vec3 {
    Vec3 {
        y: at.y + 1.62,
        ..at
    }
}

fn aimed(ctx: &Ctx, seat: &Seat, at: Vec3) -> bool {
    let d2 = distance2(seat.pos, at);
    if d2 > 3.0 * 3.0 {
        return false;
    }
    let Ok(v) = ctx.look(seat.id) else {
        return false;
    };
    let dot = (at.x - seat.pos.x) * v.x + (at.y - seat.pos.y) * v.y + (at.z - seat.pos.z) * v.z;
    dot >= 0.0 && d2 - dot * dot <= 0.7 * 0.7
}

fn sample(ctx: &Ctx, s: &mut Seat, at: Option<Vec3>, lights: bool) -> Person {
    let step = (s.pos.x - s.previous.x).hypot(s.pos.z - s.previous.z);
    s.previous = s.pos;
    // Scripted worlds can supply only positions. Real clients have exact
    // input flags, so a delayed sneak packet never sounds like a sprint.
    let (sneak, run, swing) = match ctx.motion(s.id) {
        Ok(Some((sneak, run, count))) => {
            let swing = s.swings.replace(count).is_some_and(|last| count != last);
            (sneak, run, swing)
        }
        Ok(None) => (step < 0.08, step >= 0.24, false),
        Err(_) => (true, false, false),
    };
    let noise = if s.opening.is_some() {
        Noise::Turn
    } else if step < 0.001 || sneak {
        Noise::Quiet
    } else if run {
        Noise::Run
    } else {
        Noise::Walk
    };
    Person {
        id: s.id,
        pos: s.pos,
        noise,
        hidden: abilities::concealed(s, ctx.tick()),
        clear: false,
        blow: lights && swing && at.is_some_and(|p| aimed(ctx, s, p)),
        lock: (!s.opened && !lights).then_some(s.lock_at),
    }
}

// One small replacement point for a gliding model. A viewer behind a wall
// receives no particles. Four samples per viewer, at most four viewers.
fn draw(ctx: &Ctx, viewer: PlayerId, at: Vec3) {
    let bottom = Vec3 {
        y: at.y + 0.22,
        ..at
    };
    let mut dust = Dust::point(bottom, 4, 0xd4eff2).line_to(eye(at));
    dust.spread = 0.07;
    check(ctx, ctx.particles(Some(viewer), dust));
}

fn sight(ctx: &Ctx, at: Vec3, people: &mut [Person], range: u32) {
    if people.is_empty() {
        return;
    }
    // A close brush needs a fresh test on every tick. Swinging takes next
    // priority. Rotate everyone else, drawing only on the tested side.
    let nearest = people
        .iter()
        .enumerate()
        .filter(|(_, p)| distance2(at, p.pos) <= 2.25)
        .min_by(|(_, a), (_, b)| distance2(at, a.pos).total_cmp(&distance2(at, b.pos)))
        .map(|(i, _)| i);
    let len = people.len();
    // The nearest viewer can take one place every tick. Advance by one
    // so that no fourth seat is permanently skipped on a full roster.
    let start = ctx.tick() as usize % len;
    let mut left = 14;
    let mut tested = 0;
    for priority in 0..3 {
        for offset in 0..len {
            let i = (start + offset) % len;
            let p = &mut people[i];
            let rank = if nearest == Some(i) {
                0
            } else if p.blow {
                1
            } else {
                2
            };
            if rank != priority {
                continue;
            }
            let d = distance2(at, p.pos).sqrt();
            let cost = 1 + (d / 8.0).ceil() as i32;
            if d > f64::from(range.max(16)) || cost > left {
                continue;
            }
            left -= cost;
            p.clear = ctx.line_clear(eye(at), eye(p.pos)).unwrap_or(false);
            if p.clear && (len > 4 || (ctx.tick() + i as u64).is_multiple_of(3)) {
                draw(ctx, p.id, at);
            }
            tested += 1;
            if tested == 4 {
                return;
            }
        }
    }
}

fn touch(ctx: &Ctx, r: &mut Round, gear: &Gear, player: PlayerId, from: Vec3, face: bool) {
    let Some(i) = r.seat(player) else { return };
    let Some(hunter) = &r.hunter else { return };
    let tuning = hunter.tuning;
    let s = &mut r.seats[i];
    s.opening = None;
    let health = s.hp.current - tuning.touch_damage as f32;
    if health <= 0.0 {
        combat::catch(
            ctx,
            r,
            gear,
            DownInfo {
                player,
                attacker: None,
            },
            face,
        );
        if face {
            return; // The face already carries the scream.
        }
    } else {
        s.hp.current = health;
        check(ctx, ctx.set_health(player, s.hp));
        let ticks = tuning.touch_dark * SECOND as u32;
        s.dark_until = ctx.tick() + u64::from(ticks);
        check(ctx, ctx.effect(player, Status::Darkness, ticks, 1));
        let (dx, dz) = (s.pos.x - from.x, s.pos.z - from.z);
        let length = dx.hypot(dz);
        let (x, z) = if length > 0.001 {
            (dx / length, dz / length)
        } else {
            (0.0, 1.0)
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
            ctx.send(
                player,
                &format!(
                    "It’s gone for {}s. Go for the lock or exit!",
                    tuning.gone_seconds
                ),
            ),
        );
    }
    check(
        ctx,
        ctx.sound(
            Some(player),
            Sound::new(assets::sound(assets::SCREAM, gear.released())),
        ),
    );
}

pub(super) fn tick(
    ctx: &Ctx,
    r: &mut Round,
    manor: &Manor,
    gear: &Gear,
    people: &mut Vec<Person>,
    face: bool,
) {
    let Some(hunter) = &mut r.hunter else { return };
    let now = ctx.tick();
    let at = hunter.at;
    let tuning = hunter.tuning;
    people.clear();
    for s in r.seats.iter_mut().filter(|s| s.active()) {
        people.push(sample(ctx, s, at, r.lights));
    }
    let mut frame = Frame {
        now,
        lights: r.lights,
        solid: false,
        arrow: false,
        snare: 0,
        people: &[],
    };
    if let Some(at) = at {
        frame.solid = !ctx.line_clear(eye(at), eye(at)).unwrap_or(false);
        if frame.solid {
            let interval = u64::from(tuning.scratch_ticks);
            // A thin wall can take less than a second to cross. Warn the
            // first listener on entry and spread a crowd across eight ticks.
            if !hunter.resting(now) {
                let reach = f64::from(tuning.scratch_range).powi(2);
                for listener in r
                    .seats
                    .iter_mut()
                    .filter(|s| {
                        s.active() && now >= s.scratch_after && distance2(at, s.pos) <= reach
                    })
                    .take(2)
                {
                    check(
                        ctx,
                        ctx.sound(
                            Some(listener.id),
                            Sound::new(assets::sound(assets::RAP, gear.released())).at(eye(at)),
                        ),
                    );
                    listener.scratch_after = now + interval;
                }
            }
        } else {
            sight(ctx, at, people, tuning.see_range);
            frame.arrow = r.lights
                && ctx
                    .arrow_crossed(
                        Vec3 {
                            y: at.y + 1.0,
                            ..at
                        },
                        0.95,
                    )
                    .unwrap_or(false);
            frame.snare = abilities::snare_house(ctx, &mut r.seats, at);
        }
    }
    frame.people = people;
    if let Some(player) = hunter.step(manor, frame)
        && let Some(from) = at
    {
        touch(ctx, r, gear, player, from, face);
    }
}
