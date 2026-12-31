//! An ordinary build has just one set of registries. Two small managed peers
//! stand in for servers built on either side of a numbering change.

use atoll_control::handoff;
use atoll_routing::seats::Limits;
use atoll_types::GroupId;
use atoll_wire::bedrock::{
    link::{Header, Link, TABLES, Tables},
    world,
};
use tokio::{io::AsyncWriteExt, net::TcpStream};

use super::*;

struct World {
    backend: Backend,
    listener: TcpListener,
    id: InstanceId,
    tables: Tables,
}

impl World {
    async fn new(lobby: bool, tables: Tables) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let id = InstanceId::generate();
        let backend = Backend {
            group: Some(GroupId::generate()),
            instance: Some(id),
            includes_local: true,
            lobby,
            ..Backend::ready(&id.to_string(), 1, listener.local_addr()?, 4)
        };
        Ok(Self {
            backend,
            listener,
            id,
            tables,
        })
    }

    async fn accept(&self, secret: &str) -> Result<(Link<TcpStream>, Header, handoff::Pending)> {
        let (mut socket, _) = self.listener.accept().await?;
        let seat = handoff::accept(&mut socket, secret.as_bytes(), (self.id, 1)).await?;
        let (link, header) = Link::accept(socket, secret.as_bytes()).await?;
        assert!(header.matches(
            seat.claim().member.player,
            seat.claim().member.epoch,
            seat.claim().expires_at,
            seat.spectator()
        ));
        Ok((link, header, seat))
    }

    async fn offer(&self, secret: &str) -> Result<(Link<TcpStream>, Header, handoff::Pending)> {
        let (mut link, header, seat) = self.accept(secret).await?;
        link.send_tables(self.tables).await?;
        Ok((link, header, seat))
    }

    async fn spawn(&self, secret: &str) -> Result<Link<TcpStream>> {
        self.spawn_from(secret, None).await
    }

    async fn spawn_from(&self, secret: &str, dimension: Option<i32>) -> Result<Link<TcpStream>> {
        let (mut link, header, seat) = self.offer(secret).await?;
        assert_eq!(header.dimension, dimension);
        let entity = header.entity as u64;
        for packet in world::limbo(entity)? {
            link.send(&packet).await?;
        }
        assert!(world::radius(&link.receive().await?).is_some());
        for packet in world::limbo_chunks()? {
            link.send(&packet).await?;
        }
        assert!(world::initialized(&link.receive().await?, entity));
        seat.loaded().await?;
        Ok(link)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_is_suggested_only_until_the_waiting_player_arrives() -> Result {
    let root = tempfile::tempdir()?;
    let key = secret()?;
    let lobby = World::new(true, TABLES).await?;
    let (mut publish, directory) = DirectoryPublisher::new(Snapshot::new(1, Vec::new())?);
    let seats = Authority::standalone();
    let proxy = Proxy::new(
        offline(),
        key.clone(),
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(seats.clone());
    let (edge, address) = listen(proxy, root.path()).await?;
    let bot = bedrock::Bot::connect(address, bedrock::BotOptions::named("Waiting")).await?;
    bot.wait_until(|s| s.commands.contains_key("cancel"), WAIT)
        .await?;
    assert_eq!(seats.inspect_queues()?.queued, 1);
    publish.replace(Snapshot::new(2, vec![lobby.backend.clone()])?)?;
    let _link = timeout(WAIT, lobby.spawn_from(&key, Some(0))).await??;
    until(|| edge.switches.occupied().len() == 1).await?;
    bot.wait_until(|s| !s.commands.contains_key("cancel"), WAIT)
        .await?;
    until(|| seats.inspect_queues().is_ok_and(|q| q.tickets.is_empty())).await?;
    bot.disconnect().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_before_tables_or_spawn_never_tries_another_lobby() -> Result {
    use atoll_wire::bedrock::login;

    let packets = login::decode(&login::disconnect("Private game diagnostic", true)?)?;
    assert_eq!(packets.len(), 1);
    for after_tables in [false, true] {
        let root = tempfile::tempdir()?;
        let key = secret()?;
        let lobby = World::new(true, TABLES).await?;
        let spare = World::new(true, TABLES).await?;
        let (mut publish, directory) =
            DirectoryPublisher::new(Snapshot::new(1, vec![lobby.backend.clone()])?);
        let seats = Authority::standalone();
        let proxy = Proxy::new(
            offline(),
            key.clone(),
            Arc::new(directory),
            Arc::new(Sessions::default()),
        )
        .await?
        .with_authority(seats.clone());
        let (edge, address) = listen(proxy, root.path()).await?;
        let join = bedrock::Bot::connect(address, bedrock::BotOptions::named("Visitor"));
        tokio::pin!(join);
        let (mut link, _, _seat) = tokio::select! {
            arrival = timeout(WAIT, lobby.accept(&key)) => arrival??,
            _ = &mut join => return Err("client finished before game admission".into()),
        };
        publish.replace(Snapshot::new(
            2,
            vec![lobby.backend.clone(), spare.backend.clone()],
        )?)?;
        if after_tables {
            link.send_tables(TABLES).await?;
        }
        link.send(&packets[0]).await?;
        tokio::select! {
            biased;
            _ = spare.listener.accept() => return Err("a login refusal started a fallback".into()),
            answer = timeout(WAIT, &mut join) => {
                assert!(matches!(answer?, Err(bedrock::Error::Disconnected(reason))
                    if reason == "The game server refused your connection."));
            }
        }
        until(|| {
            edge.switches.occupied().is_empty()
                && seats.inspect().is_ok_and(|s| s.reservations.is_empty())
                && seats.inspect_queues().is_ok_and(|q| q.tickets.is_empty())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_game_kick_ends_the_visit_without_visiting_another_lobby() -> Result {
    use atoll_wire::bedrock::login;

    let root = tempfile::tempdir()?;
    let key = secret()?;
    let lobby = World::new(true, TABLES).await?;
    let spare = World::new(true, TABLES).await?;
    let (mut publish, directory) =
        DirectoryPublisher::new(Snapshot::new(1, vec![lobby.backend.clone()])?);
    let seats = Authority::standalone();
    let proxy = Proxy::new(
        offline(),
        key.clone(),
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(seats.clone());
    let (edge, address) = listen(proxy, root.path()).await?;
    let join = async {
        Result::<_>::Ok(
            bedrock::Bot::connect(address, bedrock::BotOptions::named("Visitor")).await?,
        )
    };
    let (mut bot, mut source) =
        timeout(WAIT, async { tokio::try_join!(join, lobby.spawn(&key)) }).await??;
    until(|| edge.switches.occupied().len() == 1).await?;
    publish.replace(Snapshot::new(
        2,
        vec![lobby.backend.clone(), spare.backend.clone()],
    )?)?;
    let kick = login::decode(&login::disconnect("Private game diagnostic", true)?)?;
    assert_eq!(kick.len(), 1);
    source.send(&kick[0]).await?;
    tokio::select! {
        biased;
        _ = spare.listener.accept() => return Err("a player kick started a fallback".into()),
        event = bot.wait_for(|event| matches!(event, bedrock::Event::Disconnected(_)), WAIT) => {
            assert_eq!(event?, bedrock::Event::Disconnected("The game server ended your session.".into()));
        }
    }
    until(|| {
        edge.switches.occupied().is_empty()
            && seats.inspect().is_ok_and(|s| s.reservations.is_empty())
            && seats.inspect_queues().is_ok_and(|q| q.tickets.is_empty())
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_private_frame_after_dimension_ack_returns_to_a_single_lobby_seat() -> Result {
    let root = tempfile::tempdir()?;
    let key = secret()?;
    let lobby = World::new(true, TABLES).await?;
    let game = World::new(false, TABLES).await?;
    let (mut publish, directory) =
        DirectoryPublisher::new(Snapshot::new(1, vec![lobby.backend.clone()])?);
    let seats = Authority::standalone();
    let proxy = Proxy::new(
        offline(),
        key.clone(),
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(seats.clone());
    let (edge, address) = listen(proxy, root.path()).await?;
    timeout(WAIT * 2, async {
        let join = async {
            Result::<_>::Ok(
                bedrock::Bot::connect(address, bedrock::BotOptions::named("Visitor")).await?,
            )
        };
        let (bot, _original) = tokio::try_join!(join, lobby.spawn(&key))?;
        until(|| edge.switches.occupied().len() == 1).await?;
        let player = edge.switches.occupied()[0].member.player;
        publish.replace(Snapshot::new(
            2,
            vec![lobby.backend.clone(), game.backend.clone()],
        )?)?;
        let switch = async {
            assert_eq!(
                edge.switches.switch(player.0, &game.backend.replica).await,
                Err(SwitchError::Unavailable)
            );
            Result::Ok(())
        };
        let stall = async {
            let (mut socket, _) = game.listener.accept().await?;
            let _seat = handoff::accept(&mut socket, key.as_bytes(), (game.id, 1)).await?;
            {
                let (mut link, header) = Link::accept(&mut socket, key.as_bytes()).await?;
                link.send_tables(TABLES).await?;
                assert_eq!(header.player, player);
                assert_eq!(header.dimension, Some(0));
                for packet in world::limbo(header.entity as u64)? {
                    link.send(&packet).await?;
                }
                // The proxy requests chunks only after both dimension replies.
                assert!(world::radius(&link.receive().await?).is_some());
            }
            socket.write_all(&[0, 0]).await?;
            // Keep the socket and proof open, with half the length missing.
            let mut back = lobby.spawn_from(&key, Some(0)).await?;
            back.send(&world::message("Welcome back")?).await?;
            Result::<_>::Ok(back)
        };
        let ((), _back) = tokio::try_join!(switch, stall)?;
        bot.wait_until(|s| s.chat.iter().any(|text| text == "Welcome back"), WAIT)
            .await?;
        until(|| {
            let claims = edge.switches.occupied();
            claims.len() == 1
                && claims[0].member.player == player
                && claims[0].target.replica == lobby.backend.replica
                && seats
                    .inspect()
                    .is_ok_and(|s| s.held == 0 && s.occupied == 1)
                && seats.inspect_queues().is_ok_and(|q| q.tickets.is_empty())
        })
        .await?;
        bot.disconnect().await?;
        Result::Ok(())
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_tables_send_the_player_back_to_the_same_proxy_and_on_to_the_game() -> Result {
    let root = tempfile::tempdir()?;
    let key = secret()?;
    let lobby = World::new(true, TABLES).await?;
    let game = World::new(false, Tables::new([1; 32], [2; 32])).await?;
    let (mut publish, directory) =
        DirectoryPublisher::new(Snapshot::new(1, vec![lobby.backend.clone()])?);
    let expire = Arc::new(AtomicBool::new(false));
    let clock = expire.clone();
    let limits = Limits::default();
    let grace = Duration::from_secs(u64::from(limits.reconnect_seconds) + 1);
    let seats = Authority::local(limits, move || {
        let now = Timestamp::now();
        if clock.load(Ordering::SeqCst) {
            now.checked_add(grace).unwrap()
        } else {
            now
        }
    });
    let mut settings = offline();
    settings.max_connections = 2; // One Bedrock slot and the Java reserve.
    let proxy = Proxy::new(
        settings,
        key.clone(),
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(seats.clone());
    let (edge, address) = listen(proxy, root.path()).await?;
    timeout(WAIT * 3, async {
        let options = bedrock::BotOptions::named("Visitor");
        let join =
            async { Result::<_>::Ok(bedrock::Bot::connect(address, options.clone()).await?) };
        let (mut first, original) = tokio::try_join!(join, lobby.spawn(&key))?;
        until(|| edge.switches.occupied().len() == 1).await?;
        let player = edge.switches.occupied()[0].member.player;
        let old_entity = first.entity_id();
        let pin = first.server_key();
        publish.replace(Snapshot::new(
            2,
            vec![lobby.backend.clone(), game.backend.clone()],
        )?)?;

        let start = Instant::now();
        let transfer = async {
            let (link, header, seat) = game.offer(&key).await?;
            assert_eq!(header.player, player);
            assert_eq!(header.entity, old_entity);
            assert_eq!(header.dimension, Some(0));
            assert!(header.tables == TABLES);
            drop((link, seat));
            let event = first
                .wait_for(
                    |event| matches!(event, bedrock::Event::Transfer { .. }),
                    WAIT,
                )
                .await?;
            assert_eq!(
                event,
                bedrock::Event::Transfer {
                    host: address.ip().to_string(),
                    port: address.port(),
                    reload_world: true,
                }
            );
            // Retail may start the replacement before closing its old peer.
            drop(original);
            until(|| {
                seats
                    .inspect()
                    .is_ok_and(|s| s.held == 0 && s.occupied == 0)
            })
            .await?;
            let reconnect = async {
                let bot = bedrock::Bot::connect(
                    address,
                    bedrock::BotOptions {
                        server_key: Some(pin),
                        ..options
                    },
                )
                .await?;
                eprintln!(
                    "Bedrock table reload to destination spawn took {:.1?}",
                    start.elapsed()
                );
                Result::<_>::Ok(bot)
            };
            let joined = tokio::try_join!(reconnect, game.spawn(&key))?;
            let _ = first.disconnect().await;
            Result::<_>::Ok(joined)
        };
        let switch = async {
            edge.switches
                .switch(player.0, &game.backend.replica)
                .await?;
            Result::Ok(())
        };
        let ((), (second, mut link)) = tokio::try_join!(switch, transfer)?;
        let occupied = edge.switches.occupied();
        assert_eq!(occupied.len(), 1);
        assert_eq!(occupied[0].member.player, player);
        assert_eq!(occupied[0].target.replica, game.backend.replica);
        link.send(&world::message("Welcome to the game")?).await?;
        second
            .wait_until(
                |s| s.chat.iter().any(|text| text == "Welcome to the game"),
                WAIT,
            )
            .await?;
        second.disconnect().await?;
        // A dropped play connection protects the final seat for reconnect.
        // Only the explicit transfer above retires the old seat immediately.
        until(|| {
            seats
                .inspect()
                .is_ok_and(|s| s.occupied == 0 && s.held == 1 && s.grants == 1)
        })
        .await?;
        assert_eq!(seats.inspect()?.reservations[0].target, occupied[0].target);
        expire.store(true, Ordering::SeqCst);
        assert!(seats.inspect()?.reservations.is_empty());
        Result::Ok(())
    })
    .await?
}
