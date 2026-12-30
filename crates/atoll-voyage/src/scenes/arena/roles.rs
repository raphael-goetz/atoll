//! Team tactics and shared decisions, all based on the previous tick's
//! snapshot. A bot never gets a head start from its position in the array.
use super::{
    bot::{Bot, Motion, forward, team},
    play::PLAYERS,
    stage::{Game, Surface},
};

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
    pub(super) fn place(bots: &[Bot; PLAYERS]) -> Option<Self> {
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

    pub(super) fn step(mut self, bots: &[Bot; PLAYERS]) -> Option<Self> {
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

pub(super) fn raid(
    id: usize,
    bot: &mut Bot,
    bots: &[Bot; PLAYERS],
    tick: u32,
    plank: Option<Surface>,
) {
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

pub(super) fn wrestle(id: usize, bot: &mut Bot, bots: &[Bot; PLAYERS], radius: f32, tick: u32) {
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

/// Step apart for the end-of-round cheer, in the order the runners
/// finished. No one should turn around and walk into the sea.
pub(super) fn take_a_bow(id: usize, bots: &[Bot; PLAYERS], game: Game, radius: f32) -> f32 {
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
