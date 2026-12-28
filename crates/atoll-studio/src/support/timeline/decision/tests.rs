use atoll_api::Limits;
use atoll_auth::{Authenticator, players::Subject};
use atoll_store::Store;
use atoll_types::{
    InstanceId, NetworkId, Scope, Timestamp,
    moderation::SanctionKind,
    players::{Destination, Profile},
};

use super::super::queue;
use super::*;
use crate::route_tests::{change, member, open, sample_network, serve_raw};

async fn login(client: &Client, store: &Store, network: NetworkId) -> PlayerRef {
    Authenticator::new(store.clone())
        .player_login(
            Subject {
                network,
                player: "00000000-0000-4000-8000-000000000033".parse().unwrap(),
            },
            Profile {
                name: "Diver".into(),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "cove".into(),
            },
        )
        .unwrap();
    client
        .read("player.lookup", &json!({"name":"Diver"}))
        .await
        .unwrap()
        .output
}

async fn report(client: &Client, subject: PlayerRef) -> Decision {
    let filed = change(
        client,
        "moderation.case.open",
        json!({
            "subject":subject, "reason":"Review this chat message"
        }),
    )
    .await;
    let id = serde_json::from_value(filed["case_id"].clone()).unwrap();
    let case = client
        .read::<View>("moderation.case.get", &json!({"id":id}))
        .await
        .unwrap()
        .output
        .case;
    assert_eq!(case.status, "open");
    Decision {
        id,
        subject,
        revision: case.revision,
        open: true,
    }
}

async fn timed_ban(client: &Client, decision: Decision) -> (Plan, Value) {
    let input = crate::staff::sanctions::issue_input(
        decision.subject,
        0,
        decision.id,
        "Repeated messages",
        SanctionKind::Ban,
        Some(600),
    );
    assert_eq!(input["duration_seconds"], 600);
    assert!(input.get("starts_at").is_none());
    assert!(input.get("expires_at").is_none());
    crate::staff::sanctions::plan(client, "sanction.issue", input, false)
        .await
        .unwrap()
}

#[test]
fn the_approved_length_cannot_change_or_become_permanent() {
    let requested = json!({"duration_seconds":600, "kind":"ban"});
    assert!(same_terms(
        &json!({"duration_seconds":600,"kind":"ban","starts_at":null,"expires_at":null}),
        &requested
    ));
    for changed in [
        json!({"duration_seconds":3600,"kind":"ban"}),
        json!({"duration_seconds":null,"kind":"ban"}),
        json!({"duration_seconds":600,"kind":"ban","starts_at":Timestamp::now()}),
    ] {
        assert!(!same_terms(&changed, &requested));
    }
}

async fn sanctions(client: &Client, subject: PlayerRef) -> Vec<Value> {
    let page = client
        .read::<Value>("sanction.list", &json!({"subject":subject}))
        .await
        .unwrap()
        .output;
    page["items"].as_array().unwrap().clone()
}

