use super::*;
use atoll_game_sdk::{
    BlockPos, Game, GameEvent, MatchInfo, Player, Setting, Signal,
    play::{Action, MockGame},
};

fn at(x: f64) -> Vec3 {
    Vec3 { x, y: 64.5, z: 0.5 }
}

struct Scene {
    house: Haunting,
    fixtures_only: bool,
    lit: bool,
    writes: Vec<(BlockPos, u32)>,
}

impl Game for Scene {
    fn new(ctx: &Ctx) -> Result<Self, String> {
        Ok(Self {
            house: Haunting::new(
                ctx,
                &[at(50.5), at(70.5)],
                &[at(10.5), at(1.5), at(4.5)],
                &[at(30.5)],
                &Sounds {
                    outside: vec![at(40.5)],
                    upstairs: vec![Vec3 { y: 70.0, ..at(5.5) }],
                    cellar: vec![Vec3 { y: 60.0, ..at(9.5) }],
                },
            ),
            fixtures_only: false,
            lit: false,
            writes: Vec::new(),
        })
    }

    fn tick(&mut self, ctx: &Ctx) {
        let players: Vec<_> = ctx
            .players()
            .map(|id| Presence {
                id,
                at: ctx.position(id).unwrap_or(at(0.0)),
                ghost: id == 1,
                medium: id == 3,
                frenzy: id == 1,
            })
            .collect();

        if self.fixtures_only {
            let mut frame = Frame::new(ctx, 16);
            if self.lit {
                self.house.fixtures.light(&mut frame);
            } else {
                self.house.fixtures.tick(&mut frame, &players);
            }
            self.writes = frame.writes;
        } else {
            self.house.tick(ctx, &players, Some((0, 12000)), 16);
        }
    }

