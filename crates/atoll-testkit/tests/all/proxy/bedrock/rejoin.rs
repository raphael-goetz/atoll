//! An ordinary build has just one set of registries. Two small managed peers
//! stand in for servers built on either side of a numbering change.

use atoll_control::handoff;
use atoll_wire::bedrock::{
    link::{Header, Link, TABLES, Tables},
    world,
};
use tokio::net::TcpStream;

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

    async fn offer(&self, secret: &str) -> Result<(Link<TcpStream>, Header, handoff::Pending)> {
        let (mut socket, _) = self.listener.accept().await?;
        let seat = handoff::accept(&mut socket, secret.as_bytes(), (self.id, 1)).await?;
        let (mut link, header) = Link::accept(socket, secret.as_bytes()).await?;
        assert!(header.matches(
            seat.claim().member.player,
            seat.claim().member.epoch,
            seat.claim().expires_at,
            seat.spectator()
        ));
        link.send_tables(self.tables).await?;
        Ok((link, header, seat))
    }

    async fn spawn(&self, secret: &str) -> Result<Link<TcpStream>> {
        let (mut link, header, seat) = self.offer(secret).await?;
        assert_eq!(header.dimension, None);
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
async fn changed_tables_send_the_player_back_to_the_same_proxy_and_on_to_the_game() -> Result {
    let root = tempfile::tempdir()?;
    let key = secret()?;
    let lobby = World::new(true, TABLES).await?;
    let game = World::new(false, Tables::new([1; 32], [2; 32])).await?;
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
    timeout(WAIT * 3, async {
        let options = bedrock::BotOptions::named("Visitor");
        let (first, original) = tokio::join!(
            bedrock::Bot::connect(address, options.clone()),
            lobby.spawn(&key)
        );
        let mut first = first?;
        let original = original?;
        until(|| edge.switches.occupied().len() == 1).await?;
        let player = edge.switches.occupied()[0].member.player;
        let old_entity = first.entity_id();
        let pin = first.server_key();
        publish.replace(Snapshot::new(
            2,
            vec![lobby.backend.clone(), game.backend.clone()],
        )?)?;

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
            first.disconnect().await?;
            drop(original);
            until(|| {
                seats
                    .inspect()
                    .is_ok_and(|s| s.held == 0 && s.occupied == 0)
            })
            .await?;
            let (second, admitted) = tokio::join!(
                bedrock::Bot::connect(
                    address,
                    bedrock::BotOptions {
                        server_key: Some(pin),
                        ..options
                    }
                ),
                game.spawn(&key),
            );
            Result::<_>::Ok((second?, admitted?))
        };
        let (moved, joined) = tokio::join!(
            edge.switches.switch(player.0, &game.backend.replica),
            transfer
        );
        let (second, mut link) = joined?;
        moved?;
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
        until(|| {
            seats
                .inspect()
                .is_ok_and(|s| s.held == 0 && s.occupied == 0)
        })
        .await?;
        Result::Ok(())
    })
    .await?
}
