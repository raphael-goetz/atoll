//! A match can let a player watch without giving them a second character.
use super::*;
use crate::bedrock::world::near;
use atoll_pumpkin::game_block_state;
use atoll_types::play::PlayerAction;
use bedrock::Slot;
use uuid::Uuid;

const START: [f64; 3] = [7.5, 65., 5.5];
const ABOVE: [f64; 3] = [7.5, 67., 5.5];
const RUNNER: [f64; 3] = [6.5, 65., 5.5];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_editions_can_watch_a_runner_and_return_to_play() -> Result<()> {
    scenario_with(Distro::Arena.settings(), spectate).await
}

async fn spectate(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let (id, mut java, mut bed) = match_pair(server, address).await?;
    let (west, east) = (java.uuid(), bed.uuid());
    let (runner, watcher) = (java.entity_id(), bed.entity_id());
    stage(server, id, &mut java, &mut bed).await?;
    watch(server, id, east, true).await?;
    bed.wait_until(|s| s.gamemode == 6, WAIT).await?;
    java.wait_for(
        |e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&watcher)),
        WAIT,
    )
    .await
    .context("the watcher disappears from the runner's view")?;
    java.move_to(RUNNER[0], RUNNER[1], RUNNER[2]).await?;
    bed.wait_until(
        |s| {
            s.entities
                .get(&runner)
                .is_some_and(|p| near(p.position, RUNNER))
        },
        WAIT,
    )
    .await
    .context("Bedrock follows the moving Java player")?;

    // The stack replies confirm that the server processed the earlier
    // inputs on this connection before we sample the match.
    bed.step([7.5, 66., 5.5], 90., 45., false).await?;
    bed.step(ABOVE, 90., 45., false).await?;
    bed.attack(runner).await?;
    bed.use_item_on([8, 64, 5], 1).await?;
    let transfer = bed
        .move_stack(Slot::Inventory(0), Slot::Inventory(1), 1)
        .await?;
    stack_reply(&mut bed, transfer, 1).await?;
    let dropped = bed.drop_stack(1).await?;
    stack_reply(&mut bed, dropped, 1).await?;
    let (_, sample) = server
        .commands()
        .try_enqueue(move |ctx| {
            let game = ctx.game_actions(id)?;
            let inputs = game.tick(Some((1, 1)));
            let players = ctx.match_players(id)?;
            game.broadcast("Final lap".into())?;
            Some((
                players.iter().find(|p| p.uuid == east)?.position,
                players.iter().find(|p| p.uuid == west)?.health,
                ctx.match_inventory(id, east)?,
                ctx.game_world(id)?.block([8, 65, 5])?.0,
                inputs,
            ))
        })?
        .wait()
        .await?;
    let (at, health, kit, block, inputs) = sample.context("watcher or runner left")?;
    ensure!(near(at, ABOVE), "expected watcher at {ABOVE:?}, got {at:?}");
    ensure!(block == 0, "spectator placed a block");
    ensure!(
        health[0] == health[1] && inputs.is_empty(),
        "{health:?} {inputs:?}"
    );
    assert_eq!(kit, [(0, "minecraft:stone".to_owned(), 2)]);
    bed.wait_until(|s| s.chat.iter().any(|t| t.contains("Final lap")), WAIT)
        .await
        .context("the watcher still receives match announcements")?;
    // Check through a later message on the runner's socket so an early
    // reappearance cannot be mistaken for the return to play below.
    let next = java
        .wait_for(
            |e| match e {
                BotEvent::EntityMoved { entity_id, .. }
                | BotEvent::EntitySpawned { entity_id, .. } => *entity_id == watcher,
                BotEvent::SystemMessage(t) => t.contains("Final lap"),
                _ => false,
            },
            WAIT,
        )
        .await?;
    ensure!(
        matches!(next, BotEvent::SystemMessage(_)),
        "watcher visible during flight"
    );

    watch(server, id, east, false).await?;
    bed.wait_until(|s| s.gamemode == 0 && near(s.position, START), WAIT)
        .await
        .context("return to the saved place")?;
    java.wait_for(
        |e| {
            matches!(e, BotEvent::EntitySpawned { entity_id, uuid, .. }
            if *entity_id == watcher && *uuid == east)
        },
        WAIT,
    )
    .await
    .context("same player visible again")?;
    let transfer = bed
        .move_stack(Slot::Inventory(0), Slot::Inventory(1), 1)
        .await?;
    stack_reply(&mut bed, transfer, 0).await?;
    bed.wait_until(|s| s.inventory().get(1).is_some_and(|i| i.count == 1), WAIT)
        .await?;

    // Reverse the roles. The Bedrock list and body must both follow the
    // Java spectator's visibility, even when that player stands still.
    watch(server, id, west, true).await?;
    java.wait_for(|e| matches!(e, BotEvent::GameMode(3)), WAIT)
        .await?;
    bed.wait_until(
        |s| !s.entities.contains_key(&runner) && !s.players.contains_key(&west),
        WAIT,
    )
    .await
    .context("Java watcher hidden on Bedrock")?;
    bed.move_to(8.5, 65., 5.5).await?;
    visible_at(&mut java, watcher, [8.5, 65., 5.5]).await?;
    watch(server, id, west, false).await?;
    java.wait_for(|e| matches!(e, BotEvent::GameMode(0)), WAIT)
        .await?;
    bed.wait_until(
        |s| {
            s.players.contains_key(&west)
                && s.entities
                    .get(&runner)
                    .is_some_and(|p| near(p.position, RUNNER))
        },
        WAIT,
    )
    .await
    .context("Java player back in the match")?;
    Ok(())
}

