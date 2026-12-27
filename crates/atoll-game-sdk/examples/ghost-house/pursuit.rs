//! Translate the host's boundary sample into one pure step, then deliver
//! damage and private cues. None of the queries use a synthetic handle.

use super::{
    Gear, Manor, Round, SECOND, Seat, abilities, assets, check, combat,
    house::{Frame, Noise, Person},
    manor::distance2,
};
use atoll_game_sdk::{Ctx, DownInfo, PlayerId, Sound, Status, Vec3};

fn eye(at: Vec3) -> Vec3 {
    Vec3 {
        y: at.y + 1.62,
        ..at
    }
}

// A return survey can span multiple ticks. A ray is reusable only for
// the same endpoints during this absence. No human ghost can slam doors
// in a house hunt and candle and lamp changes preserve collision.
#[derive(Default)]
pub(super) struct Survey {
    rays: Vec<Option<Ray>>,
}

struct Ray {
    from: Vec3,
    next: Vec3,
    hidden: Option<bool>,
}

impl Survey {
    fn unseen(
        &mut self,
        ctx: &Ctx,
        site: usize,
        at: Vec3,
        people: &[Person],
        left: &mut u8,
    ) -> Option<bool> {
        let target = eye(at);
        let start = site * 16;
        if self.rays.len() < start + 16 {
            self.rays.resize_with(start + 16, || None);
        }
        for (i, person) in people.iter().enumerate() {
            let from = eye(person.pos);
            let slot = &mut self.rays[start + i];
            if slot.as_ref().is_some_and(|ray| ray.from != from) {
                *slot = None;
            }
            let ray = slot.get_or_insert(Ray {
                from,
                next: from,
                hidden: None,
            });
            while ray.hidden.is_none() {
                let p = ray.next;
                let d = distance2(p, target).sqrt();
                // Stay just below the host's 32-block maximum per ray.
                let q = if d <= 31. {
                    target
                } else {
                    Vec3 {
                        x: p.x + (target.x - p.x) * 31. / d,
                        y: p.y + (target.y - p.y) * 31. / d,
                        z: p.z + (target.z - p.z) * 31. / d,
                    }
                };
                *left = left.checked_sub(1 + (distance2(p, q).sqrt() / 8.).ceil() as u8)?;
                if !ctx.line_clear(p, q).ok()? {
                    ray.hidden = Some(true);
                } else if q == target {
                    ray.hidden = Some(false);
                } else {
                    ray.next = q;
                }
            }
            if ray.hidden == Some(false) {
                return Some(false);
            }
        }
        Some(true)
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
    // A turn is audible regardless of motion. Leave its query units for
    // continuous checks of the plate, including on a full co-op roster.
    let (sneak, run, swing) = if s.opening.is_some() && !lights {
        (false, false, false)
    } else {
        match ctx.motion(s.id) {
            Ok(Some((sneak, run, count))) => {
                let swing = s.swings.replace(count).is_some_and(|last| count != last);
                (sneak, run, swing)
            }
            Ok(None) => (step < 0.08, step >= 0.24, false),
            Err(_) => (true, false, false),
        }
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
            tested += 1;
            if tested == 4 {
                return;
            }
        }
    }
}

fn touch(
    ctx: &Ctx,
    r: &mut Round,
    gear: &Gear,
    player: PlayerId,
    from: Vec3,
    face: bool,
    living: usize,
) {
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
        // The shared capture path owns both the face and its scream.
        return;
    }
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
                "It’s gone for {}s · {:.0} health left",
                tuning.absence(living),
                health
            ),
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

pub(super) fn tick(
    ctx: &Ctx,
    r: &mut Round,
    manor: &Manor,
    gear: &Gear,
    people: &mut Vec<Person>,
    survey: &mut Survey,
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
    let victim = hunter.step(manor, frame);
    if at.is_none() {
        let mut left = 15;
        hunter.hidden_return(manor, now, people, |site, pos| {
            survey.unseen(ctx, site, pos, people, &mut left)
        });
    } else {
        survey.rays.clear();
    }
    if let (Some(player), Some(from)) = (victim, at) {
        touch(ctx, r, gear, player, from, face, people.len());
    }
}
