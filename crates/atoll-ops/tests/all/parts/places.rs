//! Places on a map that no game has published.
use atoll_kraken::builtin::MAP;

use super::*;

const SAVE: &str = "map.entry.save";

#[tokio::test]
async fn the_map_of_a_lobby_becomes_an_entry_that_places_can_point_to() {
    let n = Network::new();
    let release = published_world(&n.store, n.network, "Old harbor!", None);
    let input = json!({"map":release.candidate.map, "release":release.id});
    let saved = n.change(SAVE, input.clone()).await.unwrap();
    // The name follows the map, and nobody has to install a type first.
    assert_eq!(saved["key"], "maps:old_harbor");
    let call = Call {
        input: json!({"draft_id":saved["draft_id"], "id":saved["entry"]}),
        ..Default::default()
    };
    let ctx = n.ctx.fresh();
    let read = n.registry.dispatch(&ctx, "kraken.draft.entry", call);
    let row = read.await.unwrap();
    assert_eq!(row["schema"], MAP);
    let revision = release.candidate.revision.to_string();
    assert_eq!(row["payload"]["manifest"], revision.as_str());
    assert!(row["payload"]["component"].is_null());

    // The same map has one entry, whichever draft it is in.
    let mut again = input.clone();
    again["draft_id"] = saved["draft_id"].clone();
    again["key"] = json!("hub:other");
    let kept = n.change(SAVE, again).await.unwrap();
    assert_eq!(kept["entry"], saved["entry"]);
    assert_eq!(kept["key"], "maps:old_harbor");
    assert_eq!(kept["draft_id"], saved["draft_id"]);
    let fresh = n.change(SAVE, input).await.unwrap();
    assert_eq!(fresh["entry"], saved["entry"]);

    // Another map with the same name gets a free one.
    let second = published_world(&n.store, n.network, "Old Harbor", None);
    let id = &kept["draft_id"];
    let input = json!({"map":second.candidate.map, "release":second.id, "draft_id":id});
    let other = n.change(SAVE, input).await.unwrap();
    assert_eq!(other["key"], "maps:old_harbor_2");
    assert_ne!(other["entry"], saved["entry"]);
}

#[tokio::test]
async fn a_game_brings_the_entry_of_its_own_map() {
    let n = Network::new();
    let arena = reviewed_world(&n.store, n.network);
    let input = json!({"map":arena.candidate.map, "release":arena.id});
    let error = n.refused_plan(SAVE, input).await;
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("belongs to a game"), "{error}");
}
