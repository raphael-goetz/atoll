//! Ghost House, a seeded hunt for two to sixteen players.
//! The round owns decisions. These callbacks translate them into effects.

mod abilities;
mod assets;
mod combat;
mod gear;
mod manor;
mod objectives;
mod rules;
mod screen;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_game_sdk::{
    Ctx, Game, HostError, InputEvent, PlayerId, RoundOutcome, Status, error_name,
};
use gear::Gear;
use manor::Manor;
use rules::{History, Life, Phase, Round, SECOND, Seat, Settings};

struct House {
    settings: Settings,
    manor: Manor,
    gear: Gear,
    history: History,
    round: Option<Round>,
    waiting: bool,
}

fn check(ctx: &Ctx, result: Result<(), HostError>) {
    if let Err(error) = result {
        ctx.log(error_name(error));
    }
}

fn setup(ctx: &Ctx, r: &mut Round, gear: &Gear) -> bool {
    let mut count = 0;
    for s in r
        .seats
        .iter_mut()
        .filter(|s| s.active() && !s.equipped)
        .take(4)
    {
        if !s.ghost {
            check(ctx, ctx.set_health(s.id, s.hp));
        }
        gear.enter(ctx, s, r.phase);
        count += 1;
    }
    count != 0
}

fn observe(ctx: &Ctx, r: &mut Round, gear: &Gear) {
    for s in &mut r.seats {
        if !s.ghost && s.kind.is_none() && ctx.tick() >= r.choice_end {
            let kind = abilities::Kind::random(&mut r.rng);
            s.kind = Some(kind);
            if s.active() {
                s.equipped = gear.equip(ctx, s, r.phase);
                check(ctx, ctx.send(s.id, kind.name()));
            }
        }
        if !s.active() {
            continue;
        }
        if let Ok(pos) = ctx.position(s.id) {
            s.pos = pos;
        }
        if let Ok(hp) = ctx.health(s.id)
            && hp.current > 0.0
        {
            s.hp = hp;
        }
        let seconds = (ctx.tick() - r.started) / SECOND;
        if seconds > s.survived {
            combat::stat(ctx, s.id, "seconds_survived", (seconds - s.survived) as i64);
            s.survived = seconds;
        }
    }
}

fn transition(ctx: &Ctx, r: &mut Round, gear: &Gear) {
    combat::phase(ctx, r.phase);
    match r.phase {
        Phase::Hiding => {}
        Phase::Hunt => {
            for s in r.seats.iter().filter(|s| s.ghost && s.active()) {
                check(ctx, ctx.hold(s.id, false));
                check(ctx, ctx.effect(s.id, Status::Blindness, 0, 1));
            }
        }
        Phase::Escape => {
            for s in r.seats.iter_mut().filter(|s| !s.ghost && s.active()) {
                check(ctx, ctx.effect(s.id, Status::Darkness, 0, 1));
                s.equipped = gear.equip(ctx, s, r.phase);
            }
        }
        Phase::End => {
            abilities::end(ctx, &mut r.seats);
            combat::settle(ctx, r);
            screen::roll(ctx, r);
        }
    }
    screen::turn(ctx, r);
}

impl Game for House {
    fn new(ctx: &Ctx) -> Result<Self, String> {
        Ok(Self {
            settings: Settings::read(ctx),
            manor: Manor::read(ctx)?,
            gear: Gear::read(ctx)?,
            history: History::default(),
            round: None,
            waiting: false,
        })
    }

    fn round_started(&mut self, ctx: &Ctx) {
        self.waiting = ctx.player_count() < 2;
        if self.waiting {
            return;
        }
        if ctx.player_count() > 16 {
            check(ctx, ctx.broadcast("Ghost House needs 2 to 16 players."));
            check(ctx, ctx.finish_round());
            return;
        }
        let r = Round::start(ctx, &self.settings, &self.manor, &mut self.history);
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
        if self.waiting && ctx.player_count() >= 2 {
            self.round_started(ctx);
            return;
        }
        let Some(r) = &mut self.round else {
            return;
        };
        let Some(i) = ctx
            .name(id)
            .and_then(|name| r.returning(id, name, ctx.tick()))
        else {
            combat::watch(ctx, id);
            check(ctx, ctx.send(id, "The round has started. You can watch."));
            return;
        };
        if !r.seats[i].active() {
            combat::watch(ctx, id);
            return;
        }
        combat::spawn(ctx, &r.seats[i], r);
        let s = &mut r.seats[i];
        if !s.ghost {
            check(ctx, ctx.set_health(id, s.hp));
        }
        self.gear.enter(ctx, s, r.phase);
        abilities::restore(ctx, &r.seats, id);
    }

