//! A flat gallery with a long approach. Both teams know the floor plan.
//! These are repeatable bot matchups, not estimates of human win rates.

use super::{Game, info, load, move_to, state, use_item};
use crate::{Phase, Round, abilities::Kind, assets, gear::KEY_SLOT, manor::distance2};
use atoll_game_sdk::{
    BlockPos, BlockUse, HitInfo, InputEvent, Player, Rng, Status, Vec3, play::Action,
};

const ROUNDS: u64 = 200;
const STEP: u64 = 4;

fn gallery(seed: u64, count: usize) -> (Game, u64) {
    let mut setup = info(&[]);
    setup.seed = seed;
    for setting in &mut setup.settings {
        setting.value = match setting.key.as_str() {
            "ghost" => "-8 64 -70;8 64 -70;0 64 -70".into(),
            "haunted" => (0..12)
                .map(|i| format!("{} 64 6", 2 * i - 11))
                .collect::<Vec<_>>()
                .join(";"),
            "lock" => (0..32)
                .map(|i| format!("{} 65 {} N", i % 8 * 4 - 14, i / 8 * 4 + 12))
                .collect::<Vec<_>>()
                .join(";"),
            _ => continue,
        };
    }
    let mut g = Game::create(setup).unwrap();
    load(&mut g);
    for id in 1..=count as u32 {
        g.player_joined(Player {
            id,
            name: format!("Walker{id}"),
        });
        g.mock().look.insert(
            id,
            Vec3 {
                x: 0.,
                y: 0.,
                z: 1.,
            },
        );
    }
    g.round_started(1);
    for i in 0..count {
        let p = state(&g).seats[i].pos;
        move_to(&mut g, i, p);
    }
    let mut now = 0;
    while state(&g).seats.iter().any(|s| !s.equipped) {
        now += 1;
        assert!(now < state(&g).deadline, "Missed the kit choice");
        g.tick(now);
    }
    for i in 0..count {
        if state(&g).seats[i].ghost {
            use_item(&mut g, i, Kind::Rush.item(), 1);
        } else {
            use_item(&mut g, i, Kind::Sprint.item(), 0);
        }
    }
    (g, now)
}

struct Bot {
    aim: u64,
    goal: Option<usize>,
    ready: u64,
    speed: (u64, f64),
}

fn available(r: &Round, bots: &[Bot], from: Vec3, flee: bool) -> Option<usize> {
    r.vaults
        .iter()
        .enumerate()
        .filter(|(v, lock)| !lock.open && !bots.iter().any(|b| b.goal == Some(*v)))
        .min_by(|(_, a), (_, b)| {
            let order = distance2(from, a.at).total_cmp(&distance2(from, b.at));
            if flee { order.reverse() } else { order }
        })
        .map(|(v, _)| v)
}

