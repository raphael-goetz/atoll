//! A real mixed lobby with Studio's chat settings and moderation operations.

use super::*;
use atoll_testkit::bedrock::Event;

#[tokio::test]
async fn a_ban_follows_a_mutual_account_link_on_both_connections_and_rejoin() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    let address = enable(&staff).await?;
    let mut java = Bot::connect(ready.public, BotOptions::named("Observer")).await?;
    plays(&mut java).await?;
    let mut phone = Phone::connect(address, PhoneOptions::named("Visitor")).await?;
    phone
        .wait_until(|s| s.commands.contains_key("link"), WAIT)
        .await?;
    let subject = serde_json::from_value(located(&staff, ".Visitor").await?["reference"].clone())?;
    // This player shares both the IP and the unmarked name. The phone
    // reciprocates only the other Java player's request.
    let mut witness = Bot::connect(ready.public, BotOptions::named("Visitor")).await?;
    plays(&mut witness).await?;
    answer(&mut witness, "link bans .Visitor", "Bans will apply").await?;
    answer(&mut java, "link bans .Visitor", "Bans will apply").await?;
    phone.command("link bans Observer").await?;
    reads(&mut phone, "Accounts linked").await?;

    let case = change(
        &staff,
        "moderation.case.open",
        json!({"subject":subject,"reason":"Griefing"}),
    )
    .await?;
    let proposal = timed(subject, &case["case_id"], 0, json!("ban"));
    let plan = staff.plan("sanction.issue", &proposal).await?;
    assert_eq!(plan.impact.affected_players, Some(2));
    assert!(
        plan.impact
            .warnings
            .iter()
            .any(|w| w.contains("linked game account"))
    );
    staff
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("sanction.issue", &proposal, plan.plan_id, None)
        .await?;
    java.wait_for(
        |event| {
            matches!(event, BotEvent::Disconnect { reason }
        if reason == "A linked account is banned.")
        },
        WAIT,
    )
    .await?;
    phone
        .wait_for(
            |event| {
                matches!(event, Event::Disconnected(reason)
        if reason.contains("Suspended for an hour"))
            },
            WAIT,
        )
        .await?;
    lobby_echo(&ready, &staff, &mut witness, "same name still here").await?;
    assert!(
        matches!(Bot::connect(ready.public, BotOptions::named("Observer")).await,
        Err(BotError::Disconnected(reason)) if reason == "A linked account is banned.")
    );
    assert!(
        matches!(Phone::connect(address, PhoneOptions::named("Visitor")).await,
        Err(PhoneError::Disconnected(reason)) if reason.contains("Suspended for an hour"))
    );
    witness.disconnect().await?;
    network.shutdown().await
}

async fn reads(phone: &mut Phone, fragment: &str) -> Result<String> {
    let line = phone
        .wait_for(
            |event| matches!(event, Event::Chat { text } if text.contains(fragment)),
            WAIT,
        )
        .await
        .with_context(|| format!("waiting for the Bedrock message {fragment:?}"))?;
    let Event::Chat { text } = line else {
        anyhow::bail!("missing chat message")
    };
    Ok(text)
}

async fn java_reads(java: &mut Bot, expected: &str) -> Result<()> {
    java.wait_for(
        |event| matches!(event, BotEvent::Chat { text, sender: None } if text == expected),
        WAIT,
    )
    .await
    .with_context(|| format!("waiting for the Java message {expected:?}"))?;
    Ok(())
}

