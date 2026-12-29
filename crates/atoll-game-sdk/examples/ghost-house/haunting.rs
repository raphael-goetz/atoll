//! Ambience consumes only the effects left after gameplay. Silence and pulses
//! come first. A crowded frame can defer a light or drop a breath or a whisper.

mod fixtures;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_game_sdk::{Category, Ctx, Dust, HostError, PlayerId, Rng, Sound, Vec3, Weather};

use super::{
    assets,
    manor::{Sounds, distance2},
};
use fixtures::Fixtures;

#[derive(Clone, Copy)]
pub(super) struct Presence {
    pub(super) id: PlayerId,
    pub(super) at: Vec3,
    pub(super) ghost: bool,
    pub(super) medium: bool,
    pub(super) frenzy: bool,
}

// Charge attempts too. In particular a refused host call must not generate a
// storm of diagnostics or cause us to retry every light in the same callback.
struct Frame<'a> {
    ctx: &'a Ctx,
    left: u8,
    queries: u8,
    quiet: bool,
    released: bool,
    #[cfg(not(target_arch = "wasm32"))]
    writes: Vec<(atoll_game_sdk::BlockPos, u32)>,
}

impl<'a> Frame<'a> {
    fn new(ctx: &'a Ctx, budget: u8) -> Self {
        Self {
            ctx,
            left: budget.min(16),
            queries: 16,
            quiet: false,
            released: false,
            #[cfg(not(target_arch = "wasm32"))]
            writes: Vec::new(),
        }
    }

    fn emit(&mut self, call: impl FnOnce(&Ctx) -> Result<(), HostError>) -> bool {
        if self.left == 0 {
            return false;
        }
        self.left -= 1;
        match call(self.ctx) {
            Ok(()) => true,
            Err(HostError::LimitExceeded) => {
                self.left = 0;
                false
            }
            Err(_) => false,
        }
    }

    fn view<T>(&mut self, units: u8, call: impl FnOnce(&Ctx) -> Result<T, HostError>) -> Option<T> {
        self.queries = self.queries.checked_sub(units)?;
        call(self.ctx).ok()
    }

    fn sound(
        &mut self,
        viewer: Option<PlayerId>,
        name: &str,
        at: Option<Vec3>,
        volume: f32,
        pitch: f32,
    ) -> bool {
        let clip = assets::sound(name, self.released);
        let pitch = if clip == name { pitch } else { 1.0 };
        !self.quiet
            && self.emit(|ctx| {
                ctx.sound(
                    viewer,
                    Sound {
                        name: clip.into(),
                        at,
                        volume,
                        pitch,
                        channel: Category::Ambient,
                    },
                )
            })
    }
}

struct Tuning {
    heart: f64,
    fast: f64,
    slow: f64,
    medium: f64,
    breath: f64,
    approach: f64,
    unseen: u64,
    silence: u64,
    whisper_min: u64,
    whisper_max: u64,
}

struct Pursuit {
    ghost: PlayerId,
    seen: u64,
    distance: f64,
}

pub(super) struct Haunting {
    rng: Rng,
    tuning: Tuning,
    fixtures: Fixtures,
    sounds: Sounds,
    pub(super) released: bool,
    pub(super) query_limit: u8,
    music_box: Option<u64>,
    first_whisper: Option<u64>,
    hunt_loop: u64,
    next_flash: u64,
    thunder: Option<u64>,
    next_whisper: u64,
    quiet_until: u64,
    pursuit: Vec<Pursuit>,
    pulses: Vec<(PlayerId, u64)>,
}

