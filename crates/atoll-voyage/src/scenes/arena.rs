//! A moonlit, local eight-bot preview of the managed games.

mod bot;
mod grounds;
mod play;
mod players;
mod signage;
mod stage;
mod stones;
mod view;

#[cfg(test)]
mod tests;

use crate::{Input, Out, Scene, Side, Sound};
use atoll_tide::{Frame, Mood, ease};

use bot::{DT, Motion, RECOVERY};
use play::{Match, PLAYERS, Prize};
use stage::{Game, TILES, Tile};

/// Start with a blue runner bringing the red flag across the hill.
pub fn new() -> Box<dyn Scene> {
    Box::new(Arena::default())
}

const BUILD: u16 = 99;
const UPDATE: u16 = 102;

struct Change {
    stones: [Tile; TILES],
    feet: [(f32, f32); PLAYERS],
    age: u16,
}

struct Arena {
    sea: crate::world::sea::Sea,
    play: Match,
    rules: [i32; 3],
    change: Option<Change>,
    update: u16,
    elapsed: f32,
    follow: f32,
    tell_in: f32,
}

impl Default for Arena {
    fn default() -> Self {
        Self {
            play: Match::opening(),
            sea: crate::world::sea::Sea::default(),
            rules: [3, 3, 2],
            change: None,
            update: 0,
            elapsed: 0.0,
            follow: 0.0,
            tell_in: 0.0,
        }
    }
}

impl Arena {
    fn controls(&mut self, input: &Input<'_>, out: &mut Out) {
        let mut game = self.play.game;
        for &(name, value) in input.said {
            let rule = match name {
                "game" => {
                    if let Some(selected) = Game::from_id(value) {
                        game = selected;
                    }
                    continue;
                }
                "update" => {
                    self.update = if input.calm { UPDATE / 2 } else { UPDATE };
                    if !input.calm {
                        out.sound(Sound::Chime);
                    }
                    continue;
                }
                "rule" => game,
                "target" => Game::Capture,
                "rounds" => Game::Ring,
                "runs" => Game::Parkour,
                _ => continue,
            };
            self.rules[rule as usize] = value.clamp(1, rule.limit());
        }
        let rule = self.rules[game as usize];
        if game != self.play.game {
            self.change = Some(Change {
                stones: self.tiles(),
                feet: std::array::from_fn(|id| self.feet(id)),
                age: 0,
            });
            self.play = Match::new(game, rule, 73);
            if !input.calm {
                out.sound(Sound::Whoosh);
            }
        } else {
            self.play.change_rule(rule);
        }
        if input.calm && self.change.take().is_some() {
            // Select a readable point in the race without playing the transition.
            self.play = if game == Game::Capture {
                Match::opening()
            } else {
                let mut still = Match::new(game, rule, 73);
                for _ in 0..if game == Game::Ring { 80 } else { 190 } {
                    still.step();
                }
                still
            };
            self.play.change_rule(rule);
        }
    }

    fn tiles(&self) -> [Tile; TILES] {
        let mut tiles = self.play.game.tiles();
        if let Some(change) = &self.change {
            for (i, tile) in tiles.iter_mut().enumerate() {
                let from = change.stones[i];
                let delay = (i as f32 - 12.5).abs() * 2.5;
                let t = ease::span(f32::from(change.age) - delay, 0., 55.);
                let u = ease::smooth(t);
                let lift = 4.0 * t * (1. - t);
                tile.x = ease::lerp(from.x, tile.x, u) + tile.x * 0.08 * lift;
                tile.height = ease::lerp(from.height, tile.height, u) + (26. + delay * 0.65) * lift;
                tile.width = ease::lerp(from.width, tile.width, u);
                tile.turn = ease::lerp(from.turn, 1., u);
                if t < 0.5 {
                    tile.turf = from.turf;
                }
            }
        } else if self.play.game == Game::Ring {
            // Fold retired blocks behind their neighbours. A switch late in
            // a round should start at the actual edges of the shrinking ring.
            for tile in &mut tiles {
                let half = tile.width * 0.5;
                let left = (tile.x - half).clamp(-self.play.radius, self.play.radius);
                let right = (tile.x + half).clamp(-self.play.radius, self.play.radius);
                tile.x = (left + right) * 0.5;
                tile.width = right - left;
            }
        }
        tiles
    }

