//! Who can join, seen by real clients: who gets in, what a refused person
//! reads, what the server list says and how somebody is sent home.

use atoll_wire::{Status as Listing, decode_status_response, status_handshake, status_request};

use super::*;

const PRIVATE: &str = "This network is private. Ask its owner for an invitation.";
const CLOSED: &str = "This network is closed right now.";

async fn set(control: &Control, input: Value) -> Result {
    confirmed(
        &control.registry,
        &control.staff,
        "network.access.set",
        input,
    )
    .await?;
    Ok(())
}

async fn invite(control: &Control, names: &[&str]) -> Result {
    let input = json!({ "names": names });
    confirmed(
        &control.registry,
        &control.staff,
        "network.guest.add",
        input,
    )
    .await?;
    Ok(())
}

async fn listed(edge: &Gateway) -> Result<Listing> {
    let mut socket = TcpStream::connect(edge.addr).await?;
    let hello = status_handshake("localhost", edge.addr.port())?;
    write_frame(&mut socket, hello, None).await?;
    write_frame(&mut socket, status_request()?, None).await?;
    Ok(decode_status_response(
        &timeout(WAIT, read_frame(&mut socket, None)).await??,
    )?)
}

/// The proxy hears of a new setting with the next page of its feed.
async fn shows(edge: &Gateway, motd: &str) -> Result {
    timeout(WAIT, async {
        loop {
            if listed(edge).await?.motd == motd {
                return Ok(());
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?
}

/// Link the owner of the network to this character, as a person does it.
async fn join_team(control: &Control, bot: &mut Bot) -> Result {
    let (_, code) = confirmed(&control.registry, &control.staff, "observe.link", json!({})).await?;
    let command = code["command"].as_str().ok_or("missing link command")?;
    bot.command(command).await?;
    said(bot, "/link confirm").await?;
    bot.command("/link confirm").await?;
    said(bot, "now linked").await
}

async fn said(bot: &mut Bot, part: &str) -> Result {
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains(part)),
        WAIT,
    )
    .await?;
    Ok(())
}

async fn leave(edge: &Gateway, server: &RunningEngine, bot: Bot) -> Result {
    let id = bot.uuid();
    bot.disconnect().await?;
    timeout(WAIT, async {
        while edge.switches.identity(id).is_some()
            || server.online_players().iter().any(|p| p.uuid == id)
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

async fn refused(edges: [&Gateway; 2], name: &str, text: &str) -> Result {
    for edge in edges {
        edge.rejected(name, text).await;
        edge.transfer_rejected(name, text).await?;
    }
    Ok(())
}

async fn admitted(edges: [&Gateway; 2], server: &RunningEngine, name: &str) -> Result {
    for edge in edges {
        let bot = edge.connect(name).await?;
        leave(edge, server, bot).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_setting_lets_in_its_own_people_on_every_proxy_and_a_ban_is_stronger() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let server = forwarded_engine(&dir.path().join("server"), &key, trusted).await?;
    let (control, [a, b]) = Control::start::<2>(dir.path()).await?;
    let routes = vec![route("lobby", &server)];
    let first = Gateway::start(a, &key, routes.clone()).await?;
    let second = Gateway::start(b, &key, routes).await?;
    let edges = [&first, &second];

    // Everybody is here once, so that a ban has somebody to name.
    let mut people = BTreeMap::new();
    for name in ["Boss", "Friend", "BadFriend"] {
        let mut bot = first.connect(name).await?;
        let (reference, _) = first.switches.identity(bot.uuid()).ok_or("no identity")?;
        if name == "Boss" {
            join_team(&control, &mut bot).await?;
        }
        people.insert(name, reference);
        leave(&first, &server, bot).await?;
    }
    invite(&control, &["friend", "BadFriend", "Newcomer"]).await?;
    let ban = decision(
        people["BadFriend"],
        0,
        SanctionKind::Ban,
        "Access suspended",
    );
    control.issue(ban).await?;
    first.synced(1).await?;
    second.synced(1).await?;

    refused(edges, "BadFriend", "Access suspended").await?;
    admitted(edges, &server, "Stranger").await?;
    for (setting, invited, sentence) in [
        ("invited", true, PRIVATE.to_owned()),
        ("team", false, format!("{CLOSED}\nWe build.")),
    ] {
        let mut input = json!({ "access": setting });
        if setting == "team" {
            input["message"] = "We build.".into();
        }
        set(&control, input).await?;
        admitted(edges, &server, "Boss").await?;
        refused(edges, "Stranger", &sentence).await?;
        refused(edges, "Never_here", &sentence).await?;
        refused(edges, "BadFriend", "Access suspended").await?;
        if invited {
            admitted(edges, &server, "Friend").await?;
            admitted(edges, &server, "Newcomer").await?;
        } else {
            refused(edges, "Friend", &sentence).await?;
        }
    }

    // The team can be banned like everybody else.
    let ban = decision(people["Boss"], 0, SanctionKind::Ban, "Not even you");
    control.issue(ban).await?;
    first.synced(2).await?;
    second.synced(2).await?;
    refused(edges, "Boss", "Not even you").await?;

    first.stop().await;
    second.stop().await;
    control.stop().await?;
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_network_says_so_sends_people_home_and_opens_by_itself() -> Result {
    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [config]) = Control::start::<1>(dir.path()).await?;
        let edge = Gateway::start(config, &key, vec![route("lobby", server)]).await?;
        let mut guest = edge.connect("Guest").await?;
        let mut visitor = edge.connect("Visitor").await?;
        invite(&control, &["Guest", "Friend"]).await?;
        shows(&edge, "Test lobby").await?;

        // A change alone ends nobody's visit.
        set(&control, json!({"access": "invited"})).await?;
        edge.rejected("Other", PRIVATE).await;
        chat_echo(&mut visitor, "still here").await?;
        assert_eq!(listed(&edge).await?.motd, "Test lobby");
        set(&control, json!({"access": "invited", "send_home": true})).await?;
        disconnected(&mut visitor, PRIVATE).await?;
        edge.departed(&visitor, server).await?;
        edge.rejected("Visitor", PRIVATE).await;
        chat_echo(&mut guest, "invited people stay").await?;

        // Whoever is taken off the list plays on, also in another game.
        // Only the way back in is closed.
        for name in ["guest", "friend"] {
            confirmed(
                &control.registry,
                &control.staff,
                "network.guest.remove",
                json!({ "name": name }),
            )
            .await?;
        }
        edge.rejected("Friend", PRIVATE).await;
        guest.command("/play").await?;
        said(&mut guest, "No game is open right now.").await?;
        leave(&edge, server, guest).await?;
        edge.rejected("Guest", PRIVATE).await;
        invite(&control, &["Guest"]).await?;

        set(&control, json!({"access": "team"})).await?;
        shows(&edge, "Test lobby\nClosed right now").await?;
        edge.rejected("Guest", CLOSED).await;
        let at = Timestamp::now()
            .checked_add(Duration::from_secs(3))
            .ok_or("no time")?;
        set(&control, json!({"access": "team", "reopens_at": at})).await?;
        let soon = format!("{CLOSED} It opens again in 1 minute.");
        edge.rejected("Guest", &soon).await;
        // Nobody opens it by hand, and it lets in whom it let in before.
        shows(&edge, "Test lobby").await?;
        assert!(Timestamp::now() >= at);
        edge.rejected("Visitor", PRIVATE).await;
        let again = edge.connect("Guest").await?;
        again.disconnect().await?;

        // Without the control plane nobody new gets in, invited or not.
        control.partition.store(true, SeqCst);
        edge.rejected("Guest", "Unable to verify access").await;
        control.partition.store(false, SeqCst);
        edge.stop().await;
        control.stop().await
    })
    .await
}
