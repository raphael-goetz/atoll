//! Listener chat dispatch across two backends, filters, quotas and `/report`.

use atoll_moderation::cases::{self, Status};
use atoll_ops::{AuditEvent, AuditSink, Authority, Principal, WriteServices, audit::AuditRow};
use atoll_store::WriteTx;
use atoll_types::{
    AccountId, ApiError,
    chat::{
        Configuration, Outcome, Rejection,
        filter::{Action, Matcher, Rule},
    },
};

use atoll_testkit::ChatMode;

use super::*;

struct Allow;
impl Authority for Allow {
    fn check(
        &self,
        _: &Principal,
        _: &str,
        _: Option<&WriteTx>,
    ) -> std::result::Result<(), ApiError> {
        Ok(())
    }
}

struct Quiet;
impl AuditSink for Quiet {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> std::result::Result<(), ApiError> {
        Ok(())
    }
    fn access(&self, _: &mut WriteTx, _: AuditRow) -> std::result::Result<(), ApiError> {
        Ok(())
    }
}

pub(super) async fn publish(control: &Control, revision: u64, pattern: &str) -> Result {
    let action = Action::Reject {
        reason: "Message blocked by the network filter.".into(),
    };
    publish_action(control, revision, pattern, action).await
}

async fn publish_action(control: &Control, revision: u64, pattern: &str, action: Action) -> Result {
    let rule = Rule {
        matcher: Matcher::Pattern(pattern.into()),
        action,
    };
    let (_, committed) = confirmed(
        &control.registry,
        &control.staff,
        "chat.config.update",
        json!({"expected_revision": revision, "change": {"filter": {"name": "default", "rules": [rule]}}}),
    ).await?;
    assert_eq!(committed, revision + 1);
    Ok(())
}

// The listener terminates secure chat. A player chat packet, signed or not,
// would mean a client signature or attribution crossed the proxy.
pub(super) fn unsigned(event: &BotEvent) {
    if let BotEvent::Chat {
        sender: Some(_),
        text,
    } = event
    {
        panic!("player chat packet reached a client: {text}");
    }
}

pub(super) async fn heard(bot: &mut Bot, expected: &str) -> Result {
    bot.wait_for(
        |event| {
            unsigned(event);
            matches!(event, BotEvent::Chat { text, sender: None } if text == expected)
        },
        WAIT,
    )
    .await?;
    Ok(())
}

