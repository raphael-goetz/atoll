//! Compare complete rounds under a reproducible movement model. This is
//! an open gallery. The table measures routes here, not human win rates.
//! Neither route reads the hunter's position, intent or random stream.

use super::*;
use crate::{manor::distance2, rules::SECOND};

const SEEDS: u64 = 32;

fn gallery(seed: u64, count: u32) -> Game {
    let mut setup = info(&[("turns", "0"), ("house", "2")]);
    setup.seed = seed;
    for marker in &mut setup.settings {
        marker.value = match marker.key.as_str() {
            "ghost" => "-14 64 0;14 64 0;0 64 -30;0 64 30;-30 64 0;30 64 0".into(),
            "haunted" => (0..12)
                .map(|i| format!("{} 64 {}", i % 4 - 2, i / 4 - 1))
                .collect::<Vec<_>>()
                .join(";"),
            "lock" => (0..16)
                .map(|i| {
                    let x = if i / 4 % 2 == 0 { i % 4 } else { 3 - i % 4 };
                    format!("{} 65 {}", x * 8 - 12, i / 4 * 8 - 12)
                })
                .collect::<Vec<_>>()
                .join(";"),
            "exit" => "0.5 64 18.5;0.5 64 -18.5".into(),
            _ => continue,
        };
    }
    let mut g = Game::create(setup).unwrap();
    for id in 1..=count {
        g.player_joined(Player {
            id,
            name: format!("Walker{id}"),
        });
        g.mock().look.insert(id, SOUTH);
    }
    g.round_started(1);
    if count == 1 {
        g.tick(3 * SECOND);
    }
    let start = state(&g).started;
    for i in 0..count as usize {
        let s = &state(&g).seats[i];
        let (id, pos) = (s.id, s.pos);
        g.mock().positions.insert(id, pos);
    }
    for tick in start + 1..=start + 10 {
        g.tick(tick);
    }
    for i in 0..count as usize {
        use_item(&mut g, i, Kind::Locksmith.item(), 3);
    }
    let hunt = state(&g).deadline;
    g.tick(hunt);
    assert_eq!(state(&g).phase, Phase::Hunt);
    assert_eq!(state(&g).seats[0].turns, 3);
    g.mock().take();
    g
}

#[derive(Default)]
struct Walker {
    plate: usize,
    resume: u64,
    push: Option<Vec3>,
}

impl Walker {
    fn step(&mut self, g: &mut Game, i: usize, now: u64, careful: bool) {
        let r = state(g);
        let s = &r.seats[i];
        if !s.active() {
            return;
        }
        let id = s.id;
        let pos = s.pos;
        let exit = r.phase == Phase::Escape;
        let manor = &g.game().manor;
        // A careful group has scouted the plates and walks straight to
        // the next one. A careless group sprints a circuit, stops to try
        // each plate for six seconds and follows a glint within six blocks.
        // Both know where the nearest exit is and run when the lights turn.
        let glint = distance2(s.lock_at, pos) <= 36.0;
        let waiting = !careful && !glint && now < self.resume;
        let target = if exit {
            *manor
                .exits
                .iter()
                .min_by(|a, b| distance2(**a, pos).total_cmp(&distance2(**b, pos)))
                .unwrap()
        } else if waiting || s.opened || s.opening.is_some() {
            pos
        } else {
            let at = if careful || glint {
                s.lock_at
            } else {
                manor.locks[self.plate]
            };
            Vec3 {
                x: at.x,
                y: 64.,
                z: at.z - 1.,
            }
        };
        let run = !careful || exit;
        let sneak = careful && !exit && glint;
        let distance = distance2(pos, target).sqrt();
        let stride: f64 = if run {
            0.28
        } else if sneak {
            0.065
        } else {
            0.215
        };
        let scale = stride / distance.max(stride);
        let mut next = Vec3 {
            x: pos.x + (target.x - pos.x) * scale,
            z: pos.z + (target.z - pos.z) * scale,
            ..pos
        };
        if let Some(push) = self.push.take() {
            next.x += push.x;
            next.z += push.z;
        }
        let reached = !exit
            && !waiting
            && !s.opened
            && s.opening.is_none()
            && distance2(next, target) < 0.0001;
        if reached && !glint {
            self.plate = (self.plate + 1) % manor.locks.len();
            self.resume = now + 6 * SECOND;
        }
        g.mock().motion.insert(id, (sneak, run, 0));
        move_to(g, i, next);
        if reached && glint {
            turn_key(g, i);
        }
    }
}

fn play(seed: u64, count: u32, careful: bool) -> u64 {
    let mut g = gallery(seed, count);
    let mut walkers: Vec<_> = (0..count as usize)
        .map(|i| Walker {
            plate: i * 4,
            ..Walker::default()
        })
        .collect();
    let hunt = state(&g).since;
    let last = state(&g).deadline + g.game().settings.escape;
    let mut first = true;
    for now in hunt + 1..=last {
        let before = presence(&g);
        let speed: f64 = if state(&g).lights { 4.6 } else { 3.9 };
        for (i, walker) in walkers.iter_mut().enumerate() {
            walker.step(&mut g, i, now, careful);
        }
        g.tick(now);
        if let Some(at) = presence(&g) {
            if let Some(previous) = before {
                assert!(distance2(at, previous).sqrt() <= speed / 20.0 + 1e-8);
            } else {
                let radius = if first { 12.0 } else { 24.0 };
                assert!(
                    state(&g)
                        .seats
                        .iter()
                        .filter(|s| s.active())
                        .all(|s| distance2(at, s.pos) >= radius * radius)
                );
                first = false;
            }
        }
        for effect in g.mock().take() {
            match effect {
                Action::SetHealth(id, hp) => {
                    assert!(now >= hunt + 10 * SECOND);
                    g.mock().health.insert(id, hp);
                }
                Action::Push(id, velocity) => {
                    walkers[state(&g).seat(id).unwrap()].push = Some(velocity);
                }
                _ => {}
            }
        }
        if state(&g).phase == Phase::End {
            let out = state(&g)
                .seats
                .iter()
                .filter(|s| s.life == Life::Escaped)
                .count() as u64;
            let escaped = out > 0;
            assert_eq!(escaped, !state(&g).verdict.unwrap().ghost_won());
            if count == 1 && escaped {
                assert_eq!(state(&g).seats[0].completed, 3);
            }
            let deadline = state(&g).deadline;
            g.tick(deadline);
            assert!(g.mock().take().contains(&Action::FinishRound));
            return out;
        }
    }
    panic!("No end for {count} people, seed {seed}, careful={careful}");
}

#[test]
fn escape_rates_over_whole_hunts() {
    eprintln!("Open gallery, {SEEDS} rounds each. Rounds with an escape, people who got out");
    eprintln!("players       careful        careless");
    for count in [1, 2, 4] {
        let tally = |careful| {
            (0..SEEDS).fold((0, 0), |(rounds, people), seed| {
                let out = play(seed, count, careful);
                (rounds + u64::from(out > 0), people + out)
            })
        };
        let percent = |(rounds, people)| {
            (
                100 * rounds / SEEDS,
                100 * people / (SEEDS * u64::from(count)),
            )
        };
        let careful = percent(tally(true));
        let careless = percent(tally(false));
        eprintln!(
            "{count:>7}   {:>3}%  {:>3}%    {:>3}%  {:>3}%",
            careful.0, careful.1, careless.0, careless.1
        );
        // One escape is enough for a group to win, so judge each person.
        assert!(careful.1 > 50, "a planned route should usually escape");
        assert!(careless.1 < 50, "noisy searches should usually lose");
    }
}
