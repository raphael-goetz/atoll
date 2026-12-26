//! The control plane's store has one writer. A player who already stands in a
//! world must not lose the connection because that writer is busy for a while.

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use atoll_control::{self as control, RuntimePhase, RuntimeReport, admission::Authority};
use atoll_proxy::{
    Backend, Proxy, ProxyConfig, StaticDirectory,
    sanctions::{EdgeConfig, local_authority},
};
use atoll_pumpkin::{Engine, ManagedArrival};
use atoll_store::{Storage, Store};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_types::InstanceId;
use serde_json::json;
use tokio::{
    net::TcpListener,
    task::spawn_blocking,
    time::{Instant, sleep, timeout},
};

use super::{
    Result, Sessions, WAIT, chat_echo, forwarded_config, launch, matchmaking::Node, offline, secret,
};

const LOGIN: Duration = Duration::from_secs(5);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_in_the_world_outlasts_a_store_that_is_busy_past_the_login_timeout() -> Result {
    let root = tempfile::tempdir()?;
    let store = Store::open(root.path().join("control"))?;
    let node = Node::with_group(
        store.clone(),
        "lobby",
        "lobby",
        json!({"distro":"lobby","capacity":{"players":4}}),
    )?;
    let assignment = node.poll()?.assignments.remove(0).assignment;
    let target = (assignment.id, assignment.generation);
    let key = secret()?;
    let config = forwarded_config(root.path(), &key, Ipv4Addr::LOCALHOST.into())?;
    let server = Engine::start_managed(
        config,
        Arc::new(move |socket, key| {
            Box::pin(async move {
                let pending = control::handoff::accept(socket, key, target).await?;
                Ok(ManagedArrival {
                    slot: None,
                    player: pending.claim().member.player,
                    spectator: pending.spectator(),
                    expires_at: pending.claim().expires_at,
                    confirm: Box::pin(pending.loaded()),
                })
            })
        }),
    )
    .await?;
    timeout(WAIT, async {
        while server.sample_runtime_metrics().await?.tick_count < 2 {
            sleep(Duration::from_millis(20)).await;
        }
        Result::Ok(())
    })
    .await??;
    node.heartbeat(&RuntimeReport {
        phase: RuntimePhase::Ready,
        connection_limit: 4,
        participant_limit: 4,
        capabilities: ["java".into(), "velocity".into()].into(),
        connections: Some(0),
        participants: Some(0),
        metrics: server.sample_runtime_metrics().await?,
        ..Default::default()
    })?;
    let (router, token) = local_authority(store.clone(), node.network, InstanceId::generate());
    let control = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let endpoint = format!("http://{}", control.local_addr()?);
    let api = tokio::spawn(async move { axum::serve(control, router).await });
    let seats = Authority::managed(store.clone(), node.network);
    let backend = Backend {
        group: Some(assignment.group_id),
        instance: Some(target.0),
        includes_local: true,
        participant_limit: Some(4),
        participants: Some(0),
        ..Backend::ready(&target.0.to_string(), target.1, server.local_addr(), 4)
    };
    let config = ProxyConfig {
        login_timeout_ms: u64::try_from(LOGIN.as_millis())?,
        ..offline()
    };
    let listener = TcpListener::bind(config.listen).await?;
    let proxy = Proxy::new(
        config,
        key,
        Arc::new(StaticDirectory::new(vec![backend])?),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(seats.clone())
    .with_sanctions(EdgeConfig {
        network: node.network,
        endpoint,
        token,
        data_dir: root.path().join("edge"),
        freshness: Duration::from_secs(10),
        address_key: [31; 32],
        channels: Default::default(),
    })
    .await?;
    let edge = launch(listener, proxy)?;

    let started = Instant::now();
    let options = BotOptions {
        // The seat is confirmed after this, when the writer is already taken.
        load_delay: Duration::from_secs(1),
        ..BotOptions::named("Patient")
    };
    let mut bot = Bot::connect(edge.addr, options).await?;
    let busy = (started + LOGIN + Duration::from_secs(1)).duration_since(Instant::now());
    spawn_blocking(move || {
        store.write(|_| {
            std::thread::sleep(busy);
            Ok(())
        })
    })
    .await??;
    timeout(Duration::from_secs(10), async {
        while seats.inspect()?.occupied != 1 {
            while let Ok(event) = bot.events().try_recv() {
                if let BotEvent::Disconnect { reason } = event {
                    return Err(reason.into());
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
        Result::Ok(())
    })
    .await??;
    chat_echo(&mut bot, "still here").await?;
    bot.disconnect().await?;
    api.abort();
    server.shutdown().await?;
    Ok(())
}
