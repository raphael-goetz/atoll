//! Ghost House, a seeded hunt for one to sixteen players.
//! The round owns decisions. These callbacks translate them into effects.

mod abilities;
mod assets;
mod body;
mod camp;
mod combat;
mod gear;
mod haunting;
mod house;
mod manor;
mod objectives;
mod pursuit;
mod route;
mod rules;
mod screen;
mod tuning;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_game_sdk::{
    Ctx, Game, HostError, InputEvent, PlayerId, RoundOutcome, Status, error_name,
};
use gear::Gear;
use haunting::{Haunting, Presence};
use manor::Manor;
use rules::{History, Life, Phase, Round, SECOND, Seat, Settings};

struct House {
    settings: Settings,
    manor: Manor,
    gear: Gear,
    history: History,
    round: Option<Round>,
    haunting: Option<Haunting>,
    body: body::Body,
    present: Vec<Presence>,
    waiting: bool,
    alone: Option<(PlayerId, u64)>,
    signals: Vec<house::Person>,
    survey: pursuit::Survey,
    pending_watchers: Vec<PlayerId>,
}

fn check(ctx: &Ctx, result: Result<(), HostError>) {
    if let Err(error) = result {
        ctx.log(error_name(error));
    }
}

impl Seat {
    fn sample_position(&mut self, ctx: &Ctx) -> bool {
        let Ok(at) = ctx.position(self.id) else {
            return false;
        };
        self.pos = at;
        true
    }
}

// Watching suppresses interaction packets. A deliberate look down for one
// second still works in spectator mode. Look up to arm the next knock.
fn knock(ctx: &Ctx, s: &mut Seat, haunting: &mut Haunting, cooldown: u64) {
    if s.ghost
        || s.pending_body
        || s.until.is_some()
        || !matches!(s.life, Life::Dead | Life::Escaped)
    {
        return;
    }
    if !ctx.look(s.id).is_ok_and(|v| v.y < -0.97) {
        s.looking_down = None;
        return;
    }
    let start = *s.looking_down.get_or_insert(ctx.tick());
    if start >= s.next_knock
        && ctx.tick() >= start + SECOND
        && let Ok(at) = ctx.position(s.id)
    {
        s.next_knock = ctx.tick() + cooldown;
        haunting.knock(ctx, at);
    }
}

// A tick and subsequent joins share the host's 128 item calls. Reserve
// 111 for a full return before selection (15 * 7 haunted + 6 ghost).
const SETUP_BATCH: usize = 2;

fn setup(ctx: &Ctx, r: &mut Round, gear: &Gear) -> bool {
    let mut count = 0;
    for i in 0..r.seats.len() {
        let s = &mut r.seats[i];
        if !s.active() || s.equipped {
            continue;
        }
        if !s.ghost {
            check(ctx, ctx.set_health(s.id, s.hp));
        }
        gear.enter(ctx, s, r.phase);
        if !s.ghost {
            combat::conceal(ctx, r, i);
        }
        count += 1;
        if count == SETUP_BATCH {
            break;
        }
    }
    count != 0
}

fn observe(ctx: &Ctx, r: &mut Round, gear: &Gear) {
    for s in &mut r.seats {
        if !s.ghost && s.kind.is_none() && ctx.tick() >= r.choice_end {
            // A first visit should still have a way to find the plate if
            // the player spent the choice window reading or exploring.
            let kind = if s.alone {
                abilities::Kind::Locksmith
            } else {
                abilities::Kind::random(&mut r.rng)
            };
            s.kind = Some(kind);
            if s.active() {
                s.equipped = gear.equip(ctx, s, r.phase);
            }
        }
        if !s.active() {
            continue;
        }
        if ctx.tick() > s.resume_at && !s.camp.fading() {
            s.sample_position(ctx);
        }
        if let Ok(hp) = ctx.health(s.id) {
            // A busy input queue can deliver the hit after the health
            // sample. Damage on the last tick still breaks a turn.
            if hp.current < s.hp.current {
                s.opening = None;
            }
            if hp.current > 0.0 {
                s.hp = hp;
            }
        }
        let seconds = (ctx.tick() - r.started) / SECOND;
        if seconds > s.survived {
            combat::stat(ctx, s.id, "seconds_survived", (seconds - s.survived) as i64);
            s.survived = seconds;
        }
    }
}

