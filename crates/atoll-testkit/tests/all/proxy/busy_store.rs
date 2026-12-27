//! A player who already stands in a world waits for the server's proof and for
//! the control plane's store. Neither a busy store nor a death in that moment
//! may cost the connection.

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use atoll_control::{self as control, RuntimePhase, RuntimeReport, admission::Authority};
use atoll_proxy::{
    Backend, Proxy, ProxyConfig, StaticDirectory,
    sanctions::{EdgeConfig, local_authority},
};
use atoll_pumpkin::{Engine, ManagedArrival, RunningEngine};
use atoll_store::{Storage, Store};
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions};
use atoll_types::InstanceId;
use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, mpsc, oneshot, watch},
    task::{JoinHandle, spawn_blocking},
    time::{Instant, sleep, timeout},
};

use super::{
    Edge, Result, Sessions, WAIT, chat_echo, forwarded_config, launch, matchmaking::Node, offline,
    secret,
};

const LOGIN: Duration = Duration::from_secs(5);
type DeferredTransfer = (Next, Request, oneshot::Sender<Response>);

/// A network with one managed lobby server and a proxy in front of it.
struct Fixture {
    store: Store,
    seats: Authority,
    server: RunningEngine,
    edge: Edge,
    api: JoinHandle<std::io::Result<()>>,
    /// One signal per player whose client has loaded the world.
    loaded: mpsc::UnboundedReceiver<()>,
    /// While false, the server keeps its proofs to itself.
    prove: watch::Sender<bool>,
    /// While false, the control plane answers no request of the proxy.
    answer: watch::Sender<bool>,
    /// Hand this many transfers to the test before the authority sees them.
    delay: Arc<Semaphore>,
    deferred: mpsc::UnboundedReceiver<DeferredTransfer>,
    _root: tempfile::TempDir,
}

async fn network(login: Duration) -> Result<Fixture> {
    network_with(login, Duration::from_secs(10)).await
}

