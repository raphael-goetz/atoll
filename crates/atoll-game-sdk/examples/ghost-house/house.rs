//! The house has no player handle. Eyes, movement and reach all use
//! feet positions from the same boundary sample.

use atoll_game_sdk::{PlayerId, Rng, Vec3};

use super::{Manor, SECOND, manor::distance2};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

#[derive(Clone, Copy)]
pub(super) enum Noise {
    Quiet,
    Walk,
    Run,
    Turn,
}

#[derive(Clone, Copy)]
pub(super) struct Person {
    pub(super) id: PlayerId,
    pub(super) pos: Vec3,
    pub(super) noise: Noise,
    pub(super) hidden: bool,
    pub(super) clear: bool,
    pub(super) blow: bool,
}

impl Person {
    fn detectable(&self, at: Vec3, lights: bool) -> bool {
        if self.hidden {
            return false;
        }
        let d = distance2(at, self.pos);
        // Once the lights come on the house can hear every heartbeat.
        lights
            || (self.clear && d <= 12. * 12.)
            || match self.noise {
                Noise::Quiet => false,
                Noise::Walk => d <= 8. * 8.,
                Noise::Run => d <= 16. * 16.,
                Noise::Turn => d <= 24. * 24.,
            }
    }
}

pub(super) struct Hunter {
    pub(super) at: Option<Vec3>,
    pub(super) hits: u8,
    pub(super) slayer: Option<PlayerId>,
    pub(super) smoke_until: u64,
    pub(super) warned: Vec<PlayerId>,
    pub(super) bright: bool,
    pub(super) goal: Option<Vec3>,
    rng: Rng,
    next_spawn: u64,
    quiet_since: u64,
    follow_until: u64,
    turn_until: u64,
    contact: Option<(PlayerId, u64, u8)>,
}

impl Hunter {
    pub(super) fn new(seed: u64, start: u64) -> Self {
        Self {
            at: None,
            hits: 0,
            slayer: None,
            smoke_until: 0,
            warned: Vec::new(),
            bright: false,
            rng: Rng::new(seed),
            next_spawn: start + 10 * SECOND,
            goal: None,
            quiet_since: start,
            follow_until: 0,
            turn_until: 0,
            contact: None,
        }
    }

    fn appear(&mut self, manor: &Manor, now: u64, people: &[Person]) {
        if now < self.next_spawn || people.is_empty() || self.slayer.is_some() {
            return;
        }
        // Prefer a distant start but keep small maps playable even when
        // players cover every site. Turn to face a target before attacking.
        let mut eligible = 0;
        let mut farthest = 0.;
        for &at in &manor.ghosts {
            let nearest = people
                .iter()
                .map(|p| distance2(at, p.pos))
                .fold(f64::INFINITY, f64::min);
            if nearest >= 24. * 24. {
                eligible += 1;
                if self.rng.below(eligible) == 0 {
                    self.at = Some(at);
                }
            } else if eligible == 0 && (self.at.is_none() || nearest > farthest) {
                farthest = nearest;
                self.at = Some(at);
            }
        }
        self.quiet_since = now;
        self.turn_until = now + SECOND / 2;
    }

    fn withdraw(&mut self, now: u64, seconds: u64) {
        self.at = None;
        self.next_spawn = now + seconds * SECOND;
        self.goal = None;
        self.contact = None;
        self.follow_until = 0;
        self.warned.clear();
    }

    pub(super) fn hit(&mut self, now: u64, player: PlayerId) {
        self.hits += 1;
        if self.hits == 3 {
            self.slayer = Some(player);
        }
        self.withdraw(now, 8);
    }

    fn track(&mut self, manor: &Manor, at: Vec3, now: u64, lights: bool, people: &[Person]) {
        let visible = people.iter().filter(|p| p.detectable(at, lights));
        if let Some(p) =
            visible.min_by(|a, b| distance2(at, a.pos).total_cmp(&distance2(at, b.pos)))
        {
            if now >= self.follow_until {
                self.turn_until = now + SECOND / 2;
            }
            self.quiet_since = now;
            self.goal = Some(p.pos);
            self.follow_until = now + 4 * SECOND;
        } else if now >= self.quiet_since + 45 * SECOND
            && let Some(p) = people.iter().find(|p| !p.hidden)
        {
            // Search the general area without learning a quiet player's position.
            let area = |v: f64| (v / 16.).floor() * 16. + 8.;
            self.goal = Some(Vec3 {
                x: area(p.pos.x),
                y: manor.haunted[0].y,
                z: area(p.pos.z),
            });
            self.quiet_since = now;
        } else if now >= self.follow_until && self.goal.is_none_or(|p| distance2(p, at) < 0.1) {
            let mut goal = manor.locks[self.rng.below(manor.locks.len() as u64) as usize];
            goal.y -= 1.5;
            self.goal = Some(goal);
        }
    }

    // Only consecutive clear contact counts. A skipped sample breaks the
    // touch, and the house never moves more than one step per callback.
    pub(super) fn step(
        &mut self,
        manor: &Manor,
        now: u64,
        lights: bool,
        solid: bool,
        people: &[Person],
    ) -> Option<PlayerId> {
        let Some(at) = self.at else {
            self.appear(manor, now, people);
            return None;
        };
        let blind = now < self.smoke_until;
        if !blind {
            self.track(manor, at, now, lights, people);
        }
        if now < self.turn_until {
            return None;
        }
        if !blind
            && !solid
            && let Some(p) = people
                .iter()
                .filter(|p| p.clear && !p.hidden && distance2(at, p.pos) <= 1.)
                .min_by(|a, b| distance2(at, a.pos).total_cmp(&distance2(at, b.pos)))
        {
            let count = match self.contact {
                Some((id, last, n)) if id == p.id && last + 1 == now => n + 1,
                _ => 1,
            };
            if count == 8 {
                self.withdraw(now, (12 / people.len() as u64).max(3));
                return Some(p.id);
            }
            self.contact = Some((p.id, now, count));
        } else {
            self.contact = None;
        }
        let goal = self.goal?;
        let pace = if blind {
            1.
        } else if lights {
            4.6
        } else if now < self.follow_until {
            3.9
        } else {
            2.4
        };
        let step = pace / SECOND as f64 * if solid { 0.5 } else { 1. };
        let scale = step / distance2(at, goal).sqrt().max(step);
        self.at = Some(Vec3 {
            x: at.x + (goal.x - at.x) * scale,
            y: at.y + (goal.y - at.y) * scale,
            z: at.z + (goal.z - at.z) * scale,
        });
        None
    }
}
