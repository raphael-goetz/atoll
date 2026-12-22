//! A canary followed by a two-replica batch, on live Java connections.
use std::collections::BTreeSet;

use atoll_control::admission::Authority;
use atoll_routing::RouteRequest;

use super::*;

fn check_seats(authority: &Authority, edge: &Edge, expected: [&str; 3]) -> Result {
    let inspection = authority.inspect()?;
    assert_eq!((inspection.occupied, inspection.held), (3, 0));
    let claims = edge.switches.occupied();
    assert_eq!(claims.len(), 3);
    let destinations: BTreeSet<_> = claims.iter().map(|c| c.target.replica.as_str()).collect();
    assert_eq!(destinations, BTreeSet::from(expected));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rollout_moves_three_connected_bots_without_losing_seats() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let mut engines = Vec::new();
    let mut backends = Vec::new();
    for replica in ["a", "b", "c", "d", "e", "f"] {
        let engine =
            forwarded_engine(&dir.path().join(replica), &key, Ipv4Addr::LOCALHOST.into()).await?;
        backends.push(Backend {
            routing_group: "hub".into(),
            ..Backend::ready(replica, 1, engine.local_addr(), 1)
        });
        engines.push(engine);
    }
    let (mut publisher, directory) =
        DirectoryPublisher::new(Snapshot::new(1, backends[..3].to_vec())?);
    let config = offline();
    let listener = TcpListener::bind(config.listen).await?;
    let authority = Authority::standalone();
    let visitors = [("First", "a"), ("Second", "b"), ("Third", "c")];
    let proxy = Proxy::new(
        config,
        key,
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(authority.clone())
    .with_routing_context(move |player| RouteRequest {
        instance: visitors
            .iter()
            .find(|(name, _)| Profile::offline(name).id == player)
            .map(|(_, replica)| (*replica).into()),
        ..Default::default()
    });
    let edge = launch(listener, proxy)?;
    let mut bots = Vec::new();
    for (name, _) in visitors {
        let mut bot = Bot::connect(edge.addr, BotOptions::named(name)).await?;
        chat_echo(&mut bot, "before rollout").await?;
        bots.push(bot);
    }
    check_seats(&authority, &edge, ["a", "b", "c"])?;

    // Only the directory changes. No explicit switch requests or backend
    // disconnects can prompt fallback. Each replacement has a single seat.
    backends[0].draining = true;
    publisher.replace(Snapshot::new(2, backends[..4].to_vec())?)?;
    switched(&mut bots[0], &engines[3]).await?;
    chat_echo(&mut bots[0], "canary").await?;
    check_seats(&authority, &edge, ["d", "b", "c"])?;

    backends[1].draining = true;
    backends[2].draining = true;
    publisher.replace(Snapshot::new(3, backends)?)?;
    for bot in &mut bots[1..] {
        bot.wait_for(|event| matches!(event, BotEvent::Reconfigured { .. }), WAIT)
            .await?;
    }
    for bot in &mut bots {
        chat_echo(bot, "after rollout").await?;
    }
    check_seats(&authority, &edge, ["d", "e", "f"])?;
    for bot in bots {
        bot.disconnect().await?;
    }
    for engine in engines {
        engine.shutdown().await?;
    }
    Ok(())
}
