//! A cached runtime, the starter template, the normal proxy and a real Java connection.

use super::*;

#[tokio::test]
async fn cached_development_sessions_release_their_place_after_the_last_player() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let staff = ready.studio(&password).await?;
    let scope = json!({"network_id": ready.network_id});
    let lobby = ready.instance(&staff, "ready").await?;
    let templates = staff
        .read::<Vec<Value>>("template.list", &scope)
        .await?
        .output;
    let template = template_named(&templates, "dev")?;
    let group = replanned(
        &staff,
        "group.create",
        json!({
            "network_id": ready.network_id, "name": "workshop", "environment": "dev",
            "template_id": template["id"], "revision": 1, "kind": "dev",
            "policy": {"fixed": {"replicas": 0}}, "follow": "dev"
        }),
    )
    .await?;
    assert_eq!(group["dev_idle_seconds"], 1800);
    let server = Ready {
        group_id: serde_json::from_value(group["id"].clone())?,
        ..ready
    };
    replanned(
        &staff,
        "routing.policy.publish",
        json!({
            "network_id": server.network_id, "expected_revision": 0,
            "policy": {"rules": [{"name": "workshop", "group": server.group_id}]}
        }),
    )
    .await?;
    timeout(WAIT, async {
        while status(data.path()).await?.routing_revision != 1 {
            sleep(Duration::from_millis(100)).await;
        }
        anyhow::Ok(())
    })
    .await
    .context("waiting for the route to the development group")??;

    // Leave just one port beside the lobby. A leak prevents the second start.
    let spare = (24_590..=24_599)
        .find(|&port| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok())
        .context("no free development port")?;
    replanned(
        &staff,
        "node.ports.set",
        json!({
            "network_id": server.network_id, "node_id": lobby["node_id"],
            "ports": [
                {"first": lobby["port"], "last": lobby["port"]},
                {"first": spare, "last": spare}
            ]
        }),
    )
    .await?;
    let policy = |seconds| {
        json!({
            "network_id": server.network_id, "group_id": server.group_id,
            "policy": {"fixed": {"replicas": 1}}, "dev_idle_seconds": seconds
        })
    };
    let mut previous: Option<Value> = None;
    for player in ["FirstVisit", "ReturnVisit"] {
        let requested = Instant::now();
        replanned(&staff, "group.scaling.set", policy(1800)).await?;
        let row = server
            .until(&staff, "a ready development instance", |row, _| {
                row["phase"] == "ready" && capable(row, "dev_debug")
            })
            .await?;
        let bot = Bot::connect(server.public, BotOptions::named(player)).await?;
        let seat = server.occupied(&staff).await?;
        assert_eq!(seat["target"]["replica"], row["id"]);
        assert_eq!(seat["target"]["generation"], row["generation"]);
        println!(
            "dev warm request_to_bot_join_ms={}",
            requested.elapsed().as_millis()
        );
        if let Some(old) = &previous {
            assert_eq!(old["port"], row["port"]);
            assert_ne!(old["generation"], row["generation"]);
        }
        let live = server
            .until(
                &staff,
                "a player on the development server",
                |instance, _| {
                    instance["phase"] == "allocated" && instance["runtime"]["connections"] == 1
                },
            )
            .await?;
        #[cfg(target_os = "linux")]
        ensure!(
            live["runtime"]["metrics"]["rss_bytes"].as_u64() > Some(0),
            "{live}"
        );
        let updated = replanned(&staff, "group.scaling.set", policy(1)).await?;
        assert_eq!(updated["dev_idle_seconds"], 1);
        bot.disconnect().await?;
        server
            .until(
                &staff,
                "the idle process to stop and release its reservation",
                |instance, group| {
                    instance["id"] == live["id"]
                        && instance["generation"] == live["generation"]
                        && instance["phase"] == "stopped"
                        && group["policy"]["fixed"]["replicas"] == 0
                },
            )
            .await?;
        let seats = staff
            .read::<Value>("reservation.inspect", &scope)
            .await?
            .output;
        assert_eq!(seats["held"], 0);
        assert_eq!(seats["occupied"], 0);
        previous = Some(row);
    }
    network.shutdown().await
}
