//! A hunter with no seat, player handle or host calls. The game samples the
//! world before each step. Positions are feet coordinates throughout, so the
//! eyes, wall checks and dust all move together even between floors.

use atoll_game_sdk::{PlayerId, Rng, Vec3};

use super::{Manor, manor::distance2, rules::SECOND, tuning::Tuning};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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
    pub(super) lock: Option<Vec3>,
}

pub(super) struct Frame<'a> {
    pub(super) now: u64,
    pub(super) lights: bool,
    pub(super) solid: bool,
    pub(super) arrow: bool,
    pub(super) snare: u64,
    pub(super) people: &'a [Person],
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Intent {
    Roam,
    Visit {
        at: Vec3,
        pause: bool,
    },
    Wait(u64),
    Follow {
        last: Vec3,
        when: u64,
    },
    Search {
        centre: Vec3,
        until: u64,
        goal: Vec3,
    },
}

pub(super) struct Hunter {
    pub(super) at: Option<Vec3>,
    pub(super) tuning: Tuning,
    rng: Rng,
    start: u64,
    next_spawn: u64,
    alternatives: Vec<(usize, f64)>,
    first: bool,
    intent: Intent,
    quiet_since: u64,
    turn_until: u64,
    contact: Option<(PlayerId, u64, u32)>,
    camping: Option<u64>,
    trapped: u64,
}

fn ticks(seconds: u32) -> u64 {
    u64::from(seconds) * SECOND
}

fn within(a: Vec3, b: Vec3, radius: u32) -> bool {
    distance2(a, b) <= f64::from(radius).powi(2)
}

impl Hunter {
    pub(super) fn new(tuning: Tuning, seed: u64, start: u64) -> Self {
        Self {
            at: None,
            tuning,
            rng: Rng::new(seed),
            start,
            next_spawn: start + ticks(tuning.grace_seconds),
            alternatives: Vec::new(),
            first: true,
            intent: Intent::Roam,
            quiet_since: start,
            turn_until: 0,
            contact: None,
            camping: None,
            trapped: 0,
        }
    }

    fn appear(&mut self, manor: &Manor, frame: &Frame<'_>) {
        if frame.now < self.next_spawn || frame.people.is_empty() {
            return;
        }
        let min = if self.first {
            self.tuning.spawn_range
        } else {
            self.tuning.return_range.max(self.tuning.spawn_range)
        };
        // Prefer a full-distance site even after the extra wait.
        let mut eligible = 0;
        for &at in &manor.ghosts {
            if frame
                .people
                .iter()
                .all(|p| distance2(at, p.pos) >= f64::from(min).powi(2))
            {
                eligible += 1;
                if self.rng.below(eligible) == 0 {
                    self.at = Some(at);
                }
            }
        }
        if self.at.is_some() {
            self.first = false;
            self.intent = self.roam(manor, frame.people);
        }
        self.quiet_since = frame.now;
    }

    // Called after the ordinary spawn pass. An incomplete sight survey
    // must not let a nearer site jump ahead of a more distant one.
    pub(super) fn hidden_return(
        &mut self,
        manor: &Manor,
        now: u64,
        people: &[Person],
        mut unseen: impl FnMut(usize, Vec3) -> Option<bool>,
    ) {
        if self.at.is_some()
            || self.first
            || people.is_empty()
            || now < self.next_spawn + 5 * SECOND
        {
            return;
        }
        self.alternatives.clear();
        for (i, &at) in manor.ghosts.iter().enumerate() {
            let nearest = people
                .iter()
                .map(|p| distance2(at, p.pos))
                .fold(f64::INFINITY, f64::min);
            if nearest >= 12. * 12. {
                self.alternatives.push((i, nearest));
            }
        }
        self.alternatives
            .sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        for &(i, _) in &self.alternatives {
            let at = manor.ghosts[i];
            match unseen(i, at) {
                Some(true) => {
                    self.at = Some(at);
                    self.intent = self.roam(manor, people);
                    return;
                }
                Some(false) => {}
                None => return,
            }
        }
    }

