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
const UPDATE: u16 = 150;

struct Change {
    stones: [Tile; TILES],
    feet: [(f32, f32); PLAYERS],
    age: u16,
    duration: u16,
    start_pan: f32,
    end_pan: f32,
    start_climb: f32,
}

struct Arena {
    sea: crate::world::sea::Sea,
    play: Match,
    trial: Option<Trial>,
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
            trial: None,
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
        let mut start = false;
        for &(name, value) in input.said {
            let rule = match name {
                "game" => {
                    if let Some(selected) = Game::from_id(value) {
                        game = selected;
                    }
                    continue;
                }
                "update" => {
                    start = true;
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
        let switched = game != self.play.game;
        // A paused preview can receive just one step per explicit action,
        // with no intervening clock ticks to release the live status timer.
        if input.calm && input.dt == 0. && (start || switched || rule != self.play.rule) {
            self.tell_in = 0.;
        }
        if start {
            self.trial = Some(Trial::start(game, rule));
            if !input.calm {
                out.tell("checks", "1");
            }
        } else if switched || rule != self.play.rule {
            self.trial = None;
            self.update = 0;
            out.tell("checks", "0");
        }
        if switched || rule != self.play.rule {
            self.change = Some(Change {
                stones: self.tiles(),
                feet: std::array::from_fn(|id| self.feet(id)),
                age: 0,
                duration: if switched { BUILD } else { 42 },
                start_pan: self.follow,
                start_climb: self.climb(),
                end_pan: if !switched {
                    self.change.as_ref().map_or(self.follow, |c| c.end_pan)
                } else if game == Game::Parkour {
                    -110.
                } else {
                    0.
                },
            });
        }
        if switched {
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
            self.follow = 0.;
        }
    }

    fn tiles(&self) -> [Tile; TILES] {
        let mut tiles = self.play.game.tiles();
        if self.play.game == Game::Ring {
            for tile in &mut tiles {
                if tile.x.abs() > self.play.radius {
                    tile.x = tile.x.signum() * (self.play.radius - 8.);
                    tile.width = 0.;
                }
            }
        }
        if let Some(change) = &self.change {
            let elapsed = f32::from(change.age) * f32::from(BUILD) / f32::from(change.duration);
            for (i, tile) in tiles.iter_mut().enumerate() {
                let from = change.stones[i];
                let delay = (i as f32 - 8.5).abs() * 3.6;
                // Runners pull their feet clear before their block lifts.
                let t = ease::span(elapsed - delay, 6., 55.);
                let u = ease::smooth(t);
                let lift = 4.0 * t * (1. - t);
                tile.x = ease::lerp(from.x, tile.x, u) + tile.x * 0.08 * lift;
                let flight = if change.duration == BUILD {
                    26. + delay * 0.65
                } else {
                    12.
                };
                tile.height = ease::lerp(from.height, tile.height, u) + flight * lift;
                tile.width = ease::lerp(from.width, tile.width, u);
                tile.turn = ease::lerp(from.turn, 1., u);
                if t < 0.5 {
                    tile.face = from.face;
                }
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
        let elapsed = f32::from(change.age) * f32::from(BUILD) / f32::from(change.duration);
        let t = ease::span(elapsed - id as f32, 0., 90.);
        let u = ease::smooth(t);
        let height = if change.duration == BUILD {
            35. + (id % 4) as f32 * 6.
        } else {
            17.
        };
        let lift = height * (4. * t * (1. - t));
        (ease::lerp(x, b.x, u), ease::lerp(y, b.y, u) + lift)
    }

    fn advance(&mut self, out: &mut Out) {
        self.practice(out, false);
        self.update = self.update.saturating_sub(1);
        if let Some(change) = &mut self.change {
            change.age += 1;
            let t = f32::from(change.age) / f32::from(change.duration);
            self.follow = ease::lerp(change.start_pan, change.end_pan, ease::smooth(t));
            if change.age == change.duration * 2 / 3 {
                out.sound(Sound::Block);
            }
            if change.age >= change.duration {
                self.change = None;
                for b in &mut self.play.bots {
                    b.squash = 5;
                }
                out.sound(Sound::Plop);
            }
            return;
        }
        self.play.step();
        if self.play.retreat_age == 0 {
            out.sound(Sound::Block);
        }
        if let Some(p) = self.play.plank
            && p.age == 0
        {
            out.sound(if p.broken { Sound::Pop } else { Sound::Block });
        }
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
        let target = self.play.focus(self.follow);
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

    fn practice(&mut self, out: &mut Out, calm: bool) {
        if let Some(trial) = &mut self.trial
            && trial.advance(out, calm)
        {
            self.trial = None;
        }
    }
}

/// Rehearse a full round with the selected rules offstage. The rehearsal
/// never changes the seed, speed or result of the match in the picture.
struct Trial {
    game: Match,
    age: u16,
    reported: bool,
}

impl Trial {
    fn start(game: Game, rule: i32) -> Self {
        Self {
            game: Match::new(game, rule, 73),
            age: 0,
            reported: false,
        }
    }

    fn advance(&mut self, out: &mut Out, calm: bool) -> bool {
        self.age += 1;
        // Spread the extra simulation over the time the update banner opens.
        // Every template has a timeout of at most ten simulated minutes.
        for _ in 0..if calm { 36_000 } else { 96 } {
            if self.game.stop > 0 {
                break;
            }
            self.game.step();
        }
        if self.game.stop == 0 {
            return false;
        }
        if calm || (self.reported && self.age >= 90) {
            out.tell("checks", "3");
            return true;
        }
        if self.age >= 39 && !self.reported {
            out.tell("checks", "2");
            self.reported = true;
        }
        false
    }
}

impl Scene for Arena {
    fn resize(&mut self, _w: i32, _h: i32, _side: Side) {}

    fn step(&mut self, input: &Input<'_>, out: &mut Out) {
        self.controls(input, out);
        let dt = input.dt.clamp(0.0, 0.05);
        if input.calm {
            self.practice(out, true);
        } else {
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