    fn signal(&mut self, ctx: &Ctx, name: &str, _: &str) {
        match name {
            "fixtures" => self.fixtures_only = true,
            "reset" => {
                let mut frame = Frame::new(ctx, 4);
                self.house.fixtures.reset(&mut frame);
                self.writes = frame.writes;
            }
            "knock" => self.house.knock(ctx, at(69.0)),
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
    scene_with_ranges(actors, "")
}

fn scene_with_ranges(actors: &[(PlayerId, f64)], ranges: &str) -> Result<MockGame<Scene>, String> {
    let mut game = MockGame::create(MatchInfo {
        match_id: 1,
        seed: 871,
        game: "house".into(),
        version: "1".into(),
        settings: vec![Setting {
            key: "ranges".into(),
            value: ranges.into(),
        }],
    })?;
    for &(id, x) in actors {
        game.player_joined(Player {
            id,
            name: format!("P{id}"),
        });
        game.mock().positions.insert(id, at(x));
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
fn the_heart_is_private_and_accelerates_from_thirty_ticks_to_eight() -> Result<(), String> {
    let mut game = scene(&[(1, 0.0), (2, 24.0), (3, 36.0), (4, 4.0), (5, 24.1)])?;
    game.tick(1);
    let first = pulses(&mut game);
    assert_eq!(
        first.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        [2, 3, 4]
    );
    assert!(first[0].1 < first[2].1);
    assert_eq!(first[0].1, first[1].1);
    game.tick(8);
    assert!(pulses(&mut game).is_empty());
    game.tick(9);
    assert_eq!(pulses(&mut game), [(4, 1.0)]);
    game.tick(30);
    assert_eq!(pulses(&mut game), [(4, 1.0)]);
    game.tick(31);
    assert_eq!(pulses(&mut game), first[..2]);
    Ok(())
}

#[test]
fn heartbeat_tuning_changes_the_personal_range_and_both_tempos() -> Result<(), String> {
    let mut game = scene_with_ranges(
        &[(1, 0.0), (2, 8.0), (3, 16.0), (4, 4.0), (5, 8.1)],
        "8 2 3 2 4 16 100",
    )?;
    game.tick(1);
    let first = pulses(&mut game);
    assert_eq!(
        first.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        [2, 3, 4]
    );
    game.tick(5);
    assert_eq!(pulses(&mut game), [(4, 1.0)]);
    game.tick(17);
    assert_eq!(pulses(&mut game), first);
    Ok(())
}

#[test]
fn an_unseen_approach_cuts_the_sound_before_the_crossing() -> Result<(), String> {
    for seen in [false, true] {
        let mut game = scene(&[(1, 18.1), (2, 0.0)])?;
        game.tick(1);
        game.mock().take();
        game.mock().positions.insert(1, at(17.9));
        if seen {
            game.mock().look.insert(
                2,
                Vec3 {
                    x: 1.0,
                    y: 0.0,
                    z: 0.0,
                },
            );
            game.mock().destination = Some(at(17.9));
        }
        game.tick(602);
        let stopped = game
            .mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::StopSound(None, None, Some(Category::Ambient))));
        assert_eq!(stopped, !seen);
        if !seen {
            game.mock().positions.insert(1, at(10.0));
            game.tick(641);
            assert!(pulses(&mut game).is_empty());
            game.tick(642);
            assert_eq!(pulses(&mut game).len(), 1);
        }
    }
    Ok(())
}

#[test]
fn distant_noises_use_only_audible_markers_behind_the_listener() -> Result<(), String> {
    let game = scene(&[])?;
    let house = &game.game().house;
    assert_eq!(house.source(at(0.5), at(2.0), 1), house.sounds.upstairs[0]);
    assert_eq!(house.source(at(0.5), at(8.0), 3), house.sounds.cellar[0]);
    assert_eq!(house.source(at(0.5), at(-3.0), 1), at(-3.0));
    assert_eq!(house.source(at(-24.0), at(-15.0), 3), at(-15.0));
    assert_eq!(house.source(at(0.5), at(1.3), 0), at(1.3));
    Ok(())
}

#[test]
fn behind_you_is_seeded_and_does_not_depend_on_the_pursuer() -> Result<(), String> {
    let whisper = |ghost| -> Result<Sound, String> {
        let mut game = scene(&[(1, ghost), (2, 0.0), (4, 22.0), (5, 22.5)])?;
        game.mock().look.insert(
            2,
            Vec3 {
                x: 0.0,
                y: 0.0,
                z: 1.0,
            },
        );
        let due = game.game().house.next_whisper;
        assert!((800..=1800).contains(&due));
        game.tick(due);
        let mut private = game.mock().take().into_iter().filter_map(|a| match a {
            Action::Sound(id, clip) if assets::BEHIND.contains(&clip.name.as_str()) => {
                assert_eq!(id, Some(2));
                assert!(clip.at.is_some_and(|p| p.z < 0.5));
                Some(clip)
            }
            _ => None,
        });
        let clip = private.next().ok_or("missing whisper")?;
        assert!(private.next().is_none());
        Ok(clip)
    };
    assert_eq!(whisper(2.0)?, whisper(-40.0)?);
    Ok(())
}

#[test]
fn thunder_follows_the_flash_and_the_clock_ends_the_storm() -> Result<(), String> {
    let mut game = scene(&[])?;
    let flash = game.game().house.next_flash;
    game.tick(flash);
    assert_eq!(game.mock().take(), [Action::Lightning(at(40.5))]);
    let due = game.game().house.thunder.ok_or("no thunder scheduled")?;
    assert!(due > flash);
    game.tick(due - 1);
    assert!(game.mock().take().is_empty());
    game.tick(due);
    assert!(matches!(game.mock().take().as_slice(),
        [Action::Sound(None, clip)] if clip.name == assets::THUNDER
    ));
    signal(&mut game, "fixtures");
    signal(&mut game, "light");
    assert!(matches!(game.mock().take().as_slice(),
        [Action::Sky(18000, Weather::Clear), Action::Sound(None, clip)] if clip.name == assets::CLOCK
    ));
    game.mock().states.insert(fixtures::LAMP.into(), 42);
    for x in [1, 4, 10] {
        game.mock().blocks.insert([x, 64, 0], x as u32);
    }
    game.tick(due + 1);
    assert_eq!(
        game.game().writes.iter().map(|w| w.0.x).collect::<Vec<_>>(),
        [1, 4]
    );
    game.tick(due + 2);
    assert_eq!(game.game().writes, [(BlockPos { x: 10, y: 64, z: 0 }, 42)]);
    game.tick(due + 3);
    assert!(game.game().writes.is_empty());
    signal(&mut game, "reset");
    assert_eq!(
        game.game().writes.iter().map(|w| w.1).collect::<Vec<_>>(),
        [10, 4, 1]
    );
    signal(&mut game, "reset");
    assert!(game.game().writes.is_empty());
    Ok(())
}

#[test]
fn a_knock_flickers_only_the_nearest_candle_and_the_ghost_leaves_a_cold_room() -> Result<(), String>
{
    let mut game = scene(&[(1, 49.0)])?;
    signal(&mut game, "fixtures");
    let candle = fixtures::CANDLES[0];
    game.mock().states.insert(candle.into(), 11);
    game.mock()
        .states
        .insert(candle.replace("=true", "=false"), 12);
    for x in [50, 70] {
        game.mock().blocks.insert([x, 64, 0], 11);
    }
    let first = BlockPos { x: 50, y: 64, z: 0 };
    let second = BlockPos { x: 70, ..first };
    for (tick, id) in [(1, 12), (5, 11), (9, 12)] {
        game.tick(tick);
        assert_eq!(game.game().writes, [(first, id)]);
    }
    signal(&mut game, "knock");
    assert!(matches!(game.mock().take().as_slice(),
        [Action::Sound(None, clip)] if clip.name == assets::RAP && clip.at == Some(at(69.0))
    ));
    game.mock().positions.insert(1, at(0.0));
    game.tick(10);
    assert_eq!(game.game().writes, [(second, 12)]);
    game.tick(16);
    assert_eq!(game.game().writes, [(second, 11)]);
    game.tick(88);
    assert!(game.game().writes.is_empty());
    game.tick(89);
    assert_eq!(game.game().writes, [(first, 11)]);
    Ok(())
}

#[test]
fn a_frenzied_passage_closes_both_leaves_only_once_the_threshold_is_clear() -> Result<(), String> {
    let mut game = scene(&[(1, 0.0), (2, 0.0)])?;
    signal(&mut game, "fixtures");
    game.mock().blocks.insert([30, 64, 0], 100);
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
        game.mock().states.insert(name.clone(), 100 + i as u32);
        game.mock()
            .states
            .insert(name.replace("=true", "=false"), 200 + i as u32);
    }
    for tick in 1..=6 {
        game.tick(tick);
    }
    game.mock().positions.insert(1, at(30.5));
    game.tick(7);
    game.mock().positions.insert(1, at(36.0));
    game.mock().positions.insert(2, at(30.5));
    game.tick(8);
    assert!(game.game().writes.is_empty());
    game.mock().positions.insert(2, at(23.0));
    game.tick(9);
    assert!(matches!(game.mock().take().as_slice(),
        [Action::Sound(None, a),Action::Sound(None, b)] if a.name == assets::CREAK && b.name == assets::SLAM
    ));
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

#[test]
fn results_relight_extinguished_candles_across_small_write_budgets() -> Result<(), String> {
    let mut game = scene(&[(1, 49.0)])?;
    signal(&mut game, "fixtures");
    let candle = fixtures::CANDLES[0];
    game.mock().states.insert(candle.into(), 11);
    game.mock()
        .states
        .insert(candle.replace("=true", "=false"), 12);
    game.mock().blocks.insert([50, 64, 0], 11);
    game.tick(1);
    let at = BlockPos { x: 50, y: 64, z: 0 };
    assert_eq!(game.game().writes, [(at, 12)]);
    signal(&mut game, "reset");
    assert_eq!(game.game().writes, [(at, 11)]);
    signal(&mut game, "reset");
    assert!(game.game().writes.is_empty());
    Ok(())
}
