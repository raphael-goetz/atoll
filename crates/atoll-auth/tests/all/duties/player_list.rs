//! Directory behavior at the same registry boundary used by Studio.
use super::*;
use atoll_auth::players::privacy::PrivacyRegistry;

fn subject(network: NetworkId, index: u8) -> Subject {
    Subject {
        network,
        player: format!("00000000-0000-4000-8000-{index:012}")
            .parse()
            .unwrap(),
    }
}

#[tokio::test]
async fn supporter_search_is_network_scoped_and_audited_without_player_data() {
    let f = Fixture::new().await;
    let helper = f.staff(&f.helper, Some(f.network));
    let admin = f.staff(&f.owner, None);
    let game = f.login(subject(f.network, 1), "Harbor");
    let player = f.auth.player_context(&game).unwrap();
    let reference = player.principal.id.clone();
    f.auth
        .player_disconnect(game.subject(), game.session().epoch)
        .unwrap();
    f.login(subject(f.network, 2), "EastHarbor");
    f.login(subject(NetworkId::generate(), 1), "HarborOther");

    let args = json!({"prefix":"hArB"});
    let page = f.query(&helper, "player.list", args.clone()).await.unwrap();
    let rows = page["items"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["reference"], reference);
    assert_eq!(row["name"], "Harbor");
    assert_eq!(row["online"], false);
    assert!(row["last_seen"].is_string());
    // How often and how long somebody was here needs a right that a
    // supporter does not have.
    assert_eq!(row.as_object().unwrap().len(), 4);
    assert!(page["next_cursor"].is_null());
    for denied in [&admin, &player] {
        let error = f
            .query(denied, "player.list", args.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }

    let log = f
        .query(&admin, "audit.query", json!({"operation":"player.list"}))
        .await
        .unwrap();
    let records = log["items"].as_array().unwrap();
    assert!(records.iter().any(|entry| entry["outcome"] == "success"
        && entry["actor"] == helper.principal.id
        && entry["scope"] == helper.principal.scope));
    assert!(records.iter().any(|entry| entry["outcome"] == "denied"));
    let encoded = log.to_string();
    for marker in ["Harbor", "hArB", &game.subject().player.to_string()] {
        assert!(!encoded.contains(marker));
    }
}

#[tokio::test]
async fn continuing_after_erasure_never_skips_or_counts_an_invisible_row() {
    let f = Fixture::new().await;
    let helper = f.staff(&f.helper, Some(f.network));
    let first = f.login(subject(f.network, 1), "ReefOne");
    let second = f.login(subject(f.network, 2), "ReefTwo");
    let third = f.login(subject(f.network, 3), "ReefThree");
    let page = f
        .query(&helper, "player.list", json!({"prefix":"Reef","limit":1}))
        .await
        .unwrap();
    let cursor = &page["next_cursor"];
    assert!(cursor.is_string());
    assert_eq!(page["items"][0]["name"], "ReefThree");
    assert_eq!(page["items"][0]["online"], true);

    // Remove the page boundary and the next result. No offsets or totals
    // should expose the holes, and the final row must still be reachable.
    f.store
        .write(|tx| {
            let registry = PrivacyRegistry::default();
            registry.erase(tx, third.subject())?;
            registry.erase(tx, second.subject())?;
            Ok(())
        })
        .unwrap();
    let tail = f
        .query(
            &helper,
            "player.list",
            json!({"prefix":"REEF","limit":1,"cursor":cursor}),
        )
        .await
        .unwrap();
    assert_eq!(tail["items"][0]["name"], "ReefOne");
    assert_eq!(
        tail["items"][0]["reference"],
        json!(f.auth.player_context(&first).unwrap().principal.id)
    );
    assert!(tail["next_cursor"].is_null());
    let remaining = f
        .query(&helper, "player.list", json!({"limit":1}))
        .await
        .unwrap();
    assert_eq!(remaining["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        remaining["items"][0]["reference"],
        tail["items"][0]["reference"]
    );
    assert!(remaining["next_cursor"].is_null());
    let summary = f.query(&helper, "player.summary", json!({})).await.unwrap();
    assert_eq!(summary["known"], 1);
    assert_eq!(summary["online"], 1);
    for input in [
        json!({"limit":0}),
        json!({"limit":101}),
        json!({"cursor":"broken"}),
        json!({"prefix":"Other","cursor":cursor}),
        json!({"prefix":"*"}),
    ] {
        let error = f.query(&helper, "player.list", input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
    let elsewhere = f.staff(&f.owner, Some(NetworkId::generate()));
    let error = f
        .query(
            &elsewhere,
            "player.list",
            json!({"prefix":"Reef","cursor":cursor}),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn one_person_is_listed_by_reference_and_named_in_the_record() {
    let f = Fixture::new().await;
    let helper = f.staff(&f.helper, Some(f.network));
    let owner = f.staff(&f.owner, Some(f.network));
    let game = f.login(subject(f.network, 1), "Harbor");
    f.login(subject(f.network, 2), "Reef");
    let reference = f.auth.player_context(&game).unwrap().principal.id;
    let one = json!({"reference":reference});
    let page = f.query(&helper, "player.list", one.clone()).await.unwrap();
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["name"], "Harbor");
    assert!(page["items"][0].get("visits").is_none());
    let full = f.query(&owner, "player.list", one.clone()).await.unwrap();
    assert_eq!(full["items"][0]["visits"], 1);
    assert_eq!(
        full["items"][0]["first_seen"],
        json!(game.session().started_at)
    );
    assert!(full["items"][0]["seconds"].is_u64());

    // Nobody, and somebody of another network, look the same.
    let other = f.login(subject(NetworkId::generate(), 1), "Harbor");
    let other = f.auth.player_context(&other).unwrap().principal.id;
    let nobody = atoll_types::players::PlayerRef::generate().to_string();
    for stranger in [&other, &nobody] {
        let page = f
            .query(&owner, "player.list", json!({"reference":stranger}))
            .await
            .unwrap();
        assert_eq!(page, json!({"items":[],"next_cursor":null}));
    }
    let mixed = json!({"reference":reference, "prefix":"Har"});
    let error = f.query(&helper, "player.list", mixed).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);

    // The record says about whom, as it does for a lookup by name.
    let admin = f.staff(&f.owner, None);
    let targets = async |operation: &str| {
        let input = json!({"operation":operation, "actor":helper.principal.id});
        let log = f.query(&admin, "audit.query", input).await.unwrap();
        log["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["outcome"] == "success")
            .map(|row| row["target"].clone())
            .collect::<Vec<_>>()
    };
    f.query(&helper, "player.lookup", json!({"name":"Harbor"}))
        .await
        .unwrap();
    let looked_up = targets("player.lookup").await;
    assert_eq!(looked_up.len(), 1);
    assert_ne!(looked_up[0], "player.lookup");
    assert_eq!(targets("player.list").await, looked_up);
}
