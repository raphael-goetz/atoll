//! Exercise real Java sessions against embedded Atoll servers over loopback and duplex streams.

use std::{error::Error, time::Duration};

use atoll_pumpkin::{Engine, EngineConfig, EngineError, OnlinePlayer, RunningEngine};
use atoll_testkit::{
    Bot, BotError, BotEvent, BotOptions, ChatMode, PROTOCOL_VERSION, run_scenario,
};
use tokio::time::{sleep, timeout};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const WAIT: Duration = Duration::from_secs(3);

async fn scenario<T>(test: impl AsyncFnOnce(&RunningEngine) -> Result<T>) -> Result<T> {
    // Let an expired test body return through the normal shutdown path. The
    // outer deadline covers startup and teardown.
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
async fn sibling_engines_isolate_players_paths_and_shutdown_failures() -> Result {
    let cwd = std::env::current_dir()?;
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let config = |directory: &tempfile::TempDir| EngineConfig {
        data_dir: directory.path().to_owned(),
        port: 0,
        online_mode: false,
        view_distance: 3,
        simulation_distance: 2,
        ..Default::default()
    };
    let (mut a, b) = tokio::try_join!(
        Engine::start(config(&first)),
        Engine::start(config(&second))
    )?;
    assert_ne!(a.local_addr().port(), b.local_addr().port());
    assert_eq!(std::env::current_dir()?, cwd);
    let (left, mut right) = tokio::try_join!(
        Bot::connect_embedded(&a, BotOptions::named("West")),
        Bot::connect_embedded(&b, BotOptions::named("East")),
    )?;
    for (server, directory, own, other) in
        [(&a, &first, &left, &right), (&b, &second, &right, &left)]
    {
        wait_for_roster(
            server,
            |players| matches!(players, [p] if p.uuid == own.uuid()),
        )
        .await?;
        let cache = std::fs::read_to_string(directory.path().join("data/usercache.json"))?;
        assert!(cache.contains(&own.uuid().to_string()));
        assert!(!cache.contains(&other.uuid().to_string()));
    }

    // Make the first instance's final metadata save fail in its disposable world.
    std::fs::write(first.path().join("world/level.dat"), b"invalid")?;
    a.request_stop();
    a.request_stop();
    assert!(matches!(
        timeout(Duration::from_secs(10), a.wait()).await?,
        Err(EngineError::Shutdown(_))
    ));
    assert!(a.connect_java().is_err());
    let before = b.metrics().tick_count;
    let (after, ()) = timeout(
        WAIT,
        b.commands()
            .try_enqueue(|ctx| ctx.broadcast("Still ticking"))?
            .wait(),
    )
    .await??;
    assert!(after > before);
    right
        .wait_for(
            |e| matches!(e, BotEvent::SystemMessage(text) if text == "Still ticking"),
            WAIT,
        )
        .await?;
    assert_eq!(b.online_players().len(), 1);
    timeout(Duration::from_secs(10), b.shutdown()).await??;
    for (directory, own, other) in [(&first, &left, &right), (&second, &right, &left)] {
        let players = directory.path().join("world/players/data");
        assert!(players.join(format!("{}.dat", own.uuid())).is_file());
        assert!(!players.join(format!("{}.dat", other.uuid())).exists());
    }
    assert_eq!(std::env::current_dir()?, cwd);
    Ok(())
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
async fn draining_refuses_joins_and_keeps_serving_current_players() -> Result {
    scenario(async |server| {
        let addr = server.local_addr();
        let mut bot = Bot::connect(addr, BotOptions::named("Resident")).await?;
        let commands = server.commands();
        let (drained, ()) = commands.try_enqueue(|ctx| ctx.drain())?.wait().await?;
        match Bot::connect(addr, BotOptions::named("LateJoin")).await {
            Err(BotError::Disconnected(reason)) if reason == "Server stopped" => (),
            Err(other) => return Err(other.into()),
            Ok(_) => return Err("draining instance accepted a new login".into()),
        }
        assert!(matches!(
            Bot::connect_embedded(server, BotOptions::named("LateLocal")).await,
            Err(BotError::Disconnected(reason)) if reason == "Server stopped"
        ));

        // Existing sessions and the tick queue remain live during drain.
        commands
            .try_enqueue(|ctx| ctx.broadcast("Session ending"))?
            .wait()
            .await?;
        bot.wait_for(
            |e| matches!(e, BotEvent::SystemMessage(text) if text == "Session ending"),
            WAIT,
        )
        .await?;
        // The socket may deliver the broadcast before a generated chunk has
        // reached a completed tick. Observe successive boundaries until it has.
        timeout(WAIT, async {
            loop {
                let snapshot = server.metrics();
                if snapshot.tick_count >= drained
                    && snapshot.players_online == 1
                    && snapshot.loaded_chunks > 0
                {
                    return Ok::<(), atoll_pumpkin::CommandError>(());
                }
                commands.try_enqueue(|_| ())?.wait().await?;
            }
        })
        .await
        .map_err(|_| "draining tick did not report the active player and spawn chunk")??;
        let uuid = bot.uuid();
        let (_, found) = commands
            .try_enqueue(move |ctx| ctx.kick(uuid, "Session closed"))?
            .wait()
            .await?;
        if !found {
            return Err("resident missing before kick".into());
        }
        bot.wait_for(
            |e| matches!(e, BotEvent::Disconnect { reason } if reason == "Session closed"),
            WAIT,
        )
        .await?;
        wait_for_roster(server, |players| players.is_empty()).await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_live_named_session_can_redeem_its_generation_once() -> Result {
    use atoll_pumpkin::{ArrivalError, Redemption, ReservedSeat};
    use atoll_types::{InstanceId, PlayerId, Timestamp, players::SessionEpoch};

    scenario(async |server| {
        let mut bot = Bot::connect(server.local_addr(), BotOptions::named("Arrival")).await?;
        // The join announcement can precede the player-loaded acknowledgement.
        // Require the subsequent list response, including the configured limit.
        bot.command("/list").await?;
        bot.wait_for(
            |e| {
                matches!(e, BotEvent::SystemMessage(text)
                if text.contains("Arrival") && text.contains("20"))
            },
            WAIT,
        )
        .await?;
        let player = PlayerId(bot.uuid());
        let instance = InstanceId::generate();
        let assignment = (instance, 2);
        let epoch = SessionEpoch::generate();
        let seat = ReservedSeat {
            reservation: 1_u64,
            instance,
            generation: 2,
            player,
            epoch,
            expires_at: Timestamp::now()
                .checked_add(Duration::from_secs(30))
                .ok_or("expiry")?,
        };
        let mut occupied = std::collections::BTreeSet::new();
        let mut calls = 0;
        let mut redeem = async |seat: &ReservedSeat<u64>| {
            calls += 1;
            Ok(if occupied.insert((seat.reservation, seat.player)) {
                Redemption::Occupied
            } else {
                Redemption::AlreadyOccupied
            })
        };
        for (destination, profile, session) in [
            ((instance, 3), player, epoch),
            ((InstanceId::generate(), 2), player, epoch),
            (assignment, PlayerId(uuid::Uuid::nil()), epoch),
            (assignment, player, SessionEpoch::generate()),
        ] {
            assert_eq!(
                server
                    .confirm_arrival(destination, profile, session, &seat, &mut redeem)
                    .await,
                Err(ArrivalError::Mismatch)
            );
        }
        let expired = ReservedSeat {
            expires_at: Timestamp::now(),
            ..seat
        };
        assert_eq!(
            server
                .confirm_arrival(assignment, player, epoch, &expired, &mut redeem)
                .await,
            Err(ArrivalError::Expired)
        );
        for expected in [Redemption::Occupied, Redemption::AlreadyOccupied] {
            assert_eq!(
                server
                    .confirm_arrival(assignment, player, epoch, &seat, &mut redeem)
                    .await?,
                expected
            );
        }
        bot.disconnect().await?;
        wait_for_roster(server, |players| players.is_empty()).await?;
        assert_eq!(
            server
                .confirm_arrival(assignment, player, epoch, &seat, &mut redeem)
                .await,
            Err(ArrivalError::NotOnline)
        );
        assert_eq!((calls, occupied.len()), (2, 1));
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_reader_reports_outbound_payload_without_stalling_ticks() -> Result {
    use tokio::{
        io::copy_bidirectional,
        net::{TcpListener, TcpSocket},
    };

    scenario(async |server| {
        // Relay only until login completes, then keep the backend socket open
        // without draining it. Limit the receive window before the handshake.
        let relay = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let login = tokio::spawn(Bot::connect(
            relay.local_addr()?,
            BotOptions::named("Paused"),
        ));
        let (mut client, _) = relay.accept().await?;
        let socket = TcpSocket::new_v4()?;
        socket.set_recv_buffer_size(16 * 1024)?;
        let mut backend = socket.connect(server.local_addr()).await?;
        let bot = tokio::select! {
            result = login => result??,
            result = copy_bidirectional(&mut client, &mut backend) => {
                result?;
                return Err("relay closed before play".into());
            }
        };
        // Bounded, poorly compressible payloads fill even an autotuned send
        // buffer. Stop as soon as the backlog persists across tick boundaries.
        let mut bytes = [0; 8192];
        blake3::Hasher::new().finalize_xof().fill(&mut bytes);
        let text = hex::encode(bytes);
        let commands = server.commands();
        let mut observed = false;
        for _ in 0..16 {
            let message = text.clone();
            let (submitted, ()) = commands
                .try_enqueue(move |ctx| {
                    for _ in 0..64 {
                        ctx.broadcast(message.clone());
                    }
                })?
                .wait()
                .await?;
            commands.try_enqueue(|_| ())?.wait().await?;
            let sample = server.sample_runtime_metrics().await?;
            assert!(sample.tick_count >= submitted);
            assert_eq!((sample.players, sample.participants), (1, 1));
            if sample.outbound_queue_bytes >= 64 * 1024 {
                observed = true;
                break;
            }
        }
        drop((backend, client, bot));
        wait_for_roster(server, |players| players.is_empty()).await?;
        assert!(observed, "a stalled reader never registered a backlog");
        assert_eq!(
            server.sample_runtime_metrics().await?.outbound_queue_bytes,
            0
        );
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standalone_chat_filters_and_limits_public_messages() -> Result {
    use atoll_pumpkin::ChatConfig;
    use atoll_types::{
        Timestamp,
        chat::{
            Outcome, Rejection,
            filter::{Action, Matcher, Rule},
            limits::{Bucket, LimitReason, RateLimits},
        },
    };

    let data = tempfile::tempdir()?;
    let server = Engine::start(EngineConfig {
        data_dir: data.path().to_owned(),
        port: 0,
        online_mode: false,
        chat: Some(ChatConfig {
            rules: vec![
                Rule {
                    matcher: Matcher::Pattern("spoiler".into()),
                    action: Action::Mask,
                },
                Rule {
                    matcher: Matcher::Exact("blocked".into()),
                    action: Action::Reject {
                        reason: "Message refused.".into(),
                    },
                },
            ],
            limits: RateLimits {
                player: Bucket {
                    burst: 2,
                    refill_ms: 60_000,
                },
                ..Default::default()
            },
            ..Default::default()
        }),
        ..Default::default()
    })
    .await?;
    let mut sender = Bot::connect_embedded(&server, BotOptions::named("Speaker")).await?;
    let mut viewer = Bot::connect_embedded(&server, BotOptions::named("Viewer")).await?;
    sender.chat("blocked").await?;
    sender
        .wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text == "Message refused."),
            WAIT,
        )
        .await?;
    sender.chat("a spoiler").await?;
    viewer
        .wait_for(
            |event| {
                if let BotEvent::Chat { text, .. } = event
                    && text.contains("<Speaker>")
                {
                    assert_eq!(text, "<Speaker> ***");
                    return true;
                }
                false
            },
            WAIT,
        )
        .await?;
    sender.chat("over quota").await?;
    sender
        .wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("too quickly")),
            WAIT,
        )
        .await?;
    let (network, history) = server.chat_history().ok_or("no standalone chat history")?;
    let records = history.records(network, 10, Timestamp::now())?;
    assert_eq!(records.len(), 3);
    assert_eq!(records[0].delivered, 0);
    assert!(
        records[0]
            .outcomes
            .contains(&Outcome::Rejected(Rejection::Limited(LimitReason::Player)))
    );
    assert_eq!(records[1].delivered, 2);
    assert!(records[1].outcomes.contains(&Outcome::Transformed));
    assert_eq!(records[2].delivered, 0);
    assert!(
        records[2]
            .outcomes
            .contains(&Outcome::Rejected(Rejection::Filtered(
                "Message refused.".into()
            )))
    );
    sender.disconnect().await?;
    viewer.disconnect().await?;
    server.shutdown().await?;
    Ok(())
}

// Many accounts ask for filtered text. On a server that delivers chat itself
// only its own rules mask words, and they do so for everybody alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standalone_chat_reads_the_same_for_a_client_that_asks_for_filtered_text() -> Result {
    use atoll_pumpkin::ChatConfig;
    use atoll_types::{
        Timestamp,
        chat::{
            Outcome,
            filter::{Action, Matcher, Rule},
        },
    };

    let data = tempfile::tempdir()?;
    let server = Engine::start(EngineConfig {
        data_dir: data.path().to_owned(),
        port: 0,
        online_mode: false,
        chat: Some(ChatConfig {
            rules: vec![Rule {
                matcher: Matcher::Pattern("spoiler".into()),
                action: Action::Mask,
            }],
            ..Default::default()
        }),
        ..Default::default()
    })
    .await?;
    let options = BotOptions {
        text_filtering: true,
        ..BotOptions::named("Asking")
    };
    let mut asking = Bot::connect_embedded(&server, options).await?;
    let mut plain = Bot::connect_embedded(&server, BotOptions::named("Plain")).await?;
    // Never counted as a recipient below.
    let mut unseen = Vec::new();
    for (name, chat_mode) in [
        ("NoChat", ChatMode::Hidden),
        ("CommandsOnly", ChatMode::Commands),
    ] {
        let options = BotOptions {
            chat_mode,
            ..BotOptions::named(name)
        };
        unseen.push(Bot::connect_embedded(&server, options).await?);
    }
    wait_for_roster(&server, |players| players.len() == 4).await?;

    asking.chat("hello from one").await?;
    both_read(&mut asking, &mut plain, "<Asking> hello from one").await?;
    plain.chat("hello from two").await?;
    both_read(&mut asking, &mut plain, "<Plain> hello from two").await?;
    asking.command("/me waves").await?;
    both_read(&mut asking, &mut plain, "* Asking waves").await?;
    plain.chat("a spoiler").await?;
    both_read(&mut asking, &mut plain, "<Plain> ***").await?;

    let (network, history) = server.chat_history().ok_or("no standalone chat history")?;
    let records = history.records(network, 10, Timestamp::now())?;
    assert_eq!(records.len(), 4);
    assert!(records.iter().all(|record| record.delivered == 2));
    // Newest first: only the rule changed a message.
    let changed = records
        .iter()
        .map(|record| record.outcomes.contains(&Outcome::Transformed));
    assert!(changed.eq([true, false, false, false]));
    for bot in unseen {
        bot.disconnect().await?;
    }
    asking.disconnect().await?;
    plain.disconnect().await?;
    server.shutdown().await?;
    Ok(())
}

// The next chat line of each bot is exactly this one.
async fn both_read(one: &mut Bot, two: &mut Bot, expected: &str) -> Result {
    for bot in [one, two] {
        let event = bot
            .wait_for(|event| matches!(event, BotEvent::Chat { .. }), WAIT)
            .await?;
        assert!(
            matches!(&event, BotEvent::Chat { text, .. } if text == expected),
            "{expected}: {event:?}"
        );
    }
    Ok(())
}

// `/me`, `/say`, `/teammsg` and a programmatic send in a player's name pass
// the same pipeline as public chat: one filter, one quota, one history.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standalone_chat_commands_and_programmatic_sends_share_the_pipeline() -> Result {
    use atoll_pumpkin::ChatConfig;
    use atoll_types::{
        Timestamp,
        chat::{
            Outcome, Rejection,
            filter::{Action, Matcher, Rule},
            limits::{Bucket, LimitReason, RateLimits},
        },
    };

    let data = tempfile::tempdir()?;
    // Speaker is an operator, so `/say` and `/team` are permitted.
    let speaker =
        uuid::Builder::from_md5_bytes(md5::compute("OfflinePlayer:Speaker").0).into_uuid();
    std::fs::create_dir_all(data.path().join("data"))?;
    std::fs::write(
        data.path().join("data/ops.json"),
        format!(r#"[{{"uuid":"{speaker}","name":"Speaker","level":4}}]"#),
    )?;
    let server = Engine::start(EngineConfig {
        data_dir: data.path().to_owned(),
        port: 0,
        online_mode: false,
        chat: Some(ChatConfig {
            rules: vec![Rule {
                matcher: Matcher::Pattern("forbidden".into()),
                action: Action::Reject {
                    reason: "Message refused.".into(),
                },
            }],
            // Six attempts in total, whatever produced them.
            limits: RateLimits {
                player: Bucket {
                    burst: 6,
                    refill_ms: 60_000,
                },
                ..Default::default()
            },
            ..Default::default()
        }),
        ..Default::default()
    })
    .await?;
    let mut sender = Bot::connect_embedded(&server, BotOptions::named("Speaker")).await?;
    let mut viewer = Bot::connect_embedded(&server, BotOptions::named("Viewer")).await?;
    assert_eq!(sender.uuid(), speaker);
    let heard = async |bot: &mut Bot, expected: &str| -> Result {
        bot.wait_for(
            |event| {
                if let BotEvent::Chat { text, .. } | BotEvent::SystemMessage(text) = event {
                    assert!(!text.contains("forbidden"), "{text}");
                    return text == expected;
                }
                false
            },
            WAIT,
        )
        .await
        .map_err(|e| format!("{expected}: {e}"))?;
        Ok(())
    };
    let notice = async |bot: &mut Bot, expected: &str| -> Result {
        bot.wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text == expected),
            WAIT,
        )
        .await
        .map_err(|e| format!("{expected}: {e}"))?;
        Ok(())
    };

    sender.command("/me waves").await?;
    heard(&mut viewer, "* Speaker waves").await?;
    sender.command("/me forbidden dance").await?;
    notice(&mut sender, "Message refused.").await?;
    sender.command("/say hello all").await?;
    heard(&mut viewer, "[Speaker] hello all").await?;
    sender.command("/team add red").await?;
    notice(&mut sender, "Created team red").await?;
    sender.command("/team join red Speaker").await?;
    notice(&mut sender, "Added Speaker to team red").await?;
    sender.command("/team join red Viewer").await?;
    notice(&mut sender, "Added Viewer to team red").await?;
    sender.command("/teammsg team words").await?;
    // Read the sender's own copy too, so its event queue keeps draining.
    heard(&mut sender, "[red] <Speaker> team words").await?;
    heard(&mut viewer, "[red] <Speaker> team words").await?;
    let record = server.chat_as(speaker, "from a game")?;
    assert_eq!(record.delivered, 2);
    heard(&mut viewer, "<Speaker> from a game").await?;
    sender.chat("plain chat").await?;
    heard(&mut viewer, "<Speaker> plain chat").await?;
    // The seventh attempt exceeds the shared quota.
    sender.command("/me one too many").await?;
    notice(&mut sender, "You are sending messages too quickly.").await?;

    // Newest first: every producer left a record in the one history.
    let (network, history) = server.chat_history().ok_or("no standalone chat history")?;
    let records = history.records(network, 10, Timestamp::now())?;
    assert_eq!(records.len(), 7);
    assert!(
        records[0]
            .outcomes
            .contains(&Outcome::Rejected(Rejection::Limited(LimitReason::Player)))
    );
    for record in &records[1..6] {
        if record.delivered == 0 {
            assert!(
                record
                    .outcomes
                    .contains(&Outcome::Rejected(Rejection::Filtered(
                        "Message refused.".into()
                    )))
            );
        }
    }
    assert_eq!(records[1..].iter().filter(|r| r.delivered == 2).count(), 5);
    assert_eq!(records[6].delivered, 2);
    sender.disconnect().await?;
    viewer.disconnect().await?;
    server.shutdown().await?;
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
