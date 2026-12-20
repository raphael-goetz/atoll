use std::sync::Arc;

use pumpkin_core::entity::{Entity, MoverType, projectile::arrow::ArrowEntity};
use pumpkin_util::{GameMode, Hand, math::vector3::Vector3};

use crate::{Distro, Engine, EngineConfig};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lobby_policy_holds_below_the_packet_handlers() -> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_core::{
        entity::{decoration::display::BlockDisplayEntity, interaction::InteractionEntity},
        world::{BlockFlags, ExplosionInteraction},
    };
    use pumpkin_data::{Block, entity::EntityType, item::Item, item_stack::ItemStack};
    use pumpkin_util::math::position::BlockPos;

    let directory = tempfile::tempdir()?;
    let source = directory.path().join("published");
    crate::lighting::fixture::publish(&source)?;
    let mut profile = Distro::Lobby.settings();
    profile.storage.source = Some(source);
    profile.lobby.as_mut().ok_or("missing lobby")?.time = 18_000;
    let engine = Engine::start(EngineConfig {
        data_dir: directory.path().join("instance"),
        online_mode: false,
        port: 0,
        ..profile
    })
    .await?;
    engine.load_chunk(0, 0, false).await?;
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let player = engine
        .server
        .spawn_simulated_player(
            &world,
            "Observer",
            Vector3::new(4.5, 64.0, 8.5),
            GameMode::Adventure,
        )
        .await?;
    let pos = BlockPos::new(7, 64, 8);
    let stone = world.get_block_state_id(&pos);
    let water = Block::WATER.default_state.id;
    assert_eq!(stone, Block::STONE.default_state.id);
    // Vanilla displays are visual only. A colocated interaction entity gives
    // a menu or an NPC its clickable hitbox without changing any blocks.
    let at = |kind| Entity::new(Arc::clone(&world), Vector3::new(5.5, 64.0, 8.5), kind);
    let display = BlockDisplayEntity::new(at(&EntityType::BLOCK_DISPLAY));
    let hit = InteractionEntity::new(at(&EntityType::INTERACTION));
    display.set_block_state(i32::from(stone.as_u16()));
    assert!(world.spawn_entity(display.clone()));
    assert!(world.spawn_entity(hit.clone()));
    assert!(hit.get_target().is_none());
    player.interact_with(hit.entity.entity_id, Hand::Right)?;
    assert_eq!(
        hit.get_target().map(|action| action.player),
        Some(player.player().gameprofile.id)
    );
    assert!(
        world
            .get_entity_by_id(display.display.entity.entity_id)
            .is_some()
    );
    player.set_held_item(Hand::Right, ItemStack::new(1, &Item::GOLD_BLOCK))?;
    assert!(player.use_block(&pos, Hand::Right).is_err());
    assert_eq!(player.held_item(Hand::Right).item_count, 1);
    // Simulated clicks always target the north face.
    assert!(world.get_block_state(&BlockPos::new(7, 64, 7)).is_air());
    let target = Arc::clone(&world);
    let actor = Arc::clone(player.player());
    let (_, (broken, replaced, batch, damaged)) = engine
        .commands()
        .try_enqueue(move |_| {
            let flags = BlockFlags::FORCE_STATE;
            let broken = target.break_block(&pos, None, flags);
            let replaced = target.set_block_state_if(&pos, water, flags, |_| true);
            target.set_block_state(&pos, water, flags);
            target.level.set_block_state(&pos, water);
            let batch = target
                .level
                .read_chunk_sync(&pos.chunk_position(), |chunk| {
                    chunk.set_block_absolute_y(7, 64, 8, water);
                    chunk.set_blocks_batch([(7, 64, 8, water)]).len()
                });
            target.explode(pos.to_centered_f64(), 4.0, ExplosionInteraction::Tnt);
            target.set_time_of_day(10);
            target.set_raining(true);
            target.set_thundering(true);
            actor.add_exhaustion(20.0);
            actor.set_food_level(1);
            let damaged = actor.damage_generic(10.0);
            actor.kill();
            (broken, replaced, batch, damaged)
        })?
        .wait()
        .await?;
    engine.commands().try_enqueue(|_| ())?.wait().await?;
    assert_eq!((broken, replaced, batch), (None, None, Some(0)));
    assert_eq!(world.get_block_state_id(&pos), stone);
    assert_eq!(world.get_time_of_day(), 18_000);
    assert!(!world.is_raining() && !world.is_thundering());
    assert!(!damaged);
    assert_eq!(player.player().living_entity.health.load(), 20.0);
    assert_eq!(player.player().get_food_level(), 20);
    assert_eq!(player.player().get_exhaustion(), 0.0);
    assert_eq!(engine.subsystem_work(), crate::SubsystemWork::default());
    player.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn static_lobby_retains_player_and_arrow_collisions() -> Result<(), Box<dyn std::error::Error>>
{
    let directory = tempfile::tempdir()?;
    let source = directory.path().join("published");
    crate::lighting::fixture::publish(&source)?;
    let mut profile = Distro::Lobby.settings();
    profile.storage.source = Some(source);
    let engine = Engine::start(EngineConfig {
        data_dir: directory.path().join("instance"),
        online_mode: false,
        port: 0,
        view_distance: 3,
        simulation_distance: 2,
        ..profile
    })
    .await?;
    let limits = engine.capabilities();
    assert!(!limits.block_ticks && !limits.fluids && !limits.redstone);
    engine.load_chunk(0, 0, false).await?;
    assert_eq!(engine.light_at(8, 80, 8).await?, (0, 15)); // glowstone
    assert_eq!(engine.light_at(8, 79, 8).await?, (14, 14)); // shadow
    assert_eq!(engine.light_at(9, 81, 8).await?, (15, 13)); // open air
    assert_eq!(engine.light_at(7, 64, 8).await?, (0, 0)); // stone
    assert_eq!(engine.light_at(-1, 64, -1).await?, (15, 0)); // missing chunk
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
    let walker = Arc::clone(&player);
    let commands = engine.commands();
    let (_, (player_x, spawned, arrow)) = commands
        .try_enqueue(move |_| {
            // Separate lanes keep the player out of the arrow's path.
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
