use std::sync::Arc;

use pumpkin_core::entity::{Entity, MoverType, projectile::arrow::ArrowEntity};
use pumpkin_util::{
    GameMode, Hand,
    math::{position::BlockPos, vector3::Vector3},
};
use pumpkin_world::{
    generation::structure::template::{BlockStateResolver, PaletteEntry},
    world::BlockFlags,
};

use crate::{Distro, Engine, EngineConfig};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn static_lobby_retains_player_and_arrow_collisions() -> Result<(), Box<dyn std::error::Error>>
{
    let directory = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: directory.path().into(),
        online_mode: false,
        port: 0,
        view_distance: 3,
        simulation_distance: 2,
        ..Distro::Lobby.settings()
    })
    .await?;
    let limits = engine.capabilities();
    assert!(!limits.block_ticks && !limits.fluids && !limits.redstone);
    engine.load_chunk(0, 0, false).await?;
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let player = engine
        .server
        .spawn_simulated_player(
            &world,
            "Observer",
            Vector3::new(4.5, 64.0, 8.5),
            GameMode::Survival,
        )
        .await?;
    let stone = BlockStateResolver::resolve_simple(&PaletteEntry::new("minecraft:stone".into()))
        .ok_or("missing stone block")?;
    let walker = Arc::clone(&player);
    let commands = engine.commands();
    let (_, (player_x, spawned, arrow)) = commands
        .try_enqueue(move |_| {
            // Separate lanes keep the player out of the arrow's path.
            for z in [8, 10] {
                for y in [64, 65] {
                    world.set_block_state(
                        &BlockPos::new(7, y, z),
                        stone.id,
                        BlockFlags::FORCE_STATE,
                    );
                }
            }
            walker
                .player()
                .apply_pushed_move(MoverType::Shulker, Vector3::new(4.0, 0.0, 0.0));

            // An empty hand selects the standard, non-spectral arrow.
            let kind = ArrowEntity::entity_type_for_item(walker.held_item(Hand::Right).item);
            let arrow = Arc::new(ArrowEntity::new(
                Entity::new(Arc::clone(&world), Vector3::new(4.5, 65.5, 10.5), kind),
                None,
            ));
            arrow.set_velocity(1.0, 0.0, 0.0, 1.5, 0.0);
            let spawned = world.spawn_entity(arrow.clone());
            (walker.position().x, spawned, arrow)
        })?
        .wait()
        .await?;
    // The player's 0.6-block hitbox stops flush against the wall at x = 7.
    assert!(
        (player_x - 6.7).abs() < 0.001,
        "player stopped at {player_x}"
    );
    assert!(spawned);
    for _ in 0..4 {
        commands.try_enqueue(|_| ())?.wait().await?;
        if arrow.flight.is_in_ground() {
            break;
        }
    }
    assert!(arrow.flight.is_in_ground());
    assert!((6.9..=7.0).contains(&arrow.entity.pos.load().x));
    player.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