    fn player_left(&mut self, ctx: &Ctx, id: PlayerId) {
        if let Some(r) = &mut self.round {
            r.leave(id, ctx.tick() + self.settings.reconnect);
        }
    }

    fn tick(&mut self, ctx: &Ctx) {
        let Some(r) = &mut self.round else {
            return;
        };
        let now = ctx.tick();
        if r.phase == Phase::End {
            if !r.committed {
                combat::settle(ctx, r);
            }
            if now >= r.deadline {
                check(ctx, ctx.finish_round());
            } else if now.is_multiple_of(SECOND) {
                screen::clock(ctx, r);
            }
            return;
        }
        r.expire(now);
        if now - r.started <= 4 && setup(ctx, r, &self.gear) {
            return;
        }
        observe(ctx, r, &self.gear);
        let changed = objectives::progress(ctx, r, &self.manor);
        if r.advance(now, &self.settings) {
            transition(ctx, r, &self.gear);
            return;
        }

        // Players leave in a batch. In the busiest case a score, watch,
        // hide and private confirmation cost four effects per escape.
        if changed != 0 {
            for (i, s) in r.seats.iter_mut().enumerate() {
                if changed & (1 << i) == 0 {
                    continue;
                }
                if s.life == Life::Escaped {
                    check(
                        ctx,
                        ctx.send(
                            s.id,
                            "Escaped · Look straight down for one second to knock.",
                        ),
                    );
                } else {
                    s.equipped = self.gear.equip(ctx, s, r.phase);
                    check(ctx, ctx.send(s.id, "Lock open. Help the others."));
                }
            }
            screen::clock(ctx, r);
            return;
        }

        if r.phase != Phase::Hiding {
            abilities::tick(ctx, &mut r.seats);
        }
        // A temporary kit refusal must not stop the clock or lose a key.
        // Retry one inventory at a time, including after a phase change.
        if let Some(s) = r.seats.iter_mut().find(|s| s.active() && !s.equipped) {
            self.gear.enter(ctx, s, r.phase);
        }
        if now.is_multiple_of(SECOND) {
            screen::clock(ctx, r);
        }
        for (i, s) in r.seats.iter().enumerate().filter(|(_, s)| s.active()) {
            let cadence = if s.opening.is_some() { 4 } else { SECOND };
            if now % cadence == i as u64 % cadence {
                screen::line(ctx, s, r);
            }
            if r.phase == Phase::Hunt && now % 5 == i as u64 % 5 {
                objectives::glint(ctx, s);
            }
        }
    }

    fn input(&mut self, ctx: &Ctx, event: InputEvent) {
        let Some(r) = &mut self.round else {
            return;
        };
        match event {
            InputEvent::ItemUsed(used) => {
                objectives::use_item(ctx, r, &self.settings, &self.gear, &used)
            }
            InputEvent::BlockUsed(used) => {
                if r.phase == Phase::Hunt
                    && let Some(i) = r.seat(used.player)
                {
                    objectives::block(ctx, &mut r.seats[i], &self.gear, used.pos);
                }
            }
            InputEvent::Hit(hit) => {
                if let Some(i) = r.seat(hit.player) {
                    r.seats[i].opening = None;
                }
            }
            InputEvent::Down(down) => {
                combat::down(ctx, r, &self.gear, down);
            }
        }
    }

    fn timer(&mut self, ctx: &Ctx, tag: u32) {
        if let Some(r) = &mut self.round {
            abilities::timer(ctx, &mut r.seats, tag);
        }
    }

    fn round_ended(&mut self, ctx: &Ctx, _: RoundOutcome) {
        if let Some(mut round) = self.round.take() {
            abilities::end(ctx, &mut round.seats);
        }
        self.waiting = false;
    }
}

atoll_game_sdk::export_game!(House);
