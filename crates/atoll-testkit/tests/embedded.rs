//! Exercise real Java sessions against the embedded Atoll server, entirely on loopback.

use std::{error::Error, time::Duration};

use atoll_pumpkin::{OnlinePlayer, RunningEngine};
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions, PROTOCOL_VERSION, run_scenario};
use tokio::time::{sleep, timeout};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const WAIT: Duration = Duration::from_secs(3);

async fn scenario<T>(test: impl AsyncFnOnce(&RunningEngine) -> Result<T>) -> Result<T> {
    // Let an expired test body return through the normal shutdown path. The
    // outer deadline covers startup, waiting for another scenario and teardown.
    let run =
        run_scenario(async move |server| timeout(Duration::from_secs(12), test(server)).await?);
    timeout(Duration::from_secs(19), run).await?
}

async fn wait_for_roster(
    server: &RunningEngine,
    matches: impl Fn(&[OnlinePlayer]) -> bool,
) -> Result {
    timeout(WAIT, async {
        while !matches(&server.online_players()) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| "server roster did not reach expected state")?;
    Ok(())
}

fn near(a: [f64; 3], b: [f64; 3]) -> bool {
    a.into_iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_reaches_play_and_registers_the_offline_profile() -> Result {
    let mut bot = scenario(async |server| {
        let addr = server.local_addr();
        if !addr.ip().is_loopback() || addr.port() == 0 {
            return Err("expected a bound loopback listener".into());
        }
        let mut bot = Bot::connect(addr, BotOptions::named("Explorer")).await?;
        let initial = bot.position();
        bot.wait_for(
            |e| matches!(e, BotEvent::PositionSync { position, .. } if near(*position, initial)),
            WAIT,
        )
        .await?;
        wait_for_roster(server, |players| {
            matches!(players, [p] if p.name == "Explorer" && p.uuid == bot.uuid()
                && near([p.x, p.y, p.z], initial))
        })
        .await?;
        // A timed-out observation must not cancel an in-progress socket read.
        if !matches!(
            bot.wait_for(|_| false, Duration::from_millis(10)).await,
            Err(BotError::Timeout(_))
        ) {
            return Err("expected an event timeout".into());
        }
        bot.command("/list").await?;
        bot.wait_for(
            |e| {
                matches!(e, BotEvent::SystemMessage(text)
                    if text.contains("Explorer") && text.contains("20"))
            },
            WAIT,
        )
        .await?;
        Ok(bot)
    })
    .await?;
    // The scenario was shut down with this player connected.
    bot.wait_for(
        |e| matches!(e, BotEvent::Disconnect { reason } if reason == "Server stopped"),
        Duration::from_millis(500),
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_bot_receives_chat() -> Result {
    scenario(async |server| {
        let addr = server.local_addr();
        let a = Bot::connect(addr, BotOptions::named("Speaker")).await?;
        let mut b = Bot::connect(addr, BotOptions::named("Listener")).await?;
        a.chat("hello atoll").await?;
        b.wait_for(
            |e| matches!(e, BotEvent::Chat { text, .. } if text.contains("hello atoll")),
            WAIT,
        )
        .await?;
        a.disconnect().await?;
        b.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ten_block_walk_reaches_server_and_observer() -> Result {
    scenario(async |server| {
        let addr = server.local_addr();
        let mut a = Bot::connect(addr, BotOptions::named("Walker")).await?;
        let mut b = Bot::connect(addr, BotOptions::named("Viewer")).await?;
        let [x, y, z] = a.position();
        let target = [x + 10.0, y, z];
        let id = a.entity_id();
        let profile = a.uuid();
        b.wait_for(
            |e| {
                matches!(e, BotEvent::EntitySpawned { entity_id, uuid, position }
                if *entity_id == id && *uuid == profile && near(*position, [x, y, z]))
            },
            WAIT,
        )
        .await?;
        a.look(90.0, -15.0).await?;
        a.move_to(target[0], y, z).await?;
        wait_for_roster(server, |players| {
            players
                .iter()
                .any(|p| p.uuid == profile && near([p.x, p.y, p.z], target))
        })
        .await?;
        b.wait_for(
            |e| {
                matches!(e, BotEvent::EntityMoved { entity_id, uuid, position }
                if *entity_id == id && *uuid == profile && near(*position, target))
            },
            WAIT,
        )
        .await?;
        a.disconnect().await?;
        b.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnect_removes_the_player_and_an_incompatible_login_is_rejected() -> Result {
    scenario(async |server| {
        let addr = server.local_addr();
        let bot = Bot::connect(addr, BotOptions::named("Visitor")).await?;
        wait_for_roster(server, |players| players.len() == 1).await?;
        bot.disconnect().await?;
        wait_for_roster(server, |players| players.is_empty()).await?;

        let options = BotOptions {
            protocol: PROTOCOL_VERSION - 1,
            ..BotOptions::default()
        };
        match Bot::connect(addr, options).await {
            Err(BotError::Disconnected(reason)) if reason.contains(atoll_wire::GAME_VERSION) => (),
            Err(BotError::Disconnected(_)) => return Err("missing version diagnostic".into()),
            Err(other) => return Err(other.into()),
            Ok(_) => return Err("server accepted an incompatible protocol".into()),
        }
        if !server.online_players().is_empty() {
            return Err("rejected login left a player online".into());
        }
        Ok(())
    })
    .await
}