#[tokio::test]
async fn both_editions_share_filters_private_messages_reports_and_support() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    let policy = staff
        .read::<Value>("chat.config.get", &json!({}))
        .await?
        .output;
    change(&staff, "chat.config.update", json!({
        "expected_revision":policy["revision"],
        "change":{"filter":{"name":"default","rules":[{"matcher":{"pattern":"secretword"},"action":"mask"}]}}
    })).await?;
    let address = enable(&staff).await?;
    // A cold start must apply both committed settings without a Studio session.
    network.shutdown().await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    let join = observe(&staff, |v| v.listening).await?;
    assert_eq!(join.addresses, [Ipv4Addr::LOCALHOST]);
    assert_eq!(join.settings.port, address.port());
    let advertised = SocketAddr::new(join.addresses[0].into(), join.settings.port);
    let mut java = Bot::connect(ready.public, BotOptions::named("Observer")).await?;
    plays(&mut java).await?;
    let mut phone = Phone::connect(
        advertised,
        PhoneOptions {
            locale: "de_DE".into(),
            ..PhoneOptions::named("Visitor")
        },
    )
    .await?;
    let java_row = located(&staff, "Observer").await?;
    let phone_row = located(&staff, ".Visitor").await?;
    assert_eq!(java_row["edition"], "java");
    assert_eq!(phone_row["edition"], "bedrock");
    // The total covers even a connection beyond the first page, and obeys
    // the same filters and player visibility checks as the directory rows.
    let page = staff
        .read::<Value>("player.directory", &json!({"limit":1}))
        .await?
        .output;
    assert_eq!(page["total"], 2);
    assert_eq!(page["bedrock"], 1);
    let java_only = staff
        .read::<Value>("player.directory", &json!({"limit":1,"query":"Observer"}))
        .await?
        .output;
    assert_eq!(java_only["total"], 1);
    assert_eq!(java_only["bedrock"], 0);
    phone
        .wait_until(|s| s.commands.contains_key("msg"), WAIT)
        .await?;
    let palette = phone.state().commands.clone();
    assert_eq!(palette["msg"], ["player", "message"]);
    assert!(palette.contains_key("report") && palette.contains_key("support"));
    assert!(!palette.contains_key("staffchat"));
    assert!(
        phone.state().command_choices["atoll_friend"]
            .iter()
            .any(|action| action == "block")
    );

    phone.chat("secretword").await?;
    java_reads(&mut java, "<.Visitor> ***").await?;
    reads(&mut phone, "***").await?;
    phone.chat("secretword").await?;
    reads(&mut phone, "too quickly").await?;
    java.chat("hello from the lobby").await?;
    reads(&mut phone, "hello from the lobby").await?;
    phone.command("report Observer check this message").await?;
    let report = reads(&mut phone, "Report received.").await?;
    assert!(!report.contains("No recent messages"));

    phone.command("friend request Observer").await?;
    reads(&mut phone, "Social request completed.").await?;
    answer(
        &mut java,
        "friend accept .Visitor",
        "Social request completed.",
    )
    .await?;
    phone.command("msg Observer private hello").await?;
    java_reads(&mut java, "[Private] <.Visitor> private hello").await?;
    java.command("reply private answer").await?;
    reads(&mut phone, "private answer").await?;
    answer(
        &mut java,
        "friend block .Visitor",
        "Social request completed.",
    )
    .await?;
    phone.command("reply blocked reply").await?;
    reads(&mut phone, "Message not delivered.").await?;

    let subject = serde_json::from_value(phone_row["reference"].clone())?;
    let case = change(
        &staff,
        "moderation.case.open",
        json!({"subject":subject,"reason":"Spam"}),
    )
    .await?;
    change(
        &staff,
        "sanction.issue",
        timed(
            subject,
            &case["case_id"],
            0,
            json!({"mute":{"channels":["public"]}}),
        ),
    )
    .await?;
    reads(&mut phone, "öffentlichen Chat").await?;
    phone.chat("muted message").await?;
    reads(&mut phone, "öffentlichen Chat").await?;
    phone.command("support I need help").await?;
    reads(&mut phone, "Deine Nachricht ist beim Team").await?;
    let inbox = staff
        .read::<Value>(
            "support.list",
            &json!({"show":"waiting_for_staff","limit":10}),
        )
        .await?
        .output;
    let id = &inbox[0]["id"];
    change(
        &staff,
        "support.claim",
        json!({"id":id,"expected_revision":inbox[0]["revision"]}),
    )
    .await?;
    change(
        &staff,
        "support.reply",
        json!({"id":id,"key":OperationId::generate(),"body":"We can help."}),
    )
    .await?;
    reads(&mut phone, "We can help.").await?;
    // A message from the same Java connection is an ordered observation barrier.
    java.chat("finished").await?;
    java.wait_for(
        |event| {
            if let BotEvent::Chat { text, .. } = event {
                assert!(!text.contains("blocked reply") && !text.contains("muted message"));
                return text.contains("finished");
            }
            false
        },
        WAIT,
    )
    .await?;
    phone.disconnect().await?;
    java.disconnect().await?;
    network.shutdown().await
}
