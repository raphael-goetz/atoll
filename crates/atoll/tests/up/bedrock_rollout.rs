//! A compatible content update and a full stop of the only game server.
//! Keep both public connections open, including while there is no lobby.

use super::*;

// A confirmed move rotates the destination epoch. The player references
// stay the same and neither bot can reconnect behind this test's back.
async fn accounts(staff: &Client) -> Result<[PlayerRef; 2]> {
    let java = located(staff, "Observer").await?;
    let phone = located(staff, ".Visitor").await?;
    let players =
        serde_json::from_value::<[PlayerRef; 2]>(json!([java["reference"], phone["reference"]]))?;
    ensure!(players[0] != players[1]);
    Ok(players)
}

// Admission alone does not prove that the clients have left the loading
// screen. Each visit uses a different offset so an old packet cannot pass.
async fn together(
    ready: &Ready,
    staff: &Client,
    lobby: &Value,
    java: &mut Bot,
    phone: &mut Phone,
    offset: f64,
) -> Result<()> {
    let seats = client_rollout::seated(ready, staff, 2).await?;
    ensure!(
        seats.len() == 2
            && seats.iter().all(|seat| {
                seat["target"]["replica"] == lobby["id"]
                    && seat["target"]["generation"] == lobby["generation"]
            }),
        "expected both players on {lobby}, got {seats:?}"
    );
    phone
        .wait_until(
            |s| {
                s.players.contains_key(&java.uuid())
                    && s.entities.values().any(|e| e.name == "Observer")
            },
            WAIT,
        )
        .await?;
    let [x, y, z] = java.position();
    let west = x - offset;
    java.move_to(west, y, z).await?;
    phone
        .wait_until(
            |s| {
                s.entities
                    .values()
                    .any(|e| e.name == "Observer" && (e.position[0] - west).abs() < 0.1)
            },
            WAIT,
        )
        .await?;
    let id = phone.entity_id();
    let [x, y, z] = phone.position();
    let target = x + offset;
    phone.move_to(target, y, z).await?;
    java.wait_for(
        |event| {
            matches!(event, BotEvent::EntityMoved { entity_id, position, .. }
            if *entity_id == id && (position[0] - target).abs() < 0.1)
        },
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn bedrock_and_java_stay_through_an_update_and_a_lobby_restart() -> Result<()> {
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
    let first = ready.instance(&staff, "allocated").await?;
    together(&ready, &staff, &first, &mut java, &mut phone, 0.5).await?;
    let before = accounts(&staff).await?;

    // A real publication with no new block or item numbering or client pack.
    change(&staff, "kraken.schema.install_builtins", json!({})).await?;
    let release = publish_entry(
        &staff,
        "hub:welcome",
        "atoll.message",
        json!({
            "locales": {"network_default":"en","required":["en"]}, "placeholders":{},
            "text":{"translations":{"en":"Welcome"},"packaged":"Welcome"}
        }),
    )
    .await?;
    let updated = ready.serving_release(&staff, &release).await?;
    together(&ready, &staff, &updated, &mut java, &mut phone, 1.).await?;
    assert_eq!(accounts(&staff).await?, before);

    let mut scale = ready.group();
    scale["replicas"] = json!(0);
    replanned(&staff, "group.scale", scale.clone()).await?;
    ready
        .until(&staff, "the updated lobby to stop", |row, _| {
            row["id"] == updated["id"]
                && row["generation"] == updated["generation"]
                && row["phase"] == "stopped"
        })
        .await?;
    java.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby")),
        WAIT,
    ).await?;
    phone
        .wait_until(
            |s| {
                !s.players.contains_key(&java.uuid())
                    && !s.entities.values().any(|e| e.name == "Observer")
            },
            WAIT,
        )
        .await?;
    client_rollout::seated(&ready, &staff, 0).await?;

    scale["replicas"] = json!(1);
    placed(&staff, "group.scale", scale).await?;
    let next = ready
        .until(
            &staff,
            "both clients back in the updated lobby",
            |row, _| {
                row["phase"] == "allocated"
                    && row["runtime"]["release"] == release.as_str()
                    && (row["id"] != updated["id"] || row["generation"] != updated["generation"])
            },
        )
        .await?;
    together(&ready, &staff, &next, &mut java, &mut phone, -0.5).await?;
    assert_eq!(accounts(&staff).await?, before);
    phone.disconnect().await?;
    java.disconnect().await?;
    network.shutdown().await
}