fn transition(ctx: &Ctx, r: &mut Round, gear: &Gear, manor: &Manor) {
    combat::phase(ctx, r.phase);
    match r.phase {
        Phase::Hiding => {}
        Phase::Hunt => {
            // The door still slams at zero on a vanilla-only deployment.
            let mut slam = atoll_game_sdk::Sound::new(assets::SLAM);
            slam.pitch = 0.62;
            slam.volume = 0.75;
            check(ctx, ctx.sound(None, slam));
            for s in r.seats.iter().filter(|s| s.ghost && s.active()) {
                check(ctx, ctx.hold(s.id, false));
                check(ctx, ctx.effect(s.id, Status::Blindness, 0, 1));
                for other in r.seats.iter().filter(|o| !o.ghost && o.active()) {
                    check(ctx, ctx.hide(other.id, Some(s.id), false));
                }
            }
        }
        Phase::Escape => {
            for s in r.seats.iter_mut().filter(|s| !s.ghost) {
                if manor.at_exit(s.pos) {
                    s.gate = rules::Gate::AlreadyInside;
                }
                abilities::lights_on(s);
                if !s.active() {
                    continue;
                }
                check(ctx, ctx.effect(s.id, Status::Darkness, 0, 1));
                s.equipped = gear.equip(ctx, s, r.phase);
            }
        }
        Phase::End => {
            abilities::end(ctx, &mut r.seats);
            combat::settle(ctx, r);
            screen::roll(ctx, r);
            // Let the last private catch finish before replacing its title.
            screen::clock(ctx, r);
            return;
        }
    }
    screen::turn(ctx, r);
}

impl Game for House {
    fn new(ctx: &Ctx) -> Result<Self, String> {
        combat::check_scoreboard(ctx)?;
        Ok(Self {
            settings: Settings::read(ctx),
            manor: Manor::read(ctx)?,
            gear: Gear::read(ctx)?,
            history: History::default(),
            round: None,
            haunting: None,
            body: body::Body::default(),
            present: Vec::with_capacity(17),
            signals: Vec::with_capacity(16),
            survey: pursuit::Survey::default(),
            pending_watchers: Vec::new(),
            alone: None,
            waiting: false,
        })
    }

    fn round_started(&mut self, ctx: &Ctx) {
        self.waiting = true;
        // A live replacement gets its roster before the first tick of the
        // new instance. Its local clock is still zero, but match time is not.
        if ctx.round() > 1 && ctx.tick() == 0 {
            return;
        }
        if ctx.player_count() == 0 {
            self.alone = None;
            return;
        }
        if ctx.player_count() == 1
            && let Some(id) = ctx.players().next()
        {
            if self.alone.is_none_or(|(waiting, _)| waiting != id) {
                // The default room collects arrivals for two seconds first.
                self.alone = Some((id, ctx.tick() + 3 * SECOND));
                let line = if self.settings.house == 0 {
                    "Waiting for a second player to be the ghost."
                } else {
                    "Waiting up to 3 seconds for others."
                };
                check(ctx, ctx.send(id, line));
            }
            if self.settings.house == 0 || self.alone.is_some_and(|(_, due)| ctx.tick() < due) {
                return;
            }
        }
        self.waiting = false;
        self.alone = None;
        if ctx.player_count() > 16 {
            check(ctx, ctx.broadcast("Ghost House allows up to 16 players."));
            check(ctx, ctx.finish_round());
            return;
        }
        let r = Round::start(ctx, &self.settings, &self.manor, &mut self.history);
        self.gear.prepared = false;
        self.haunting = Some(Haunting::new(
            ctx,
            &self.manor.candles,
            &self.manor.lamps,
            &self.manor.doors,
            &self.manor.sounds,
        ));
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
        let Some(r) = &mut self.round else {
            return;
        };
        let Some(i) = ctx
            .name(id)
            .and_then(|name| r.returning(id, name, ctx.tick()))
        else {
            if !combat::watch_late(ctx, id) && !self.pending_watchers.contains(&id) {
                self.pending_watchers.push(id);
            }
            return;
        };
        if !r.seats[i].active() {
            r.seats[i].pending_body = !combat::watch(ctx, id);
            return;
        }
        combat::spawn(ctx, &r.seats[i], r);
        let s = &mut r.seats[i];
        if !s.ghost {
            check(ctx, ctx.set_health(id, s.hp));
        }
        self.gear.enter(ctx, s, r.phase);
        if r.phase == Phase::Hiding {
            combat::conceal(ctx, r, i);
        }
        abilities::restore(ctx, &r.seats, id, &self.gear);
        camp::restore(ctx, &mut r.seats[i]);
    }

