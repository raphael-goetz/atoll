//! An ordinary draw, four vaults, three uninterrupted key turns, a lethal
//! sickle hit and the results interval. Neither client injects guest events.
use super::*;
use atoll_pumpkin::MatchPlayer;

const LAMP: [i32; 3] = [5, 68, 5];
const LOCKS: &str = "4 66 7 N;5 66 7 N;6 66 7 N;4 66 3 S;5 66 3 S;6 66 3 S;3 66 4 E;3 66 5 E;3 66 6 E;7 66 4 W;7 66 5 W;7 66 6 W";

// Ask the component to draw from the actual arrival order. Only the seed
// crosses into the live match. No roles, positions or scores are overridden.
pub(super) fn seed(arena: &Arena, name: &str, roster: &[MatchPlayer], ghost: Uuid) -> Result<u64> {
    for seed in 1..=64 {
        let mut draw = arena.games.host().create_match(arena.id.0, seed, name)?;
        for p in roster {
            draw.player_joined_at(p.uuid, &p.name, p.position, p.look, p.health)
                .context("guest refused player")?;
        }
        ensure!(draw.start_round(), "draw failed: {:?}", draw.log());
        if draw.stats().contains_key(&(ghost, "ghost_rounds".into())) {
            return Ok(seed);
        }
    }
    anyhow::bail!("no seed draws the requested ghost")
}

