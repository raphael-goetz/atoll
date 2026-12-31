//! Ghost House, a seeded hunt for one to sixteen players.
//! The round owns decisions. These callbacks translate them into effects.

mod abilities;
mod assets;
mod body;
mod combat;
mod gear;
mod haunting;
mod house;
mod manor;
mod objectives;
mod pursuit;
mod route;
mod rules;
mod safety;
mod screen;

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests;

use atoll_game_sdk::{Ctx, Game, HostError, InputEvent, PlayerId, RoundOutcome, error_name};
use gear::Gear;
use haunting::{Haunting, Presence};
use manor::Manor;
use rules::{Life, Phase, Round, SECOND, Seat, Settings};

struct House {
    settings: Settings,
    manor: Manor,
    gear: Gear,
    round: Option<Round>,
    haunting: Option<Haunting>,
    body: body::Body,
    present: Vec<Presence>,
    waiting_until: Option<u64>,
    signals: Vec<house::Person>,
    pending_watchers: Vec<PlayerId>,
}

fn check(ctx: &Ctx, result: Result<(), HostError>) {
    if let Err(error) = result {
        ctx.log(error_name(error));
    }
}

// Spend at most two inventories in one callback. A full roster is equipped
// in under half a second, before the shortest kit selection closes.
fn setup(ctx: &Ctx, r: &mut Round, gear: &Gear) {
    for s in r
        .seats
        .iter_mut()
        .filter(|s| s.active() && !s.equipped)
        .take(2)
    {
        gear.enter(ctx, s, r.phase);
        if s.equipped && !s.introduced {
            check(ctx, ctx.set_health(s.id, s.hp));
            screen::role(ctx, s, r.settings.turn);
            s.introduced = true;
        }
    }
}

fn present(
    ctx: &Ctx,
    r: &Round,
    haunting: &mut Haunting,
    players: &mut Vec<Presence>,
    mut spare: u8,
) {
    let now = ctx.tick();
    players.clear();
    for (i, s) in r.seats.iter().enumerate().filter(|(_, s)| s.active()) {
        players.push(Presence {
            id: s.id,
            at: s.pos,
            ghost: s.ghost,
            rush: abilities::rushing(s, now),
        });
        let cadence = if s.opening.is_some() { 4 } else { SECOND };
        if now % cadence == i as u64 % cadence {
            screen::line(ctx, s, r);
        }
    }
    if r.phase == Phase::Night {
        objectives::hints(ctx, r, &mut spare);
    }
    if let Some(at) = r.hunter.as_ref().and_then(|h| h.at) {
        players.push(Presence {
            id: 0,
            at,
            ghost: true,
            rush: false,
        });
    }
    haunting.query_limit = spare;
    if r.lights {
        haunting.tick_lights(ctx, players, 16);
    } else {
        let night = (r.phase == Phase::Night).then_some((r.since, r.deadline));
        haunting.tick(ctx, players, night, 16);
    }
}

impl Game for House {
    fn new(ctx: &Ctx) -> Result<Self, String> {
        Ok(Self {
            settings: Settings::read(ctx),
            manor: Manor::read(ctx)?,
            gear: Gear::read(ctx)?,
            round: None,
            haunting: None,
            body: body::Body::default(),
            present: Vec::with_capacity(17),
            signals: Vec::with_capacity(16),
            pending_watchers: Vec::new(),
            waiting_until: None,
        })
    }