    fn feet(&self, id: usize) -> (f32, f32) {
        let b = self.play.bots[id];
        let Some(change) = &self.change else {
            return (b.x, b.y);
        };
        let (x, y) = change.feet[id];
        let t = ease::span(f32::from(change.age) - id as f32, 0., 90.);
        let u = ease::smooth(t);
        let lift = (48. + (id % 4) as f32 * 8.) * (4. * t * (1. - t));
        (ease::lerp(x, b.x, u), ease::lerp(y, b.y, u) + lift)
    }

    fn advance(&mut self, out: &mut Out) {
        self.update = self.update.saturating_sub(1);
        if let Some(change) = &mut self.change {
            change.age += 1;
            if change.age == 64 {
                out.sound(Sound::Block);
            }
            if change.age >= BUILD {
                self.change = None;
                for b in &mut self.play.bots {
                    b.squash = 5;
                }
                out.sound(Sound::Plop);
            }
            return;
        }
        self.play.step();
        self.sea.step(DT);
        if let Some(cheer) = &self.play.cheer
            && cheer.age == 0
        {
            match cheer.kind {
                Prize::Point => out.sound(Sound::Pop),
                Prize::Finish | Prize::Flag => out.sound(Sound::Bell),
                Prize::Round => {
                    out.sound(Sound::Bell);
                    out.sound(Sound::Cheer);
                }
            }
        }
        if self
            .play
            .bots
            .iter()
            .any(|b| b.motion == Motion::Wet(RECOVERY))
        {
            out.sound(Sound::Splash);
        }
        let target = match self.play.game {
            Game::Capture => self.play.bots.iter().find(|b| b.flag).map_or(0., |b| b.x),
            Game::Ring => 0.,
            Game::Parkour => self
                .play
                .bots
                .iter()
                .filter(|b| b.runs < self.play.rule && b.live())
                .map(|b| b.x)
                .reduce(f32::max)
                .unwrap_or(0.),
        };
        self.follow += ((target - self.follow) * 0.045).clamp(-1.3, 1.3);
    }

    fn status(&self, out: &mut Out) {
        let m = &self.play;
        let [red, blue] = m.score;
        let score = match m.game {
            Game::Parkour => m.fastest().map_or_else(
                || "On the course".to_owned(),
                |(_, ticks)| format!("Best {:.2} s", ticks as f32 * DT),
            ),
            _ => format!("Red {red}, Blue {blue}"),
        };
        let state = match m.game {
            Game::Capture => format!("First to {}", m.rule),
            Game::Ring => format!("Round {} of {}", m.round, m.rule),
            Game::Parkour => {
                let done = m.bots.iter().map(|b| b.runs).sum::<i32>();
                format!("{done} of {} runs", PLAYERS as i32 * m.rule)
            }
        };
        out.tell("score", score);
        out.tell("state", state);
    }
}

impl Scene for Arena {
    fn resize(&mut self, _w: i32, _h: i32, _side: Side) {}

    fn step(&mut self, input: &Input<'_>, out: &mut Out) {
        self.controls(input, out);
        let dt = input.dt.clamp(0.0, 0.05);
        if !input.calm {
            self.elapsed += dt;
            while self.elapsed + f32::EPSILON >= DT {
                self.elapsed = (self.elapsed - DT).max(0.0);
                self.advance(out);
            }
        }
        self.tell_in -= dt;
        if self.tell_in <= 0.0 {
            self.status(out);
            self.tell_in = 1.0;
        }
    }

    fn draw(&self, frame: &mut Frame, input: &Input<'_>) {
        self.paint(frame, input);
    }

    fn mood(&self, _input: &Input<'_>) -> Mood {
        Mood {
            shade: [0.90, 0.87, 0.99],
            lamp: [1.40, 1.19, 1.00],
            ..Mood::PLAIN
        }
    }
}