async fn stage(
    server: &RunningEngine,
    id: MatchId,
    java: &mut Bot,
    bed: &mut bedrock::Bot,
) -> Result<()> {
    let (west, east) = (java.uuid(), bed.uuid());
    let stone = game_block_state("minecraft:stone").context("stone")?;
    java.first_batch_at(WAIT).await?;
    bed.wait_until(|s| s.terrain.block([5, 64, 5]).is_some(), WAIT)
        .await?;
    let (_, ready) = server
        .commands()
        .try_enqueue(move |ctx| {
            ctx.game_actions(id)?.tick(Some((1, 1)));
            for x in 5..=8 {
                ctx.set_block_in_match(id, [x, 64, 5], stone)?;
            }
            Some(
                ctx.teleport_in_match(id, west, [5.5, 65., 5.5])
                    && ctx.teleport_in_match(id, east, [8.5, 65., 5.5])
                    && ctx.equip_in_match(id, east, &[(0, "minecraft:stone", 2)]),
            )
        })?
        .wait()
        .await?;
    ensure!(ready == Some(true), "could not set up the match");
    java.wait_for(
        |e| {
            matches!(e, BotEvent::PositionSync { position, .. }
        if near(*position, [5.5, 65., 5.5]))
        },
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            near(s.position, [8.5, 65., 5.5])
                && s.inventory().first().is_some_and(|i| i.count == 2)
                && s.entities
                    .get(&java.entity_id())
                    .is_some_and(|p| near(p.position, [5.5, 65., 5.5]))
        },
        WAIT,
    )
    .await
    .context("Bedrock sees both starting positions and the kit")?;
    // Neither player has moved yet. Java's next relative step must start
    // from the match teleport, not the position at login.
    visible_at(java, bed.entity_id(), [8.5, 65., 5.5]).await?;
    bed.move_to(START[0], START[1], START[2]).await?;
    visible_at(java, bed.entity_id(), START).await
}

async fn visible_at(java: &mut Bot, id: i32, at: [f64; 3]) -> Result<()> {
    java.wait_for(
        |event| match event {
            BotEvent::EntityMoved {
                entity_id,
                position,
                ..
            }
            | BotEvent::EntitySpawned {
                entity_id,
                position,
                ..
            } => *entity_id == id && near(*position, at),
            _ => false,
        },
        WAIT,
    )
    .await
    .with_context(|| format!("Java sees the runner at {at:?}"))?;
    Ok(())
}

async fn watch(server: &RunningEngine, id: MatchId, player: Uuid, enabled: bool) -> Result<()> {
    let (_, changed) = server
        .commands()
        .try_enqueue(move |ctx| {
            let game = ctx.game_actions(id)?;
            game.tick(Some((1, 1)));
            Some(game.player(PlayerAction::Watch { player, enabled }))
        })?
        .wait()
        .await?;
    ensure!(changed == Some(true), "match rejected watch={enabled}");
    Ok(())
}

async fn stack_reply(bed: &mut bedrock::Bot, request: i32, expected: u8) -> Result<()> {
    let event = bed
        .wait_for(
            |e| {
                matches!(e, bedrock::Event::StackResponse(replies)
        if replies.iter().any(|(id, _)| *id == request))
            },
            WAIT,
        )
        .await?;
    ensure!(
        matches!(&event, bedrock::Event::StackResponse(replies)
        if replies.contains(&(request, expected))),
        "unexpected inventory reply {event:?}"
    );
    Ok(())
}