impl Haunting {
    pub(super) fn new(
        ctx: &Ctx,
        candles: &[Vec3],
        lamps: &[Vec3],
        doors: &[Vec3],
        sounds: &Sounds,
    ) -> Self {
        let mut ranges = ctx.setting("ranges").unwrap_or_default().split_whitespace();
        let mut range = |default: u32, min, max| {
            let value = ranges
                .next()
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(default);
            f64::from(value.clamp(min, max))
        };
        let heart = range(24, 8, 48);
        let candle = range(7, 1, 14);
        let breath = range(12, 1, 24);
        let approach = range(10, 2, 20);
        let seconds =
            |key, default: u64, min, max| ctx.setting_or(key, default).clamp(min, max) * 20;
        let whisper_min = seconds("whisper_min_seconds", 40, 10, 90);
        let whisper_max = seconds("whisper_max_seconds", 90, 40, 180).max(whisper_min);
        let tuning = Tuning {
            heart,
            fast: range(8, 4, 15),
            slow: range(30, 16, 60),
            medium: 1.0 + range(50, 0, 100) / 100.0,
            breath,
            approach,
            unseen: seconds("unseen_seconds", 30, 5, 90),
            silence: seconds("silence_seconds", 2, 1, 5),
            whisper_min,
            whisper_max,
        };
        let delay = seconds("candle_delay_seconds", 4, 1, 12);
        // Keep cosmetic draws separate from the assignment and placement draws.
        let mut rng = Rng::new(ctx.rng().next_u64() ^ 0x6861_756e_7469_6e67);
        let now = ctx.tick();
        Self {
            released: false,
            music_box: Some(now + 100),
            first_whisper: Some(now + 280),
            hunt_loop: 0,
            next_flash: now + 320 + rng.below(480),
            next_whisper: now + whisper_min + rng.below(whisper_max - whisper_min + 1),
            quiet_until: 0,
            thunder: None,
            rng,
            tuning,
            fixtures: Fixtures::new(candles, lamps, doors, candle, delay),
            sounds: sounds.clone(),
            query_limit: 16,
            pursuit: Vec::with_capacity(3),
            pulses: Vec::with_capacity(16),
        }
    }

    pub(super) fn tick(
        &mut self,
        ctx: &Ctx,
        players: &[Presence],
        hunt: Option<(u64, u64)>,
        budget: u8,
    ) {
        let mut frame = Frame::new(ctx, budget);
        frame.queries = self.query_limit.min(frame.queries);
        frame.released = self.released;
        if self.quiet_until != 0
            && ctx.tick() >= self.quiet_until
            && frame.emit(|ctx| ctx.sky(18000, Weather::Thunder))
        {
            self.quiet_until = 0;
        }
        if hunt.is_some() {
            self.listen(&mut frame, players);
        }
        frame.quiet = ctx.tick() < self.quiet_until;
        if !frame.quiet {
            self.heartbeats(&mut frame, players);
        }
        self.fixtures.tick(&mut frame, players);
        if !frame.quiet {
            if hunt.is_some() {
                if self.released
                    && ctx.tick() >= self.hunt_loop
                    && frame.sound(None, assets::HUNT, None, 0.6, 1.0)
                {
                    self.hunt_loop = ctx.tick() + 240;
                }
            } else {
                self.opening(&mut frame, players);
            }
            self.storm(&mut frame);
            self.behind(&mut frame, players, hunt);
            self.breath(&mut frame, players);
        }
    }

    // The opening is timed independently of the recurring random whispers.
    // Never use a real ghost's position as the source of a false alarm.
    fn opening(&mut self, frame: &mut Frame<'_>, players: &[Presence]) {
        let now = frame.ctx.tick();
        if self.music_box.is_some_and(|due| now >= due)
            && frame.sound(None, assets::BEHIND[3], None, 0.45, 0.55)
        {
            self.music_box = None;
        }
        if self.first_whisper.is_some_and(|due| now >= due)
            && let Some(p) = players.iter().find(|p| !p.ghost)
        {
            let at = offset(frame, p, -0.8, 1.5);
            if frame.sound(Some(p.id), assets::BEHIND[0], Some(at), 0.7, 0.7) {
                self.first_whisper = None;
            }
        }
    }

    fn listen(&mut self, frame: &mut Frame<'_>, players: &[Presence]) {
        let now = frame.ctx.tick();
        self.pursuit
            .retain(|p| players.iter().any(|q| q.id == p.ghost));
        let ghosts = players.iter().filter(|p| p.ghost).count();
        let living = players.len() - ghosts;
        if ghosts == 0 || living == 0 {
            return;
        }

        // One rotating sight sample per tick. The free-way check is conservative
        // in a narrow doorway, but a player looking at a wall cannot see through it.
        let witness = players
            .iter()
            .filter(|p| !p.ghost)
            .nth(now as usize / ghosts % living);
        for (i, ghost) in players.iter().filter(|p| p.ghost).enumerate() {
            let distance = nearest(ghost.at, players, false);
            let Some(p) = self.pursuit.iter_mut().find(|p| p.ghost == ghost.id) else {
                self.pursuit.push(Pursuit {
                    ghost: ghost.id,
                    seen: now,
                    distance,
                });
                continue;
            };
            if i == now as usize % ghosts && witness.is_some_and(|w| sees(frame, w, ghost)) {
                p.seen = now;
            }
            // Forecast the crossing at the current closing speed. Sudden dashes
            // and teleports can only be heard falling silent on the crossing tick.
            let closing = (p.distance - distance).clamp(0.0, 0.4);
            let threshold = self.tuning.approach;
            if p.distance >= threshold
                && closing > 0.0
                && distance - closing * self.tuning.silence as f64 <= threshold
                && now.saturating_sub(p.seen) >= self.tuning.unseen
                && now >= self.quiet_until
            {
                self.quiet_until = now + self.tuning.silence;
                self.hunt_loop = self.quiet_until;
                p.seen = now;
                frame.emit(|ctx| ctx.stop_sound(None, None, Some(Category::Ambient)));
                // The client generates rain locally, outside our sound channel.
                frame.emit(|ctx| ctx.sky(18000, Weather::Clear));
            }
            p.distance = distance;
        }
    }

