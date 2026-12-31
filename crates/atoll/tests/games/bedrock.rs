//! Play real guest components on two sockets. The match driver samples the
//! players and their inputs at engine tick boundaries and seals the result.
use std::{fs, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use atoll_control::{GameRecord, RoundEnd};
use atoll_game_host::{GameManifest, HostPolicy, MatchStatus};
use atoll_pumpkin::{
    Distro, Engine, EngineConfig, MatchId, MatchTemplate, RunningEngine, game_block_state,
};
use atoll_server::games::MatchGames;
use atoll_testkit::{Bot, BotEvent, BotOptions, TestPlayer, bedrock};
use atoll_types::InstanceId;
use tokio::time::timeout;
use uuid::Uuid;

#[path = "bedrock/courses.rs"]
mod courses;
#[path = "bedrock/house.rs"]
mod house;

const WAIT: Duration = Duration::from_secs(45);
// Each world runs its own workers alongside Wasmtime.
static WORLDS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

// Bedrock sends eye positions as f32. Subtracting the eye offset in f64
// leaves a few millionths of a block at the height of the arena floor.
fn at_spawn(actual: [f64; 3], expected: [f64; 3]) -> bool {
    actual
        .into_iter()
        .zip(expected)
        .all(|(a, b)| (a - b).abs() < 0.00001)
}

struct Arena {
    engine: RunningEngine,
    games: Arc<MatchGames>,
    id: MatchId,
    results: PathBuf,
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

fn counted(record: &GameRecord, player: Uuid, stat: &str, delta: i64) -> bool {
    let id = player.to_string();
    record
        .stats
        .iter()
        .any(|s| s.player == id && s.stat == stat && s.delta == delta)
}

impl Arena {
    async fn result(&self) -> Result<GameRecord> {
        timeout(WAIT, async {
            while self.games.with(self.id, |g| g.round_active()) == Some(true)
                || self.games.pending_results() != 0
            {
                self.engine.commands().try_enqueue(|_| ())?.wait().await?;
                ensure!(
                    self.games.status(self.id) == Some(MatchStatus::Running),
                    "guest stopped"
                );
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("sealing the round")??;
        let files = fs::read_dir(&self.results)?.collect::<std::io::Result<Vec<_>>>()?;
        ensure!(
            files.len() == 1,
            "expected exactly one result, got {files:?}"
        );
        let record: GameRecord = serde_json::from_slice(&fs::read(files[0].path())?)?;
        ensure!(
            record.match_id == self.id.0
                && record.round == 1
                && record.outcome == RoundEnd::Finished,
            "{record:?}"
        );
        Ok(record)
    }

    async fn stage(&self) -> Result<Vec<atoll_pumpkin::MatchPlayer>> {
        let id = self.id;
        let stone = game_block_state("minecraft:stone").context("stone")?;
        timeout(WAIT, async {
            loop {
                let (_, players) = self
                    .engine
                    .commands()
                    .try_enqueue(move |ctx| {
                        let players = ctx.match_players(id)?;
                        if players.len() != 2 || ctx.game_world(id)?.block([5, 64, 5]).is_none() {
                            return None;
                        }
                        // One loaded chunk. The game places the objectives.
                        for x in 1..=12 {
                            for z in 1..=12 {
                                ctx.set_block_in_match(id, [x, 64, z], stone)?;
                            }
                        }
                        Some(players)
                    })?
                    .wait()
                    .await?;
                if let Some(players) = players {
                    return Ok::<_, anyhow::Error>(players);
                }
            }
        })
        .await
        .context("two players on the starting floor")?
    }
}

async fn play(
    guest: GameManifest,
    bytes: &[u8],
    ghost: Option<bool>,
    test: impl AsyncFnOnce(&Arena, &mut Bot, &mut bedrock::Bot) -> Result<()>,
) -> Result<()> {
    let _permit = WORLDS.acquire().await?;
    let dir = tempfile::tempdir()?;
    let results = dir.path().join("results");
    let games = MatchGames::new(HostPolicy::default())?;
    games
        .results()
        .set_dir(results.clone(), (InstanceId::generate(), 1));
    let name = guest.game.clone();
    games.host().activate(guest, bytes)?;
    let (engine, address) = Engine::start_bedrock_test(EngineConfig {
        data_dir: dir.path().join("world"),
        port: 0,
        online_mode: false,
        april_fools: false,
        view_distance: 4,
        simulation_distance: 2,
        ..Distro::Arena.settings()
    })
    .await?;
    let id = engine
        .create_match(MatchTemplate {
            map: "courtyard".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;
    engine.start_match(id)?;
    let options = bedrock::BotOptions::named("East");
    let west = uuid::Builder::from_md5_bytes(md5::compute("OfflinePlayer:West").0).into_uuid();
    for player in [west, options.uuid()] {
        engine.place_player(player, id)?;
    }
    let arena = Arena {
        engine,
        games,
        id,
        results,
    };
    let run = timeout(WAIT * 4, async {
        let mut java = Bot::connect(
            arena.engine.local_addr(),
            BotOptions {
                observe_chunks: true,
                observe_effects: true,
                observe_sounds: true,
                connect_timeout: WAIT,
                ..BotOptions::named("West")
            },
        )
        .await?;
        java.first_batch_at(WAIT).await?;
        let mut bed = bedrock::Bot::connect(address, options).await?;
        // The direct test socket has no forwarding proxy. Opt into the
        // managed arena's input hooks with an empty companion index.
        arena.engine.bedrock_test_index(
            atoll_types::PlayerId(bed.uuid()),
            br#"{"entries":{},"blocks":{},"items":{},"entities":{}}"#,
        )?;
        bed.wait_until(|s| s.terrain.block([5, 64, 5]).is_some(), WAIT)
            .await?;
        let roster = arena.stage().await?;
        let seed = match ghost {
            Some(phone) => house::seed(
                &arena,
                &name,
                &roster,
                if phone { bed.uuid() } else { java.uuid() },
            )?,
            None => 1,
        };
        arena.games.attach(id, seed, &name)?;
        arena
            .games
            .step(&arena.engine.commands())
            .await?
            .context("no game attached")?;
        ensure!(
            arena.games.with(id, |g| g.players().len()) == Some(2),
            "missing match player"
        );
        ensure!(arena.games.start_round(id), "round refused");
        let driver = arena.games.spawn(arena.engine.commands());
        let outcome = test(&arena, &mut java, &mut bed).await;
        driver.abort();
        let _ = driver.await;
        outcome?;
        bed.disconnect().await?;
        java.disconnect().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("mixed game deadline")
    .and_then(|r| r)
    .with_context(|| {
        format!(
            "{name} status {:?}, log {:?}",
            arena.games.status(id),
            arena.games.log(id)
        )
    });
    timeout(WAIT, arena.engine.shutdown())
        .await
        .context("shutdown")??;
    run
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skirmish_counts_a_bedrock_sword_hit_on_a_java_player() -> Result<()> {
    use atoll_game_host::Capability;
    use atoll_wire::player::PlayerPacket;

    let bytes = fs::read(super::guests().skirmish)?;
    let mut guest = GameManifest::new("skirmish", "1").with_setting("target", "1");
    guest.capabilities.extend([
        Capability::Messages,
        Capability::Timers,
        Capability::Scores,
        Capability::Kits,
        Capability::Stats,
        Capability::Results,
        Capability::Events,
    ]);
    play(guest, &bytes, None, async |arena, java, bed| {
        both_hear(java, bed, "Fight!", "Fight!").await?;
        let (id, west, east) = (arena.id, java.uuid(), bed.uuid());
        let target = [4.5, 65., 5.5];
        let attacker = [6.5, 65., 5.5];
        let (_, placed) = arena
            .engine
            .commands()
            .try_enqueue(move |ctx| {
                ctx.teleport_in_match(id, west, target) && ctx.teleport_in_match(id, east, attacker)
            })?
            .wait()
            .await?;
        ensure!(placed);
        java.wait_for(
            |e| matches!(e,BotEvent::PositionSync{position,..} if *position==target),
            WAIT,
        )
        .await?;
        bed.wait_until(
            |s| {
                at_spawn(s.position, attacker)
                    && s.inventory().first().and_then(|i| s.item_name(i))
                        == Some("minecraft:wooden_sword")
            },
            WAIT,
        )
        .await
        .with_context(|| {
            let state = bed.state();
            let weapon = state.inventory().first().and_then(|i| state.item_name(i));
            format!(
                "waiting for the sword at {attacker:?}, got {weapon:?} at {:?}",
                state.position
            )
        })?;
        bed.select_hotbar(0).await?;
        bed.look(90., 0.).await?;
        bed.attack(java.entity_id()).await?;
        java.wait_for(
            |e| matches!(e,BotEvent::Player(PlayerPacket::Health{health,..}) if *health<20.),
            WAIT,
        )
        .await
        .context("Java health after the Bedrock sword hit")?;
        let result = arena.result().await?;
        ensure!(
            result.winner.is_some()
                && counted(&result, east, "hits", 1)
                && counted(&result, west, "hits_taken", 1),
            "{result:?}"
        );
        Ok(())
    })
    .await
}