    fn round_started(&mut self, ctx: &Ctx) {
        if ctx.player_count() < 2 {
            // Changing handles during admission must not restart the wait.
            let needs_ghost = self.settings.house == 0;
            if self.waiting_until.is_none() {
                let (seconds, line) = if needs_ghost {
                    (
                        30,
                        "Waiting up to 30 seconds for a second player. Then you return to the queue.",
                    )
                } else {
                    (
                        3,
                        "The house will hunt if you are still alone in 3 seconds.",
                    )
                };
                self.waiting_until = Some(ctx.tick() + seconds * SECOND);
                if ctx.player_count() == 1 {
                    check(ctx, ctx.broadcast(line));
                }
            }
            if self.waiting_until.is_some_and(|due| ctx.tick() < due) {
                return;
            }
            if needs_ghost || ctx.player_count() == 0 {
                // Only an explicit failed start requests a fresh ticket.
                check(
                    ctx,
                    ctx.commit(atoll_game_sdk::progress::Outcome::failed_start()),
                );
                match ctx.finish_round() {
                    Ok(()) => self.waiting_until = None,
                    Err(error) => check(ctx, Err(error)),
                }
                return;
            }
        }
        self.waiting_until = None;
        if ctx.player_count() > 16 {
            check(ctx, ctx.broadcast("Ghost House allows up to 16 players."));
            check(ctx, ctx.finish_round());
            return;
        }
        if !self.settings.fits(ctx.player_count(), &self.manor) {
            check(
                ctx,
                ctx.broadcast("Add a key block for each haunted player or allow fewer players."),
            );
            check(ctx, ctx.finish_round());
            return;
        }
        let r = Round::start(ctx, self.settings, &self.manor, |id| {
            match ctx.rounds_since_stat(id, "ghost_rounds") {
                Ok(age) => age,
                Err(error) => {
                    ctx.log(error_name(error));
                    None
                }
            }
        });
        self.gear.prepared = false;
        self.haunting = Some(Haunting::new(ctx, &self.manor));
        combat::begin(ctx);
        for s in &r.seats {
            combat::spawn(ctx, s, &r);
            combat::stat(
                ctx,
                s.id,
                if s.ghost {
                    "ghost_rounds"
                } else {
                    "haunted_rounds"
                },
                1,
            );
        }
        screen::turn(ctx, &r);
        self.round = Some(r);
    }

    fn player_joined(&mut self, ctx: &Ctx, id: PlayerId) {
        let Some(r) = &mut self.round else { return };
        let Some(i) = ctx
            .name(id)
            .and_then(|name| r.returning(id, name, ctx.tick()))
        else {
            if ctx.watch(id, true).is_err() {
                self.pending_watchers.push(id);
            }
            check(ctx, ctx.send(id, "The round has started. You can watch."));
            return;
        };
        if !r.seats[i].active() {
            r.seats[i].pending_body = ctx.watch(id, true).is_err();
            return;
        }
        combat::spawn(ctx, &r.seats[i], r);
        let s = &mut r.seats[i];
        check(ctx, ctx.set_health(id, s.hp));
        self.gear.enter(ctx, s, r.phase);
        abilities::restore(ctx, s);
        screen::clock(ctx, r);
    }

    fn player_left(&mut self, ctx: &Ctx, id: PlayerId) {
        self.pending_watchers.retain(|&pending| pending != id);
        if let Some(r) = &mut self.round {
            r.leave(id, ctx.tick() + 30 * SECOND);
            if ctx.player_count() == 0 {
                // There is no audience for the results interval. Settle
                // before the managed queue can retire an empty arena.
                if !r.committed {
                    r.abandon(ctx.tick());
                    combat::settle(ctx, r);
                }
                if r.committed {
                    check(ctx, ctx.finish_round());
                }
            }
        }
    }

