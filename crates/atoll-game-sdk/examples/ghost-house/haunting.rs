//! The pulse follows a living pursuer. False alarms only use the map and listener.

mod fixtures;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_game_sdk::{Category, Ctx, Dust, HostError, PlayerId, Rng, Sound, Vec3, Weather};

use super::{
    assets,
    manor::{Manor, Sounds, distance2},
    rules::SECOND,
};
use fixtures::Fixtures;

#[derive(Clone, Copy)]
pub(super) struct Presence {
    pub(super) id: PlayerId,
    pub(super) at: Vec3,
    pub(super) ghost: bool,
    pub(super) rush: bool,
}

// Charge attempts too. In particular a refused host call must not generate a
// storm of diagnostics or cause us to retry every light in the same callback.
struct Frame<'a> {
    ctx: &'a Ctx,
    left: u8,
    queries: u8,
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
        self.emit(|ctx| {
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

pub(super) struct Haunting {
    rng: Rng,
    fixtures: Fixtures,
    sounds: Sounds,
    pub(super) released: bool,
    pub(super) query_limit: u8,
    hunt_loop: u64,
    next_flash: u64,
    thunder: Option<u64>,
    next_whisper: u64,
    pulses: Vec<(PlayerId, u64)>,
}

impl Haunting {
    pub(super) fn new(ctx: &Ctx, manor: &Manor) -> Self {
        // Keep cosmetic draws separate from the assignment and placement draws.
        let mut rng = Rng::new(ctx.rng().next_u64() ^ 0x6861_756e_7469_6e67);
        Self {
            released: false,
            hunt_loop: 0,
            next_flash: ctx.tick() + 320 + rng.below(480),
            next_whisper: ctx.tick() + 14 * SECOND,
            thunder: None,
            rng,
            fixtures: Fixtures::new(manor),
            sounds: manor.sounds.clone(),
            query_limit: 16,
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
        self.heartbeats(&mut frame, players);
        self.fixtures.tick(&mut frame, players);
        if hunt.is_some()
            && self.released
            && ctx.tick() >= self.hunt_loop
            && frame.sound(None, assets::HUNT, None, 0.6, 1.0)
        {
            self.hunt_loop = ctx.tick() + 240;
        }
        self.storm(&mut frame);
        self.behind(&mut frame, players, hunt);
        self.breath(&mut frame, players);
    }

    fn heartbeats(&mut self, frame: &mut Frame<'_>, players: &[Presence]) {
        let now = frame.ctx.tick();
        let rush = players.iter().any(|p| p.ghost && p.rush);
        self.pulses
            .retain(|(id, _)| players.iter().any(|p| p.id == *id));
        for p in players.iter().filter(|p| !p.ghost) {
            let distance = nearest(p.at, players);
            if distance > 24.0 && !rush {
                continue;
            }
            let edge = ((distance - 4.0) / 20.0).clamp(0.0, 1.0);
            let period = (8.0 + 22.0 * edge).round() as u64;
            let volume = 1.0 - 0.82 * edge as f32 + if rush { 0.5 } else { 0.0 };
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

        let mut spread = 50 * SECOND;
        if let Some((start, end)) = hunt {
            let duration = end.saturating_sub(start).max(1);
            spread = spread * end.saturating_sub(now).min(duration) / duration;
        }
        self.next_whisper = now + 40 * SECOND + self.rng.below(spread + 1);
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
                && nearest(p.at, players) <= 12.0
            {
                let mut dust = Dust::point(offset(frame, p, 0.45, 1.5), 3, 0xe9f9ff);
                dust.spread = 0.06;
                // Only the listener sees their breath.
                frame.emit(|ctx| ctx.particles(Some(p.id), dust));
                if self.released && (frame.ctx.tick() + u64::from(p.id)).is_multiple_of(144) {
                    frame.sound(Some(p.id), assets::BREATH, None, 0.48, 1.0);
                }
            }
        }
    }

    pub(super) fn lights_on(&mut self, ctx: &Ctx) {
        self.stop_hunt(ctx);
        let mut frame = Frame::new(ctx, 2);
        frame.sound(None, assets::THUNDER, None, 1.0, 0.7);
        frame.emit(|ctx| ctx.sky(18000, Weather::Clear));
        self.fixtures.lights_on(ctx.tick());
    }

    pub(super) fn shriek(&mut self, ctx: &Ctx, at: Vec3) {
        self.fixtures.shriek(ctx, at);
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

    pub(super) fn reset(&mut self, ctx: &Ctx) -> bool {
        self.fixtures.reset(&mut Frame::new(ctx, 16))
    }

    pub(super) fn tick_lights(&mut self, ctx: &Ctx, players: &[Presence], budget: u8) {
        let mut frame = Frame::new(ctx, budget);
        frame.queries = self.query_limit.min(frame.queries);
        frame.released = self.released;
        self.fixtures.light(&mut frame);
        self.heartbeats(&mut frame, players);
    }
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

fn nearest(at: Vec3, players: &[Presence]) -> f64 {
    players
        .iter()
        .filter(|p| p.ghost)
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
