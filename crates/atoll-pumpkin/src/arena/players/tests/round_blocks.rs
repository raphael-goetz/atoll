use super::*;
use atoll_types::play::{Presentation, Restrictions};
use pumpkin_data::{Block, BlockStateId, packet::serverbound::play as server};
use pumpkin_protocol::{VarInt, java::server::play::SUseItemOn};
use pumpkin_world::world::BlockFlags;

fn state(spec: &str) -> BlockStateId {
    crate::game_block_state(spec)
        .and_then(BlockStateId::new)
        .expect("valid fixture state")
}

fn protected(f: &Fixture) -> Result<(Arc<()>, crate::MatchActions<'_>)> {
    let lease = Arc::new(());
    let actions = crate::MatchActions {
        generation: 1,
        lifetime: Arc::downgrade(&lease),
        sessions: None,
        delivery: Some(Arc::downgrade(&lease)),
        players: f.game.clone(),
        world: f.world.clone(),
        presentation: f.game.presentation.get().ok_or("no presentation")?.clone(),
        boundary: std::marker::PhantomData,
    };
    assert!(actions.present(Presentation::Restrict(Restrictions {
        no_placing: true,
        no_breaking: true,
        ..Default::default()
    })));
    Ok((lease, actions))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_restores_both_halves_of_a_door_and_a_candle_used_by_hand() -> Result {
    let f = Fixture::new().await?;
    let player = f.bot(4.)?;
    let door = BlockPos::new(5, 65, 4);
    let candle = BlockPos::new(4, 65, 5);
    let fixtures = [
        (
            door,
            state("minecraft:birch_door[half=lower,hinge=right,open=true]"),
        ),
        (
            door.up(),
            state("minecraft:birch_door[half=upper,hinge=right,open=true]"),
        ),
        (candle, state("minecraft:green_candle[candles=3,lit=true]")),
    ];
    let flags = BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE;
    for pos in [door.down(), candle.down()] {
        f.world
            .set_block_state(&pos, Block::STONE.default_state.id, flags);
    }
    for (pos, original) in fixtures {
        f.world.set_block_state(&pos, original, flags);
    }
    let (_lease, game) = protected(&f)?;
    for (sequence, position) in [(1, door.up()), (2, candle)] {
        player.input(
            &f.server,
            server::USE_ITEM_ON,
            SUseItemOn {
                hand: VarInt(0),
                position,
                face: VarInt(1),
                cursor_pos: Vector3::new(0.5, 1., 0.5),
                inside_block: false,
                is_against_world_border: false,
                sequence: VarInt(sequence),
            },
        )?;
    }
    game.clear(Some(player.id()));
    for (pos, original) in fixtures {
        assert_ne!(f.world.get_block_state_id(&pos), original, "{pos:?}");
    }
    game.end_round();
    for (pos, original) in fixtures {
        assert_eq!(f.world.get_block_state_id(&pos), original, "{pos:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacing_a_guest_in_the_middle_of_a_light_wave_restores_the_original_cells() -> Result {
    let f = Fixture::new().await?;
    let lamp = Block::SEA_LANTERN.default_state.id;
    let original = Block::BLUE_STAINED_GLASS.default_state.id;
    let flags = BlockFlags::NOTIFY_ALL;
    let lamps = |count| (0..count).map(|i| BlockPos::new(i % 12 + 2, 70, i / 12 + 1));
    for pos in lamps(160) {
        f.world.set_block_state(&pos, original, flags);
    }
    let (_lease, game) = protected(&f)?;
    for pos in lamps(83) {
        f.world.set_block_state(&pos, lamp, flags);
    }
    let first = BlockPos::new(2, 70, 1);
    f.world
        .set_block_state(&first, Block::GLOWSTONE.default_state.id, flags);
    assert_eq!(
        f.world.get_block_state_id(&first),
        Block::GLOWSTONE.default_state.id
    );
    // The host sends a full clear before the replacement's first effects.
    // The old instance gets no more callbacks, including round-ended.
    game.clear(None);
    for pos in lamps(160) {
        assert_eq!(f.world.get_block_state_id(&pos), original, "{pos:?}");
    }
    f.world.set_block_state(&first, lamp, flags);
    game.clear(None);
    assert_eq!(f.world.get_block_state_id(&first), lamp);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_chunk_can_be_unloaded_during_cleanup() -> Result {
    let f = Fixture::new().await?;
    let chunk = Vector2::new(0, 0);
    let pos = BlockPos::new(6, 70, 6);
    let (_lease, game) = protected(&f)?;
    let lamp = Block::GLOWSTONE.default_state.id;
    f.world.set_block_state(&pos, lamp, BlockFlags::NOTIFY_ALL);
    let (_, saved) = f
        .world
        .level
        .loaded_chunks
        .remove(&chunk)
        .ok_or("missing chunk")?;
    game.clear(None);
    assert!(!f.world.is_loaded(&pos));
    f.world.level.loaded_chunks.insert(chunk, saved);
    assert_eq!(f.world.get_block_state_id(&pos), lamp);
    game.begin_tick(2);
    assert_eq!(f.world.get_block_state_id(&pos), BlockStateId::AIR);
    Ok(())
}