    fn withdraw(&mut self, now: u64, seconds: u32) {
        self.at = None;
        self.next_spawn = now + ticks(seconds);
        self.intent = Intent::Roam;
        self.turn_until = 0;
        self.contact = None;
        self.camping = None;
        self.trapped = 0;
    }

    pub(super) fn resting(&self, now: u64) -> bool {
        matches!(self.intent, Intent::Wait(end) if now < end)
    }

    fn senses(&self, at: Vec3, p: &Person) -> bool {
        if p.hidden {
            return false;
        }
        if p.clear && within(at, p.pos, self.tuning.see_range) {
            return true;
        }
        let range = match p.noise {
            Noise::Quiet => return false,
            Noise::Walk => self.tuning.walk_range,
            Noise::Run => self.tuning.run_range,
            Noise::Turn => self.tuning.turn_range,
        };
        within(at, p.pos, range)
    }

    fn roam(&mut self, manor: &Manor, people: &[Person]) -> Intent {
        let pick = self.rng.below(6);
        if pick < 2 {
            let mut closed = people.iter().filter_map(|p| p.lock);
            let count = closed.clone().count();
            if count > 0
                && let Some(at) = closed.nth(self.rng.below(count as u64) as usize)
            {
                return Intent::Visit { at, pause: false };
            }
        }
        let sites = match pick {
            2 => &manor.doors,
            3 => &manor.candles,
            4 => match self.rng.below(3) {
                0 => &manor.sounds.cellar,
                1 => &manor.sounds.upstairs,
                _ => &manor.sounds.outside,
            },
            _ => &manor.locks,
        };
        let pause = pick == 2 && !sites.is_empty();
        let sites = if sites.is_empty() {
            &manor.locks
        } else {
            sites
        };
        let mut at = sites[self.rng.below(sites.len() as u64) as usize];
        if pause {
            // Linger beside the door, with eyes just above the lower leaf.
            at.y = at.y.floor();
        } else if pick != 4 {
            at.y -= 1.0;
        }
        Intent::Visit { at, pause }
    }

    fn investigate(&mut self, centre: Vec3, until: u64) -> Intent {
        let mut offset = || self.rng.below(9) as f64 - 4.0;
        let goal = Vec3 {
            x: centre.x + offset(),
            z: centre.z + offset(),
            ..centre
        };
        Intent::Search {
            centre,
            until,
            goal,
        }
    }

    fn choose(&mut self, manor: &Manor, at: Vec3, frame: &Frame<'_>) {
        let now = frame.now;
        if let Some(p) = frame
            .people
            .iter()
            .filter(|p| self.senses(at, p))
            .min_by(|a, b| distance2(at, a.pos).total_cmp(&distance2(at, b.pos)))
        {
            // Turn once on acquiring a trail. Rotating sight samples in a
            // crowd must not keep restarting the pause.
            if !matches!(self.intent, Intent::Follow { when, .. }
                if now < when + ticks(self.tuning.lose_seconds))
            {
                self.turn_until = now + SECOND / 2;
            }
            self.quiet_since = now;
            self.intent = Intent::Follow {
                last: p.pos,
                when: now,
            };
            return;
        }
        if now >= self.quiet_since + ticks(self.tuning.quiet_seconds) {
            // A whole 16x16 area, sampled once. No precise target, tracking
            // or knowledge of which storey the person is on.
            let mut living = frame.people.iter().filter(|p| !p.hidden);
            let count = living.clone().count();
            if count > 0
                && let Some(p) = living.nth(self.rng.below(count as u64) as usize)
            {
                let area = |v: f64| (v / 16.0).floor() * 16.0 + 8.0;
                self.intent = Intent::Visit {
                    at: Vec3 {
                        x: area(p.pos.x),
                        y: 64.0,
                        z: area(p.pos.z),
                    },
                    pause: false,
                };
                self.quiet_since = now;
                return;
            }
        }
        self.intent = match self.intent {
            Intent::Roam => self.roam(manor, frame.people),
            Intent::Wait(end) if now >= end => self.roam(manor, frame.people),
            // Stop short of the door leaf. Even open leaves can have
            // collision, and it should be possible to see the dust here.
            Intent::Visit {
                at: goal,
                pause: true,
            } if distance2(at, goal) <= 1.5 => Intent::Wait(now + ticks(self.tuning.pause_seconds)),
            Intent::Visit { at: goal, .. } if distance2(at, goal) < 0.1 => {
                self.roam(manor, frame.people)
            }
            Intent::Follow { last, when } if now >= when + ticks(self.tuning.lose_seconds) => {
                let until = when + ticks(self.tuning.lose_seconds + self.tuning.search_seconds);
                Intent::Search {
                    centre: last,
                    until,
                    goal: last,
                }
            }
            Intent::Search { until, .. } if now >= until => self.roam(manor, frame.people),
            Intent::Search {
                centre,
                until,
                goal,
            } if distance2(at, goal) < 0.1 => self.investigate(centre, until),
            prior => prior,
        };
    }

