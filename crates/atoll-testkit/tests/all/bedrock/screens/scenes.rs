use super::*;
use atoll_pumpkin::{SceneContent, SceneError};
use atoll_wire::serverbound::SNEAK;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn camera_moves_and_returns_on_sneak_or_disconnect() -> Result<()> {
    scenario(flight).await
}

async fn flight(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let scene = crate::sounds::id(6);
    let flight = serde_json::from_value(json!({
        "duration_ticks":12000, "cancellation":"skippable",
        "origin":[0.5,70,0.5], "tracks":[
            {"kind":"camera", "cues":[
                {"tick":0,"value":{"position":[0,2,0],"yaw":30,"pitch":0}},
                {"tick":20,"value":{"position":[2,3,1],"yaw":60,"pitch":15}}
            ]},
            {"kind":"text", "cues":[{"tick":0,"value":[{"text":"Above the bay"}]}]},
            {"kind":"fade","cues":[{"tick":0,"value":{"fade_in_ticks":5,"stay_ticks":10,"fade_out_ticks":5}}]}
        ]
    }))?;
    server.install_scenes(SceneContent {
        scenes: [(scene, ("demo:bay".parse()?, flight))].into(),
        ..Default::default()
    })?;
    let (mut java, bed) = join(server, address).await?;
    let own = java.entity_id();
    for player in [java.uuid(), bed.uuid()] {
        timeout(WAIT, async {
            loop {
                match server.play_scene(player, scene) {
                    Err(SceneError::Offline) => tokio::task::yield_now().await,
                    other => return other,
                }
            }
        })
        .await??;
    }
    let camera = match java
        .wait_for(|e| matches!(e, BotEvent::Camera(id) if *id != own), WAIT)
        .await?
    {
        BotEvent::Camera(id) => id,
        _ => unreachable!(),
    };
    // The players can spawn at different feet. Both shots must still reach
    // the same world point, including the offset from the authored origin.
    let destination = [2.5_f32, 73., 1.5];
    java.wait_for(
        |e| {
            matches!(e, BotEvent::EntityPosition { entity_id, position }
            if *entity_id == camera && *position == destination.map(f64::from))
        },
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            s.camera_preset
                .as_ref()
                .is_some_and(|(name, parent)| name == "atoll:scene" && parent == "minecraft:free")
                && s.camera.as_ref().is_some_and(|c| {
                    c.position == destination && c.rotation == [15., 60.] && c.seconds == 1.
                })
                && s.titles.title.contains("Above the bay")
                && s.fade == Some([0.25, 0.5, 0.25])
        },
        WAIT,
    )
    .await?;
    bed.input(SNEAK).await?;
    bed.input(0).await?;
    bed.wait_until(
        |s| s.camera.is_none() && s.fade.is_none() && s.titles.title.is_empty(),
        WAIT,
    )
    .await?;
    ensure!(server.active_scenes() == 1);
    java.input(SNEAK).await?;
    java.input(0).await?;
    java.wait_for(|e| matches!(e, BotEvent::Camera(id) if *id == own), WAIT)
        .await?;
    ensure!(server.active_scenes() == 0);

    server.play_scene(bed.uuid(), scene)?;
    bed.wait_until(|s| s.camera.is_some(), WAIT).await?;
    bed.disconnect().await?;
    timeout(WAIT, async {
        while server.active_scenes() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}