fn manor() -> GameManifest {
    let mut guest = super::super::ghost_house::manor();
    // Keep the published capabilities and kit declarations. Replace only
    // the map and rules so every possible draw is reachable from the floor.
    guest.settings.retain(|key, _| key.starts_with("kit."));
    for (name, value) in [
        ("ghost", "4.5 65 4.5;2.5 65 2.5;9.5 65 9.5"),
        ("haunted", "5.5 65 5.5;8.5 65 8.5;9.5 65 7.5;9.5 65 6.5"),
        ("lock", LOCKS),
        ("lamp", "5 68 5"),
        ("house", "0"),
        ("ghosts", "1"),
        ("hide_seconds", "10"),
        ("turn_seconds", "1"),
        ("keys", "4"),
        ("quota", "75"),
        ("ghost_damage", "20"),
        ("darkness", "0"),
    ] {
        guest.settings.insert(name.into(), value.into());
    }
    guest
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ghost_house_bedrock_ghost() -> Result<()> {
    round(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ghost_house_java_ghost() -> Result<()> {
    round(false).await
}

async fn round(phone: bool) -> Result<()> {
    let bytes = super::super::ghost_guest::bytes()?;
    play(manor(), &bytes, Some(phone), async |arena, java, bed| {
        let roles = ["You are haunted", "You are a ghost"];
        let java_role = roles[usize::from(!phone)];
        let bed_role = roles[usize::from(phone)];
        both_hear(java, bed, java_role, bed_role).await?;
        bed.wait_until(
            |s| {
                s.inventory()
                    .get(..4)
                    .is_some_and(|items| items.iter().all(|i| i.count > 0))
            },
            WAIT,
        )
        .await?;
        java.select_hotbar(0).await?;
        bed.select_hotbar(0).await?;
        java.use_item(0, 1).await?;
        bed.use_item(0, 1).await?;
        both_hear(java, bed, "The night begins", "The night begins").await?;

        let (ghost, haunted) = if phone {
            (bed.uuid(), java.uuid())
        } else {
            (java.uuid(), bed.uuid())
        };
        let locks = closed_vaults(bed)?;
        ensure!(locks.len() == 4, "expected four keys, received {locks:?}");
        for (i, pos) in locks.into_iter().take(3).enumerate() {
            if phone {
                turn(java, pos, i).await?;
            } else {
                bed.wait_until(
                    |s| {
                        s.inventory()
                            .get(8)
                            .is_some_and(|key| usize::from(key.count) == 4 - i)
                    },
                    WAIT,
                )
                .await
                .context("the new key stack reached the phone")?;
                turn(bed, pos, i).await?;
            }
            java.wait_for(
                |event| matches!(event,BotEvent::SystemMessage(t) if t.contains("Key turned")),
                WAIT,
            )
            .await
            .with_context(|| format!("key {} at {pos:?}", i + 1))?;
            bed.wait_until(
                |s| s.chat.iter().filter(|t| t.contains("Key turned")).count() > i,
                WAIT,
            )
            .await?;
            if i < 2 {
                ensure!(
                    !bed.state()
                        .chat
                        .iter()
                        .any(|t| t.contains("The lights are on"))
                );
                // A new kit reaches the player on the following tick.
                wait_keys(arena, haunted, 3 - i as u8).await?;
            }
        }
        lights(java, bed).await?;
        if phone {
            strike(bed, java.entity_id()).await?;
        } else {
            strike(java, bed.entity_id()).await?;
        }
        both_hear(java, bed, "The ghosts win", "The ghosts win").await?;
        let result = arena.result().await?;
        ensure!(
            result.winner.as_deref() == Some("ghost") && result.placements.len() == 2,
            "{result:?}"
        );
        for (player, stat, delta) in [(ghost, "ghost_wins", 1), (haunted, "locks", 3)] {
            ensure!(
                result
                    .stats
                    .iter()
                    .any(|s| s.player == player.to_string() && s.stat == stat && s.delta == delta),
                "{result:?}"
            );
        }
        Ok(())
    })
    .await
}

async fn both_hear(java: &mut Bot, bed: &bedrock::Bot, left: &str, right: &str) -> Result<()> {
    java.wait_for(
        |e| matches!(e, BotEvent::SystemMessage(text) if text.contains(left)),
        WAIT,
    )
    .await
    .with_context(|| format!("Java did not hear {left}"))?;
    bed.wait_until(|s| s.chat.iter().any(|t| t.contains(right)), WAIT)
        .await
        .with_context(|| format!("Bedrock did not hear {right}"))?;
    Ok(())
}

fn closed_vaults(bed: &bedrock::Bot) -> Result<Vec<[i32; 3]>> {
    let mut positions = Vec::new();
    let state = bed.state();
    for (x, z, face) in [
        (0, 2, "north"),
        (0, -2, "south"),
        (-2, 0, "east"),
        (2, 0, "west"),
    ] {
        let spec = format!("minecraft:vault[facing={face},ominous=true,vault_state=inactive]");
        let [primary, _] = Engine::bedrock_test_layers(game_block_state(&spec).context("vault")?)
            .context("vault layers")?;
        for offset in -1..=1 {
            let at = [
                5 + x + if x == 0 { offset } else { 0 },
                66,
                5 + z + if z == 0 { offset } else { 0 },
            ];
            if state.terrain.block(at) == Some(primary) {
                positions.push(at);
            }
        }
    }
    Ok(positions)
}

async fn wait_keys(arena: &Arena, player: Uuid, count: u8) -> Result<()> {
    let id = arena.id;
    timeout(WAIT, async {
        loop {
            let (_, ready) = arena
                .engine
                .commands()
                .try_enqueue(move |ctx| {
                    ctx.match_inventory(id, player).is_some_and(|gear| {
                        gear.iter().any(|(slot, _, n)| *slot == 8 && *n == count)
                    })
                })?
                .wait()
                .await?;
            if ready {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .context("waiting for the next key")?
}

async fn turn(player: &mut impl TestPlayer, at: [i32; 3], index: usize) -> Result<()> {
    let [x, y, z] = player.position();
    let [dx, dy, dz] = [
        f64::from(at[0]) + 0.5 - x,
        f64::from(at[1]) + 0.5 - y - 1.62,
        f64::from(at[2]) + 0.5 - z,
    ];
    player.select_hotbar(8).await?;
    player
        .look(
            (-dx).atan2(dz).to_degrees() as f32,
            (-dy).atan2(dx.hypot(dz)).to_degrees() as f32,
        )
        .await?;
    player.use_item_on(at, index as i32 + 2).await?;
    Ok(())
}

async fn lights(java: &mut Bot, bed: &bedrock::Bot) -> Result<()> {
    let state = game_block_state("minecraft:redstone_lamp[lit=true]").context("lamp")?;
    let [primary, _] = Engine::bedrock_test_layers(state).context("lamp layers")?;
    let (mut announced, mut lit) = (false, false);
    java.wait_for(
        |e| {
            announced |=
                matches!(e,BotEvent::SystemMessage(text) if text.contains("The lights are on"));
            lit |= matches!(e,BotEvent::BlocksChanged{states,..} if states.contains(&(LAMP,state)));
            lit && announced
        },
        WAIT,
    )
    .await
    .context("Java lights at three of four keys")?;
    bed.wait_until(
        |s| {
            s.chat.iter().any(|t| t.contains("The lights are on"))
                && s.terrain.block(LAMP) == Some(primary)
        },
        WAIT,
    )
    .await
    .context("Bedrock lights at three of four keys")?;
    Ok(())
}

async fn strike(player: &mut impl TestPlayer, target: i32) -> Result<()> {
    player.select_hotbar(0).await?;
    player.look(-45., 0.).await?;
    player.attack(target).await?;
    Ok(())
}
