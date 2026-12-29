//! Chat across two proxy listeners that share one session authority.

use atoll_moderation::cases::{self, Status};
use atoll_types::{
    chat::{Configuration, Outcome, Rejection},
    moderation::EVERY_CHANNEL,
};

use super::{
    chat::{heard, move_to, publish, silent},
    *,
};

async fn social(bot: &mut Bot, command: &str) -> Result {
    bot.command(command).await?;
    notice(bot, "Social request completed.").await
}

// The sender's proxy refuses the attempt with the restriction notice and
// records the sanction as the reason.
async fn refused(bot: &mut Bot, edge: &Gateway, place: &str) -> Result {
    notice(bot, &format!("You can’t write in {place}: Chat muted")).await?;
    let (sender, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;
    // Newest first.
    let records = edge.chat.as_ref().ok_or("missing chat")?.records();
    let last = records
        .iter()
        .find(|r| r.sender == sender)
        .ok_or("missing record")?;
    assert!(
        last.outcomes
            .contains(&Outcome::Rejected(Rejection::Restricted)),
        "{:?}",
        last.outcomes
    );
    assert!(!last.outcomes.contains(&Outcome::Relayed));
    Ok(())
}

async fn relay_ready(edges: &[&Gateway], peers: usize, revision: u64) -> Result {
    timeout(WAIT, async {
        while !edges.iter().all(|edge| {
            edge.chat
                .as_ref()
                .is_some_and(|c| c.relay_peers() == peers && c.revision() == Some(revision))
        }) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

async fn shared_gateway(config: EdgeConfig, key: &str) -> Result<Gateway> {
    Gateway::build(
        config,
        key,
        vec![],
        None,
        true,
        None,
        Some(Configuration::default()),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_crosses_proxies_with_restrictions_at_the_origin_and_audience_at_the_recipient()
-> Result {
    use atoll_proxy::{DirectoryPublisher, Snapshot};
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let first = forwarded_engine(&dir.path().join("first"), &key, trusted).await?;
    let second = forwarded_engine(&dir.path().join("second"), &key, trusted).await?;
    let routes = vec![route("first", &first), route("second", &second)];
    let (_publisher, reader) = DirectoryPublisher::new(Snapshot::new(1, routes)?);
    let (control, [a, b]) = Control::open::<2>(dir.path(), Some(Arc::new(reader))).await?;
    let network = a.network;
    let a = shared_gateway(a, &key).await?;
    let b = shared_gateway(b, &key).await?;
    relay_ready(&[&a, &b], 1, 0).await?;
    let engines = [("first", &first), ("second", &second)];

    // Visitor and Staffer are staff. Each proxy also has one ordinary player.
    // The default limits allow a player 8 attempts in any rolling second. No
    // bot sends more than 8 messages in the whole scenario, so only the
    // duplicate check below can limit anyone, however fast the run is.
    let mut visitor = a.connect("Visitor").await?;
    let mut alpha = a.connect("Alpha").await?;
    let mut member = b.connect("Member").await?;
    let mut staffer = b.connect("Staffer").await?;
    let mut bravo = b.connect("Bravo").await?;

    // Global, both directions.
    visitor.command("/g hello from a").await?;
    heard(&mut member, "[Global] <Visitor> hello from a").await?;
    heard(&mut bravo, "[Global] <Visitor> hello from a").await?;
    member.command("/g hello from b").await?;
    heard(&mut visitor, "[Global] <Member> hello from b").await?;
    heard(&mut alpha, "[Global] <Member> hello from b").await?;

    // Staff chat reaches staff on the other proxy only.
    visitor.command("/sc staff from a").await?;
    heard(&mut staffer, "[Staff] <Visitor> staff from a").await?;
    staffer.command("/sc staff from b").await?;
    heard(&mut visitor, "[Staff] <Staffer> staff from b").await?;
    alpha.command("/g after staff").await?;
    silent(&mut member, "staff from", "after staff").await?;
    silent(&mut bravo, "staff from", "after staff").await?;

    // Direct messages and replies across proxies follow the friend policy.
    social(&mut visitor, "/friend request Member").await?;
    social(&mut member, "/friend accept Visitor").await?;
    visitor.command("/msg Member private from a").await?;
    heard(&mut member, "[Private] <Visitor> private from a").await?;
    member.command("/r reply from b").await?;
    heard(&mut visitor, "[Private] <Member> reply from b").await?;
    member.command("/tell Visitor private from b").await?;
    heard(&mut visitor, "[Private] <Member> private from b").await?;
    visitor.command("/reply reply from a").await?;
    heard(&mut member, "[Private] <Visitor> reply from a").await?;
    // A non-friend on another proxy gets the generic refusal.
    alpha.command("/msg Member not a friend").await?;
    notice(&mut alpha, "Message not delivered.").await?;

    // Party chat across proxies.
    social(&mut visitor, "/party create").await?;
    social(&mut visitor, "/party invite Member").await?;
    let invitation = member
        .wait_for(
            |e| matches!(e, BotEvent::SystemMessage(text) if text.contains("/party accept ")),
            WAIT,
        )
        .await?;
    let BotEvent::SystemMessage(text) = invitation else {
        return Err("missing invite".into());
    };
    let id = text
        .split_once("/party accept ")
        .and_then(|(_, tail)| tail.split_whitespace().next())
        .ok_or("missing offer")?;
    social(&mut member, &format!("/party accept {id}")).await?;
    member.command("/pc party from b").await?;
    heard(&mut visitor, "[Party] <Member> party from b").await?;
    visitor.command("/pc party from a").await?;
    heard(&mut member, "[Party] <Visitor> party from a").await?;
    alpha.command("/g after party").await?;
    silent(&mut bravo, "party from", "after party").await?;
    silent(&mut staffer, "party from", "after party").await?;

    // A blocked pair never see each other, in either direction.
    social(&mut bravo, "/friend block Alpha").await?;
    alpha.command("/g alpha global").await?;
    heard(&mut member, "[Global] <Alpha> alpha global").await?;
    bravo.command("/g bravo global").await?;
    heard(&mut visitor, "[Global] <Bravo> bravo global").await?;
    staffer.command("/g marker one").await?;
    silent(&mut bravo, "alpha global", "marker one").await?;
    silent(&mut alpha, "bravo global", "marker one").await?;

    // A filtered message is rejected at the origin and never relayed.
    publish(&control, 0, "forbiddenword").await?;
    relay_ready(&[&a, &b], 1, 1).await?;
    alpha.command("/g a forbiddenword here").await?;
    notice(&mut alpha, "Message blocked by the network filter.").await?;
    let records = a.chat.as_ref().ok_or("missing chat")?.records();
    let blocked = records
        .iter()
        .find(|r| {
            r.outcomes
                .iter()
                .any(|o| matches!(o, Outcome::Rejected(Rejection::Filtered(_))))
        })
        .ok_or("missing filter outcome")?;
    assert!(!blocked.outcomes.contains(&Outcome::Relayed));
    // Order is kept per sender: the filtered attempt would arrive first.
    alpha.command("/g marker two").await?;
    silent(&mut member, "forbiddenword", "marker two").await?;
    let remote = b.chat.as_ref().ok_or("missing chat")?.records();
    assert!(remote.iter().all(|r| r.id != blocked.id));
    assert!(remote.iter().any(
        |r| r.outcomes.contains(&Outcome::Received) && r.outcomes.contains(&Outcome::Delivered)
    ));
    // The sender's record says only what its proxy knows.
    assert!(
        records
            .iter()
            .any(|r| r.channel == "global" && r.outcomes.contains(&Outcome::Relayed))
    );

    // The duplicate quota holds wherever the recipients are. The marker comes
    // from the same sender, so it arrives after any relayed copy.
    bravo.command("/g same words").await?;
    heard(&mut visitor, "[Global] <Bravo> same words").await?;
    bravo.command("/g same words").await?;
    notice(&mut bravo, "You are sending messages too quickly.").await?;
    bravo.command("/g marker three").await?;
    let mut copies = 0;
    visitor
        .wait_for(
            |event| {
                if let BotEvent::Chat { text, .. } = event {
                    copies += usize::from(text.contains("same words"));
                    return text.contains("marker three");
                }
                false
            },
            WAIT,
        )
        .await?;
    assert_eq!(copies, 0);

    // A report on proxy B preserves relayed public chat from proxy A.
    let home = timeout(WAIT, async {
        loop {
            if let Some((name, _)) = engines
                .iter()
                .find(|(_, e)| e.online_players().iter().any(|p| p.uuid == member.uuid()))
            {
                return *name;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    move_to(&mut visitor, &engines, home).await?;
    move_to(&mut staffer, &engines, home).await?;
    visitor.chat("public across proxies").await?;
    heard(&mut member, "<Visitor> public across proxies").await?;
    member.command("/report Visitor abusive messages").await?;
    let event = member
        .wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.starts_with("Report received.")),
            WAIT,
        )
        .await?;
    let BotEvent::SystemMessage(text) = event else {
        return Err("no report receipt".into());
    };
    assert!(!text.contains("No recent messages"), "{text}");
    let open = control
        .store
        .read(|tx| Ok(cases::list(tx, network, Some(Status::Open), 10)?))?;
    assert_eq!(open.len(), 1);
    assert!(!open[0].evidence.is_empty());
    assert!(open[0].evidence.iter().all(cases::verify));
    assert!(open[0].evidence.iter().all(|s| open[0].intact(s)));

    // A muted sender is refused on either proxy before anything is relayed.
    // One mute names the chats, the other stands for all of them.
    let named = ["public", "global"].map(String::from).into();
    let every = [EVERY_CHANNEL.to_owned()].into();
    for (channels, bot, edge) in [(named, &alpha, &a), (every, &bravo, &b)] {
        let (subject, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;
        let muted = SanctionKind::Mute { channels };
        control
            .issue(decision(subject, 0, muted, "Chat muted"))
            .await?;
    }
    a.synced(2).await?;
    b.synced(2).await?;
    alpha.command("/g muted on a").await?;
    refused(&mut alpha, &a, "global chat").await?;
    bravo.command("/g muted on b").await?;
    refused(&mut bravo, &b, "global chat").await?;
    member.command("/g marker four").await?;
    silent(&mut member, "muted on", "marker four").await?;
    silent(&mut staffer, "muted on", "marker four").await?;
    silent(&mut visitor, "muted on", "marker four").await?;

    drop((visitor, alpha, member, staffer, bravo));
    a.stop().await;
    b.stop().await;
    control.stop().await?;
    first.shutdown().await?;
    second.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silent_proxy_never_delays_the_others_and_a_replacement_gets_no_duplicates() -> Result {
    use atoll_proxy::{DirectoryPublisher, Snapshot};
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let lobby = forwarded_engine(&dir.path().join("lobby"), &key, trusted).await?;
    let (_publisher, reader) =
        DirectoryPublisher::new(Snapshot::new(1, vec![route("lobby", &lobby)])?);
    let (control, [a, b, c]) = Control::open::<3>(dir.path(), Some(Arc::new(reader))).await?;
    let cluster = control.cluster.clone().ok_or("missing cluster")?;
    let silent_id = control.listeners[1];
    let a = shared_gateway(a, &key).await?;
    let b = shared_gateway(b, &key).await?;
    let c = shared_gateway(c, &key).await?;
    relay_ready(&[&a, &b, &c], 2, 0).await?;
    let mut sender = a.connect("Alpha").await?;
    let mut gone = b.connect("Bravo").await?;
    let mut live = c.connect("Charlie").await?;
    sender.command("/g everyone here").await?;
    heard(&mut gone, "[Global] <Alpha> everyone here").await?;
    heard(&mut live, "[Global] <Alpha> everyone here").await?;

    // Proxy B stops answering. Its sessions still exist at the authority.
    b.stop().await;
    drop(gone);
    sender.command("/g while b is silent").await?;
    heard(&mut live, "[Global] <Alpha> while b is silent").await?;
    heard(&mut sender, "[Global] <Alpha> while b is silent").await?;

    // The operator confirms B is gone. Bravo comes back through proxy C.
    timeout(WAIT, async {
        while cluster.retire_listener(silent_id).is_err() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let mut back = timeout(WAIT, async {
        loop {
            if let Ok(bot) = c.connect("Bravo").await {
                return bot;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    sender.command("/g after the replacement").await?;
    silent(&mut back, "while b is silent", "after the replacement").await?;
    let mut copies = 0;
    live.wait_for(
        |event| {
            if let BotEvent::Chat { text, .. } = event {
                copies += usize::from(text.contains("while b is silent"));
                return text.contains("after the replacement");
            }
            false
        },
        WAIT,
    )
    .await?;
    assert_eq!(copies, 0);
    drop((sender, live, back));
    a.stop().await;
    c.stop().await;
    control.stop().await?;
    lobby.shutdown().await?;
    Ok(())
}

// Chat that backend commands would author goes through the proxy pipeline
// once, or nowhere. `/me` is the proxy's own command and is relayed like
// public chat. A forwarding backend refuses `/say` and `/teammsg` from players
// and programmatic sends in a player's name, because its proxy owns player
// chat. Each bot sends at most 8 chat messages (the default flood limit).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backend_chat_commands_pass_the_proxy_pipeline_once() -> Result {
    use atoll_proxy::{DirectoryPublisher, Snapshot};
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    // Alpha is an operator on the backend, so the backend would run its
    // `/say` and `/teammsg` if nothing stopped them.
    let alpha_id = Profile::offline("Alpha").id;
    let root = dir.path().join("lobby");
    let config = forwarded_config(&root, &key, trusted)?;
    std::fs::create_dir_all(config.data_dir.join("data"))?;
    std::fs::write(
        config.data_dir.join("data/ops.json"),
        format!(r#"[{{"uuid":"{alpha_id}","name":"Alpha","level":4}}]"#),
    )?;
    let lobby = atoll_pumpkin::Engine::start(config).await?;
    let (_publisher, reader) =
        DirectoryPublisher::new(Snapshot::new(1, vec![route("lobby", &lobby)])?);
    let (control, [a, b]) = Control::open::<2>(dir.path(), Some(Arc::new(reader))).await?;
    let network = a.network;
    let a = shared_gateway(a, &key).await?;
    let b = shared_gateway(b, &key).await?;
    publish(&control, 0, "forbiddenword").await?;
    relay_ready(&[&a, &b], 1, 1).await?;
    let mut alpha = a.connect("Alpha").await?;
    let mut member = b.connect("Member").await?;

    // `/me` crosses proxies as an emote.
    alpha.command("/me waves").await?;
    heard(&mut member, "* Alpha waves")
        .await
        .map_err(|e| format!("* Alpha waves: {e}"))?;
    // A filtered `/me` is refused at the origin, recorded and never relayed.
    alpha.command("/me forbiddenword").await?;
    notice(&mut alpha, "Message blocked by the network filter.")
        .await
        .map_err(|e| format!("Message blocked by the network filter.: {e}"))?;
    let records = a.chat.as_ref().ok_or("missing chat")?.records();
    let filtered = records.first().ok_or("missing record")?;
    assert!(
        filtered
            .outcomes
            .iter()
            .any(|o| matches!(o, Outcome::Rejected(Rejection::Filtered(_))))
    );
    assert!(!filtered.outcomes.contains(&Outcome::Relayed));
    // `/me` and ordinary chat share one quota: the repeat is refused.
    alpha.command("/me same words").await?;
    heard(&mut member, "* Alpha same words")
        .await
        .map_err(|e| format!("* Alpha same words: {e}"))?;
    alpha.chat("same words").await?;
    notice(&mut alpha, "You are sending messages too quickly.")
        .await
        .map_err(|e| format!("You are sending messages too quickly.: {e}"))?;
    let records = a.chat.as_ref().ok_or("missing chat")?.records();
    assert!(
        records
            .first()
            .ok_or("missing record")?
            .outcomes
            .contains(&Outcome::Rejected(Rejection::Limited(
                atoll_types::chat::limits::LimitReason::Duplicate
            )))
    );

    // The backend refuses chat its commands would author for a player.
    alpha.command("/say hi there").await?;
    notice(&mut alpha, atoll_pumpkin::FORWARDED_REFUSAL)
        .await
        .map_err(|e| format!("/say refusal: {e}"))?;
    alpha.command("/team add red").await?;
    notice(&mut alpha, "Created team red")
        .await
        .map_err(|e| format!("Created team red: {e}"))?;
    alpha.command("/team join red Alpha").await?;
    notice(&mut alpha, "Added Alpha to team red")
        .await
        .map_err(|e| format!("Added Alpha to team red: {e}"))?;
    alpha.command("/teammsg hey team").await?;
    notice(&mut alpha, atoll_pumpkin::FORWARDED_REFUSAL)
        .await
        .map_err(|e| format!("/teammsg refusal: {e}"))?;
    alpha.command("/me marker one").await?;
    member
        .wait_for(
            |event| {
                let text = match event {
                    BotEvent::Chat { text, .. } | BotEvent::SystemMessage(text) => text,
                    _ => return false,
                };
                assert!(
                    !text.contains("hi there") && !text.contains("hey team"),
                    "{text}"
                );
                text == "* Alpha marker one"
            },
            WAIT,
        )
        .await?;

    // A report on proxy B preserves the relayed emotes as evidence.
    member.command("/report Alpha abusive emotes").await?;
    let event = member
        .wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.starts_with("Report received.")),
            WAIT,
        )
        .await?;
    let BotEvent::SystemMessage(text) = event else {
        return Err("no report receipt".into());
    };
    assert!(!text.contains("No recent messages"), "{text}");
    let open = control
        .store
        .read(|tx| Ok(cases::list(tx, network, Some(Status::Open), 10)?))?;
    assert_eq!(open.len(), 1);
    assert!(!open[0].evidence.is_empty());
    assert!(open[0].evidence.iter().all(cases::verify));
    assert!(open[0].evidence.iter().all(|s| open[0].intact(s)));

    // A muted player's `/me`, `/say` and `/teammsg` are all refused on the
    // proxy, and a programmatic send in their name is refused by the backend.
    let (subject, _) = a.switches.identity(alpha.uuid()).ok_or("missing player")?;
    let muted = SanctionKind::Mute {
        channels: ["public", "team"].map(String::from).into(),
    };
    control
        .issue(decision(subject, 0, muted, "Chat muted"))
        .await?;
    a.synced(1).await?;
    alpha.command("/me muted words").await?;
    refused(&mut alpha, &a, "public chat")
        .await
        .map_err(|e| format!("muted /me refusal: {e}"))?;
    alpha.command("/say muted words").await?;
    notice(&mut alpha, "You can’t write in public chat: Chat muted")
        .await
        .map_err(|e| format!("Chat muted: {e}"))?;
    alpha.command("/teammsg muted words").await?;
    notice(
        &mut alpha,
        "You can’t write in the channel “team”: Chat muted",
    )
    .await
    .map_err(|e| format!("Chat muted: {e}"))?;
    assert!(lobby.chat_as(alpha_id, "muted words").is_err());
    member.command("/me marker two").await?;
    alpha
        .wait_for(
            |event| {
                if let BotEvent::Chat { text, .. } = event {
                    assert!(!text.contains("muted words"), "{text}");
                    return text == "* Member marker two";
                }
                false
            },
            WAIT,
        )
        .await?;
    silent(&mut member, "muted words", "marker two").await?;

    drop((alpha, member));
    a.stop().await;
    b.stop().await;
    control.stop().await?;
    lobby.shutdown().await?;
    Ok(())
}
