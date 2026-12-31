//! Your own versions of recipes on the page of a part.
use super::{backups::mount, parts::review, *};
use crate::library::change;

#[tokio::test]
async fn the_page_of_a_part_brings_back_its_recipes_and_says_what_is_lost() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let client = owner.clone().with_scope(Scope::Network(network));
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let files = atoll_part::read_folder(&root).unwrap();
    let bytes = atoll_part::encode_folder(&files).unwrap();
    let receipt = client.upload::<Value>("part", None, bytes).await.unwrap();
    change(&client, "part.install", json!({"upload":receipt["upload"]}))
        .await
        .unwrap();
    let mut own: Value = serde_json::from_slice(&files["recipes/advance.json"]).unwrap();
    own["steps"][0]["uses"] = json!("trail.quests.qualify");
    let id = "trail.beacon_quests";
    let save = json!({"id":id,"recipe":"trail.advance","generation":1,"document":own});
    change(&client, "part.recipe.save", save).await.unwrap();

    let page = format!("/settings/parts?network={network}&part={id}");
    let mut dom = mount(&owner, &page);
    settle(&mut dom, "the own version", |html| {
        html.contains("trail.advance runs in your own version")
    })
    .await;
    let approve = review(&mut dom, "part-recipes", "Bring back").await;
    let html = dioxus::ssr::render(&dom);
    for line in [
        "Bring back the original recipes of trail.beacon_quests",
        "Your version of trail.advance is deleted, and Atoll keeps no copy.",
        "trail.advance step win uses trail.qualify",
    ] {
        assert!(html.contains(line), "{line}\n{html}");
    }
    interact(&mut dom, &approve, None);
    settle(&mut dom, "the original recipes", |html| {
        html.contains("Brought back the original recipes.") && !html.contains("part-recipes")
    })
    .await;
    server.abort();
}