    fn heartbeats(&mut self, frame: &mut Frame<'_>, players: &[Presence]) {
        let now = frame.ctx.tick();
        self.pulses
            .retain(|(id, _)| players.iter().any(|p| p.id == *id));
        for p in players.iter().filter(|p| !p.ghost) {
            let distance = nearest(p.at, players, true);
            let range = self.tuning.heart * if p.medium { self.tuning.medium } else { 1.0 };
            if distance > range {
                continue;
            }
            let edge = ((distance - 4.0) / (range - 4.0)).clamp(0.0, 1.0);
            let period =
                (self.tuning.fast + (self.tuning.slow - self.tuning.fast) * edge).round() as u64;
            let volume = 1.0 - 0.82 * edge as f32;
            let last = self.pulses.iter_mut().find(|(id, _)| *id == p.id);
            if last
                .as_ref()
                .is_some_and(|(_, tick)| now.saturating_sub(*tick) < period)
            {
                continue;
            }
            let beat = if self.released && edge <= 0.35 {
                assets::CLOSE
            } else {
                assets::HEART
            };
            if frame.sound(
                Some(p.id),
                beat,
                None,
                volume,
                if self.released { 1.0 } else { 0.92 },
            ) {
                match last {
                    Some((_, tick)) => *tick = now,
                    None => self.pulses.push((p.id, now)),
                }
            }
        }
    }

    fn storm(&mut self, frame: &mut Frame<'_>) {
        let now = frame.ctx.tick();
        if self.thunder.is_some_and(|due| now >= due) {
            frame.sound(None, assets::THUNDER, None, 0.68, 0.74);
            self.thunder = None;
        }
        let outside = &self.sounds.outside;
        if now >= self.next_flash && !outside.is_empty() {
            let at = outside[self.rng.below(outside.len() as u64) as usize];
            if frame.emit(|ctx| ctx.lightning(at)) {
                self.thunder = Some(now + 12 + self.rng.below(32));
            }
            self.next_flash = now + 560 + self.rng.below(600);
        }
    }

    fn behind(&mut self, frame: &mut Frame<'_>, players: &[Presence], hunt: Option<(u64, u64)>) {
        let now = frame.ctx.tick();
        if now < self.next_whisper || frame.left == 0 {
            return;
        }
        // Never consult a ghost position. A noise cannot confirm or rule out a
        // nearby pursuer. Sample uniformly among people away from their allies.
        let mut alone = players.iter().filter(|p| {
            !p.ghost
                && !players
                    .iter()
                    .any(|q| !q.ghost && q.id != p.id && distance2(p.at, q.at) < 64.0)
        });
        let choice = self.rng.below(alone.clone().count() as u64) as usize;
        let Some(p) = alone.nth(choice) else {
            self.next_whisper = now + 20;
            return;
        };

        let variation = self.rng.below(assets::BEHIND.len() as u64) as usize;
        let (back, above) = [(0.8, 1.5), (1.3, 5.0), (4.0, 0.8), (9.0, 2.5)][variation];
        let behind = offset(frame, p, -back, above);
        let at = self.source(p.at, behind, variation);
        frame.sound(Some(p.id), assets::BEHIND[variation], Some(at), 0.65, 0.65);

        let mut spread = self.tuning.whisper_max - self.tuning.whisper_min;
        if let Some((start, end)) = hunt {
            let duration = end.saturating_sub(start).max(1);
            spread = spread * end.saturating_sub(now).min(duration) / duration;
        }
        self.next_whisper = now + self.tuning.whisper_min + self.rng.below(spread + 1);
    }

