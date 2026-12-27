//! The round has no host calls. All players' changes for one tick are
//! recorded before choosing a winner or testing the lock quota.

use std::collections::BTreeMap;

use super::{
    Manor,
    abilities::{Kind, Power},
    manor::distance2,
};
use atoll_game_sdk::{Ctx, PlayerId, Rng, Vec3, Vitality};

pub(super) const SECOND: u64 = 20;
pub(super) const COLOURS: [(&str, u32); 4] = [
    ("Red", 0xff4038),
    ("Blue", 0x408aff),
    ("Yellow", 0xffde39),
    ("Green", 0x47e06a),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    Hiding,
    Hunt,
    Escape,
    End,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Gate {
    Outside,
    AlreadyInside,
    Warned,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Life {
    Alive,
    Dead,
    Escaped,
    Left,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Verdict {
    GhostsDead,
    Out,
    EscapedInTime,
    LockedIn,
    HauntedDead,
    HuntOver,
    GhostsGone,
    HauntedGone,
}

impl Verdict {
    pub(super) fn ghost_won(self) -> bool {
        matches!(
            self,
            Self::LockedIn | Self::HauntedDead | Self::HuntOver | Self::HauntedGone
        )
    }

    pub(super) fn winner(self) -> &'static str {
        if self.ghost_won() { "ghost" } else { "haunted" }
    }

    pub(super) fn reason(self) -> &'static str {
        match self {
            Self::GhostsDead => "The last ghost fell",
            Self::Out => "No one living is left inside",
            Self::EscapedInTime => "Someone got out in time",
            Self::LockedIn => "The exits closed before anyone escaped",
            Self::HauntedDead => "The last heartbeat stopped",
            Self::HuntOver => "The hunt ran out of time",
            Self::GhostsGone => "The last ghost left",
            Self::HauntedGone => "The last of the haunted left",
        }
    }
}

pub(super) struct Settings {
    pub(super) hide: u64,
    pub(super) hunt: u64,
    pub(super) escape: u64,
    pub(super) end: u64,
    pub(super) choice: u64,
    pub(super) open: u64,
    pub(super) reconnect: u64,
    pub(super) knock: u64,
    pub(super) wish: u64,
    pub(super) ghosts: usize,
    pub(super) colours: usize,
    pub(super) quota: usize,
    pub(super) turns: usize,
    pub(super) house: u8,
    pub(super) tuning: super::tuning::Tuning,
    pub(super) carried: bool,
    pub(super) face: bool,
    pub(super) base: u32,
    pub(super) health: u32,
}

impl Settings {
    pub(super) fn read(ctx: &Ctx) -> Self {
        // The manifest allows 64 settings. Append new clocks to the row
        // so older maps keep their timings and use the new defaults.
        let mut timing = ctx.setting("timing").unwrap_or_default().split_whitespace();
        let mut ticks = |key, default, min, max| {
            let from_row = timing
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(default);
            ctx.setting_or(key, from_row).clamp(min, max) * SECOND
        };
        let hide = ticks("hide_seconds", 45, 20, 120);
        Self {
            hide,
            hunt: ticks("hunt_minutes", 6, 3, 20) * 60,
            escape: ticks("escape_seconds", 120, 60, 300),
            end: ticks("end_seconds", 10, 4, 30),
            choice: ticks("choice_seconds", 15, 1, 20).min(hide),
            open: ticks("open_seconds", 3, 1, 10),
            reconnect: ticks("reconnect_seconds", 30, 1, 90),
            knock: ticks("knock_seconds", 20, 1, 120),
            wish: ticks("wish_seconds", 8, 0, 20),
            ghosts: ctx.setting_or("ghosts", 0_usize).min(3),
            colours: ctx.setting_or("colours", 4_usize).clamp(2, 4),
            turns: ctx.setting_or("turns", 0_usize),
            house: ctx.setting_or("house", 1_u8).min(2),
            tuning: super::tuning::Tuning::read(|key| ctx.setting(key)),
            quota: ctx.setting_or("quota", 80_usize).clamp(50, 100),
            carried: ctx.setting("keys") != Some("hidden"),
            face: ctx.setting_or("face", true),
            base: ctx.setting_or("base_health", 20_u32).clamp(2, 100),
            health: ctx.setting_or("health", 8_u32).clamp(2, 20),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Opening {
    pub(super) from: Vec3,
    pub(super) start: u64,
    pub(super) due: u64,
}

#[derive(Clone, Debug)]
pub(super) struct Seat {
    pub(super) id: PlayerId,
    pub(super) name: String,
    pub(super) ghost: bool,
    pub(super) drafted: bool,
    pub(super) life: Life,
    pub(super) gate: Gate,
    pub(super) camp: super::camp::Camp,
    pub(super) until: Option<u64>,
    // A real death waits for the Respawn click. A crowded boundary can
    // also defer the transition into spectator mode until another sample.
    pub(super) pending_body: bool,
    pub(super) kind: Option<Kind>,
    pub(super) power: Power,
    pub(super) pos: Vec3,
    pub(super) previous: Vec3,
    pub(super) sampled_at: Option<u64>,
    pub(super) swings: Option<u32>,
    pub(super) scratch_after: u64,
    pub(super) dark_until: u64,
    pub(super) alone: bool,
    // On rejoin the current engine sample still shows the arrival tile.
    // The teleport back to this seat applies at the next boundary.
    pub(super) resume_at: u64,
    pub(super) hp: Vitality,
    pub(super) colour: usize,
    pub(super) key_at: Vec3,
    pub(super) lock_at: Vec3,
    pub(super) lock_face: Option<[f64; 2]>,
    pub(super) found: bool,
    pub(super) picked_at: Option<u64>,
    pub(super) pickups: usize,
    pub(super) opened: bool,
    pub(super) completed: usize,
    pub(super) turns: usize,
    visited: u8,
    key_index: usize,
    pub(super) opening: Option<Opening>,
    pub(super) missed_until: u64,
    pub(super) next_knock: u64,
    pub(super) looking_down: Option<u64>,
    pub(super) kills: u32,
    pub(super) bow_uses: u32,
    pub(super) survived: u64,
    pub(super) equipped: bool,
    pub(super) introduced: bool,
}

impl Seat {
    pub(super) fn active(&self) -> bool {
        self.life == Life::Alive && self.until.is_none() && !self.pending_body
    }
    pub(super) fn has_key(&self) -> bool {
        self.found && !self.opened && self.life == Life::Alive
    }
    pub(super) fn near_key(&self) -> bool {
        !self.ghost && self.active() && !self.found && distance2(self.key_at, self.pos) <= 2.5 * 2.5
    }

    pub(super) fn target(&self) -> Vec3 {
        if self.found {
            self.lock_at
        } else {
            self.key_at
        }
    }

    pub(super) fn aiming(&self, look: Vec3) -> bool {
        let eye = Vec3 {
            y: self.pos.y + 1.62,
            ..self.pos
        };
        let d2 = distance2(self.lock_at, eye);
        let dot = (self.lock_at.x - eye.x) * look.x
            + (self.lock_at.y - eye.y) * look.y
            + (self.lock_at.z - eye.z) * look.z;
        d2 <= 9.0 && dot > 0.0 && dot * dot >= 0.64 * d2
    }

    pub(super) fn start_opening(&mut self, now: u64, duration: u64, look: Vec3) {
        if self.active() && self.has_key() && self.opening.is_none() {
            if !self.aiming(look) {
                self.missed_until = now + 2 * SECOND;
                return;
            }
            self.missed_until = 0;
            let duration = if self.kind == Some(Kind::Locksmith) {
                duration.div_ceil(2)
            } else {
                duration
            };
            self.opening = Some(Opening {
                from: self.pos,
                start: now,
                due: now + duration,
            });
        }
    }

    pub(super) fn work_lock(&mut self, now: u64, look: Option<Vec3>) -> bool {
        let Some(attempt) = self.opening else {
            return false;
        };
        if !self.active()
            || distance2(attempt.from, self.pos) > 1.0
            || !look.is_some_and(|v| self.aiming(v))
        {
            self.opening = None;
            self.missed_until = now + 2 * SECOND;
            return false;
        }
        if now < attempt.due {
            return false;
        }
        self.opening = None;
        self.completed += 1;
        self.opened = self.completed == self.turns;
        true
    }
}

// Players who waited another round gain another ticket. The history lasts
// exactly as long as this match instance, including through a reconnect.
pub(super) type History = BTreeMap<String, u64>;

// In draw order. Only the current gathering holds these preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Wish {
    Haunt,
    #[default]
    Either,
    BeHaunted,
}

fn draw_ghosts(
    roster: &mut [(PlayerId, String, Wish)],
    history: &mut History,
    count: usize,
    rng: &mut Rng,
) {
    history.retain(|name, _| roster.iter().any(|(_, n, _)| n == name));
    for (_, name, _) in roster.iter() {
        let weight = history.entry(name.clone()).or_default();
        *weight = weight.saturating_add(1).min(1_000_000);
    }
    // Keep handle order within each group. With no wishes the same seed
    // still draws exactly the same players in the same order.
    roster.sort_by_key(|&(_, _, wish)| wish);
    for i in 0..count {
        let group = roster[i].2;
        let end = i + roster[i..].partition_point(|&(_, _, wish)| wish == group);
        let sum = roster[i..end].iter().map(|(_, n, _)| history[n]).sum();
        let mut ticket = rng.below(sum);
        for j in i..end {
            let weight = history[&roster[j].1];
            if ticket < weight {
                roster.swap(i, j);
                break;
            }
            ticket -= weight;
        }
    }
    for (_, name, _) in &roster[..count] {
        history.insert(name.clone(), 0);
    }
    rng.shuffle(&mut roster[count..]);
}

pub(super) struct Round {
    pub(super) seats: Vec<Seat>,
    pub(super) phase: Phase,
    pub(super) started: u64,
    pub(super) since: u64,
    pub(super) deadline: u64,
    pub(super) choice_end: u64,
    pub(super) verdict: Option<Verdict>,
    pub(super) committed: bool,
    pub(super) result_shown: bool,
    pub(super) lights: bool,
    pub(super) rng: Rng,
    target: usize,
    pub(super) route: Route,
    pub(super) hunter: Option<super::house::Hunter>,
}

pub(super) struct Route {
    keys: Vec<Vec3>,
    locks: Vec<Vec3>,
    pub(super) carried: bool,
}

impl Route {
    pub(super) fn advance(&self, seat: &mut Seat, manor: &Manor) {
        if seat.opened {
            return;
        }
        seat.colour =
            super::route::next_colour(seat.colour, &mut seat.visited, self.locks.len(), |i| {
                distance2(seat.lock_at, self.locks[i])
            });
        seat.lock_at = self.locks[seat.colour];
        seat.lock_face = manor.face(seat.lock_at);
        seat.key_index = (seat.key_index + 1) % self.keys.len();
        seat.key_at = self.keys[seat.key_index];
        seat.found = self.carried;
        seat.picked_at = None;
    }
}

impl Round {
    pub(super) fn start(
        ctx: &Ctx,
        settings: &Settings,
        manor: &Manor,
        history: &mut History,
        wishes: &BTreeMap<PlayerId, Wish>,
    ) -> Self {
        let mut roster: Vec<_> = ctx
            .players()
            .filter_map(|id| {
                let wish = wishes.get(&id).copied().unwrap_or_default();
                Some((id, ctx.name(id)?.to_owned(), wish))
            })
            .collect();
        let n = roster.len();
        let house = settings.house == 2 || (n == 1 && settings.house == 1);
        let ghosts = if house {
            0
        } else if settings.ghosts == 0 {
            n.div_ceil(8)
        } else {
            settings.ghosts.min(n / 2)
        };
        let haunted = n - ghosts;
        let turns = super::route::turns(settings.turns, haunted, house);
        let target = (haunted * turns * settings.quota).div_ceil(100);
        let mut rng = ctx.rng();
        let mut keys = manor.keys.clone();
        let mut locks = manor.locks.clone();
        // Keep the map draw independent from the number of tickets. The
        // first two draws locate the first pair even with carried keys.
        let first = rng.below(keys.len() as u64) as usize;
        keys.swap(0, first);
        let first = rng.below(locks.len() as u64) as usize;
        locks.swap(0, first);
        rng.shuffle(&mut keys[1..]);
        rng.shuffle(&mut locks[1..]);
        locks.truncate(settings.colours);
        draw_ghosts(&mut roster, history, ghosts, &mut rng);
        let seats = roster
            .into_iter()
            .enumerate()
            .map(|(index, (id, name, wish))| {
                let ghost = index < ghosts;
                let number = index.saturating_sub(ghosts);
                let colour = number % settings.colours;
                let pos = if ghost {
                    manor.ghosts[index]
                } else {
                    manor.haunted[number % manor.haunted.len()]
                };
                let maximum = if ghost {
                    (settings.base + settings.health * haunted as u32) as f32
                } else {
                    20.0
                };
                Seat {
                    id,
                    name,
                    ghost,
                    drafted: ghost && wish == Wish::BeHaunted,
                    life: Life::Alive,
                    gate: Gate::Outside,
                    camp: super::camp::Camp::Away,
                    pending_body: false,
                    until: None,
                    kind: None,
                    power: Power::default(),
                    pos,
                    previous: pos,
                    sampled_at: None,
                    swings: None,
                    scratch_after: 0,
                    dark_until: 0,
                    alone: n == 1,
                    resume_at: 0,
                    hp: Vitality {
                        current: maximum,
                        maximum,
                    },
                    colour,
                    key_at: keys[number % keys.len()],
                    key_index: number % keys.len(),
                    completed: 0,
                    // A solo route ends exactly when the public counter fills.
                    turns: if n == 1 { target } else { turns },
                    visited: 0,
                    lock_at: locks[colour],
                    lock_face: manor.face(locks[colour]),
                    found: !ghost && settings.carried,
                    picked_at: None,
                    pickups: 0,
                    opened: false,
                    opening: None,
                    missed_until: 0,
                    next_knock: 0,
                    looking_down: None,
                    kills: 0,
                    bow_uses: 0,
                    survived: 0,
                    equipped: false,
                    introduced: false,
                }
            })
            .collect();
        let now = ctx.tick();
        let hunter = house.then(|| {
            super::house::Hunter::new(settings.tuning, rng.next_u64(), now + settings.hide)
        });
        Self {
            hunter,
            seats,
            phase: Phase::Hiding,
            started: now,
            since: now,
            deadline: now + settings.hide,
            choice_end: now + settings.choice,
            verdict: None,
            committed: false,
            result_shown: false,
            lights: false,
            rng,
            target,
            route: Route {
                keys,
                locks,
                carried: settings.carried,
            },
        }
    }

    pub(super) fn seat(&self, id: PlayerId) -> Option<usize> {
        self.seats
            .iter()
            .position(|s| s.id == id && s.until.is_none())
    }

    pub(super) fn leave(&mut self, id: PlayerId, until: u64) {
        if let Some(i) = self.seat(id) {
            let s = &mut self.seats[i];
            s.opening = None;
            s.until = Some(until);
            s.looking_down = None;
        }
    }

    fn closing(&self, now: u64) -> bool {
        matches!(self.phase, Phase::Hunt | Phase::Escape) && now >= self.deadline
    }

    pub(super) fn returning(&mut self, id: PlayerId, name: &str, now: u64) -> Option<usize> {
        if self.phase == Phase::End
            || self.closing(now)
            || self
                .seats
                .iter()
                .any(|s| s.until.is_none() && s.name == name)
        {
            return None;
        }
        let i = self
            .seats
            .iter()
            .position(|s| s.name == name && s.until.is_some_and(|end| now < end))?;
        self.seats[i].id = id;
        self.seats[i].until = None;
        self.seats[i].pending_body = false;
        self.seats[i].resume_at = now + 1;
        self.seats[i].previous = self.seats[i].pos;
        self.seats[i].sampled_at = None;
        self.seats[i].swings = None;
        Some(i)
    }

    pub(super) fn expire(&mut self, now: u64) {
        // A reservation can span the hiding countdown, never a verdict.
        let closing = self.closing(now);
        for s in &mut self.seats {
            if s.life == Life::Alive && s.until.is_some_and(|end| closing || now >= end) {
                s.life = Life::Left;
            }
        }
    }

    pub(super) fn locks(&self) -> (usize, usize) {
        let opened = self.seats.iter().map(|s| s.completed).sum::<usize>();
        // A hidden key is still usable until its owner dies or leaves.
        let possible = self
            .seats
            .iter()
            .filter(|s| !s.ghost && !s.opened && s.life == Life::Alive)
            .map(|s| s.turns - s.completed)
            .sum::<usize>();
        (opened, self.target.min(opened + possible))
    }

    fn winner(&self, now: u64) -> Option<Verdict> {
        let living = |ghost| {
            self.seats
                .iter()
                .any(|s| s.ghost == ghost && s.life == Life::Alive)
        };
        let left = |ghost| {
            self.seats
                .iter()
                .any(|s| s.ghost == ghost && s.life == Life::Left)
        };
        let escaped = self.seats.iter().any(|s| s.life == Life::Escaped);
        if self.hunter.is_none() && !living(true) {
            return Some(if left(true) {
                Verdict::GhostsGone
            } else {
                Verdict::GhostsDead
            });
        }
        if !living(false) {
            return Some(if escaped {
                Verdict::Out
            } else if left(false) {
                Verdict::HauntedGone
            } else {
                Verdict::HauntedDead
            });
        }
        if now >= self.deadline {
            match self.phase {
                Phase::Escape if escaped => return Some(Verdict::EscapedInTime),
                Phase::Escape => return Some(Verdict::LockedIn),
                Phase::Hunt => return Some(Verdict::HuntOver),
                _ => {}
            }
        }
        None
    }

    pub(super) fn advance(&mut self, now: u64, settings: &Settings) -> bool {
        if self.phase == Phase::End {
            return false;
        }
        let (opened, required) = self.locks();
        let (phase, duration) = if let Some(verdict) = self.winner(now) {
            self.verdict = Some(verdict);
            (Phase::End, settings.end)
        } else if self.phase == Phase::Hiding && now >= self.deadline {
            (Phase::Hunt, settings.hunt)
        } else if self.phase == Phase::Hunt && opened > 0 && opened >= required {
            (Phase::Escape, settings.escape)
        } else {
            return false;
        };
        self.phase = phase;
        self.lights |= phase == Phase::Escape;
        self.since = now;
        self.deadline = now + duration;
        for s in &mut self.seats {
            s.opening = None;
        }
        true
    }
}

#[test]
fn each_wish_group_draws_with_the_existing_ticket_weights() {
    for group in [Wish::Haunt, Wish::Either, Wish::BeHaunted] {
        for seed in 0..32 {
            let mut players = [(1, "First".into(), group), (2, "Second".into(), group)];
            let mut history = History::from([("Second".into(), 4)]);
            // After the new round's ticket, First has one and Second five.
            let expected = if Rng::new(seed).below(6) == 0 { 1 } else { 2 };
            draw_ghosts(&mut players, &mut history, 1, &mut Rng::new(seed));
            assert_eq!(players[0].0, expected);
            assert_eq!(history[&players[0].1], 0);
            assert_eq!(history[&players[1].1], if expected == 1 { 5 } else { 1 });
        }
    }
}
