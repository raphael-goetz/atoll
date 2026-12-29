//! A miniature, local illustration of the three managed templates. Flags mark
//! the raids. As in the Capture template, only standing on the hill scores.

use atoll_tide::Rng;

use super::{
    bot::{Bot, Motion, forward, team},
    roles::{Plank, raid, take_a_bow, wrestle},
    stage::{COURSE, EDGE, Game, HILL, RING_EDGE},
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

fn leader(count: [i32; 2]) -> Option<usize> {
    match count[0].cmp(&count[1]) {
        std::cmp::Ordering::Greater => Some(0),
        std::cmp::Ordering::Less => Some(4),
        std::cmp::Ordering::Equal => None,
    }
}