    fn player_left(&mut self, ctx: &Ctx, id: PlayerId) {
        self.pending_watchers.retain(|&pending| pending != id);
        if let Some(r) = &mut self.round {
            r.leave(id, ctx.tick() + self.settings.reconnect);
        }
    }

    fn tick(&mut self, ctx: &Ctx) {
        // A server can start the round before its first roster sample.
        // Let it deliver the whole batch before drawing roles. Starting on
        // the second join would leave everyone else in that batch watching.
        if self.waiting {
            self.round_started(ctx);
            return;
        }
        let (Some(r), Some(haunting)) = (&mut self.round, &mut self.haunting) else {
            return;
        };
        let now = ctx.tick();
        // Leave room for six seated transitions at a full table.
        let mut retries = 2;
        self.pending_watchers.retain(|&id| {
            if retries == 0 {
                return true;
            }
            retries -= 1;
            !combat::watch_late(ctx, id)
        });
        abilities::retry_clears(ctx, &mut r.seats);
        if !self.gear.prepared {
            self.gear.prepare(ctx);
            haunting.released = self.gear.released();
        }
        if r.phase == Phase::End {
            camp::tick(ctx, r, &self.manor);
            self.body.clear(ctx);
            combat::resume(ctx, r, &self.gear);
            if !r.committed {
                combat::settle(ctx, r);
            }
            if now >= r.deadline {
                check(ctx, ctx.finish_round());
            } else if !r.result_shown && now >= r.since + SECOND {
                screen::turn(ctx, r);
                r.result_shown = true;
            } else if now.is_multiple_of(SECOND) {
                screen::clock(ctx, r);
            }
            // Drain the repair queue even if the hunt ended mid-slam
            // and the lights never came on.
            haunting.reset(ctx);
            return;
        }
        r.expire(now);
        if now - r.started <= r.seats.len().div_ceil(SETUP_BATCH) as u64
            && setup(ctx, r, &self.gear)
        {
            return;
        }
        observe(ctx, r, &self.gear);
        if r.hunter.is_none() && r.phase != Phase::Hiding {
            camp::tick(ctx, r, &self.manor);
        }
        if r.hunter.is_some() && matches!(r.phase, Phase::Hunt | Phase::Escape) {
            pursuit::tick(
                ctx,
                r,
                &self.manor,
                &self.gear,
                &mut self.signals,
                &mut self.survey,
                self.settings.face,
            );
        }
        // Reserve 15 units for sight and one per seat for motion or a
        // spectator knock. Each turn replaces motion with look + a short
        // ray (three units). Only decorations spend the remainder.
        let turns = r.seats.iter().filter(|s| s.opening.is_some()).count() as u8;
        let mut spare = 64 - 15 - 16 - 2 * turns;
        let changed = objectives::progress(ctx, r, &self.manor);
        combat::resume(ctx, r, &self.gear);
        if changed != 0 && r.phase == Phase::Hunt {
            // Confirm even simultaneous locks once, before the clock strikes.
            check(
                ctx,
                ctx.sound(
                    None,
                    atoll_game_sdk::Sound::new(assets::sound(assets::LOCK, haunting.released)),
                ),
            );
        }
        let advanced = r.advance(now, &self.settings);
        if advanced {
            transition(ctx, r, &self.gear, &self.manor);
            if r.phase == Phase::Escape {
                haunting.lights_on(ctx);
            } else if r.phase == Phase::End {
                self.body.clear(ctx);
                haunting.stop_hunt(ctx);
            }
        }
        if matches!(r.phase, Phase::Hunt | Phase::Escape)
            && let Some(hunter) = &r.hunter
        {
            self.body.draw(ctx, hunter, &self.signals);
        }
        if advanced {
            return;
        }

        // Spectator controls are announced only once watching succeeds.
        if changed != 0 {
            for (i, s) in r.seats.iter_mut().enumerate() {
                if changed & (1 << i) == 0 {
                    continue;
                }
                if s.life != Life::Escaped {
                    s.equipped = self.gear.equip(ctx, s, r.phase);
                    let message = if s.opened {
                        "Lock open. Help the others.".to_owned()
                    } else {
                        let colour = rules::COLOURS[s.colour].0;
                        let next = if s.found { "lock" } else { "key" };
                        format!("Lock open. Find the {colour} {next}.")
                    };
                    check(ctx, ctx.send(s.id, &message));
                }
            }
            screen::clock(ctx, r);
            return;
        }

        if r.phase != Phase::Hiding {
            abilities::tick(ctx, &mut r.seats, r.hunter.as_ref().and_then(|h| h.at));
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
            // Every idle status line falls on that seat's glint tick.
            let visible = r.phase == Phase::Hunt
                && s.opening.is_none()
                && now % 5 == i as u64 % 5
                && spare >= 3
                && {
                    spare -= 3;
                    objectives::glint(ctx, s)
                };
            if now % cadence == i as u64 % cadence {
                screen::line(ctx, s, r, visible);
            }
        }

        // All rules have run. At most four 4-sample glints and 48 ability
        // samples precede the haunting's 16 effects and 45 breath samples.
        self.present.clear();
        for s in &mut r.seats {
            if s.active() && !s.camp.fading() {
                self.present.push(Presence {
                    id: s.id,
                    at: s.pos,
                    ghost: s.ghost,
                    medium: s.kind == Some(abilities::Kind::Medium),
                    frenzy: now < s.power.frenzy_until,
                });
            } else {
                knock(ctx, s, haunting, self.settings.knock);
            }
        }
        if let Some(at) = r.hunter.as_ref().and_then(|h| h.at) {
            // The host allocates handles from one. Zero is only a local
            // sound and distance source, never the subject of a host call.
            self.present.push(Presence {
                id: 0,
                at,
                ghost: true,
                medium: false,
                frenzy: false,
            });
        }
        if r.lights {
            haunting.tick_lights(ctx, 16);
        } else {
            let hunt = (r.phase == Phase::Hunt).then_some((r.since, r.deadline));
            haunting.query_limit = spare;
            haunting.tick(ctx, &self.present, hunt, 16);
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
                combat::catch(ctx, r, &self.gear, down, self.settings.face);
            }
        }
    }

    fn timer(&mut self, ctx: &Ctx, tag: u32) {
        if let Some(r) = &mut self.round {
            abilities::timer(ctx, &mut r.seats, tag, self.gear.released());
        }
    }

    fn round_ended(&mut self, ctx: &Ctx, _: RoundOutcome) {
        self.body.clear(ctx);
        self.body = body::Body::default();
        self.pending_watchers.clear();
        self.survey = pursuit::Survey::default();
        if let Some(mut round) = self.round.take() {
            abilities::end(ctx, &mut round.seats);
        }
        self.waiting = false;
        self.alone = None;
        if let Some(mut haunting) = self.haunting.take() {
            haunting.reset(ctx);
        }
    }
}

atoll_game_sdk::export_game!(House);