    // Anchor footsteps to the gallery and the distant chime to the cellar
    // when an audible marker lies behind the listener. Never use a pursuer's
    // position. Out in the garden the local offset still works.
    fn source(&self, listener: Vec3, behind: Vec3, variation: usize) -> Vec3 {
        let sites = match variation {
            1 => &self.sounds.upstairs,
            3 => &self.sounds.cellar,
            _ => return behind,
        };
        sites
            .iter()
            .copied()
            .filter(|p| {
                let away = (p.x - listener.x) * (behind.x - listener.x)
                    + (p.z - listener.z) * (behind.z - listener.z);
                let d2 = distance2(listener, *p);
                away > 0.0
                    && d2 <= 196.0
                    && if variation == 1 {
                        p.y >= listener.y + 3.0
                    } else {
                        d2 >= 49.0
                    }
            })
            .min_by(|a, b| distance2(*a, behind).total_cmp(&distance2(*b, behind)))
            .unwrap_or(behind)
    }

    fn breath(&self, frame: &mut Frame<'_>, players: &[Presence]) {
        for p in players.iter().filter(|p| !p.ghost) {
            if frame.left > 0
                && (frame.ctx.tick() + u64::from(p.id)).is_multiple_of(18)
                && nearest(p.at, players, true) <= self.tuning.breath
            {
                let mut dust = Dust::point(offset(frame, p, 0.45, 1.5), 3, 0xe9f9ff);
                dust.spread = 0.06;
                // Private breath cannot give away a hidden Shade.
                frame.emit(|ctx| ctx.particles(Some(p.id), dust));
                if self.released && (frame.ctx.tick() + u64::from(p.id)).is_multiple_of(144) {
                    frame.sound(Some(p.id), assets::BREATH, None, 0.48, 1.0);
                }
            }
        }
    }

    pub(super) fn knock(&mut self, ctx: &Ctx, at: Vec3) {
        let mut frame = Frame::new(ctx, 1);
        frame.sound(None, assets::RAP, Some(at), 0.7, 0.7);
        self.fixtures.knock(at, ctx.tick());
    }

    pub(super) fn lights_on(&mut self, ctx: &Ctx) {
        let mut frame = Frame::new(ctx, 3);
        frame.released = self.released;
        self.stop_hunt(ctx);
        frame.emit(|ctx| ctx.sky(18000, Weather::Clear));
        frame.sound(None, assets::CLOCK, None, 1.0, 0.5);
        self.fixtures.lights_on();
    }

    pub(super) fn stop_hunt(&mut self, ctx: &Ctx) {
        if self.released && self.hunt_loop != 0 {
            self.hunt_loop = 0;
            super::check(
                ctx,
                ctx.stop_sound(None, Some(assets::HUNT), Some(Category::Ambient)),
            );
        }
    }

    pub(super) fn reset(&mut self, ctx: &Ctx) {
        self.fixtures.reset(&mut Frame::new(ctx, 16));
    }

    pub(super) fn tick_lights(&mut self, ctx: &Ctx, budget: u8) {
        self.fixtures.light(&mut Frame::new(ctx, budget));
    }
}

fn sees(frame: &mut Frame<'_>, witness: &Presence, ghost: &Presence) -> bool {
    let direction = Vec3 {
        x: ghost.at.x - witness.at.x,
        y: ghost.at.y - witness.at.y,
        z: ghost.at.z - witness.at.z,
    };
    let distance = distance2(witness.at, ghost.at).sqrt();
    if distance > 32.0 {
        return false;
    }
    let Some(look) = frame.view(1, |ctx| ctx.look(witness.id)) else {
        return false;
    };
    let dot = direction.x * look.x + direction.y * look.y + direction.z * look.z;
    dot > distance * 0.65
        && frame
            .view(8, |ctx| ctx.free_way(witness.at, direction, distance))
            .is_some_and(|at| distance2(at, ghost.at) < 0.25)
}

fn offset(frame: &mut Frame<'_>, p: &Presence, forward: f64, up: f64) -> Vec3 {
    let look = frame.view(1, |ctx| ctx.look(p.id)).unwrap_or(Vec3 {
        x: 0.0,
        y: 0.0,
        z: 1.0,
    });
    Vec3 {
        x: p.at.x + look.x * forward,
        y: p.at.y + up,
        z: p.at.z + look.z * forward,
    }
}

fn nearest(at: Vec3, players: &[Presence], ghost: bool) -> f64 {
    players
        .iter()
        .filter(|p| p.ghost == ghost)
        .map(|p| distance2(at, p.at))
        .fold(f64::INFINITY, f64::min)
        .sqrt()
}

// One short, fading title on elimination. No strobe or repeated screen effect.
pub(super) fn caught(ctx: &Ctx, player: PlayerId, released: bool) {
    let mut frame = Frame::new(ctx, 2);
    frame.released = released;
    frame.emit(|ctx| ctx.picture(Some(player), assets::CAUGHT, "Caught", 16));
    frame.sound(Some(player), assets::SCREAM, None, 0.8, 0.76);
}
