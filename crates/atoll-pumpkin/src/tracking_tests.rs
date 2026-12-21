use std::{
    num::NonZero,
    sync::{Arc, atomic::Ordering::Relaxed},
};

use pumpkin_core::entity::{EntityBase, r#type::from_type};
use pumpkin_data::entity::EntityType;
use pumpkin_util::{
    GameMode,
    math::{vector2::Vector2, vector3::Vector3},
};
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;

use crate::{Distro, Engine, EngineConfig};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tracking_checks_only_affected_pairs() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        ..Distro::Lobby.settings()
    })
    .await?;
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let mut clients = Vec::new();
    for (name, x) in [("First", 0.25), ("Second", 0.25), ("Far", -2048.0)] {
        clients.push(
            engine
                .server
                .spawn_simulated_player(
                    &world,
                    name,
                    Vector3::new(x, 64.0, 0.5),
                    GameMode::Survival,
                )
                .await?,
        );
    }

    // Run each transition at the same tick boundary, with no simulation or
    // packet processing between moves. Simulated viewers have a two-chunk cap.
    engine
        .commands()
        .try_enqueue(move |_| {
            let tracker = &world.entity_tracker;
            let first = world.get_player_by_name("First").unwrap();
            let second = world.get_player_by_name("Second").unwrap();
            let far = world.get_player_by_name("Far").unwrap();
            let near = [&first, &second];
            for player in near {
                player.get_entity().set_pos(Vector3::new(0.25, 64.0, 0.5));
                player.watched_section.store(Cylindrical::new(
                    Vector2::new(0, 0),
                    NonZero::new(2).unwrap(),
                ));
                player.chunk_sender.lock().unwrap().reset();
            }
            let entity = from_type(
                &EntityType::ITEM,
                Vector3::new(32.25, 64.0, 0.5),
                &world,
                uuid::Uuid::new_v4(),
            );
            tracker.add_entity(&entity, &world);
            let base = entity.get_entity();
            let tracked = tracker.get_tracked_entity(base.entity_id).unwrap();
            assert_eq!(
                tracked.tracking_range,
                EntityType::ITEM.client_tracking_range
            );
            tracker.update_all(&world);
            assert!(!tracked.has_viewers());
            let chunk = base.chunk_pos.load();
            for player in near {
                player
                    .chunk_sender
                    .lock()
                    .unwrap()
                    .mark_sent_out_of_band(chunk);
                tracker.update_player_chunks(player, &world, &[chunk]);
                assert!(tracked.is_seen_by(&player.gameprofile.id));
            }
            assert!(!tracked.is_seen_by(&far.gameprofile.id));
            // A view change invalidates stationary pairs. The login path
            // also pairs existing entities without waiting for movement.
            first.watched_section.store(Cylindrical::new(
                Vector2::new(0, 0),
                NonZero::new(1).unwrap(),
            ));
            tracker.update_player_position(&first, &world);
            tracker.update_all(&world);
            assert!(!tracked.is_seen_by(&first.gameprofile.id));
            first.watched_section.store(Cylindrical::new(
                Vector2::new(0, 0),
                NonZero::new(2).unwrap(),
            ));
            tracker.update_player_position(&first, &world);
            tracker.update_all(&world);
            assert!(tracked.is_seen_by(&first.gameprofile.id));
            tracked.forget_player(&first);
            tracker.pair_new_player_with_tracked_entities(&first, &world);
            assert!(tracked.is_seen_by(&first.gameprofile.id));

            let checks = || tracker.viewer_checks.load(Relaxed);
            let before = checks();
            tracker.update_all(&world);
            assert_eq!(checks(), before, "static scene");
            base.set_pos(Vector3::new(32.26, 64.0, 0.5));
            tracker.update_all(&world);
            assert_eq!(checks() - before, 2, "one moved item and two local viewers");
            assert!(!tracked.has_viewers());
            first.get_entity().set_pos(Vector3::new(0.26, 64.0, 0.5));
            tracker.update_all(&world);
            assert!(tracked.is_seen_by(&first.gameprofile.id));
            assert!(!tracked.is_seen_by(&second.gameprofile.id));
            first.get_entity().set_pos(Vector3::new(1024.0, 64.0, 0.5));
            tracker.update_all(&world);
            assert!(!tracked.has_viewers(), "a viewer left the grid");
            first.get_entity().set_pos(Vector3::new(0.25, 64.0, 0.5));
            base.set_pos(Vector3::new(32.25, 64.0, 0.5));
            tracker.update_all(&world);
            assert!(near.iter().all(|p| tracked.is_seen_by(&p.gameprofile.id)));
            base.set_pos(Vector3::new(-4096.0, 64.0, 0.5));
            tracker.update_all(&world);
            assert!(!tracked.has_viewers(), "target teleported out of view");
            base.set_pos(Vector3::new(32.25, 64.0, 0.5));
            tracker.update_all(&world);
            assert!(near.iter().all(|p| tracked.is_seen_by(&p.gameprofile.id)));
            tracker.remove_entity(entity.as_ref(), &world);
            assert!(!tracked.has_viewers());
            assert!(!tracker.has_entity_with_id(base.entity_id));

            // A stationary spectator is hidden from regular players and
            // visible to other spectators even with no position update.
            let other = tracker
                .get_tracked_entity(second.get_entity().entity_id)
                .unwrap();
            let id = first.gameprofile.id;
            let chunk = second.get_entity().chunk_pos.load();
            first
                .chunk_sender
                .lock()
                .unwrap()
                .mark_sent_out_of_band(chunk);
            tracker.update_player_chunks(&first, &world, &[chunk]);
            assert!(other.is_seen_by(&id));
            second.gamemode.store(GameMode::Spectator);
            tracker.update_all(&world);
            assert!(!other.is_seen_by(&id));
            first.gamemode.store(GameMode::Spectator);
            tracker.update_all(&world);
            assert!(other.is_seen_by(&id));
        })?
        .wait()
        .await?;
    for player in clients {
        player.disconnect().await?;
    }
    engine.shutdown().await?;
    Ok(())
}
