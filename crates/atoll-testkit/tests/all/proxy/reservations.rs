//! Real Java sessions crossing a partition and two edge replacements.

use std::{
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use atoll_control::admission::Authority;
use atoll_proxy::{Backend, Proxy, StaticDirectory, SwitchError};
use atoll_routing::seats::{Limits, SeatError};
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions};
use atoll_types::Timestamp;
use atoll_wire::ping;
use tokio::{
    net::TcpListener,
    time::{sleep, timeout},
};

use super::{
    Edge, Result, Sessions, WAIT, chat_echo, forwarded, forwarded_engine, launch, offline, secret,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authority_loss_preserves_play_and_fences_moves_and_logins_until_reconciled() -> Result {
    forwarded(async |server, key| {
        let mut config = offline();
        // The advertised maximum is independent of the two-seat lobby.
        config.max_players = 1;
        let listener = TcpListener::bind(config.listen).await?;
        let other = TcpListener::bind(config.listen).await?;
        let directory = StaticDirectory::new(vec![
            Backend::ready("lobby", 1, server.local_addr(), 2),
            Backend {
                lobby: false,
                ..Backend::ready("game", 1, other.local_addr()?, 1)
            },
        ])?;
        let authority = Authority::standalone();
        let proxy = Proxy::new(
            config,
            key,
            Arc::new(directory),
            Arc::new(Sessions::default()),
        )
        .await?
        .with_authority(authority.clone());
        let edge = launch(listener, proxy)?;
        let mut bot = Bot::connect(edge.addr, BotOptions::named("Staying")).await?;
        chat_echo(&mut bot, "before partition").await?;
        assert_eq!(edge.switches.occupied().len(), 1);
        authority.suspend()?;
        assert_eq!(authority.resume(&[]), Err(SeatError::Stale));
        tokio::select! {
            connected = other.accept() => {
                connected?;
                return Err("attempted a backend login without the authority".into());
            }
            result = edge.switches.switch(bot.uuid(), "game") => {
                assert_eq!(result, Err(SwitchError::Unavailable));
            }
        }
        let arrival = Bot::connect(edge.addr, BotOptions::named("Joining")).await;
        assert!(matches!(arrival, Err(BotError::Disconnected(_))));
        chat_echo(&mut bot, "during partition").await?;
        let inventory = edge.switches.occupied();
        assert_eq!(inventory.len(), 1);
        assert_eq!(authority.inspect()?.held, 0);
        authority.resume(&inventory)?;
        let mut newcomer = Bot::connect(edge.addr, BotOptions::named("Joining")).await?;
        chat_echo(&mut newcomer, "after reconciliation").await?;
        assert_eq!(authority.inspect()?.occupied, 2);
        let status = ping(edge.addr).await?;
        assert_eq!(status.max_players, 1);
        assert_eq!(status.online_players, 2);
        newcomer.disconnect().await?;
        bot.disconnect().await?;
        Ok(())
    })
    .await
}

/// The server goes away while the authority takes no new seats. The player waits
/// for both instead of losing the connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_without_a_server_waits_until_the_authority_answers_again() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let server = forwarded_engine(dir.path(), &key, Ipv4Addr::LOCALHOST.into()).await?;
    let directory = StaticDirectory::new(vec![Backend::ready("lobby", 1, server.local_addr(), 2)])?;
    let authority = Authority::standalone();
    let config = offline();
    let listener = TcpListener::bind(config.listen).await?;
    let proxy = Proxy::new(
        config,
        key,
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(authority.clone());
    let edge = launch(listener, proxy)?;
    let options = BotOptions {
        locale: "de_de".into(),
        ..BotOptions::named("Staying")
    };
    let mut bot = Bot::connect(edge.addr, options).await?;
    chat_echo(&mut bot, "ready to play").await?;

    authority.suspend()?;
    timeout(Duration::from_secs(10), server.shutdown()).await??;
    bot.wait_for(|event| matches!(event, BotEvent::Reconfigured { .. }), WAIT)
        .await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Du bleibst verbunden")),
        WAIT,
    )
    .await?;
    // Several attempts to take a place in the queue fail in the meantime.
    sleep(Duration::from_millis(2500)).await;
    timeout(WAIT, async {
        // The place on the lost server is given back first.
        while authority.resume(&edge.switches.occupied()).is_err() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Warte auf eine Lobby")),
        WAIT,
    )
    .await?;
    bot.disconnect().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn killing_an_edge_preserves_the_named_lobby_only_within_the_grant_window() -> Result {
    forwarded(async |default, key| {
        let dir = tempfile::tempdir()?;
        let original = forwarded_engine(dir.path(), &key, Ipv4Addr::LOCALHOST.into()).await?;
        let offset = Arc::new(AtomicU64::default());
        let clock = offset.clone();
        let authority = Authority::local(Limits::default(), move || {
            Timestamp::now()
                .checked_add(Duration::from_secs(clock.load(Ordering::SeqCst)))
                .unwrap()
        });
        let connect = async |pin: bool| -> Result<(Edge, Bot)> {
            // Without a grant or an explicit pin, routing prefers "a".
            let directory = StaticDirectory::new(vec![
                Backend::ready("a", 1, default.local_addr(), 1),
                Backend::ready("b", 1, original.local_addr(), 1),
            ])?;
            let config = offline();
            let listener = TcpListener::bind(config.listen).await?;
            let proxy = Proxy::new(
                config,
                key.clone(),
                Arc::new(directory),
                Arc::new(Sessions::default()),
            )
            .await?
            .with_authority(authority.clone())
            .with_routing_context(move |_| atoll_routing::RouteRequest {
                instance: pin.then(|| "b".into()),
                ..Default::default()
            });
            let edge = launch(listener, proxy)?;
            let mut bot = Bot::connect(edge.addr, BotOptions::named("Returning")).await?;
            chat_echo(&mut bot, "ready to play").await?;
            Ok((edge, bot))
        };
        for pin in [true, false] {
            let (edge, bot) = connect(pin).await?;
            assert!(matches!(&*original.online_players(), [p] if p.uuid == bot.uuid()));
            assert!(default.online_players().is_empty());
            drop(edge);
            timeout(WAIT, async {
                while authority.inspect()?.grants != 1 || !original.online_players().is_empty() {
                    sleep(Duration::from_millis(10)).await;
                }
                Result::<_>::Ok(())
            })
            .await??;
            drop(bot);
        }
        offset.store(
            u64::from(Limits::default().reconnect_seconds),
            Ordering::SeqCst,
        );
        let (_edge, bot) = connect(false).await?;
        assert!(matches!(&*default.online_players(), [p] if p.uuid == bot.uuid()));
        assert!(original.online_players().is_empty());
        assert_eq!(authority.inspect()?.grants, 0);
        bot.disconnect().await?;
        original.shutdown().await?;
        Ok(())
    })
    .await
}
