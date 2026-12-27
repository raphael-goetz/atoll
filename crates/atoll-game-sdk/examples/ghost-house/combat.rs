//! The engine decides ordinary hits. Lethal hits become Down notifications.
//! The guest records one death and puts the victim into spectator mode.

use super::{Life, Phase, Round, Seat, assets, check, gear::Gear};
use atoll_game_sdk::{Ctx, DownInfo, PlayerId, Restrictions, Status, Weather, progress::Outcome};

const GHOST: u8 = 1;
const HAUNTED: u8 = 2;

pub(super) fn protect(ctx: &Ctx) {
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
}

pub(super) fn begin(ctx: &Ctx) {
    protect(ctx);
    check(ctx, ctx.sky(18_000, Weather::Thunder));
    check(ctx, ctx.intercept(true));
    for from in [GHOST, HAUNTED] {
        for to in [GHOST, HAUNTED] {
            check(ctx, ctx.allow_damage(from, to, false));
        }
    }
}

// These changes outlive a callback. Keep only refused requests, and
// discard player-specific ones when the host releases the old session.
#[derive(Clone, Copy)]
enum Change {
    Free(PlayerId),
    Reveal(PlayerId, PlayerId),
    Light(PlayerId),
    Damage(u8, u8, bool),
}

impl Change {
    fn apply(self, ctx: &Ctx) -> bool {
        match self {
            Self::Free(id) => ctx.hold(id, false),
            Self::Reveal(id, viewer) => ctx.hide(id, Some(viewer), false),
            Self::Light(id) => ctx.effect(id, Status::Darkness, 0, 1),
            Self::Damage(from, to, enabled) => ctx.allow_damage(from, to, enabled),
        }
        .is_ok()
    }
}

#[derive(Default)]
pub(super) struct Changes(Vec<Change>);

impl Changes {
    fn request(&mut self, ctx: &Ctx, change: Change) {
        if !change.apply(ctx) {
            self.0.push(change);
        }
    }

    pub(super) fn leave(&mut self, id: PlayerId) {
        self.0.retain(|c| match *c {
            Change::Free(p) | Change::Light(p) => p != id,
            Change::Reveal(p, viewer) => p != id && viewer != id,
            Change::Damage(..) => true,
        });
    }

    pub(super) fn retry(&mut self, ctx: &Ctx) {
        let mut left = 4;
        self.0.retain(|c| {
            if left == 0 {
                return true;
            }
            left -= 1;
            !c.apply(ctx)
        });
    }

    pub(super) fn phase(&mut self, ctx: &Ctx, round: &Round) {
        match round.phase {
            Phase::Hiding => {}
            Phase::Hunt => {
                for ghost in round.seats.iter().filter(|s| s.ghost && s.until.is_none()) {
                    self.request(ctx, Change::Free(ghost.id));
                    // Blindness also expires on its own at this boundary.
                    check(ctx, ctx.effect(ghost.id, Status::Blindness, 0, 1));
                    for other in round.seats.iter().filter(|s| !s.ghost && s.until.is_none()) {
                        self.request(ctx, Change::Reveal(other.id, ghost.id));
                    }
                }
                self.request(ctx, Change::Damage(GHOST, HAUNTED, true));
            }
            Phase::Escape => {
                self.request(ctx, Change::Damage(HAUNTED, GHOST, true));
                for seat in round.seats.iter().filter(|s| !s.ghost && s.active()) {
                    self.request(ctx, Change::Light(seat.id));
                }
            }
            Phase::End => {
                self.0.retain(|c| !matches!(c, Change::Damage(..)));
                self.request(ctx, Change::Damage(GHOST, HAUNTED, false));
                self.request(ctx, Change::Damage(HAUNTED, GHOST, false));
            }
        }
    }
}

pub(super) fn spawn(ctx: &Ctx, s: &Seat, round: &Round) {
    let id = s.id;
    check(ctx, ctx.side(id, if s.ghost { GHOST } else { HAUNTED }));
    check(ctx, ctx.teleport(id, s.pos));
    if s.ghost {
        check(ctx, ctx.set_health(id, s.hp));
        if round.phase == Phase::Hiding {
            check(ctx, ctx.hold(id, true));
            check(
                ctx,
                ctx.effect(
                    id,
                    Status::Blindness,
                    round.deadline.saturating_sub(ctx.tick()) as u32,
                    1,
                ),
            );
        }
    } else if round.hunter.is_some() {
        if ctx.tick() < s.dark_until {
            check(
                ctx,
                ctx.effect(id, Status::Darkness, (s.dark_until - ctx.tick()) as u32, 1),
            );
        }
    } else if matches!(round.phase, Phase::Hiding | Phase::Hunt) {
        check(ctx, ctx.effect(id, Status::Darkness, 72_000, 1));
    }
}

pub(super) fn watch(ctx: &Ctx, id: PlayerId) -> bool {
    // Spectators are already invisible to anyone still playing.
    ctx.watch(id, true).is_ok()
}

pub(super) fn watch_late(ctx: &Ctx, id: PlayerId) -> bool {
    if !watch(ctx, id) {
        return false;
    }
    check(ctx, ctx.send(id, "The round has started. You can watch."));
    true
}

fn watching(ctx: &Ctx, round: &Round, i: usize) {
    let seat = &round.seats[i];
    if round.phase == Phase::End
        || !round
            .seats
            .iter()
            .any(|s| s.ghost == seat.ghost && s.life == Life::Alive)
    {
        return;
    }
    let message = if seat.ghost {
        "Your hunt is over. You can watch."
    } else if seat.life == Life::Escaped {
        "Escaped · Look straight down for one second to knock."
    } else {
        "Lost soul · Look straight down for one second to knock."
    };
    check(ctx, ctx.send(seat.id, message));
}