/// `freshness` is how long the proxy trusts its copy of the network's rules.
async fn network_with(login: Duration, freshness: Duration) -> Result<Fixture> {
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
    let prove = watch::Sender::new(true);
    let (arrived, loaded) = mpsc::unbounded_channel();
    let proofs = prove.clone();
    let server = Engine::start_managed(
        config,
        Arc::new(move |socket, key| {
            let (arrived, mut prove) = (arrived.clone(), proofs.subscribe());
            Box::pin(async move {
                let pending = control::handoff::accept(socket, key, target).await?;
                Ok(ManagedArrival {
                    epoch: pending.claim().member.epoch,
                    slot: None,
                    player: pending.claim().member.player,
                    spectator: pending.spectator(),
                    expires_at: pending.claim().expires_at,
                    confirm: Box::pin(async move {
                        let closed = |_| std::io::Error::other("test ended");
                        arrived.send(()).map_err(std::io::Error::other)?;
                        prove.wait_for(|open| *open).await.map_err(closed)?;
                        pending.loaded().await
                    }),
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
    let answer = watch::Sender::new(true);
    let open = answer.subscribe();
    let delay = Arc::new(Semaphore::new(0));
    let remaining = delay.clone();
    let (defer, deferred) = mpsc::unbounded_channel();
    let router = router.layer(middleware::from_fn(move |request: Request, next: Next| {
        let (open, remaining, defer) = (*open.borrow(), remaining.clone(), defer.clone());
        async move {
            if !open {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            let (parts, body) = request.into_parts();
            let Ok(bytes) = to_bytes(body, 256 * 1024).await else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            let transfer = serde_json::from_slice::<Value>(&bytes)
                .is_ok_and(|request| request["transfer"].is_object());
            let request = Request::from_parts(parts, Body::from(bytes));
            if transfer && let Ok(permit) = remaining.try_acquire() {
                permit.forget();
                // The proxy can time out and close the connection without
                // cancelling the request already queued for execution. Dropping
                // the sender simulates an unavailable reply without a timer.
                let (reply, result) = oneshot::channel();
                let _ = defer.send((next, request, reply));
                return result
                    .await
                    .unwrap_or_else(|_| StatusCode::SERVICE_UNAVAILABLE.into_response());
            }
            next.run(request).await
        }
    }));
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
        login_timeout_ms: u64::try_from(login.as_millis())?,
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
        freshness,
        address_key: [31; 32],
        channels: Default::default(),
    })
    .await?;
    let edge = launch(listener, proxy)?;
    Ok(Fixture {
        store,
        seats,
        server,
        edge,
        api,
        loaded,
        prove,
        answer,
        delay,
        deferred,
        _root: root,
    })
}

impl Fixture {
    async fn next_transfer(&mut self) -> Result<DeferredTransfer> {
        timeout(Duration::from_secs(20), self.deferred.recv())
            .await?
            .ok_or_else(|| "no transfer was delayed".into())
    }

    /// Wait until the player's seat is taken, or fail with the kick's reason.
    async fn seated(&self, bot: &mut Bot) -> Result {
        timeout(Duration::from_secs(10), async {
            while self.seats.inspect()?.occupied != 1 {
                while let Ok(event) = bot.events().try_recv() {
                    if let BotEvent::Disconnect { reason } = event {
                        return Err(reason.into());
                    }
                }
                sleep(Duration::from_millis(20)).await;
            }
            Result::Ok(())
        })
        .await?
    }

    async fn stop(self) -> Result {
        self.api.abort();
        self.server.shutdown().await?;
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_in_the_world_outlasts_a_store_that_is_busy_past_the_login_timeout() -> Result {
    let network = network(LOGIN).await?;
    let started = Instant::now();
    let options = BotOptions {
        // The seat is confirmed after this, when the writer is already taken.
        load_delay: Duration::from_secs(1),
        ..BotOptions::named("Patient")
    };
    let mut bot = Bot::connect(network.edge.addr, options).await?;
    let busy = (started + LOGIN + Duration::from_secs(1)).duration_since(Instant::now());
    let store = network.store.clone();
    spawn_blocking(move || {
        store.write(|_| {
            std::thread::sleep(busy);
            Ok(())
        })
    })
    .await??;
    network.seated(&mut bot).await?;
    chat_echo(&mut bot, "still here").await?;
    bot.disconnect().await?;
    network.stop().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_who_dies_while_arriving_respawns_and_keeps_the_seat() -> Result {
    let mut network = network(Duration::from_secs(20)).await?;
    network.prove.send_replace(false);
    let mut bot = Bot::connect(network.edge.addr, BotOptions::named("Unlucky")).await?;
    // The server has the client's "loaded" and the proxy has no proof yet.
    timeout(WAIT, network.loaded.recv())
        .await?
        .ok_or("no arrival")?;
    network.server.run_console_command("kill Unlucky").await?;
    let patience = Duration::from_secs(10);
    bot.wait_for(|event| matches!(event, BotEvent::Died), patience)
        .await?;
    // The answer to the bot's respawn request, still before the proof.
    bot.wait_for(|event| matches!(event, BotEvent::PositionSync { .. }), WAIT)
        .await?;
    assert_eq!(network.seats.inspect()?.occupied, 0);
    // An action from before the proof is late and not lost.
    bot.chat("said too early").await?;
    network.prove.send_replace(true);
    network.seated(&mut bot).await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::Chat { text, .. } if text.contains("said too early")),
        WAIT,
    )
    .await?;
    chat_echo(&mut bot, "still here").await?;
    bot.disconnect().await?;
    network.stop().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_to_a_server_that_never_takes_the_player_is_reported_as_lost() -> Result {
    let mut network = network(Duration::from_secs(20)).await?;
    network.prove.send_replace(false);
    let mut bot = Bot::connect(network.edge.addr, BotOptions::named("Early")).await?;
    timeout(WAIT, network.loaded.recv())
        .await?
        .ok_or("no arrival")?;
    bot.chat("said to nobody").await?;
    // Give the proxy time to read it before the server goes away.
    sleep(Duration::from_millis(500)).await;
    timeout(WAIT, network.server.shutdown()).await??;
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text == "Message not delivered. Send it again."),
        WAIT,
    )
    .await?;
    bot.disconnect().await?;
    network.api.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_who_leaves_while_the_store_is_busy_is_noticed() -> Result {
    let network = network(LOGIN).await?;
    let mut bot = Bot::connect(network.edge.addr, BotOptions::named("Leaver")).await?;
    network.seated(&mut bot).await?;
    let (taken, busy) = oneshot::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let store = network.store.clone();
    let writer = spawn_blocking(move || {
        store.write(|_| {
            let _ = taken.send(());
            let _ = released.recv();
            Ok(())
        })
    });
    timeout(WAIT, busy).await??;
    timeout(WAIT, network.server.shutdown()).await??;
    let id = bot.uuid();
    assert!(network.edge.switches.identity(id).is_some());
    bot.disconnect().await?;
    timeout(WAIT, async {
        while network.edge.switches.identity(id).is_some() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    release.send(())?;
    writer.await??;
    network.api.abort();
    Ok(())
}

/// Silence is not a ban. The player waits for the answer and stays connected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_without_a_server_waits_until_the_control_plane_answers() -> Result {
    // The copy is outdated as well before the answer comes.
    let network = network_with(LOGIN, Duration::from_secs(2)).await?;
    let mut bot = Bot::connect(network.edge.addr, BotOptions::named("Unverified")).await?;
    network.seated(&mut bot).await?;
    network.answer.send_replace(false);
    timeout(WAIT, network.server.shutdown()).await??;
    let kicked = bot
        .wait_for(
            |event| matches!(event, BotEvent::Disconnect { .. }),
            Duration::from_secs(4),
        )
        .await;
    assert!(matches!(kicked, Err(BotError::Timeout(_))), "{kicked:?}");
    network.answer.send_replace(true);
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby")),
        Duration::from_secs(15),
    )
    .await?;
    bot.disconnect().await?;
    network.api.abort();
    Ok(())
}

/// The authority still sees the login epoch at every fallback checkpoint.
/// A transfer executed after entry into limbo must not strand the player.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_transfer_whose_answer_comes_too_late_does_not_end_the_player() -> Result {
    let mut network = network(Duration::from_secs(20)).await?;
    network.delay.add_permits(1);
    let options = BotOptions {
        connect_timeout: Duration::from_secs(20),
        ..BotOptions::named("Twice")
    };
    let mut bot = Bot::connect(network.edge.addr, options).await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby")),
        Duration::from_secs(15),
    )
    .await?;
    let (next, request, reply) = network.next_transfer().await?;
    let response = next.run(request).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let _ = reply.send(response);
    network.seated(&mut bot).await?;
    chat_echo(&mut bot, "out of limbo").await?;
    bot.disconnect().await?;
    network.stop().await
}

enum TransferRace {
    BeforeFallback,
    ServerWins,
    LimboWins,
}

async fn lost_transfer_answers(race: TransferRace) -> Result {
    let mut network = network(Duration::from_secs(20)).await?;
    let before_fallback = matches!(race, TransferRace::BeforeFallback);
    network
        .delay
        .add_permits(if before_fallback { 1 } else { 2 });
    let options = BotOptions {
        connect_timeout: Duration::from_secs(20),
        ..BotOptions::named("Unanswered")
    };
    let login = tokio::spawn(Bot::connect(network.edge.addr, options));
    let (server, request, reply) = network.next_transfer().await?;
    if before_fallback {
        assert_eq!(server.run(request).await.status(), StatusCode::OK);
        drop(reply);
    } else {
        // Lose the answer while the first move is still queued. Even the
        // last checkpoint before limbo must see the original login epoch.
        drop(reply);
        let (limbo, fallback, reply) = network.next_transfer().await?;
        let (winner, first, loser, second) = if matches!(race, TransferRace::ServerWins) {
            (server, request, limbo, fallback)
        } else {
            (limbo, fallback, server, request)
        };
        assert_eq!(winner.run(first).await.status(), StatusCode::OK);
        assert_eq!(loser.run(second).await.status(), StatusCode::CONFLICT);
        drop(reply);
    }
    let mut bot = login.await??;
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby")),
        Duration::from_secs(15),
    )
    .await?;
    network.seated(&mut bot).await?;
    chat_echo(&mut bot, "out of limbo").await?;
    bot.disconnect().await?;
    network.stop().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_transfer_answer_after_execution_keeps_the_player_connected() -> Result {
    lost_transfer_answers(TransferRace::BeforeFallback).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_lost_transfer_answers_when_the_server_wins() -> Result {
    lost_transfer_answers(TransferRace::ServerWins).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_lost_transfer_answers_when_limbo_wins() -> Result {
    lost_transfer_answers(TransferRace::LimboWins).await
}

/// The player stands in the world and only the seat is missing. An outdated
/// copy of the sanctions delays the seat and does not end the player.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seat_waits_until_the_control_plane_answers() -> Result {
    let mut network = network_with(Duration::from_secs(20), Duration::from_secs(2)).await?;
    network.prove.send_replace(false);
    let mut bot = Bot::connect(network.edge.addr, BotOptions::named("Seatless")).await?;
    timeout(WAIT, network.loaded.recv())
        .await?
        .ok_or("no arrival")?;
    network.answer.send_replace(false);
    // Longer than the copy may be old.
    sleep(Duration::from_secs(3)).await;
    network.prove.send_replace(true);
    let kicked = bot
        .wait_for(
            |event| matches!(event, BotEvent::Disconnect { .. }),
            Duration::from_secs(2),
        )
        .await;
    assert!(matches!(kicked, Err(BotError::Timeout(_))), "{kicked:?}");
    assert_eq!(network.seats.inspect()?.occupied, 0);
    network.answer.send_replace(true);
    network.seated(&mut bot).await?;
    chat_echo(&mut bot, "still here").await?;
    bot.disconnect().await?;
    network.stop().await
}