    // The face and the motion use the same information. A hidden player
    // cannot be betrayed by the direction of the eyes.
    pub(super) fn goal(&self) -> Option<Vec3> {
        match self.intent {
            Intent::Visit { at, .. } => Some(at),
            Intent::Follow { last, .. } => Some(last),
            Intent::Search { goal, .. } => Some(goal),
            Intent::Wait(_) | Intent::Roam => None,
        }
    }

    fn drift(&mut self, at: Vec3, frame: &Frame<'_>) {
        let Some(goal) = self.goal() else { return };
        let pace = if frame.lights {
            self.tuning.escape_speed
        } else if matches!(self.intent, Intent::Follow { .. }) {
            self.tuning.chase_speed
        } else {
            self.tuning.drift_speed
        };
        let wall = if frame.solid {
            f64::from(self.tuning.wall_percent) / 100.0
        } else {
            1.0
        };
        let step = f64::from(pace) * wall / 200.0;
        let scale = step / distance2(at, goal).sqrt().max(step);
        self.at = Some(Vec3 {
            x: at.x + (goal.x - at.x) * scale,
            y: at.y + (goal.y - at.y) * scale,
            z: at.z + (goal.z - at.z) * scale,
        });
    }

    // Return the victim only after consecutive clear contact. Never advance
    // motion by more than one step, even if a callback was skipped.
    pub(super) fn step(&mut self, manor: &Manor, frame: Frame<'_>) -> Option<PlayerId> {
        let Some(at) = self.at else {
            self.appear(manor, &frame);
            return None;
        };
        let now = frame.now;
        if frame.lights
            && !frame.solid
            && (frame.arrow || frame.people.iter().any(|p| p.clear && p.blow))
        {
            self.withdraw(now, self.tuning.banish_seconds);
            return None;
        }
        if manor
            .locks
            .iter()
            .chain(&manor.exits)
            .any(|&p| within(at, p, 2))
        {
            if now >= *self.camping.get_or_insert(now) + ticks(self.tuning.camp_seconds) {
                self.withdraw(now, 1);
                return None;
            }
        } else {
            self.camping = None;
        }
        self.trapped = self.trapped.max(now + frame.snare);
        if now < self.trapped || self.resting(now) {
            self.contact = None;
            return None;
        }
        self.choose(manor, at, &frame);
        if now < self.turn_until || self.resting(now) {
            self.contact = None;
            return None;
        }
        let near = frame
            .people
            .iter()
            .filter(|p| {
                p.clear
                    && !frame.solid
                    && distance2(at, p.pos) <= (f64::from(self.tuning.touch_range) / 10.0).powi(2)
            })
            .min_by(|a, b| distance2(at, a.pos).total_cmp(&distance2(at, b.pos)));
        if let Some(p) = near
            && now >= self.start + ticks(self.tuning.grace_seconds)
        {
            let count = match self.contact {
                Some((id, last, n)) if id == p.id && last + 1 == now => n + 1,
                _ => 1,
            };
            if count >= self.tuning.touch_ticks {
                self.withdraw(now, self.tuning.absence(frame.people.len()));
                return Some(p.id);
            }
            self.contact = Some((p.id, now, count));
        } else {
            self.contact = None;
        }
        self.drift(at, &frame);
        None
    }
}
