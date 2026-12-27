//! The tick's decision on a click, with a simulated player.
#![allow(clippy::unwrap_used)]

use pumpkin_util::math::vector3::Vector3;

use super::*;
use crate::{Distro, Engine, EngineConfig, WorldKind};

#[test]
fn only_characters_that_follow_viewers_turn_away_from_their_authored_facing() {
    let origin = [0., 64., 0.];
    let step = |at, head| look_at(origin, 0., at, head, true);
    let left = [-2., 64., 2.];
    let right = [2., 64., 2.];
    for at in [left, right] {
        let facing = pack_degrees(90.);
        assert_eq!(look_at(origin, 90., at, facing, false), facing);
    }
    assert_eq!(step(left, 0), 5);
    assert_eq!(step(right, 0), 251);
    assert_eq!(step(left, 32), 32);
    assert_eq!(step(right, 224), 224);
    assert_eq!(step(origin, 251), 0);
    assert_eq!(step([0., 64., 9.], 32), 27);
    assert_eq!(step([0., 64., -1.], pack_degrees(-75.)), pack_degrees(-75.));
    assert!(wire::head(42, 251).is_some());
}

/// A player can change worlds between the tick that showed them the figure
/// and the tick that decides their click.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_click_on_a_shown_figure_from_another_world_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        view_distance: 2,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..Distro::Lobby.settings()
    })
    .await?;
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let at = Vector3::new(0.5, 100., 0.5);
    let simulated = engine
        .server
        .spawn_simulated_player_with_persistence(&world, "Viewer", at, GameMode::Creative, false)
        .await?;
    let player = simulated.player();
    let (viewer, id) = (viewer_id(player), PlayerId(player.gameprofile.id));
    let feet = player.position();

    // The player stands inside the figure, so every view meets it.
    let spec = FigureSpec {
        body: Body::Character {
            skin: None,
            slim: false,
            follow_viewer: false,
        },
        place: SoundPlacement::Map { map: "duel".into() },
        world: None,
        position: [feet.x, feet.y, feet.z],
        yaw: 0.,
        view_range: 32.,
        hidden: false,
    };
    let mut shown = Shown::new(Arc::new(spec), 1)?;
    shown.boxes.pair(BTreeSet::from([viewer]));
    let target = (FigureId(1), world.uuid);
    let mut state = State::default();
    state.shown.insert(target, shown);

    let mut click = |from: Uuid| {
        state.clicks.push(Click {
            viewer,
            player: id,
            target,
            aim: Aim::new(sight(player).unwrap()),
            reach: 3.,
        });
        let session = Session {
            player: Arc::clone(player),
            world: from,
            position: [feet.x, feet.y, feet.z],
            pack: true,
        };
        let mut events = Vec::new();
        Inner::judge(
            &mut state,
            &BTreeMap::from([(viewer, session)]),
            &mut events,
        );
        (events, state.stats.refused)
    };
    assert_eq!(click(Uuid::new_v4()), (vec![], 1));
    // The same click from the figure's world counts.
    let clicked = FigureEvent::Clicked(id, target.0, None, None);
    assert_eq!(click(world.uuid), (vec![clicked], 1));
    engine.shutdown().await?;
    Ok(())
}
