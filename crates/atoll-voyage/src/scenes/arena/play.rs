//! A miniature, local illustration of the three managed templates. Flags mark
//! the raids. As in the Capture template, only standing on the hill scores.

use atoll_tide::Rng;

use super::{
    bot::{Bot, Motion, forward, team},
    stage::{COURSE, EDGE, Game, HILL, RING_EDGE, Surface},
};

pub(super) const PLAYERS: usize = 8;
pub(super) const CELEBRATE: u16 = 104;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Prize {
    Point,
    Flag,
    Finish,
    Round,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Cheer {
    pub kind: Prize,
    pub id: usize,
    pub age: u16,
    pub x: f32,
    pub y: f32,
}

/// One temporary extension, shared by both teams. A second runner can
/// kick it away, so the very next step loses its collision surface.
#[derive(Clone, Copy)]
pub(super) struct Plank {
    pub surface: Surface,
    pub actor: usize,
    pub age: u16,
    pub broken: bool,
}

impl Plank {
    fn place(bots: &[Bot; PLAYERS]) -> Option<Self> {
        for (actor, b) in bots.iter().enumerate() {
            if !matches!(actor % 4, 0 | 3)
                || b.motion != Motion::Ground
                || b.y != 0.
                || b.vx * b.face < 25.
            {
                continue;
            }
            let along = b.x * b.face;
            let center = if (-94.0..-88.0).contains(&along) {
                -72.
            } else if (34.0..40.0).contains(&along) {
                56.
            } else {
                continue;
            };
            return Some(Self {
                surface: Surface::plank(center * b.face),
                actor,
                age: 0,
                broken: false,
            });
        }
        None
    }

    fn step(mut self, bots: &[Bot; PLAYERS]) -> Option<Self> {
        self.age += 1;
        if self.broken {
            return (self.age < 45).then_some(self);
        }
        if self.age >= 28
            && let Some(actor) = bots
                .iter()
                .position(|b| b.can_push() && b.y < 6. && (b.x - self.surface.middle()).abs() < 15.)
        {
            self.broken = true;
            self.age = 0;
            self.actor = actor;
        }
        Some(self)
    }
}

pub(super) struct Match {
    pub game: Game,
    pub rule: i32,
    pub bots: [Bot; PLAYERS],
    pub tick: u32,
    pub radius: f32,
    pub retreat_age: u16,
    pub score: [i32; 2],
    pub round: i32,
    pub cheer: Option<Cheer>,
    pub stop: u16,
    pub winner: Option<usize>,
    pub plank: Option<Plank>,
    rng: Rng,
}

impl Match {
    pub(super) fn new(game: Game, rule: i32, seed: u32) -> Self {
        let mut rng = Rng::new(seed);
        let bots = std::array::from_fn(|id| Bot::spawn(id, game, &mut rng));
        Self {
            game,
            rule,
            bots,
            rng,
            tick: 0,
            radius: if game == Game::Ring { RING_EDGE } else { EDGE },
            retreat_age: u16::MAX,
            score: [0; 2],
            round: 1,
            cheer: None,
            stop: 0,
            winner: None,
            plank: None,
        }
    }

    /// Start mid-raid so the poster and the first moving frame tell the same story.
    pub(super) fn opening() -> Self {
        let mut play = Self::new(Game::Capture, 3, 73);
        for (id, x) in [-43., -86., -114., -25., -4., 82., 114., 33.]
            .into_iter()
            .enumerate()
        {
            let b = &mut play.bots[id];
            b.x = x;
            if id % 4 == 1 {
                b.y = 32.0;
            }
            if id == 4 {
                b.flag = true;
                b.face = 1.0;
            }
            if id % 4 == 3 {
                b.face *= -1.;
            }
            b.vx = b.speed * b.face;
            b.stride = 7.0 * id as f32;
        }
        play
    }

    pub(super) fn change_rule(&mut self, rule: i32) {
        let rule = rule.clamp(1, self.game.limit());
        if self.rule == rule {
            return;
        }
        // A shorter series may already have ended. Start a fresh preview
        // instead of displaying more wins or runs than the new limit.
        let past_limit = match self.game {
            Game::Capture => self.score.into_iter().any(|score| score >= rule),
            Game::Ring => self.round > rule || self.score.into_iter().any(|wins| wins > rule / 2),
            Game::Parkour => self.bots.iter().any(|b| b.runs > rule),
        };
        if past_limit || self.stop > 0 {
            *self = Self::new(self.game, rule, self.rng.next());
        } else {
            self.rule = rule;
        }
    }

    fn award(&mut self, id: usize, kind: Prize) {
        let b = self.bots[id];
        self.cheer = Some(Cheer {
            id,
            kind,
            age: 0,
            x: b.x,
            y: b.y,
        });
    }

    fn finish(&mut self, winner: Option<usize>) {
        self.winner = winner;
        self.stop = CELEBRATE;
        if let Some(id) = winner {
            if self.game == Game::Parkour {
                self.bots[id].x = 126.;
                self.bots[id].y = COURSE[COURSE.len() - 1].height;
            }
            self.award(id, Prize::Round);
        }
    }

    pub(super) fn won(&self, id: usize) -> bool {
        self.winner.is_some_and(|winner| match self.game {
            Game::Parkour => winner == id,
            _ => team(winner) == team(id),
        })
    }

    /// Keep a face and its destination together on a small card. A winner
    /// takes precedence over a raid, then the closest approach to the hill.
    pub(super) fn focus(&self, previous: f32) -> f32 {
        if let Some(id) = self.winner {
            let x = self.bots[id].x;
            return if self.game == Game::Capture && x.abs() <= 48. {
                0.
            } else {
                x
            };
        }
        if self.game == Game::Parkour {
            return self
                .bots
                .iter()
                .filter(|b| b.runs < self.rule && b.live())
                .map(|b| b.x + 14.)
                .reduce(f32::max)
                .unwrap_or(previous);
        }
        if let Some(b) = self.bots.iter().find(|b| b.flag) {
            return b.x + b.face * 8.;
        }
        // A small preference for the current side keeps the camera from
        // hunting between two runners who are racing in from opposite ends.
        let weight = |b: &Bot| b.x.abs() + 0.18 * (previous - b.x).abs();
        let nearest = self
            .bots
            .iter()
            .filter(|b| b.live() && b.y >= 0.)
            .min_by(|a, b| weight(a).total_cmp(&weight(b)));
        nearest.map_or(previous, |b| {
            let lead = if b.x.abs() < 33. {
                0.
            } else {
                b.x - b.x.signum() * 19.
            };
            if self.game == Game::Ring {
                lead * 0.78
            } else {
                lead
            }
        })
    }

    pub(super) fn step(&mut self) {
        self.retreat_age = self.retreat_age.saturating_add(1);
        if let Some(plank) = self.plank {
            self.plank = plank.step(&self.bots);
        } else if self.game == Game::Capture && self.stop == 0 {
            self.plank = Plank::place(&self.bots);
        }
        if let Some(cheer) = &mut self.cheer {
            cheer.age = cheer.age.saturating_add(1);
        }
        if self.stop > 0 {
            self.intermission();
            return;
        }
        self.tick += 1;
        if self.game == Game::Ring {
            // Compress a round into a few seconds. The lit boundary retreats
            // as a visual clock, taking the outer blocks out of play.
            let safe = (RING_EDGE - (self.tick.saturating_sub(90) / 66) as f32 * 16.).max(16.0);
            if safe < self.radius {
                self.retreat_age = 0;
                self.radius = safe;
            }
        }

        let before = self.bots;
        let floor = self.plank.filter(|p| !p.broken).map(|p| p.surface);
        for (id, bot) in self.bots.iter_mut().enumerate() {
            if !bot.live() {
                bot.advance(self.game, self.radius, id, floor);
                continue;
            }
            match self.game {
                Game::Capture => raid(id, bot, &before, self.tick, floor),
                Game::Ring => wrestle(id, bot, &before, self.radius, self.tick),
                Game::Parkour => {
                    if bot.runs >= self.rule {
                        continue;
                    }
                    bot.race(&mut self.rng);
                }
            }
            bot.advance(self.game, self.radius, id, floor);
        }

        match self.game {
            Game::Capture => {
                self.collide();
                self.capture();
            }
            Game::Ring => {
                self.collide();
                self.ring();
            }
            Game::Parkour => self.parkour(),
        }
    }

    fn collide(&mut self) {
        let ring = self.game == Game::Ring;
        for red in 0..4 {
            for blue in 4..8 {
                let a = self.bots[red];
                let b = self.bots[blue];
                if !a.can_push()
                    || !b.can_push()
                    || (a.y - b.y).abs() > 10.0
                    || (a.x - b.x).abs() > 9.0
                {
                    continue;
                }
                let dir = if a.x <= b.x { 1.0 } else { -1.0 };
                if !ring && ((a.vx - b.vx) * dir <= 0.0 || self.rng.range(0, 3) != 0) {
                    continue;
                }
                let force = if ring {
                    self.rng.range(110, 211) as f32
                } else {
                    77.0
                };
                let red_wins = self.rng.range(0, 70) as f32 + 0.2 * (a.vx + b.vx) * dir > 35.0;
                let (attacker, victim, sign) = if red_wins {
                    (red, blue, dir)
                } else {
                    (blue, red, -dir)
                };
                self.bots[victim].push(sign * force);
                self.bots[attacker].bump = 15;
            }
        }
    }

    fn capture(&mut self) {
        for id in 0..PLAYERS {
            let b = &mut self.bots[id];
            if b.motion != Motion::Ground || b.y > 0.0 {
                continue;
            }
            let side = team(id);
            if id % 4 == 0 && b.x * forward(id) > 129.0 {
                b.flag = true;
            }
            if b.flag && b.x * forward(id) < -129.0 {
                b.flag = false;
                b.pause = 18;
                b.vx = 0.0;
                self.award(id, Prize::Flag);
            } else if b.x.abs() <= HILL && b.point_wait == 0 {
                // Template interval is 10 server ticks, or half a second.
                b.point_wait = 30;
                self.score[side] += 1;
                if self.score[side] >= self.rule {
                    self.finish(Some(id));
                    return;
                }
                self.award(id, Prize::Point);
            }
        }
        if self.tick >= 120 * 60 {
            self.finish(leader(self.score));
        }
    }

    fn ring(&mut self) {
        let mut standing = [0; 2];
        for (id, b) in self.bots.iter().enumerate() {
            if b.live() && b.y >= 0.0 && b.x.abs() <= self.radius {
                standing[team(id)] += 1;
            }
        }
        if standing.contains(&0) || self.tick >= 720 {
            let winner = leader(standing).map(|id| {
                self.score[team(id)] += 1;
                (id..id + 4)
                    .find(|&i| self.bots[i].y >= 0.0 && self.bots[i].x.abs() <= self.radius)
                    .unwrap_or(id)
            });
            self.finish(winner);
        }
    }

    fn parkour(&mut self) {
        for id in 0..PLAYERS {
            let b = &mut self.bots[id];
            if b.runs >= self.rule {
                continue;
            }
            if b.x > COURSE[0].right {
                b.started.get_or_insert(self.tick);
            }
            if b.checkpoint == COURSE.len() - 1
                && b.x >= 126.0
                && let Some(started) = b.started
            {
                let time = self.tick - started;
                b.best = Some(b.best.map_or(time, |old| old.min(time)));
                b.runs += 1;
                let speed = self.rng.range(60, 82) as f32;
                self.award(id, Prize::Finish);
                self.bots[id].queue(id);
                self.bots[id].speed = speed;
            }
        }
        if self.bots.iter().all(|b| b.runs >= self.rule) || self.tick >= 600 * 60 {
            self.finish(self.fastest().map(|(id, _)| id));
        }
    }

    pub(super) fn fastest(&self) -> Option<(usize, u32)> {
        self.bots
            .iter()
            .enumerate()
            .filter_map(|(id, b)| b.best.map(|time| (id, time)))
            .min_by_key(|&(_, time)| time)
    }

    fn intermission(&mut self) {
        self.stop -= 1;
        let floor = self.plank.filter(|p| !p.broken).map(|p| p.surface);
        let before = self.bots;
        for (id, b) in self.bots.iter_mut().enumerate() {
            if b.motion == Motion::Ground {
                b.vx = 0.0;
                if self.game != Game::Parkour {
                    b.vx = take_a_bow(id, &before, self.game, self.radius);
                }
            }
            b.advance(self.game, self.radius, id, floor);
        }
        if self.stop == 0 {
            let mut next = Self::new(self.game, self.rule, self.rng.next());
            if self.game == Game::Ring
                && self.round < self.rule
                && self.score.iter().all(|&s| s <= self.rule / 2)
            {
                next.score = self.score;
                next.round = self.round + 1;
            }
            *self = next;
        }
    }
}

/// Step apart for the end-of-round cheer, in the order the runners
/// finished. No one should turn around and walk into the sea.
fn take_a_bow(id: usize, bots: &[Bot; PLAYERS], game: Game, radius: f32) -> f32 {
    let b = bots[id];
    let Some(ledge) = game
        .platforms()
        .iter()
        .find(|p| p.height == b.y && p.contains(b.x))
    else {
        return 0.;
    };
    let mut before = 0;
    let mut count = 0;
    for (i, other) in bots.iter().enumerate() {
        if other.motion == Motion::Ground && other.y == b.y && ledge.contains(other.x) {
            count += 1;
            if (other.x, i) < (b.x, id) {
                before += 1;
            }
        }
    }
    if count <= 1 {
        return 0.;
    }
    let width = (ledge.right - ledge.left).min(radius * 2.);
    let space = if game == Game::Ring { 32. } else { 21. };
    let spacing = ((width - 12.) / (count - 1) as f32).min(space);
    let goal = ledge.middle() + (before as f32 - (count - 1) as f32 * 0.5) * spacing;
    ((goal - b.x) * 12.).clamp(-70., 70.)
}

fn leader(count: [i32; 2]) -> Option<usize> {
    match count[0].cmp(&count[1]) {
        std::cmp::Ordering::Greater => Some(0),
        std::cmp::Ordering::Less => Some(4),
        std::cmp::Ordering::Equal => None,
    }
}

fn raid(id: usize, bot: &mut Bot, bots: &[Bot; PLAYERS], tick: u32, plank: Option<Surface>) {
    let dir = forward(id);
    let enemy = bots[4 - team(id) * 4];
    let patrol = tick + team(id) as u32 * 61;
    let (goal, high) = match id % 4 {
        0 => {
            bot.speed = bot.speed.max(74.);
            (if bot.flag { -134.0 } else { 134.0 }, false)
        }
        // The wing holds the upper approach while the courier makes a raid.
        // Once the first rush is over it comes down to contest the hill.
        1 => (
            if patrol % 420 > 332 {
                -10.0
            } else if patrol % 217 < 110 {
                -40.0
            } else {
                -127.0
            },
            true,
        ),
        2 => (if patrol % 145 < 75 { -97.0 } else { -132.0 }, false),
        _ => (
            if enemy.flag && enemy.live() && enemy.x * dir < -20.0 {
                (enemy.x * dir).clamp(-118., -25.)
            } else if patrol % 227 < 88 {
                -33.
            } else if patrol % 227 < 157 {
                -93.
            } else {
                24.
            },
            false,
        ),
    };
    bot.run(goal * dir, high, Game::Capture, plank);
}

fn wrestle(id: usize, bot: &mut Bot, bots: &[Bot; PLAYERS], radius: f32, tick: u32) {
    let dir = forward(id);
    let enemy = bots
        .iter()
        .enumerate()
        .filter(|(other, b)| team(*other) != team(id) && b.live() && b.y >= 0.0)
        .min_by(|(_, a), (_, b)| (a.x - bot.x).abs().total_cmp(&(b.x - bot.x).abs()))
        .map_or(0.0, |(_, b)| b.x);
    let guard = (id % 4) as f32 * 16.0;
    let goal = if (tick + id as u32 * 37) % 156 < 55 {
        -dir * guard.min(radius * 0.6)
    } else {
        enemy
    };
    bot.run(goal, false, Game::Ring, None);
}
