//! The round has no host calls. All players' changes for one tick are
//! recorded before choosing a winner or testing the lock quota.

use super::{
    Manor,
    abilities::{Kind, Power},
    objectives::Vault,
    route,
};
use atoll_game_sdk::{Ctx, PlayerId, Rng, Vec3, Vitality};

pub(super) const SECOND: u64 = 20;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    Hiding,
    Night,
    Lights,
    End,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Life {
    Alive,
    Dead,
    Left,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Verdict {
    GhostsDead,
    SlippedAway,
    HauntedDead,
    NightOver,
}

impl Verdict {
    pub(super) fn ghost_won(self) -> bool {
        matches!(
            self,
            Self::SlippedAway | Self::HauntedDead | Self::NightOver
        )
    }

    pub(super) fn winner(self) -> &'static str {
        if self.ghost_won() { "ghost" } else { "haunted" }
    }

    pub(super) fn reason(self) -> &'static str {
        match self {
            Self::GhostsDead => "The last ghost fell",
            Self::SlippedAway => "It slipped away",
            Self::HauntedDead => "The last heartbeat stopped",
            Self::NightOver => "The night ended",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Settings {
    pub(super) hide: u64,
    pub(super) night: u64,
    pub(super) lights: u64,
    pub(super) turn: u64,
    ghosts: usize,
    quota: usize,
    keys: usize,
    pub(super) house: u8,
    pub(super) darkness: bool,
    pub(super) damage: f32,
    health: usize,
    pub(super) rest_percent: u64,
}

impl Settings {
    pub(super) fn fits(self, players: usize, manor: &Manor) -> bool {
        route::haunted(players, self.ghosts, self.house) <= manor.locks.len()
    }

    pub(super) fn read(ctx: &Ctx) -> Self {
        let seconds =
            |name, default, min, max| ctx.setting_or::<u64>(name, default).clamp(min, max) * SECOND;
        Self {
            hide: seconds("hide_seconds", 20, 10, 60),
            night: seconds("night_minutes", 8, 3, 20) * 60,
            lights: seconds("lights_seconds", 120, 60, 300),
            turn: seconds("turn_seconds", 3, 1, 10),
            ghosts: ctx.setting_or("ghosts", 0).min(3),
            quota: ctx.setting_or("quota", 75).clamp(50, 100),
            keys: ctx.setting_or("keys", 0).min(4),
            house: ctx.setting_or("house", 1).min(2),
            darkness: ctx.setting_or("darkness", 1_u8) != 0,
            damage: f32::from(ctx.setting_or("ghost_damage", 7_u8).clamp(2, 20)),
            health: ctx.setting_or("ghost_health", 16).clamp(4, 40),
            rest_percent: ctx.setting_or("rest_percent", 100).clamp(50, 200),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Opening {
    pub(super) index: usize,
    pub(super) from: Vec3,
    pub(super) due: u64,
}
pub(super) struct Seat {
    pub(super) id: PlayerId,
    pub(super) name: String,
    pub(super) ghost: bool,
    pub(super) life: Life,
    pub(super) until: Option<u64>,
    // A real death waits for the Respawn click. A crowded boundary can
    // also defer the transition into spectator mode until another sample.
    pub(super) pending_body: bool,
    pub(super) kind: Option<Kind>,
    pub(super) power: Power,
    pub(super) pos: Vec3,
    pub(super) last_safe: Vec3,
    pub(super) previous: Vec3,
    pub(super) swings: Option<u32>,
    // Nonzero until a sample confirms the return teleport.
    pub(super) resume_at: u64,
    pub(super) hp: Vitality,
    pub(super) keys: usize,
    pub(super) dropped: usize,
    pub(super) completed: usize,
    pub(super) clicked: Option<(usize, u64)>,
    pub(super) caught_by: Option<String>,
    pub(super) corrected_hit: Option<u64>,
    pub(super) glow: u16,
    pub(super) alert_until: u64,
    pub(super) opening: Option<Opening>,
    pub(super) equipped: bool,
    pub(super) introduced: bool,
}

impl Seat {
    pub(super) fn active(&self) -> bool {
        self.life == Life::Alive && self.until.is_none() && !self.pending_body
    }

    pub(super) fn retire(&mut self, life: Life) {
        self.life = life;
        self.opening = None;
        self.dropped = std::mem::take(&mut self.keys);
        if self.dropped > 0 {
            self.pos = self.last_safe;
        }
    }

    pub(super) fn sample_position(&mut self, ctx: &Ctx) -> bool {
        if ctx.tick() < self.resume_at {
            return false;
        }
        let Ok(at) = ctx.position(self.id) else {
            super::objectives::interrupt(ctx, self, "Lost your position. Right-click again.");
            return false;
        };
        if self.resume_at != 0 {
            if super::manor::distance2(at, self.pos) > 0.25 {
                return false;
            }
            self.resume_at = 0;
        }
        self.pos = at;
        true
    }
}
pub(super) struct Round {
    pub(super) bounds: super::manor::Bounds,
    pub(super) seats: Vec<Seat>,
    pub(super) phase: Phase,
    pub(super) settings: Settings,
    pub(super) since: u64,
    pub(super) deadline: u64,
    pub(super) verdict: Option<Verdict>,
    pub(super) committed: bool,
    pub(super) result_shown: bool,
    pub(super) lights: bool,
    pub(super) change: super::combat::LightChange,
    pub(super) rng: Rng,
    pub(super) target: usize,
    pub(super) vaults: Vec<Vault>,
    pub(super) cursor: usize,
    pub(super) drops: [Option<(PlayerId, usize)>; 30],
    pub(super) hunter: Option<super::house::Hunter>,
}

// Keep the seeded shuffle for equal chances and for the haunted starts.
// Each intervening round adds one ticket. Players outside recent history
// get the maximum. Remove each winner before drawing another ghost.
fn draw_roles(
    roster: &mut [(PlayerId, String)],
    ghosts: usize,
    rng: &mut Rng,
    since_ghost: impl Fn(PlayerId) -> Option<u32>,
) {
    rng.shuffle(roster);
    if ghosts == 0 {
        return;
    }
    let mut weights: Vec<_> = roster
        .iter()
        .map(|(id, _)| 1 + u64::from(since_ghost(*id).unwrap_or(16).min(16)))
        .collect();
    if weights.windows(2).all(|pair| pair[0] == pair[1]) {
        return;
    }
    for seat in 0..ghosts {
        let ticket = rng.below(weights[seat..].iter().sum());
        let mut total = 0;
        if let Some(offset) = weights[seat..].iter().position(|&weight| {
            total += weight;
            ticket < total
        }) {
            roster.swap(seat, seat + offset);
            weights.swap(seat, seat + offset);
        }
    }
}

impl Round {
    pub(super) fn start(
        ctx: &Ctx,
        settings: Settings,
        manor: &Manor,
        since_ghost: impl Fn(PlayerId) -> Option<u32>,
    ) -> Self {
        let mut roster: Vec<_> = ctx
            .players()
            .filter_map(|id| Some((id, ctx.name(id)?.to_owned())))
            .collect();
        let n = roster.len();
        let haunted = route::haunted(n, settings.ghosts, settings.house);
        let ghosts = n - haunted;
        let house = ghosts == 0;
        let mut rng = ctx.rng();
        let each = route::keys(settings.keys, haunted, manor.locks.len());
        let dealt = each * haunted;
        let target = (dealt * settings.quota).div_ceil(100);
        let order = route::draw(manor.locks.iter().map(|p| p.y.floor() as i32), |v| {
            rng.shuffle(v)
        });
        let vaults = route::playable(order, ctx.setting("vault_draws"), dealt)
            .into_iter()
            .take(dealt)
            .map(|i| {
                let at = manor.locks[i];
                Vault::new(at, manor.face(at).unwrap_or([0., -1.]))
            })
            .collect();
        draw_roles(&mut roster, ghosts, &mut rng, since_ghost);
        let seats = roster
            .into_iter()
            .enumerate()
            .map(|(index, (id, name))| {
                let ghost = index < ghosts;
                let number = index.saturating_sub(ghosts);
                let pos = if ghost {
                    manor.ghosts[index]
                } else {
                    manor.haunted[number % manor.haunted.len()]
                };
                let maximum = 20.;
                Seat {
                    id,
                    name,
                    ghost,
                    life: Life::Alive,
                    pending_body: false,
                    until: None,
                    kind: None,
                    power: Power::default(),
                    pos,
                    last_safe: pos,
                    previous: pos,
                    swings: None,
                    resume_at: 0,
                    hp: Vitality {
                        current: maximum,
                        maximum,
                    },
                    keys: if ghost { 0 } else { each },
                    dropped: 0,
                    completed: 0,
                    clicked: None,
                    opening: None,
                    caught_by: None,
                    corrected_hit: None,
                    glow: 0,
                    alert_until: 0,
                    equipped: false,
                    introduced: false,
                }
            })
            .collect();
        let now = ctx.tick();
        let hunter = house.then(|| super::house::Hunter::new(rng.next_u64(), now + settings.hide));
        Self {
            bounds: manor.bounds,
            hunter,
            seats,
            phase: Phase::Hiding,
            settings,
            since: now,
            deadline: now + settings.hide,
            verdict: None,
            committed: false,
            result_shown: false,
            lights: false,
            change: Default::default(),
            rng,
            target,
            vaults,
            cursor: 0,
            drops: [None; 30],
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
            s.clicked = None;
            s.glow = 0;
            for other in &mut self.seats {
                other.glow &= !(1 << i);
            }
        }
    }

    fn closing(&self, now: u64) -> bool {
        matches!(self.phase, Phase::Night | Phase::Lights) && now >= self.deadline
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
        // The next sample can still be the lobby, before the queued move.
        self.seats[i].resume_at = now + 2;
        self.seats[i].pos = self.seats[i].last_safe;
        self.seats[i].previous = self.seats[i].pos;
        self.seats[i].corrected_hit = None;
        self.seats[i].swings = None;
        Some(i)
    }

    pub(super) fn expire(&mut self, now: u64) {
        // Judge a timeout with the seats still reserved at the deadline,
        // even if the next sample arrives after the reservation has expired.
        self.retire_absent(if self.closing(now) {
            self.deadline
        } else {
            now
        });
    }

    fn retire_absent(&mut self, at: u64) {
        for s in &mut self.seats {
            if s.life == Life::Alive && s.until.is_some_and(|end| at >= end) {
                s.retire(Life::Left);
            }
        }
    }

    pub(super) fn turned(&self) -> usize {
        self.seats.iter().map(|s| s.completed).sum()
    }

    fn living(&self, ghost: bool) -> usize {
        self.seats
            .iter()
            .filter(|s| s.life == Life::Alive && s.ghost == ghost)
            .count()
    }

    fn winner(&self, now: u64) -> Option<Verdict> {
        if self.living(false) == 0 {
            return Some(Verdict::HauntedDead);
        }
        if self
            .hunter
            .as_ref()
            .map_or_else(|| self.living(true) == 0, |h| h.hits >= 3)
        {
            return Some(Verdict::GhostsDead);
        }
        if self.closing(now) {
            return Some(if self.lights {
                Verdict::SlippedAway
            } else {
                Verdict::NightOver
            });
        }
        None
    }

    pub(super) fn abandon(&mut self, now: u64) {
        // A final blow can already have settled the contest in this batch.
        if self.phase != Phase::End && self.winner(now).is_none() {
            self.retire_absent(u64::MAX);
        }
        self.advance(now);
        self.deadline = now;
    }

    pub(super) fn advance(&mut self, now: u64) -> bool {
        if self.phase == Phase::End {
            return false;
        }
        let (phase, duration) = if let Some(v) = self.winner(now) {
            self.verdict = Some(v);
            (Phase::End, 10 * SECOND)
        } else if self.phase == Phase::Hiding && now >= self.deadline {
            (Phase::Night, self.settings.night)
        } else if self.phase == Phase::Night && self.turned() >= self.target {
            self.lights = true;
            // Divide the health budget across the ghosts still hunting.
            let health = (self.settings.health * self.living(false))
                .div_ceil(self.living(true).max(1))
                .max(20) as f32;
            for s in self.seats.iter_mut().filter(|s| s.life == Life::Alive) {
                if s.ghost {
                    s.hp = Vitality {
                        current: health,
                        maximum: health,
                    };
                } else {
                    s.hp.current = (s.hp.current + 8.).min(s.hp.maximum);
                }
            }
            (Phase::Lights, self.settings.lights)
        } else {
            return false;
        };
        self.phase = phase;
        self.since = now;
        self.deadline = now + duration;
        for s in &mut self.seats {
            s.opening = None;
            s.clicked = None;
        }
        true
    }
}
