//! Translate a bounded route into ordinary client input, uses and movement.
//! Only the synchronous decision for one tick holds the observation lock.

#[cfg(test)]
mod tests;
mod wander;

use std::{
    collections::{HashMap, VecDeque},
    time::Duration,
};

use anyhow::{Result, ensure};
use atoll_testkit::{
    Bot, BotError,
    navigation::{Block, Movement, NoPath, Search, Step},
};
use atoll_wire::serverbound::SNEAK;
use serde_json::json;
use tokio::time::{Instant, MissedTickBehavior, interval};

use super::{Live, TICK, View, WALK, emit, lock, script::Pace, top, view::round};

type Point = [f64; 3];

/// Two clicks toggle a door shut again. Give one bot time to open it
/// before its companions try. Each still waits for its own block updates.
#[derive(Default)]
pub(super) struct DoorClicks(HashMap<(Option<String>, Block), Instant>);

impl DoorClicks {
    fn claim(&mut self, dimension: Option<String>, at: Block, now: Instant) -> bool {
        self.0.retain(|_, until| now < *until);
        if let std::collections::hash_map::Entry::Vacant(slot) = self.0.entry((dimension, at)) {
            slot.insert(now + Duration::from_millis(500));
            true
        } else {
            false
        }
    }
}

fn tile(at: Point) -> Block {
    at.map(|v| v.floor() as i32)
}

impl Pace {
    fn speed(self) -> f64 {
        match self {
            Self::Sneak => 1.3 / 20.0,
            Self::Walk => WALK,
            Self::Run => 5.6 / 20.0,
        }
    }
}

struct Keys {
    original: bool,
    active: Option<Pace>,
}

impl Keys {
    fn new(bot: &Bot) -> Self {
        Self {
            original: bot.sneaking(),
            active: None,
        }
    }