fn awaiting_click(ctx: &Ctx, id: PlayerId) -> bool {
    ctx.health(id).is_ok_and(|hp| hp.current <= 0.0)
}

// Never ask the engine to watch or revive a dead body. An intercepted
// hit, in contrast, leaves one point of health and gets an immediate
// answer. Retry a refused transition without counting another death.
pub(super) fn resume(ctx: &Ctx, round: &mut Round, gear: &Gear) {
    // A watch costs eight packets per roster member.
    // Six such changes leave a quarter of the 1,024-recipient budget
    // for the clock and cues, even when sixteen people finish together.
    let mut remaining = 6;
    for i in 0..round.seats.len() {
        let s = &mut round.seats[i];
        if !s.pending_body || s.until.is_some() || awaiting_click(ctx, s.id) {
            continue;
        }
        if s.life == Life::Escaped {
            if remaining == 0 {
                break;
            }
            remaining -= 1;
            // Escaping keeps the current kit and needs no lost-soul reset.
            if watch(ctx, s.id) {
                s.pending_body = false;
                watching(ctx, round, i);
            }
            continue;
        }
        if remaining < 2 {
            break;
        }
        remaining -= 2;
        if s.life != Life::Alive || round.phase == Phase::End {
            if watch(ctx, s.id) {
                s.pending_body = false;
                gear.equip(ctx, s, round.phase);
                check(ctx, ctx.effect(s.id, Status::Darkness, 0, 1));
                watching(ctx, round, i);
            }
            continue;
        }
        if let Err(error) = ctx.revive(s.id, s.pos) {
            check(ctx, Err(error));
            continue;
        }
        s.pending_body = false;
        s.resume_at = ctx.tick() + 1;
        s.previous = s.pos;
        s.swings = None;
        s.hp.current = s.hp.maximum;
        gear.enter(ctx, s, round.phase);
        spawn(ctx, &round.seats[i], round);
        if round.phase == Phase::Hiding {
            conceal(ctx, round, i);
        }
    }
}

// Blindness alone leaves a small clear radius. Conceal nearby players too,
// including either end of a pair restored after a disconnect.
pub(super) fn conceal(ctx: &Ctx, round: &Round, i: usize) {
    let s = &round.seats[i];
    for other in round
        .seats
        .iter()
        .filter(|o| o.active() && o.ghost != s.ghost)
    {
        let (subject, viewer) = if s.ghost { (other, s) } else { (s, other) };
        check(ctx, ctx.hide(subject.id, Some(viewer.id), true));
    }
}

pub(super) fn catch(ctx: &Ctx, round: &mut Round, gear: &Gear, down: DownInfo, face: bool) {
    let player = down.player;
    if eliminate(ctx, round, gear, down) && face {
        super::haunting::caught(ctx, player, gear.released());
    }
}

fn eliminate(ctx: &Ctx, round: &mut Round, gear: &Gear, down: DownInfo) -> bool {
    let Some(i) = round.seat(down.player) else {
        return false;
    };
    let ghost = round.seats[i].ghost;
    if !round.seats[i].active() {
        return false;
    }
    if !matches!(round.phase, Phase::Hunt | Phase::Escape)
        || (ghost && round.phase != Phase::Escape)
    {
        // Fall damage can still reach a player during a protected phase.
        let s = &mut round.seats[i];
        s.opening = None;
        s.pending_body =
            awaiting_click(ctx, down.player) || ctx.revive(down.player, s.pos).is_err();
        return false;
    }
    if let Some(attacker) = down.attacker.and_then(|id| round.seat(id)) {
        let killer = &mut round.seats[attacker];
        if killer.ghost != ghost && killer.life != Life::Left {
            killer.kills += 1;
            score(ctx, killer.id, Score::Kills, killer.kills as i32);
            stat(ctx, killer.id, "kills", 1);
        }
    }
    let s = &mut round.seats[i];
    s.life = Life::Dead;
    s.opening = None;
    score(ctx, s.id, Score::Deaths, 1);
    stat(ctx, s.id, "deaths", 1);
    s.pending_body = awaiting_click(ctx, s.id) || !watch(ctx, s.id);
    if !s.pending_body {
        gear.equip(ctx, s, round.phase);
        check(ctx, ctx.effect(s.id, Status::Darkness, 0, 1));
        watching(ctx, round, i);
    }
    !ghost
}

pub(super) enum Score {
    Keys,
    Locks,
    Escapes,
    Kills,
    Deaths,
}

pub(super) fn check_scoreboard(ctx: &Ctx) -> Result<(), String> {
    if let Some(setting) = ctx.setting("scoreboard") {
        let names: Vec<_> = setting.split_whitespace().collect();
        if names.len() != assets::SCOREBOARD.len()
            || names.iter().enumerate().any(|(i, name)| {
                name.len() > 16
                    || names[..i].contains(name)
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            })
        {
            return Err("Choose five different scoreboard names of 1 to 16 lowercase letters, digits or underscores.".into());
        }
    }
    Ok(())
}

// Stats and scores are raw imported WIT functions. The SDK's native player
// mock records equipment and results, but has no durable progress store.
pub(super) fn score(ctx: &Ctx, id: PlayerId, objective: Score, value: i32) {
    let i = objective as usize;
    let name = ctx
        .setting("scoreboard")
        .and_then(|s| s.split_whitespace().nth(i))
        .unwrap_or(assets::SCOREBOARD[i]);
    #[cfg(target_arch = "wasm32")]
    check(ctx, atoll_game_sdk::scores::set_score(name, id, value));
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (name, id, value);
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
    let mut result = Outcome::winner(v.winner()).summary(v.reason());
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
