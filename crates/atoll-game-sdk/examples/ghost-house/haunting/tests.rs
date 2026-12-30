use super::*;
use atoll_game_sdk::{
    BlockPos, Game, GameEvent, MatchInfo, Player, Signal,
    play::{Action, MockGame},
};

fn at(x: f64) -> Vec3 {
    Vec3 { x, y: 64.5, z: 0.5 }
}

struct Scene {
    house: Haunting,
    rush: bool,
    lit: bool,
    writes: Vec<(BlockPos, u32)>,
    restored: bool,
}

impl Game for Scene {
    fn new(ctx: &Ctx) -> Result<Self, String> {
        let map = Manor {
            haunted: vec![at(0.5)],
            candles: vec![at(50.5)],
            lamps: (1..=160).rev().map(|x| at(f64::from(x) + 0.5)).collect(),
            lamp_states: (1..=160)
                .rev()
                .map(|x| {
                    if x == 3 {
                        "minecraft:glowstone"
                    } else {
                        "minecraft:redstone_lamp[lit=true]"
                    }
                    .into()
                })
                .collect(),
            doors: vec![at(30.5)],
            sounds: Sounds {
                outside: vec![at(40.5)],
                upstairs: vec![Vec3 { y: 70.0, ..at(5.5) }],
                cellar: vec![Vec3 { y: 60.0, ..at(9.5) }],
            },
            ..Manor::default()
        };
        Ok(Self {
            house: Haunting::new(ctx, &map),
            rush: false,
            lit: false,
            writes: Vec::new(),
            restored: false,
        })
    }

    fn tick(&mut self, ctx: &Ctx) {
        let players: Vec<_> = ctx
            .players()
            .map(|id| Presence {
                id,
                at: ctx.position(id).unwrap_or(at(0.0)),
                ghost: id == 1,
                rush: id == 1 && self.rush,
            })
            .collect();

        let mut frame = Frame::new(ctx, 16);
        if self.lit {
            self.house.fixtures.light(&mut frame);
        } else {
            // Keep the frame so native tests can inspect raw block writes.
            self.house.heartbeats(&mut frame, &players);
            self.house.fixtures.tick(&mut frame, &players);
            self.house.breath(&mut frame, &players);
        }
        self.writes = frame.writes;
    }

    fn signal(&mut self, ctx: &Ctx, name: &str, _: &str) {
        match name {
            "reset" => {
                let mut frame = Frame::new(ctx, 4);
                self.restored = self.house.fixtures.reset(&mut frame);
                self.writes = frame.writes;
            }
            "rush" => self.rush = true,
            "shriek" => self.house.shriek(
                ctx,
                Vec3 {
                    y: 64.5 - 1.62,
                    ..at(0.5)
                },
            ),
            "light" => {
                self.lit = true;
                self.house.lights_on(ctx);
            }
            _ => {}
        }
    }
}

fn signal(game: &mut MockGame<Scene>, name: &str) {
    game.on_event(GameEvent::Signal(Signal {
        name: name.into(),
        payload: String::new(),
    }));
}

fn scene(actors: &[(PlayerId, f64)]) -> Result<MockGame<Scene>, String> {
    let mut game = MockGame::create(MatchInfo {
        match_id: 1,
        seed: 871,
        game: "house".into(),
        version: "2".into(),
        settings: vec![],
    })?;
    for &(id, x) in actors {
        game.player_joined(Player {
            id,
            name: format!("P{id}"),
        });
        game.mock().positions.insert(id, at(x));
    }
    game.mock().states.insert("minecraft:glowstone".into(), 502);
    game.mock()
        .states
        .insert("minecraft:redstone_lamp[lit=true]".into(), 501);
    for x in 1..=160 {
        game.mock().blocks.insert([x, 64, 0], x as u32);
    }
    Ok(game)
}