#[tokio::test]
async fn one_confirmed_decision_claims_and_records_the_exact_outcome() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let client = owner.clone().with_scope(Scope::Network(network));
    let player = login(&client, &store, network).await;
    let clear = report(&client, player).await;
    open(
        &owner,
        &format!("/reports?network={network}"),
        &["Kick, mute or ban", "Nothing wrong", ">Claim<"],
    )
    .await;
    let found = super::super::for_player(&client, player, None)
        .await
        .unwrap();
    assert_eq!(found.rows.len(), 1);
    assert_eq!(found.rows[0].case.id, clear.id);
    let unrelated = super::super::for_player(&client, PlayerRef::generate(), None)
        .await
        .unwrap();
    assert!(unrelated.rows.is_empty());
    let input = clear.dismiss();
    let plan = client.plan(RESOLVE, &input).await.unwrap();
    let mut expired = plan.clone();
    expired.expires_at = "1970-01-01T00:00:00Z".parse().unwrap();
    assert!(
        clear
            .apply(&client, RESOLVE, &input, &expired)
            .await
            .is_err()
    );
    let mut unexpected = plan.clone();
    unexpected.impact.approvals.push("ops.production".into());
    assert!(
        clear
            .apply(&client, RESOLVE, &input, &unexpected)
            .await
            .is_err()
    );
    let mut different = plan.clone();
    different.impact.changes["revision"] = json!(clear.revision + 1);
    assert!(
        clear
            .apply(&client, RESOLVE, &input, &different)
            .await
            .is_err()
    );
    let result = clear.apply(&client, RESOLVE, &input, &plan).await.unwrap();
    let events = result["case"]["timeline"].as_array().unwrap();
    assert_eq!(result["case"]["status"], "resolved");
    assert!(events[1]["kind"]["claimed"].is_object());
    assert_eq!(events[2]["kind"]["resolved"]["resolution"], "no_action");
    // It was open in the last answer, so somebody closed it since: read the
    // closed reports once more. After that they stay as they were read.
    let mut known = super::super::for_player(&client, player, Some(found))
        .await
        .unwrap();
    assert_eq!(known.rows.len(), 1);
    assert_eq!(known.rows[0].case.status, "resolved");
    known.rows[0].case.revision = 99;
    let again = super::super::for_player(&client, player, Some(known))
        .await
        .unwrap();
    assert_eq!(again.rows[0].case.revision, 99);
    assert!(sanctions(&client, player).await.is_empty());

    let decision = report(&client, player).await;
    let (plan, input) = timed_ban(&client, decision).await;
    let result = decision
        .apply(&client, "sanction.issue", &input, &plan)
        .await
        .unwrap();
    let events = result["case"]["timeline"].as_array().unwrap();
    assert_eq!(result["case"]["status"], "resolved");
    assert!(events[1]["kind"]["claimed"].is_object());
    assert_eq!(events[2]["kind"]["resolved"]["note"], "Repeated messages");
    let items = sanctions(&client, player).await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["case_id"], json!(decision.id));
    assert_eq!(items[0]["original"]["kind"], "ban");
    let original = &items[0]["original"];
    let start: Timestamp = serde_json::from_value(original["starts_at"].clone()).unwrap();
    let end: Timestamp = serde_json::from_value(original["expires_at"].clone()).unwrap();
    assert_eq!(
        end.duration_since(start),
        Some(std::time::Duration::from_secs(600))
    );
    assert_eq!(
        events[2]["kind"]["resolved"]["resolution"]["sanctioned"],
        items[0]["original"]["id"]
    );
    assert!(
        decision
            .apply(&client, "sanction.issue", &input, &plan)
            .await
            .is_err()
    );
    assert_eq!(sanctions(&client, player).await.len(), 1);
    server.abort();
}

#[tokio::test]
async fn another_moderators_claim_prevents_the_issue_even_after_a_refresh() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let other = member(&owner, &store, &base, network, "moderator")
        .await
        .with_scope(Scope::Network(network));
    let client = owner.with_scope(Scope::Network(network));
    let player = login(&client, &store, network).await;
    let decision = report(&client, player).await;
    let (plan, input) = timed_ban(&client, decision).await;
    let claimed = change(
        &other,
        CLAIM,
        json!({
            "id":decision.id, "expected_revision":decision.revision, "change":"claim"
        }),
    )
    .await;
    let mine = queue(&other, "claimed", true).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].case.id, decision.id);
    assert!(queue(&client, "claimed", true).await.unwrap().is_empty());
    assert_eq!(queue(&client, "claimed", false).await.unwrap().len(), 1);
    assert!(
        decision
            .apply(&client, "sanction.issue", &input, &plan)
            .await
            .is_err()
    );
    let current = Decision {
        revision: claimed["case"]["revision"].as_u64().unwrap(),
        open: false,
        ..decision
    };
    assert!(
        current
            .apply(&client, "sanction.issue", &input, &plan)
            .await
            .is_err()
    );
    assert!(sanctions(&client, player).await.is_empty());
    server.abort();
}
