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

fn filtered() -> Configuration {
    let mut config = Configuration::default();
    config.filters[0].rules.push(Rule {
        matcher: Matcher::Pattern("forbiddenword".into()),
        action: Action::Reject {
            reason: "Message blocked by the network filter.".into(),
        },
    });
    config
}

async fn heard(bot: &mut Bot, expected: &str) -> Result {
    bot.wait_for(
        |event| matches!(event, BotEvent::Chat { text, .. } if text == expected),
        WAIT,
    )
    .await?;
    Ok(())
}

async fn silent(bot: &mut Bot, forbidden: &str, marker: &str) -> Result {
    bot.wait_for(
        |event| {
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

async fn move_to(bot: &mut Bot, engines: &[(&str, &RunningEngine)], name: &str) -> Result {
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
    let edge = Gateway::build(config, &key, routes, None, false, None, Some(filtered())).await?;
    let chat = edge.chat.clone().ok_or("chat dispatch disabled")?;
    // "Visitor" is staff on this listener and may switch servers.
    let mut staff = edge.connect("Visitor").await?;
    let mut player = edge.connect("Member").await?;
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

    // Server chat stays on one backend. Global chat crosses after a switch.
    move_to(&mut staff, &engines, away).await?;
    player.chat("server only").await?;
    heard(&mut player, "<Member> server only").await?;
    player.command("/g hello network").await?;
    heard(&mut player, "[Global] <Member> hello network").await?;
    silent(&mut staff, "server only", "hello network").await?;
    staff.chat("after the switch").await?;
    heard(&mut staff, "<Visitor> after the switch").await?;
    staff.command("/g staff is back").await?;
    silent(&mut player, "after the switch", "staff is back").await?;

    // Staff chat reaches staff only. Players get a generic refusal.
    player.command("/sc let me in").await?;
    notice(&mut player, "Message not delivered.").await?;
    staff.command("/sc internal note").await?;
    heard(&mut staff, "[Staff] <Visitor> internal note").await?;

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