fn pulses(game: &mut MockGame<Scene>) -> Vec<(PlayerId, f32)> {
    game.mock()
        .take()
        .into_iter()
        .filter_map(|action| match action {
            Action::Sound(Some(id), clip) if clip.name == assets::HEART => Some((id, clip.volume)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_heart_is_private_and_quickens_with_distance_and_rush_is_louder() -> Result<(), String> {
    let mut game = scene(&[(1, 0.0), (2, 24.0), (3, 36.0), (4, 4.0)])?;
    game.tick(1);
    let first = pulses(&mut game);
    assert_eq!(first.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [2, 4]);
    assert!(first[0].1 < first[1].1);
    game.tick(8);
    assert!(pulses(&mut game).is_empty());
    game.tick(9);
    assert_eq!(pulses(&mut game), [(4, 1.0)]);
    game.tick(30);
    assert_eq!(pulses(&mut game), [(4, 1.0)]);
    game.tick(31);
    assert_eq!(pulses(&mut game), first[..1]);
    signal(&mut game, "rush");
    game.tick(61);
    let loud = pulses(&mut game);
    assert_eq!(
        loud.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        [2, 3, 4]
    );
    assert!(loud[0].1 > first[0].1 && loud[2].1 > first[1].1);
    Ok(())
}

#[test]
fn thunder_clears_the_rain_then_the_wave_restores_every_original() -> Result<(), String> {
    let mut game = scene(&[])?;
    signal(&mut game, "light");
    assert!(matches!(game.mock().take().as_slice(),
        [Action::Sound(None, clip), Action::Sky(18000, Weather::Clear)] if clip.name == assets::THUNDER
    ));
    let mut lit = Vec::new();
    for tick in 1..=60 {
        game.tick(tick);
        assert!((1..=3).contains(&game.game().writes.len()));
        lit.extend_from_slice(&game.game().writes);
    }
    assert_eq!(lit.len(), 160);
    for (x, (pos, state)) in (1..=160).zip(lit) {
        assert_eq!(pos.x, x);
        assert_eq!(state, if x == 3 { 502 } else { 501 });
    }

    let mut restored = 0;
    while !game.game().restored {
        signal(&mut game, "reset");
        assert_eq!(game.game().writes.len(), 4);
        for &(pos, state) in &game.game().writes {
            restored += 1;
            assert_eq!(pos.x, restored);
            assert_eq!(state, restored as u32);
        }
    }
    assert_eq!(restored, 160);
    signal(&mut game, "reset");
    assert!(game.game().writes.is_empty());
    Ok(())
}

#[test]
fn an_unloaded_chunk_does_not_hold_back_the_rest_of_the_wave() -> Result<(), String> {
    let mut game = scene(&[])?;
    for x in 1..=8 {
        game.mock().blocks.remove(&[x, 64, 0]);
    }
    signal(&mut game, "light");
    let mut last = 8;
    for tick in 1..=60 {
        game.tick(tick);
        for &(pos, _) in &game.game().writes {
            last += 1;
            assert_eq!(pos.x, last);
        }
    }
    assert_eq!(last, 160);
    for x in 1..=8 {
        game.mock().blocks.insert([x, 64, 0], x as u32);
    }
    let mut late = Vec::new();
    for tick in 61..=80 {
        game.tick(tick);
        late.extend(game.game().writes.iter().map(|(pos, _)| pos.x));
    }
    late.sort_unstable();
    assert_eq!(late, (1..=8).collect::<Vec<_>>());
    Ok(())
}

#[test]
fn shriek_only_extinguishes_visible_lamps_for_five_seconds() -> Result<(), String> {
    let mut game = scene(&[])?;
    signal(&mut game, "light");
    for tick in 1..=60 {
        game.tick(tick);
    }
    game.mock().obstructed = true;
    signal(&mut game, "shriek");
    game.tick(61);
    assert!(game.game().writes.is_empty());
    game.mock().obstructed = false;
    signal(&mut game, "shriek");
    game.tick(62);
    let states = |s: &Scene| s.writes.iter().map(|w| w.1).collect::<Vec<_>>();
    assert_eq!(states(game.game()), (1..=8).collect::<Vec<_>>());
    game.tick(160);
    assert!(game.game().writes.is_empty());
    game.tick(161);
    assert_eq!(
        states(game.game()),
        [501, 501, 502, 501, 501, 501, 501, 501]
    );
    Ok(())
}

#[test]
fn results_relight_a_candle_even_if_the_ghost_is_near() -> Result<(), String> {
    let mut game = scene(&[(1, 49.0)])?;
    let candle = "minecraft:candle[candles=1,lit=true,waterlogged=false]";
    game.mock().states.insert(candle.into(), 50);
    game.mock()
        .states
        .insert(candle.replace("=true", "=false"), 250);
    for tick in 1..=3 {
        game.tick(tick);
    }
    let pos = BlockPos { x: 50, y: 64, z: 0 };
    assert_eq!(game.game().writes, [(pos, 250)]);
    signal(&mut game, "reset");
    assert_eq!(game.game().writes, [(pos, 50)]);
    assert!(game.game().restored);
    Ok(())
}

#[test]
fn a_ghost_closes_both_leaves_only_once_the_threshold_is_clear() -> Result<(), String> {
    let mut game = scene(&[(1, 0.0), (2, 0.0)])?;
    for (i, (hinge, height)) in [
        ("left", "lower"),
        ("left", "upper"),
        ("right", "lower"),
        ("right", "upper"),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!(
            "minecraft:dark_oak_door[facing=east,half={height},hinge={hinge},open=true,powered=false]"
        );
        game.mock()
            .blocks
            .insert([30, 64 + (i % 2) as i32, (i / 2) as i32], 100 + i as u32);
        game.mock().states.insert(name.clone(), 100 + i as u32);
        game.mock()
            .states
            .insert(name.replace("=true", "=false"), 200 + i as u32);
    }
    for tick in 1..=6 {
        game.tick(tick);
    }
    signal(&mut game, "rush");
    game.mock().positions.insert(1, at(30.5));
    game.tick(7);
    game.mock().positions.insert(1, at(36.0));
    game.mock().positions.insert(2, at(30.5));
    game.tick(8);
    assert!(game.game().writes.is_empty());
    game.mock().positions.insert(2, at(23.0));
    game.tick(9);
    let sounds = game
        .mock()
        .take()
        .into_iter()
        .filter_map(|action| match action {
            Action::Sound(None, clip) => Some(clip.name),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(sounds, [assets::CREAK, assets::SLAM]);
    let states = |s: &Scene| s.writes.iter().map(|w| w.1).collect::<Vec<_>>();
    assert_eq!(states(game.game()), [200, 201, 202, 203]);
    // Results arrive before tick 33, the ordinary reopen time.
    signal(&mut game, "reset");
    assert_eq!(states(game.game()), [100, 101, 102, 103]);
    game.tick(33);
    assert!(game.game().writes.is_empty());
    Ok(())
}

#[test]
fn sixteen_players_fit_even_with_synchronized_breath_and_pulses() -> Result<(), String> {
    let mut actors = vec![(1, 0.0)];
    actors.extend((1..=15).map(|i| (i * 18, 3.0)));
    let mut game = scene(&actors)?;
    game.tick(17);
    assert_eq!(pulses(&mut game).len(), 15);
    game.tick(18);
    let breath = game.mock().take();
    assert_eq!(breath.len(), 15);
    assert!(breath.iter().all(|a| matches!(a,
        Action::Particles(Some(viewer), cloud) if *viewer != 1 && cloud.count == 3
    )));
    game.tick(36);
    let busy = game.mock().take();
    assert_eq!(busy.len(), 16);
    assert_eq!(
        busy.iter()
            .filter(|a| matches!(a, Action::Sound(Some(_), _)))
            .count(),
        15
    );
    assert!(matches!(busy.last(), Some(Action::Particles(Some(_), _))));
    game.mock().refuse_next.set(Some(HostError::LimitExceeded));
    game.tick(44);
    assert!(game.mock().take().is_empty());
    game.tick(45);
    assert_eq!(pulses(&mut game).len(), 15);
    Ok(())
}