pub(super) async fn silent(bot: &mut Bot, forbidden: &str, marker: &str) -> Result {
    bot.wait_for(
        |event| {
            unsigned(event);
            if let BotEvent::Chat { text, .. } = event {
                assert!(!text.contains(forbidden), "{text}");
                return text.contains(marker);
            }
            false
        },
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn listener_chat_rechecks_social_rules_for_direct_reply_party_and_global() -> Result {
    async fn social(bot: &mut Bot, command: &str) -> Result {
        bot.command(command).await?;
        notice(bot, "Social request completed.").await
    }

    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let lobby =
        forwarded_engine(&dir.path().join("lobby"), &key, Ipv4Addr::LOCALHOST.into()).await?;
    let (control, [config]) = Control::start::<1>(dir.path()).await?;
    let edge = Gateway::build(
        config,
        &key,
        vec![route("lobby", &lobby)],
        None,
        false,
        None,
        Some(Configuration::default()),
    )
    .await?;
    let mut leader = edge.connect("Visitor").await?;
    let mut member = edge.connect("Member").await?;

    // The default private-message audience is friends. A failed delivery
    // neither bypasses the policy via a namespace nor establishes a reply.
    leader.command("/minecraft:tell Member first try").await?;
    notice(&mut leader, "Message not delivered.").await?;
    member.command("/r nobody").await?;
    notice(&mut member, "Message not delivered.").await?;
    social(&mut leader, "/friend request Member").await?;
    social(&mut member, "/friend accept Visitor").await?;
    leader.command("/w Member private hello").await?;
    heard(&mut member, "[Private] <Visitor> private hello").await?;
    member.command("/reply welcome").await?;
    heard(&mut leader, "[Private] <Member> welcome").await?;

    social(&mut leader, "/party create").await?;
    social(&mut leader, "/party invite Member").await?;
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
    member.command("/party chat together").await?;
    heard(&mut leader, "[Party] <Member> together").await?;
    social(&mut leader, "/party mute Member").await?;
    member.command("/pc muted words").await?;
    notice(&mut member, "Message not delivered.").await?;
    social(&mut member, "/party leave").await?;
    social(&mut member, "/friend block Visitor").await?;
    leader.command("/r blocked reply").await?;
    notice(&mut leader, "Message not delivered.").await?;
    // Neither a private conversation nor a guessed name authorizes the
    // reporter to discover a blocked player's current presence.
    for name in ["Member", "Absent"] {
        leader.command(&format!("/report {name} example")).await?;
        notice(&mut leader, "Player not found on this server network.").await?;
    }
    leader.command("/global blocked broadcast").await?;
    heard(&mut leader, "[Global] <Visitor> blocked broadcast").await?;
    member.chat("still here").await?;
    silent(&mut member, "blocked", "still here").await?;
    let records = edge.chat.as_ref().ok_or("missing chat")?.records();
    assert!(
        records
            .iter()
            .any(|r| r.channel == "party" && r.delivered == 0)
    );
    assert!(
        records
            .iter()
            .any(|r| r.channel == "global" && r.delivered == 1)
    );
    drop((member, leader));
    edge.stop().await;
    control.stop().await?;
    lobby.shutdown().await?;
    Ok(())
}

// The next chat line of each bot is exactly this one.
async fn both_read(one: &mut Bot, two: &mut Bot, expected: &str) -> Result {
    for bot in [one, two] {
        let event = bot
            .wait_for(|event| matches!(event, BotEvent::Chat { .. }), WAIT)
            .await?;
        unsigned(&event);
        assert!(
            matches!(&event, BotEvent::Chat { text, .. } if text == expected),
            "{expected}: {event:?}"
        );
    }
    Ok(())
}

// Many accounts ask for filtered text. Only the network's rules mask words,
// and they do so for everybody alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_client_that_asks_for_filtered_text_reads_what_everybody_reads() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let lobby =
        forwarded_engine(&dir.path().join("lobby"), &key, Ipv4Addr::LOCALHOST.into()).await?;
    let (control, [config]) = Control::start::<1>(dir.path()).await?;
    publish_action(&control, 0, "spoiler", Action::Mask).await?;
    let edge = Gateway::build(
        config,
        &key,
        vec![route("lobby", &lobby)],
        None,
        false,
        None,
        Some(Configuration::default()),
    )
    .await?;
    let options = BotOptions {
        text_filtering: true,
        ..BotOptions::named("Visitor")
    };
    let mut asking = Bot::connect(edge.addr, options).await?;
    let mut plain = edge.connect("Member").await?;
    for bot in [&mut asking, &mut plain] {
        move_to(bot, &[("lobby", &lobby)], "lobby").await?;
    }

    // A real client signs its messages.
    asking.chat_fixture("hello from one", &[5; 256]).await?;
    both_read(&mut asking, &mut plain, "<Visitor> hello from one").await?;
    plain.chat("hello from two").await?;
    both_read(&mut asking, &mut plain, "<Member> hello from two").await?;
    plain.command("/g hello network").await?;
    both_read(&mut asking, &mut plain, "[Global] <Member> hello network").await?;
    plain.chat("a spoiler").await?;
    both_read(&mut asking, &mut plain, "<Member> ***").await?;

    let records = edge.chat.as_ref().ok_or("missing chat")?.records();
    assert_eq!(records.len(), 4);
    assert!(records.iter().all(|record| record.delivered == 2));
    // Newest first: only the rule changed a message.
    let changed = records
        .iter()
        .map(|record| record.outcomes.contains(&Outcome::Transformed));
    assert!(changed.eq([true, false, false, false]));

    drop((asking, plain));
    edge.stop().await;
    control.stop().await?;
    lobby.shutdown().await?;
    Ok(())
}

// The proxy has handled everything this bot sent before, and no player chat
// arrived meanwhile.
async fn no_chat(bot: &mut Bot) -> Result {
    bot.command("/g").await?;
    bot.wait_for(
        |event| {
            assert!(!matches!(event, BotEvent::Chat { .. }), "{event:?}");
            matches!(event, BotEvent::SystemMessage(text) if text == "Add a message after the command")
        },
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn chat_visibility_holds_from_login_through_changes_and_moves() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let first = forwarded_engine(&dir.path().join("first"), &key, trusted).await?;
    let second = forwarded_engine(&dir.path().join("second"), &key, trusted).await?;
    let engines = [("first", &first), ("second", &second)];
    let (control, [config]) = Control::start::<1>(dir.path()).await?;
    let edge = Gateway::build(
        config,
        &key,
        vec![route("first", &first), route("second", &second)],
        None,
        false,
        None,
        Some(Configuration::default()),
    )
    .await?;
    let chat = edge.chat.clone().ok_or("missing chat")?;
    // Records are newest first and count the players a message was sent to.
    let reached = || chat.records().first().map(|record| record.delivered);
    let with = |name: &str, chat_mode| {
        let options = BotOptions {
            chat_mode,
            ..BotOptions::named(name)
        };
        Bot::connect(edge.addr, options)
    };
    let mut speaker = edge.connect("Member").await?;
    let mut hidden = with("Alpha", ChatMode::Hidden).await?;
    let mut commands = with("Bravo", ChatMode::Commands).await?;
    // Staff on this listener, so it may switch servers.
    let mut changing = edge.connect("Visitor").await?;
    move_to(&mut changing, &engines, "first").await?;

    speaker.command("/g one").await?;
    heard(&mut speaker, "[Global] <Member> one").await?;
    heard(&mut changing, "[Global] <Member> one").await?;
    assert_eq!(reached(), Some(2));

    changing.set_chat_mode(ChatMode::Hidden).await?;
    no_chat(&mut changing).await?;
    speaker.command("/g two").await?;
    heard(&mut speaker, "[Global] <Member> two").await?;
    assert_eq!(reached(), Some(1));
    no_chat(&mut changing).await?;

    move_to(&mut changing, &engines, "second").await?;
    speaker.command("/g three").await?;
    heard(&mut speaker, "[Global] <Member> three").await?;
    assert_eq!(reached(), Some(1));
    for bot in [&mut changing, &mut hidden, &mut commands] {
        no_chat(bot).await?;
    }

    changing.set_chat_mode(ChatMode::Enabled).await?;
    no_chat(&mut changing).await?;
    speaker.command("/g four").await?;
    heard(&mut changing, "[Global] <Member> four").await?;
    assert_eq!(reached(), Some(2));

    drop((speaker, hidden, commands, changing));
    edge.stop().await;
    control.stop().await?;
    first.shutdown().await?;
    second.shutdown().await?;
    Ok(())
}

pub(super) async fn move_to(
    bot: &mut Bot,
    engines: &[(&str, &RunningEngine)],
    name: &str,
) -> Result {
    let uuid = bot.uuid();
    let here = |engine: &RunningEngine| engine.online_players().iter().any(|p| p.uuid == uuid);
    let target = engines
        .iter()
        .find(|(n, _)| *n == name)
        .ok_or("unknown backend")?
        .1;
    timeout(WAIT, async {
        while !engines.iter().any(|(_, e)| here(e)) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    if here(target) {
        return Ok(());
    }
    bot.command(&format!("/server {name}")).await?;
    bot.wait_for(|event| matches!(event, BotEvent::Reconfigured { .. }), WAIT)
        .await?;
    timeout(WAIT, async {
        while !here(target) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn listener_chat_spans_backends_filters_limits_and_preserves_reports() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let first = forwarded_engine(&dir.path().join("first"), &key, trusted).await?;
    let second = forwarded_engine(&dir.path().join("second"), &key, trusted).await?;
    let (control, [config]) = Control::start::<1>(dir.path()).await?;
    let network = config.network;
    let routes = vec![route("first", &first), route("second", &second)];
    publish(&control, 0, "beforelogin").await?;
    let edge = Gateway::build(
        config,
        &key,
        routes,
        None,
        false,
        None,
        Some(Configuration::default()),
    )
    .await?;
    let chat = edge.chat.clone().ok_or("chat dispatch disabled")?;
    // "Visitor" is staff on this listener and may switch servers.
    let mut staff = edge.connect("Visitor").await?;
    let mut player = edge.connect("Member").await?;
    assert_eq!(chat.revision(), Some(1));
    // Put both players on the same backend, then move staff to the other one.
    let engines = [("first", &first), ("second", &second)];
    let home = timeout(WAIT, async {
        loop {
            if let Some((name, _)) = engines
                .iter()
                .find(|(_, e)| e.online_players().iter().any(|p| p.uuid == player.uuid()))
            {
                return *name;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let away = if home == "first" { "second" } else { "first" };
    move_to(&mut staff, &engines, home).await?;
    // Public chat on a shared backend is the evidence a report preserves.
    player.chat("hello everyone here").await?;
    heard(&mut staff, "<Member> hello everyone here").await?;
    // Both sides of the switch consume the signature field without
    // attributing the delivered text to a verified player signing key.
    staff.chat_fixture("before the switch", &[5; 256]).await?;
    heard(&mut player, "<Visitor> before the switch").await?;

    // Server chat stays on one backend. Global chat crosses after a switch.
    move_to(&mut staff, &engines, away).await?;
    player.chat("server only").await?;
    heard(&mut player, "<Member> server only").await?;
    player.command("/g hello network").await?;
    heard(&mut player, "[Global] <Member> hello network").await?;
    silent(&mut staff, "server only", "hello network").await?;
    staff.chat_fixture("after the switch", &[6; 256]).await?;
    heard(&mut staff, "<Visitor> after the switch").await?;
    staff.command("/g staff is back").await?;
    silent(&mut player, "after the switch", "staff is back").await?;

    // Staff chat reaches staff only. Players get a generic refusal.
    player.command("/sc let me in").await?;
    notice(&mut player, "Message not delivered.").await?;
    staff.command("/sc internal note").await?;
    heard(&mut staff, "[Staff] <Visitor> internal note").await?;

    // Reconfigure without reconnecting the players or clearing their evidence.
    publish(&control, 1, "forbiddenword").await?;
    timeout(WAIT, async {
        while chat.revision() != Some(2) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    // A filtered message is blocked and recorded without its text.
    player.command("/g a forbiddenword here").await?;
    notice(&mut player, "Message blocked by the network filter.").await?;
    let records = chat.records();
    let blocked = records
        .iter()
        .find(|r| {
            r.outcomes
                .iter()
                .any(|o| matches!(o, Outcome::Rejected(Rejection::Filtered(_))))
        })
        .ok_or("missing filter outcome")?;
    assert_eq!(blocked.channel, "global");
    assert_eq!(blocked.configuration_revision, 2);
    assert_eq!(blocked.delivered, 0);
    assert!(
        records
            .iter()
            .any(|r| r.channel == "public" && r.outcomes.contains(&Outcome::Delivered))
    );

    // The duplicate quota holds within its window.
    player.command("/g same words").await?;
    heard(&mut player, "[Global] <Member> same words").await?;
    player.command("/g same words").await?;
    notice(&mut player, "You are sending messages too quickly.").await?;

    // A report preserves the public messages the reporter actually received.
    staff.command("/report Member abusive messages").await?;
    let event = staff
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
    let case = &open[0];
    assert!(text.contains(&case.id.to_string()));
    assert!(!case.evidence.is_empty());
    assert!(case.evidence.iter().all(cases::verify));
    let subject = edge
        .switches
        .identity(player.uuid())
        .ok_or("missing player")?
        .0;
    assert_eq!(case.subject, subject);

    // Two staff members claim at once: exactly one owns the case.
    let reviewer = |grants: &[&str]| {
        let mut principal =
            Principal::new(AccountId::generate().to_string(), grants.iter().copied())
                .authenticated(PrincipalKind::Staff, TokenId::generate(), Allow);
        principal.scope = format!("network:{network}");
        Context::new(principal).with_service(WriteServices::new(control.store.clone(), Quiet))
    };
    let (a, b) = (
        reviewer(&["moderation.read"]),
        reviewer(&["moderation.read"]),
    );
    let input = json!({"id": case.id, "expected_revision": case.revision, "change": "claim"});
    let mut plans = Vec::new();
    for ctx in [&a, &b] {
        let call = Call {
            input: input.clone(),
            mode: Mode::Plan,
            plan_id: None,
        };
        let plan: Plan = serde_json::from_value(
            control
                .registry
                .dispatch(&ctx.fresh(), "moderation.case.claim", call)
                .await?,
        )?;
        plans.push(Call {
            input: input.clone(),
            mode: Mode::Apply,
            plan_id: Some(plan.plan_id),
        });
    }
    let (fa, fb) = (a.fresh(), b.fresh());
    let (x, y) = tokio::join!(
        control
            .registry
            .dispatch(&fa, "moderation.case.claim", plans[0].clone()),
        control
            .registry
            .dispatch(&fb, "moderation.case.claim", plans[1].clone()),
    );
    assert_eq!([&x, &y].iter().filter(|r| r.is_ok()).count(), 1);
    let claimed = control
        .store
        .read(|tx| Ok(cases::get(tx, network, case.id)?))?;
    assert_eq!(claimed.status, Status::Claimed);
    assert!(
        [&a, &b]
            .iter()
            .any(|ctx| Some(ctx.principal.id.clone()) == claimed.assignee.map(|id| id.to_string()))
    );

    // Staff without the moderation duty are refused.
    let support = reviewer(&["support.read"]);
    let error = control
        .registry
        .dispatch(
            &support.fresh(),
            "moderation.case.get",
            Call {
                input: json!({"id": case.id}),
                ..Call::default()
            },
        )
        .await
        .err()
        .ok_or("support read a case")?;
    assert_eq!(error.code, atoll_types::ErrorCode::Forbidden);

    drop((staff, player));
    edge.stop().await;
    control.stop().await?;
    first.shutdown().await?;
    second.shutdown().await?;
    Ok(())
}

// The mute starts with one line, and every attempt gets the same answer. A
// player who is only behind the same address learns nothing about it.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_muted_player_reads_where_how_long_and_why() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let lobby =
        forwarded_engine(&dir.path().join("lobby"), &key, Ipv4Addr::LOCALHOST.into()).await?;
    let (control, [config]) = Control::start::<1>(dir.path()).await?;
    let here = atoll_moderation::policy::address_range(
        &config.address_key,
        config.network,
        Ipv4Addr::LOCALHOST.into(),
        32,
    )?;
    let edge = Gateway::build(
        config,
        &key,
        vec![route("lobby", &lobby)],
        None,
        false,
        None,
        Some(Configuration::default()),
    )
    .await?;
    let german = BotOptions {
        locale: "de_de".into(),
        ..BotOptions::named("Member")
    };
    let mut bot = Bot::connect(edge.addr, german).await?;
    let mut neighbour = edge.connect("Alpha").await?;
    for bot in [&mut bot, &mut neighbour] {
        move_to(bot, &[("lobby", &lobby)], "lobby").await?;
    }
    let (player, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;
    let kind = SanctionKind::Mute {
        channels: ["public".into()].into(),
    };
    let mut mute = decision(player, 0, kind, "Please stop spamming");
    mute.address = Some(here);
    mute.expires_at = mute.starts_at.checked_add(Duration::from_secs(600));
    control.issue(mute).await?;
    edge.synced(1).await?;
    let line =
        "Du kannst noch 10 Minuten lang nicht im öffentlichen Chat schreiben: Please stop spamming";
    notice(&mut bot, line).await?;
    // Exactly one line until the player writes.
    bot.command("/g").await?;
    bot.wait_for(
        |event| {
            assert!(!matches!(event, BotEvent::SystemMessage(text) if text == line));
            matches!(event, BotEvent::SystemMessage(text) if text == "Add a message after the command")
        },
        WAIT,
    )
    .await?;
    bot.chat("forbidden").await?;
    notice(&mut bot, line).await?;

    // A command that the proxy does not know can write to the chat as well.
    for command in [None, Some("/say forbidden too")] {
        match command {
            Some(command) => neighbour.command(command).await?,
            None => neighbour.chat("forbidden too").await?,
        }
        neighbour
            .wait_for(
                |event| {
                    let BotEvent::SystemMessage(text) = event else {
                        return false;
                    };
                    assert!(!text.contains("spamming"), "{text}");
                    text == "Chat is unavailable."
                },
                WAIT,
            )
            .await?;
    }

    drop((bot, neighbour));
    edge.stop().await;
    control.stop().await?;
    lobby.shutdown().await?;
    Ok(())
}