fn pace(g: &mut Game, bots: &mut [Bot], i: usize, now: u64, rng: &mut Rng) {
    let r = state(g);
    let s = &r.seats[i];
    if !s.active() {
        bots[i].goal = None;
        return;
    }
    if s.opening.is_some() {
        return;
    }
    let pos = s.pos;
    let target = if s.ghost || r.lights {
        if r.phase == Phase::Hiding {
            return;
        }
        let Some((j, other)) = r
            .seats
            .iter()
            .enumerate()
            .filter(|(_, other)| other.active() && other.ghost != s.ghost)
            .min_by(|(_, a), (_, b)| distance2(pos, a.pos).total_cmp(&distance2(pos, b.pos)))
        else {
            return;
        };
        if distance2(pos, other.pos) <= 9.0 {
            // The nearest pair trades blows. Whoever gets the first clean
            // swing breaks contact, so both need to close again. Each has
            // the same range of possible reaction speeds, on either side.
            if s.ghost && now >= bots[i].ready && now >= bots[j].ready {
                // Run for a different vault while the sickle slows its owner.
                if !r.lights
                    && let Some(v) = available(r, bots, pos, true)
                {
                    bots[j].goal = Some(v);
                }
                let counters = r.lights && rng.below(bots[i].aim + bots[j].aim) < bots[j].aim;
                let (attacker, player) = if counters {
                    (other.id, s.id)
                } else {
                    (s.id, other.id)
                };
                bots[i].ready = now + 12;
                bots[j].ready = now + 12;
                g.on_input(InputEvent::Hit(HitInfo {
                    player,
                    attacker: Some(attacker),
                    damage: 1.,
                }));
            }
            return;
        }
        other.pos
    } else if s.keys == 0 {
        let Some(drop) = r
            .seats
            .iter()
            .filter(|other| other.dropped > 0)
            .min_by(|a, b| distance2(pos, a.pos).total_cmp(&distance2(pos, b.pos)))
        else {
            return;
        };
        drop.pos
    } else {
        // Scout during hiding, divide the routes and reserve one vault
        // each. Move on only once the team has turned that key.
        if bots[i].goal.is_none_or(|v| r.vaults[v].open) {
            bots[i].goal = available(r, bots, pos, false);
        }
        let Some(v) = bots[i].goal else { return };
        let at = r.vaults[v].at;
        let stand = Vec3 {
            x: at.x,
            y: 64.,
            z: at.z - 1.,
        };
        if distance2(pos, stand) < 0.001 {
            if r.phase == Phase::Night {
                let block = BlockPos {
                    x: at.x.floor() as i32,
                    y: 65,
                    z: at.z.floor() as i32,
                };
                let player = s.id;
                g.on_input(InputEvent::BlockUsed(BlockUse { player, pos: block }));
                use_item(g, i, assets::KEY, KEY_SLOT);
            }
            return;
        }
        stand
    };
    let (until, multiplier) = bots[i].speed;
    let stride = 0.28 * STEP as f64 * if now < until { multiplier } else { 1. };
    let scale = stride / distance2(pos, target).sqrt().max(stride);
    if r.phase == Phase::Night && (s.ghost || s.completed == 1) && until == 0 {
        let kind = s.kind.unwrap();
        let slot = u8::from(s.ghost);
        use_item(g, i, kind.item(), slot);
    }
    move_to(
        g,
        i,
        Vec3 {
            x: pos.x + (target.x - pos.x) * scale,
            z: pos.z + (target.z - pos.z) * scale,
            ..pos
        },
    );
}

fn play(seed: u64, ghosts: usize, haunted: usize) -> (bool, bool) {
    let count = ghosts + haunted;
    let (mut g, start) = gallery(seed, count);
    assert_eq!(state(&g).seats.iter().filter(|s| s.ghost).count(), ghosts);
    let mut rng = Rng::new(seed);
    let mut bots: Vec<_> = (0..count)
        .map(|_| Bot {
            aim: 1 + rng.below(10),
            goal: None,
            ready: 0,
            speed: (0, 1.),
        })
        .collect();
    let mut lit = false;
    let r = state(&g);
    let limit = r.deadline + r.settings.night + r.settings.lights + STEP;
    for now in (start..=limit).step_by(STEP as usize) {
        for i in 0..count {
            pace(&mut g, &mut bots, i, now, &mut rng);
        }
        g.tick(now + STEP);
        for action in g.mock().take() {
            match action {
                Action::SetHealth(id, hp) => {
                    g.mock().health.insert(id, hp);
                }
                Action::Effect(id, kind @ (Status::Speed | Status::Slowness), ticks, level) => {
                    let rate = if kind == Status::Speed { 0.2 } else { -0.15 };
                    bots[state(&g).seat(id).unwrap()].speed =
                        (now + u64::from(ticks), 1. + rate * f64::from(level));
                }
                _ => {}
            }
        }
        let r = state(&g);
        lit |= r.phase == Phase::Lights;
        if r.phase == Phase::End {
            assert!(r.committed);
            return (lit, !r.verdict.unwrap().ghost_won());
        }
    }
    panic!("No winner for {count} players on seed {seed}");
}

#[test]
fn neither_side_wins_more_than_two_thirds() {
    eprintln!("Ghosts  Haunted  Lights  Ghost wins  Haunted wins");
    let mut fair = true;
    for (ghosts, haunted) in [(1, 1), (1, 4), (1, 7), (2, 10)] {
        let mut lights = 0;
        let mut wins = 0;
        for seed in 0..ROUNDS {
            let (lit, won) = play(seed, ghosts, haunted);
            lights += u64::from(lit);
            wins += u64::from(won);
        }
        let losses = ROUNDS - wins;
        eprintln!("{ghosts:>6} {haunted:>8} {lights:>7} {losses:>11} {wins:>13}");
        fair &= wins.max(losses) * 3 <= ROUNDS * 2;
    }
    assert!(fair, "A side won more than two thirds of its rounds");
}
