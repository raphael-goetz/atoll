//! A moonlit, local eight-bot preview of the managed games.

mod bot;
mod controls;
mod grounds;
mod play;
mod players;
mod roles;
mod signage;
mod stage;
mod stones;
mod view;

#[cfg(test)]
mod tests;

use crate::{Input, Out, Scene, Side, Sound};
use atoll_tide::{Frame, Mood, ease};

use bot::{DT, Motion, RECOVERY};
use controls::Trial;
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

impl Change {
    // Both a short rule change and a full rebuild use the same timeline.
    fn elapsed(&self) -> f32 {
        f32::from(self.age) * f32::from(BUILD) / f32::from(self.duration)
    }

    fn delay(i: usize) -> f32 {
        (i as f32 - (TILES - 1) as f32 * 0.5).abs() * 3.6
    }

    fn landed(&self, i: usize) -> f32 {
        self.elapsed() - Self::delay(i) - 55.
    }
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
            let elapsed = change.elapsed();
            for (i, tile) in tiles.iter_mut().enumerate() {
                let from = change.stones[i];
                let delay = Change::delay(i);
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
                tile.turn = ease::lerp(from.turn.fract(), 1., u);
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
        let elapsed = change.elapsed();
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
            let click = if change.duration == BUILD {
                // One cue per group rather than eighteen simultaneous hits.
                [8, 4, 1]
                    .into_iter()
                    .any(|i| (0.0..1.0).contains(&change.landed(i)))
            } else {
                change.age == change.duration * 2 / 3
            };
            if click {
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