    fn tick(&mut self, ctx: &Ctx) {
        // Wait for the complete boundary sample before drawing roles.
        if self.waiting_until.is_some() {
            self.round_started(ctx);
            return;
        }
        let (Some(r), Some(haunting)) = (&mut self.round, &mut self.haunting) else {
            return;
        };
        let now = ctx.tick();
        if !self.gear.prepared {
            self.gear.prepare(ctx);
            haunting.released = self.gear.released();
        }
        let mut retries = 2;
        self.pending_watchers.retain(|&id| {
            if retries == 0 {
                return true;
            }
            retries -= 1;
            ctx.watch(id, true).is_err()
        });
        for s in r
            .seats
            .iter_mut()
            .filter(|s| s.pending_body && s.until.is_none())
            .take(2)
        {
            combat::resume(ctx, s, &self.gear, r.phase);
        }
        if r.phase == Phase::End {
            self.body.clear(ctx);
            if !r.committed {
                combat::settle(ctx, r);
            }
            if !r.result_shown && now >= r.since + SECOND {
                screen::turn(ctx, r);
                r.result_shown = true;
            } else if now.is_multiple_of(SECOND) {
                screen::clock(ctx, r);
            }
            // Restore in batches across the results interval.
            let restored = haunting.reset(ctx) & objectives::reset(r);
            combat::outlines(ctx, r, 8);
            objectives::drops(ctx, r, &self.gear);
            if now >= r.deadline && restored && r.committed {
                check(ctx, ctx.finish_round());
            }
            return;
        }

        r.expire(now);
        for s in r.seats.iter_mut().filter(|s| s.active()) {
            s.sample_position(ctx);
        }
        let turns = r.seats.iter().filter(|s| s.opening.is_some()).count() as u8;
        // A turn costs look + a short ray. The house samples motion for
        // everyone else and spends up to 13 more units on sight.
        let mut spare = 64 - 3 * turns;
        let hunting = r.hunter.is_some()
            && r.phase != Phase::Hiding
            && (now < r.deadline || (r.lights && now == r.deadline));
        if hunting {
            spare = spare.saturating_sub(13 + 16 - turns + if r.lights { 16 } else { 0 });
        }
        safety::track(ctx, r, &mut spare);
        if hunting {
            pursuit::tick(ctx, r, &self.manor, &self.gear, &mut self.signals);
        }
        let changed = r.phase == Phase::Night && objectives::progress(ctx, r, &mut spare);
        if r.advance(now) {
            match r.phase {
                Phase::Night => {
                    combat::night(ctx, r, &self.gear);
                    check(
                        ctx,
                        ctx.sound(None, atoll_game_sdk::Sound::new(assets::SLAM)),
                    );
                }
                Phase::Lights => {
                    abilities::glides(ctx, r);
                    haunting.lights_on(ctx);
                    combat::lights(ctx, r, &self.gear);
                }
                Phase::End => {
                    combat::end(ctx);
                    combat::settle(ctx, r);
                    haunting.stop_hunt(ctx);
                    self.body.clear(ctx);
                    abilities::end(ctx, &mut r.seats);
                    // Preserve the last private catch picture for a second.
                    return;
                }
                Phase::Hiding => {}
            }
            screen::turn(ctx, r);
            return;
        }

        // A custom map may load a distant chunk only after a player
        // approaches it. Keep trying unplaced sites during the night.
        if !r.lights && spare >= 16 && r.vaults.iter().any(|v| !v.placed()) {
            objectives::place(ctx, r);
            spare -= 16;
        }
        // Renew well before expiry, even on a tick when a vault opens.
        for (i, s) in r.seats.iter().enumerate().filter(|(_, s)| s.active()) {
            if now % 300 == i as u64 && !(s.ghost && r.phase == Phase::Hiding) {
                combat::vision(ctx, s, !r.lights && r.settings.darkness);
            }
        }
        if r.phase != Phase::Hiding {
            abilities::tick(ctx, r);
        }
        if r.lights {
            combat::sync_light(ctx, r, &self.gear, 16);
        }
        if changed {
            for s in r.seats.iter_mut().filter(|s| s.active() && !s.equipped) {
                s.equipped = self.gear.equip(ctx, s, r.phase);
            }
            screen::clock(ctx, r);
            return;
        }
        if let Some(hunter) = &r.hunter
            && r.phase != Phase::Hiding
        {
            self.body.draw(ctx, hunter, &self.signals);
        }
        setup(ctx, r, &self.gear);
        if !r.lights {
            objectives::pickup(ctx, r, &self.gear);
        }
        if r.lights {
            objectives::show_open(ctx, r, &mut spare);
            combat::outlines(ctx, r, 14);
        }
        objectives::drops(ctx, r, &self.gear);
        if now.is_multiple_of(SECOND) {
            screen::clock(ctx, r);
        }
        present(ctx, r, haunting, &mut self.present, spare);
    }

    fn input(&mut self, ctx: &Ctx, event: InputEvent) {
        let (Some(r), Some(haunting)) = (&mut self.round, &mut self.haunting) else {
            return;
        };
        if r.phase == Phase::End {
            return;
        }
        match event {
            InputEvent::BlockUsed(used) => {
                if r.phase == Phase::Night
                    && let Some(i) = r.seat(used.player)
                {
                    r.seats[i].clicked = r
                        .vaults
                        .iter()
                        .position(|v| v.block() == used.pos)
                        .map(|j| (j, ctx.tick()));
                }
            }
            InputEvent::ItemUsed(used) => {
                objectives::click(ctx, r, &used, &self.gear);
                if used.slot == 1 && used.item == self.gear.item(assets::CANDLESTICK) {
                    pursuit::strike(ctx, r, used.player);
                } else {
                    abilities::use_item(ctx, r, &self.gear, haunting, used);
                }
            }
            InputEvent::Hit(hit) => combat::hit(ctx, r, &self.gear, hit),
            InputEvent::Down(down) => combat::down(ctx, r, &self.gear, down),
        }
    }

    fn round_ended(&mut self, ctx: &Ctx, _: RoundOutcome) {
        self.body.clear(ctx);
        self.body = body::Body::default();
        self.pending_watchers.clear();
        self.waiting_until = None;
        if let Some(mut r) = self.round.take() {
            objectives::reset(&mut r);
            objectives::reset(&mut r);
        }
        if let Some(mut haunting) = self.haunting.take() {
            haunting.reset(ctx);
        }
    }
}

atoll_game_sdk::export_game!(House);
