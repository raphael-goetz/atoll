//! MD-051 and MD-052 at the same dispatch boundary used by Studio and MCP.

use atoll_moderation::support::{self, Actor, Step, Via};
use atoll_store::insights::{self, Fact};
use atoll_types::{
    AccountId, GroupId,
    insights::{Activity, CaseRow, Oversight, Timing},
};

use super::*;

const ACTIVITY: &str = "insights.activity";
const OVERSIGHT: &str = "insights.oversight";
const CASES: &str = "insights.cases";

async fn network(f: &Fixture) -> NetworkId {
    let owner = f.staff(&f.owner, None);
    let net = change(
        &f.registry,
        &owner,
        "network.create",
        json!({
            "name":"harbor", "budget":{"cpu_millis":1000,"memory_mib":1024},
        }),
    )
    .await;
    let network = serde_json::from_value(net["id"].clone()).unwrap();
    change(
        &f.registry,
        &owner,
        "role.assign",
        json!({
            "account_id":f.helper.account_id, "scope":Scope::Network(network), "role":"supporter"
        }),
    )
    .await;
    network
}

fn before(now: Timestamp, seconds: u64) -> Timestamp {
    now.checked_sub(Duration::from_secs(seconds)).unwrap()
}

#[tokio::test]
async fn activity_replays_transfers_and_ticket_transitions_while_drill_down_requires_case_access() {
    let f = Fixture::new().await;
    let network = network(&f).await;
    let global = f.staff(&f.owner, None);
    let owner = f.staff(&f.owner, Some(network));
    let helper = f.staff(&f.helper, Some(network));
    let subject = Subject {
        network,
        player: "00000000-0000-4000-8000-000000000033".parse().unwrap(),
    };
    let login = f.login(subject, "Guest33");
    let mut next = login.session().destination.clone();
    next.backend = InstanceId::generate();
    f.auth.player_transfer(&login, next).unwrap();
    let player = PlayerRef::generate();
    let staff = AccountId::generate();
    let actor = Actor {
        account: staff,
        assigns: true,
    };
    let group = GroupId::generate();
    let now = Timestamp::now();
    let id = f
        .store
        .write(|tx| {
            let case = cases::open(
                tx,
                network,
                staff,
                player,
                "private statement".into(),
                &[],
                before(now, 300),
            )?;
            let ticket = support::send(
                tx,
                network,
                player,
                OperationId::generate(),
                "private question",
                Via::Game,
                before(now, 180),
            )?
            .ticket;
            support::change(tx, network, ticket, 1, actor, Step::Claim, before(now, 179))?;
            let key = OperationId::generate();
            for _ in 0..2 {
                support::reply(
                    tx,
                    network,
                    ticket,
                    staff,
                    key,
                    "private reply",
                    before(now, 171),
                )?;
            }
            support::change(
                tx,
                network,
                ticket,
                3,
                actor,
                Step::Resolve,
                before(now, 125),
            )?;
            for (i, seconds) in [58, 4, 17, 120].into_iter().enumerate() {
                for _ in 0..2 {
                    insights::record(
                        tx,
                        network,
                        i,
                        before(now, 60 * i as u64),
                        Fact::Queue {
                            group: Some(group),
                            seconds,
                            abandoned: i == 3,
                        },
                    )?;
                }
            }
            Ok(case.case_id)
        })
        .unwrap();
    // Two first readers race the initialization marker. Both must see the
    // retained ticket exactly once, including events already projected live.
    let (a, b) = tokio::join!(
        f.query(&helper, ACTIVITY, json!({"range":"24h"})),
        f.query(&owner, ACTIVITY, json!({"range":"24h"})),
    );
    for wire in [a.unwrap(), b.unwrap()] {
        for secret in [
            "Guest33",
            "private",
            "pref_",
            "case_",
            "epoch_",
            "appeals",
            "reversals",
        ] {
            assert!(!wire.to_string().contains(secret));
        }
        let totals: Activity = serde_json::from_value(wire).unwrap();
        assert_eq!((totals.online, totals.peak), (1, 1));
        assert_eq!(
            totals.queue,
            Timing {
                samples: 3,
                median_seconds: Some(20),
                p90_seconds: Some(60)
            }
        );
        assert_eq!(totals.abandoned, 1);
        assert_eq!(totals.unresolved, 1);
        assert!(totals.oldest_seconds.is_some_and(|age| age >= 300));
        assert_eq!(
            totals.first_reply,
            Timing {
                samples: 1,
                median_seconds: Some(10),
                p90_seconds: Some(10)
            }
        );
        assert_eq!(
            totals.resolution,
            Timing {
                samples: 1,
                median_seconds: Some(60),
                p90_seconds: Some(60)
            }
        );
    }
    let scoped: Activity = f
        .read(&helper, ACTIVITY, json!({"group":group,"range":"30d"}))
        .await;
    assert_eq!(
        (scoped.online, scoped.queue.samples, scoped.unresolved),
        (0, 3, 1)
    );
    assert_eq!(scoped.players.len(), 30);
    assert_eq!(
        f.query(&helper, CASES, json!({})).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
    let cases: Vec<CaseRow> = f.read(&owner, CASES, json!({})).await;
    assert_eq!(cases.len(), 1);
    assert_eq!(cases[0].id, id);
    let log: Value = f
        .read(&global, "audit.query", json!({"operation":CASES}))
        .await;
    assert_eq!(log["items"][0]["outcome"], "success");
    assert_eq!(log["items"][1]["outcome"], "denied");
    assert!(!log.to_string().contains(&id.to_string()));
    assert_eq!(
        f.query(&global, ACTIVITY, json!({}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let elsewhere = f.staff(&f.helper, Some(NetworkId::generate()));
    assert_eq!(
        f.query(&elsewhere, ACTIVITY, json!({}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        f.query(&owner, ACTIVITY, json!({"range":"all"}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}

#[tokio::test]
async fn oversight_reconciles_every_late_duplicate_and_excludes_private_data_and_ungranted_tools() {
    let f = Fixture::new().await;
    let network = network(&f).await;
    let helper = f.staff(&f.helper, Some(network));
    let owner = f.staff(&f.owner, Some(network));
    let global = f.staff(&f.owner, None);
    let now = Timestamp::now();
    f.store
        .write(|tx| {
            let subject = PlayerRef::generate();
            let staff = AccountId::generate();
            for reason in [
                "private statement",
                "a second statement",
                "a second statement",
            ] {
                cases::open(tx, network, staff, subject, reason.into(), &[], now)?;
            }
            for (i, fact) in [
                Fact::Lifted,
                Fact::Reduced,
                Fact::Upheld,
                Fact::Upheld,
                Fact::Reversal,
                Fact::Reversal,
                Fact::FilterOverride,
                Fact::DeliveryFailure,
                Fact::EconomyAdjustment,
            ]
            .into_iter()
            .enumerate()
            {
                for _ in 0..2 {
                    insights::record(tx, network, i, before(now, 3600 * i as u64), fact)?;
                }
            }
            insights::record(tx, network, 33, before(now, 2 * 86_400), Fact::Reversal)?;
            insights::record(tx, NetworkId::generate(), 5, now, Fact::Reversal)?;
            Ok(())
        })
        .unwrap();
    let visible = |ctx: &Context| {
        f.registry
            .descriptors(&ctx.principal)
            .filter(|op| op.name.starts_with("insights."))
            .map(|op| op.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(visible(&helper), [ACTIVITY]);
    assert_eq!(visible(&owner), [ACTIVITY, CASES, OVERSIGHT]);
    assert_eq!(
        f.query(&helper, OVERSIGHT, json!({}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let expected = Oversight {
        repeat_reports: 1,
        upheld: 2,
        reduced: 1,
        lifted: 1,
        reversals: 2,
        filter_overrides: 1,
        delivery_failures: 1,
        economy_adjustments: 1,
    };
    assert_eq!(
        f.query(&owner, OVERSIGHT, json!({})).await.unwrap(),
        json!(expected)
    );
    let scope = Scope::Network(network);
    let issued = change(
        &f.registry,
        &global,
        "token.create",
        json!({
            "kind":"agent","label":"dashboard","scope":scope,"capabilities":["insights.oversight"],
            "expires_at":now.checked_add(Duration::from_secs(600))
        }),
    )
    .await;
    let principal = f
        .auth
        .authenticate_agent(issued["token"].as_str().unwrap(), scope)
        .unwrap();
    let agent = f.auth.context(principal).with_agent_surface("mcp");
    assert_eq!(visible(&agent), [OVERSIGHT]);
    assert!(f.registry.mcp_allowed(OVERSIGHT));
    assert!(f.registry.mcp_allowed(ACTIVITY));
    let week = f
        .query(&agent, OVERSIGHT, json!({"range":"7d"}))
        .await
        .unwrap();
    assert_eq!(
        week,
        json!(Oversight {
            reversals: 3,
            ..expected
        })
    );
    let log: Value = f
        .read(&global, "audit.query", json!({"operation":OVERSIGHT}))
        .await;
    assert_eq!(log["items"][0]["metadata"]["request"]["surface"], "mcp");
    assert_eq!(log["items"][2]["outcome"], "denied");
}
