//! Template selection, the update rehearsal and page status.
use super::{Arena, BUILD, Change, DT, Game, Match, PLAYERS, UPDATE};
use crate::{Input, Out, Sound};

impl Arena {
    pub(super) fn controls(&mut self, input: &Input<'_>, out: &mut Out) {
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

    pub(super) fn status(&self, out: &mut Out) {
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

    pub(super) fn practice(&mut self, out: &mut Out, calm: bool) {
        if let Some(trial) = &mut self.trial
            && trial.advance(out, calm)
        {
            self.trial = None;
        }
    }
}

/// Rehearse a full round with the selected rules offstage. The rehearsal
/// never changes the seed, speed or result of the match in the picture.
pub(super) struct Trial {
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
