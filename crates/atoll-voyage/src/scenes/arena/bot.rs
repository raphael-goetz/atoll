//! Small, deterministic platform physics in world pixels and seconds.

use atoll_tide::Rng;

use super::stage::{COURSE, EDGE, Game, Surface, WATER};

pub(super) const DT: f32 = 1.0 / 60.0;
const GRAVITY: f32 = 450.0;
pub(super) const SPLASH: u16 = 28;
pub(super) const CLIMB: u16 = 22;
pub(super) const RECOVERY: u16 = SPLASH + CLIMB;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Motion {
    #[default]
    Ground,
    Air,
    Wet(u16),
    Out,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Bot {
    pub x: f32,
    pub y: f32,
    pub face: f32,
    pub vx: f32,
    pub vy: f32,
    pub motion: Motion,
    pub pause: u16,
    pub squash: u16,
    pub bump: u16,
    pub wet: u16,
    pub flag: bool,
    pub point_wait: u16,
    pub checkpoint: usize,
    pub runs: i32,
    pub started: Option<u32>,
    pub best: Option<u32>,
    pub speed: f32,
    pub stride: f32,
}

pub(super) fn team(id: usize) -> usize {
    id / 4
}

/// The direction from home towards the other team.
pub(super) fn forward(id: usize) -> f32 {
    if team(id) == 0 { 1.0 } else { -1.0 }
}

impl Bot {
    pub(super) fn spawn(id: usize, game: Game, rng: &mut Rng) -> Self {
        let rank = (id % 4) as f32;
        let mut bot = Self {
            x: (16.0 * rank - 135.0) * forward(id),
            face: forward(id),
            speed: rng.range(60, 78) as f32,
            stride: id as f32 * 0.083,
            ..Self::default()
        };
        if game == Game::Parkour {
            bot.queue(id);
        } else if game == Game::Ring {
            bot.x += forward(id) * 16.;
        }
        bot
    }

    pub(super) fn queue(&mut self, id: usize) {
        let place = id % 4 * 2 + team(id);
        self.x = -102.0 - (place % 4) as f32 * 12.0;
        self.y = if self.runs == 0 && place >= 4 {
            32.
        } else {
            0.
        };
        self.vx = 0.0;
        self.vy = 0.0;
        self.face = 1.0;
        self.pause = if self.runs == 0 {
            // Alternate teams in the starting chute.
            place as u16 * 23
        } else {
            22
        };
        self.checkpoint = 0;
        self.started = None;
        self.motion = Motion::Ground;
    }

    pub(super) fn live(self) -> bool {
        matches!(self.motion, Motion::Ground | Motion::Air)
    }

    pub(super) fn can_push(self) -> bool {
        self.live() && self.bump == 0 && self.y >= 0.0
    }

    pub(super) fn push(&mut self, impulse: f32) {
        self.vx = impulse;
        self.vy = 105.0;
        self.motion = Motion::Air;
        self.pause = 0;
        self.bump = 38;
    }

    fn jump(&mut self, speed: f32, up: f32) {
        self.motion = Motion::Air;
        self.vx = speed;
        self.vy = up;
    }

    /// The upper ledges are one-way. A runner can choose the high route
    /// above the scrum or make a shorter leap straight over the water.
    pub(super) fn run(&mut self, goal: f32, high: bool, game: Game, plank: Option<Surface>) {
        if self.motion != Motion::Ground || self.pause > 0 {
            return;
        }
        let distance = goal - self.x;
        if distance.abs() < 2.0 {
            self.vx = 0.0;
            return;
        }
        self.face = distance.signum();
        let delta = self.face * self.speed - self.vx;
        self.vx += delta.clamp(-11.0, 11.0);
        if game != Game::Capture || self.y > 0.0 || self.face * self.vx < 0.0 {
            return;
        }
        let along = self.face * self.x;
        if high && ((-126.0..-105.0).contains(&along) || (33.0..48.0).contains(&along)) {
            self.jump(self.face * 67.0, 202.0);
        } else {
            let edge = if along < 0. { -80. } else { 48. };
            let built = plank.is_some_and(|p| p.middle() * self.face == edge + 8.);
            let lip = if built { edge + 16. } else { edge };
            if (lip - 8.0..=lip).contains(&along) {
                self.jump(
                    self.face * self.speed.max(71.0),
                    if built { 113.0 } else { 150.0 },
                );
            }
        }
    }

    pub(super) fn race(&mut self, rng: &mut Rng) {
        if self.motion != Motion::Ground || self.pause > 0 {
            return;
        }
        let here = COURSE[self.checkpoint];
        self.vx = self.speed;
        if self.x >= here.right - 10.0
            && let Some(next) = COURSE.get(self.checkpoint + 1)
        {
            // Choose a point inside the next ledge and solve the ballistic arc.
            // A rare stumble at take-off costs time, never a skipped checkpoint.
            let up: f32 = rng.range(136, 166) as f32;
            let flight =
                (up + (up * up - 2.0 * GRAVITY * (next.height - here.height)).sqrt()) / GRAVITY;
            let target = next.left + rng.range(5, 15) as f32;
            let speed = if rng.range(0, 17) == 0 {
                25.0
            } else {
                (target - self.x) / flight
            };
            self.jump(speed, up);
        }
    }

    pub(super) fn advance(&mut self, game: Game, radius: f32, id: usize, plank: Option<Surface>) {
        self.point_wait = self.point_wait.saturating_sub(1);
        self.pause = self.pause.saturating_sub(1);
        self.squash = self.squash.saturating_sub(1);
        self.bump = self.bump.saturating_sub(1);
        self.wet = self.wet.saturating_sub(1);
        // The back row waits on a temporary wooden starting gate. Each
        // section opens just in time for its runner to drop to the grass.
        if game == Game::Parkour && self.pause > 23 && self.y == 32. && self.started.is_none() {
            return;
        }
        match self.motion {
            Motion::Out => return,
            Motion::Wet(ticks) => {
                self.recover(game, id, ticks);
                return;
            }
            Motion::Ground | Motion::Air => {}
        }

        self.x += self.vx * DT;
        if game == Game::Ring && self.x.abs() > radius {
            // Once knocked out, fall into the open channel, not through
            // the island supporting the crowd on the other side.
            self.x = self.x.clamp(-EDGE + 7., EDGE - 7.);
            self.vx *= 0.88;
        } else if game != Game::Ring {
            self.x = self.x.clamp(-EDGE, EDGE);
        }
        let before = self.y;
        self.y += self.vy * DT - 0.5 * GRAVITY * DT * DT;
        self.vy -= GRAVITY * DT;
        // Only land on a surface crossed from above. This also handles a
        // receding ring under stationary feet and being pushed off a ledge.
        if self.x.abs() <= radius && self.vy <= 0.0 {
            for (index, surface) in game.platforms().iter().chain(plank.iter()).enumerate() {
                if surface.contains(self.x) && (self.y..=before).contains(&surface.height) {
                    if self.motion == Motion::Air {
                        self.squash = 5;
                        if self.bump > 0 {
                            self.vx *= 0.2;
                        }
                    }
                    self.motion = Motion::Ground;
                    self.y = surface.height;
                    self.vy = 0.0;
                    self.stride += self.vx.abs() * DT;
                    if game == Game::Parkour && index == self.checkpoint + 1 {
                        self.checkpoint = index;
                    }
                    return;
                }
            }
        }
        self.motion = Motion::Air;
        if self.y < 0.0 {
            self.vx *= 0.91;
        }
        if self.y <= WATER {
            self.motion = Motion::Wet(RECOVERY);
            self.y = WATER;
            self.flag = false;
            self.vx = 0.0;
            self.vy = 0.0;
        }
    }

    pub(super) fn return_point(self, game: Game, id: usize) -> (f32, f32) {
        if game == Game::Parkour {
            let step = COURSE[self.checkpoint];
            (step.middle(), step.height)
        } else {
            (-forward(id) * 102., 0.)
        }
    }

    fn recover(&mut self, game: Game, id: usize, ticks: u16) {
        if ticks == CLIMB && game == Game::Ring {
            self.motion = Motion::Out;
        } else if ticks == 0 {
            self.motion = Motion::Ground;
            self.squash = 5;
            self.wet = 60;
            self.pause = 7;
        } else {
            if ticks <= CLIMB {
                let (x, y) = self.return_point(game, id);
                self.x = x;
                // Rise out of the water towards the home ledge (or the
                // last checkpoint), slowing as the hands reach the rim.
                let remaining = f32::from(ticks - 1) / f32::from(CLIMB - 1);
                self.y = y + (WATER - y) * remaining * remaining;
            }
            self.motion = Motion::Wet(ticks - 1);
        }
    }
}