    async fn set(&mut self, bot: &Bot, pace: Option<Pace>) -> Result<()> {
        if self.active == pace {
            return Ok(());
        }
        // Protocol 779 player input: forward and sprint, plus the sneak key.
        let flags = match pace {
            Some(Pace::Sneak) => 1 | SNEAK,
            Some(Pace::Walk) => 1,
            Some(Pace::Run) => 1 | 64,
            None if self.original => SNEAK,
            None => 0,
        };
        if self.active == Some(Pace::Run) {
            bot.sprint(false).await?;
        }
        bot.input(flags).await?;
        self.active = pace;
        if pace == Some(Pace::Run) {
            bot.sprint(true).await?;
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
enum Tick {
    Wait,
    Open(Block),
    Move(Point, bool),
    Arrived,
}

/// Progress along one centre-to-centre move, in blocks.
#[derive(Default)]
struct Stride {
    along: f64,
    velocity: f64,
}

impl Stride {
    fn advance(&mut self, step: Step, feet: Point, speed: f64) -> (Point, bool) {
        let [x, y, z] = step.start();
        let [u, v, w] = step.end();
        let rise = v - y;
        let mut ground = true;
        let mut t = (self.along + speed).min(1.0);
        // Keep a player's 0.3-block half-width clear of a riser. On a
        // descent the back edge must leave the ledge before gravity takes over.
        let height = match step.movement {
            Movement::Walk => {
                let edge = if rise > 0.0 { 0.2 } else { 0.8 };
                if t >= edge { v } else { y }
            }
            Movement::Stairs => {
                let (first, last) = if rise > 0.0 { (0.2, 0.7) } else { (0.3, 0.8) };
                if t < first {
                    y
                } else if t < last {
                    y + rise / 2.0
                } else {
                    v
                }
            }
            Movement::Climb => {
                t = (self.along + speed.min(0.1176)).min(1.0);
                ground = t == 1.0;
                y + t * rise
            }
            Movement::Jump => {
                if self.along == 0.0 {
                    self.velocity = 0.42;
                }
                // A three-block-high passage caps the jump at 1.2.
                let h = (feet[1] + self.velocity).min(y + 1.2);
                self.velocity = if h == y + 1.2 {
                    -0.0784
                } else {
                    (self.velocity - 0.08) * 0.98
                };
                ground = self.velocity < 0.0 && h <= v;
                if !ground && h < v {
                    t = t.min(0.19);
                }
                if ground { v } else { h }
            }
            Movement::Drop if t < 0.8 => y,
            Movement::Drop => {
                self.velocity = (self.velocity - 0.08) * 0.98;
                let h = (feet[1] + self.velocity).max(v);
                ground = h == v;
                h
            }
        };
        self.along = t;
        ([x + t * (u - x), height, z + t * (w - z)], ground)
    }
}

struct Journey {
    goal: Option<Block>,
    expected: Point,
    syncs: u64,
    started: Instant,
    replans: u8,
    search: Option<Search>,
    steps: VecDeque<Step>,
    stride: Stride,
    door_since: Option<Instant>,
    clicked: bool,
}

impl Journey {
    fn new(goal: Option<Block>, position: Point, syncs: u64) -> Self {
        Self {
            goal,
            expected: position,
            syncs,
            started: Instant::now(),
            replans: 0,
            search: Some(Search::new(tile(position), goal)),
            steps: VecDeque::new(),
            stride: Stride::default(),
            door_since: None,
            clicked: false,
        }
    }

    fn replan(&mut self, position: Point, syncs: u64) -> Result<Tick> {
        ensure!(
            self.replans < 8,
            "the route keeps changing or the server keeps moving the bot"
        );
        let attempts = self.replans + 1;
        *self = Self::new(self.goal, position, syncs);
        self.replans = attempts;
        Ok(Tick::Wait)
    }

    fn next(
        &mut self,
        view: &View,
        position: Point,
        delay: Duration,
        pace: Pace,
        score: impl Fn(Block) -> u64,
    ) -> Result<Tick> {
        ensure!(!view.dead, "the bot is dead");
        if self.expected != position || self.syncs != view.syncs {
            return self.replan(position, view.syncs);
        }
        let loading = self.started.elapsed() < delay + Duration::from_secs(5);
        if !view.ready(delay) {
            ensure!(loading, "the world did not finish loading");
            return Ok(Tick::Wait);
        }
        let read = |at| view.terrain.block(at);
        if let Some(search) = &mut self.search {
            match search.advance(read, score) {
                Ok(Some(route)) => self.steps = route,
                Ok(None) => return Ok(Tick::Wait),
                Err(NoPath::Unknown) if loading => return Ok(Tick::Wait),
                Err(error) => return Err(error.into()),
            }
            self.search = None;
        }
        let Some(step) = self.steps.front().copied() else {
            return Ok(Tick::Arrived);
        };
        let Some(step) = step.refresh(read) else {
            return self.replan(position, view.syncs);
        };
        if let Some(block) = step.door() {
            let since = self.door_since.get_or_insert_with(Instant::now);
            ensure!(
                since.elapsed() < Duration::from_secs(3),
                "the wooden door did not open"
            );
            if self.clicked {
                return Ok(Tick::Wait);
            }
            self.clicked = true;
            return Ok(Tick::Open(block));
        }
        self.door_since = None;
        self.clicked = false;
        let speed = pace.speed();
        if self.stride.along == 0.0 && position != step.start() {
            // A teleport or a previous walk may have left us off-centre.
            // Align inside this square before crossing the next boundary.
            let start = step.start();
            let delta: Point = std::array::from_fn(|i| start[i] - position[i]);
            let length = delta[0].hypot(delta[1]).hypot(delta[2]);
            let aligned = if length <= speed {
                start
            } else {
                std::array::from_fn(|i| position[i] + delta[i] * speed / length)
            };
            return Ok(Tick::Move(aligned, true));
        }
        let left = self.stride.along + speed - 1.0;
        let (mut point, ground) = self.stride.advance(step, position, speed);
        if ground && point == step.end() {
            self.steps.pop_front();
            self.stride = Stride::default();
            // Keep the full pace on a straight stretch without cutting
            // corners, skipping a door or stepping into a changed square.
            if left > 0.0
                && step.start()[1] == point[1]
                && let Some(next) = self.steps.front().and_then(|next| next.refresh(read))
                && next.door().is_none()
                && (0..3).all(|i| next.end()[i] - point[i] == point[i] - step.start()[i])
            {
                (point, _) = self.stride.advance(next, point, left);
            }
        }
        Ok(Tick::Move(point, ground))
    }
}

impl Live {
    async fn advance(
        &mut self,
        trip: &mut Journey,
        keys: &mut Keys,
        pace: Pace,
        score: impl Fn(Block) -> u64,
    ) -> Result<bool> {
        let from = self.bot.position();
        let tick = trip.next(&lock(&self.view), from, self.load_delay, pace, score)?;
        match tick {
            Tick::Wait => {}
            Tick::Arrived => return Ok(true),
            Tick::Open(block) => {
                let dimension = lock(&self.view).dimension.clone();
                if !lock(&self.doors).claim(dimension, block, Instant::now()) {
                    // Retry next tick only if the door is still closed.
                    trip.clicked = false;
                    return Ok(false);
                }
                // A held item and sneak together would bypass the door.
                keys.set(&self.bot, Some(Pace::Walk)).await?;
                self.face(top(block)).await?;
                self.uses += 1;
                self.bot.use_item_on(block, self.uses).await?;
            }
            Tick::Move(to, ground) => {
                keys.set(&self.bot, Some(pace)).await?;
                let (dx, dz) = (to[0] - from[0], to[2] - from[2]);
                let yaw = if dx == 0.0 && dz == 0.0 {
                    self.facing().0
                } else {
                    (-dx).atan2(dz).to_degrees() as f32
                };
                match self.bot.step_from(from, to, yaw, 0.0, ground).await {
                    Err(BotError::MovementInterrupted) => {
                        trip.replan(self.bot.position(), lock(&self.view).syncs)?;
                        return Ok(false);
                    }
                    result => result?,
                }
                trip.expected = to;
                let lines = {
                    let mut view = lock(&self.view);
                    if view.syncs != trip.syncs {
                        return Ok(false);
                    }
                    (view.yaw, view.pitch) = (yaw, 0.0);
                    view.moved(to, ground)
                };
                for (kind, data) in lines {
                    emit(&self.name, kind, &data);
                }
            }
        }
        Ok(false)
    }

    fn outcome(&self, goal: Option<Block>, result: Result<()>) {
        let position = round(self.bot.position());
        let mut data = json!({"position":position});
        if let Some(goal) = goal {
            data["target"] = json!(goal);
        }
        match result {
            Ok(()) => emit(&self.name, "arrived", &data),
            Err(error) => {
                data["reason"] = json!(format!("{error:#}"));
                emit(&self.name, "stuck", &data);
            }
        }
    }

    pub(super) async fn go(&mut self, goal: Block, pace: Pace) -> Result<()> {
        let mut clock = interval(TICK);
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut keys = Keys::new(&self.bot);
        let mut trip = Journey::new(Some(goal), self.bot.position(), lock(&self.view).syncs);
        let result = loop {
            clock.tick().await;
            match self.advance(&mut trip, &mut keys, pace, |_| 0).await {
                Ok(false) => continue,
                Ok(true) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        self.outcome(Some(goal), result);
        keys.set(&self.bot, None).await
    }
}
