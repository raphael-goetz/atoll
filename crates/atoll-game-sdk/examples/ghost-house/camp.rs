//! A human ghost may pass a goal or chase someone there. Staying at the
//! same live objective for ten seconds gives its defenders a way through.

use super::{Life, Manor, Phase, Round, SECOND, Seat, check, manor::distance2};
use atoll_game_sdk::{Ctx, Vec3};

#[derive(Clone, Copy, Debug, Default)]
pub(super) enum Camp {
    #[default]
    Away,
    Guarding {
        goal: Vec3,
        since: u64,
        warned: bool,
    },
    Fading {
        to: Vec3,
        until: Option<u64>,
        watching: bool,
    },
}

impl Camp {
    pub(super) fn fading(self) -> bool {
        matches!(self, Self::Fading { .. })
    }
}

fn nearby(round: &Round, manor: &Manor, seat: &Seat) -> Option<Vec3> {
    let near = |p: Vec3| {
        (p.y - seat.pos.y).abs() <= 2. && (p.x - seat.pos.x).hypot(p.z - seat.pos.z) <= 3.
    };
    let available = |p: Vec3| match round.phase {
        Phase::Hunt => round
            .seats
            .iter()
            .any(|s| !s.ghost && s.life == Life::Alive && !s.opened && s.lock_at == p),
        Phase::Escape => manor.exits.contains(&p),
        _ => false,
    };
    // Do not reset a timer just because a second plate came into range.
    if let Camp::Guarding { goal, .. } = seat.camp
        && near(goal)
        && available(goal)
    {
        return Some(goal);
    }
    match round.phase {
        Phase::Hunt => round
            .seats
            .iter()
            .find(|s| !s.ghost && s.life == Life::Alive && !s.opened && near(s.lock_at))
            .map(|s| s.lock_at),
        Phase::Escape => manor.exits.iter().copied().find(|&p| near(p)),
        _ => None,
    }
}

// A voluntary spectator is invisible to players and cannot give or take
// damage. Leaving this mode preserves health. Never revive or refill a ghost.
fn pull(ctx: &Ctx, seat: &mut Seat) {
    let Camp::Fading {
        to,
        until,
        watching,
    } = &mut seat.camp
    else {
        return;
    };
    if !*watching {
        if ctx.watch(seat.id, true).is_err() {
            return;
        }
        *watching = true;
        if until.is_none() {
            *until = Some(ctx.tick() + 2 * SECOND);
            check(
                ctx,
                ctx.send(seat.id, "The house pulls you away for two seconds."),
            );
        }
    }
    if until.is_none_or(|end| ctx.tick() < end) || ctx.watch(seat.id, false).is_err() {
        return;
    }
    *watching = false;
    if ctx.teleport(seat.id, *to).is_err() {
        *watching = ctx.watch(seat.id, true).is_ok();
        return;
    }
    seat.pos = *to;
    seat.previous = *to;
    seat.resume_at = ctx.tick() + 1;
    seat.camp = Camp::Away;
}

pub(super) fn restore(ctx: &Ctx, seat: &mut Seat) {
    if let Camp::Fading { watching, .. } = &mut seat.camp {
        *watching = false;
        pull(ctx, seat);
    }
}

pub(super) fn tick(ctx: &Ctx, round: &mut Round, manor: &Manor) {
    for i in 0..round.seats.len() {
        let seat = &round.seats[i];
        if !seat.ghost || !seat.active() {
            continue;
        }
        if seat.camp.fading() {
            pull(ctx, &mut round.seats[i]);
            continue;
        }
        let Some(goal) = nearby(round, manor, seat) else {
            round.seats[i].camp = Camp::Away;
            continue;
        };
        let (since, mut warned) = match seat.camp {
            Camp::Guarding {
                goal: old,
                since,
                warned,
            } if old == goal => (since, warned),
            _ => (ctx.tick(), false),
        };
        let elapsed = ctx.tick().saturating_sub(since);
        if elapsed >= 10 * SECOND {
            let Some(to) = manor
                .ghosts
                .iter()
                .copied()
                .max_by(|a, b| distance2(*a, goal).total_cmp(&distance2(*b, goal)))
            else {
                continue;
            };
            let seat = &mut round.seats[i];
            seat.camp = Camp::Fading {
                to,
                until: None,
                watching: false,
            };
            pull(ctx, seat);
            continue;
        }
        if !warned && elapsed >= 6 * SECOND {
            warned = ctx
                .send(
                    seat.id,
                    "Move away from this spot or the house will pull you away.",
                )
                .is_ok();
        }
        round.seats[i].camp = Camp::Guarding {
            goal,
            since,
            warned,
        };
    }
}
