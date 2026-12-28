//! CT-054/055. Interrupt an attached camera, live actor, title and sound in
//! the embedded engine. Read the actual client packets as well as engine state.

use std::{collections::BTreeSet, time::Duration};

use atoll_content::{HudCommand, HudHandle, HudHandleId, SoundChannel, SoundRequest};
use atoll_moderation::observe::{GameMode, Snapshot};
use atoll_pumpkin::{
    HudScope, Huds, PreparedScenes, RunningEngine, SceneContent, SceneEnd, SceneError, Sounds,
    actors::ActorSpec,
};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_types::{InstanceId, PlayerId, ReleaseId};
use atoll_wire::{hud::HudPacket, player::PlayerPacket, sounds::SoundPacket};
use serde_json::json;
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    actors::{Result, rig, wave},
    hud,
    sounds::{TEMPLATE, TRACK, id, install_for},
};

const WAIT: Duration = Duration::from_secs(30);
const RIG: usize = 10;
const INTRO: usize = 11;
const NEXT: usize = 12;

fn install(server: &RunningEngine, huds: &Huds) -> Result<Sounds> {
    // The sound clock is manual. A short recording cannot expire before an
    // interruption even if the machine takes seconds to schedule the test.
    let sounds = install_for(server, vec![], None, TEMPLATE)?;
    server.install_scenes(content(&sounds, huds)?)?;
    Ok(sounds)
}

fn content(sounds: &Sounds, huds: &Huds) -> Result<SceneContent> {
    let intro = serde_json::from_value(json!({
        "duration_ticks": 12000, "cancellation": "skippable", "tracks": [
            {"kind":"camera", "cues":[{"tick":0,"value":{"position":[0,2,0],"yaw":90,"pitch":0}}]},
            {"kind":"actor", "actor":{"kind":"rig","id":id(RIG)}, "cues":[{"tick":0,"value":"wave"}]},
            {"kind":"sound", "cues":[{"tick":0,"value":id(TRACK)}]},
            {"kind":"text", "cues":[{"tick":0,"value":[{"text":"Opening"}]}]}
        ]
    }))?;
    let next = serde_json::from_value(json!({
        "duration_ticks":12000, "cancellation":"runtime_only", "tracks":[
            {"kind":"text","cues":[{"tick":11999,"value":[{"text":"Later"}]}]}
        ]
    }))?;
    Ok(SceneContent {
        scenes: [
            (id(INTRO), ("demo:intro".parse()?, intro)),
            (id(NEXT), ("demo:next".parse()?, next)),
        ]
        .into(),
        actors: [(id(RIG), ActorSpec::new(rig()?, vec![wave()], [0.; 3]))].into(),
        sounds: Some(sounds.clone()),
        huds: Some(huds.clone()),
        ..SceneContent::default()
    })
}

pub(super) async fn present(
    server: &RunningEngine,
    player: Uuid,
    instance: InstanceId,
) -> Result<Snapshot> {
    timeout(WAIT, async {
        loop {
            let check = server
                .commands()
                .try_enqueue(move |ctx| ctx.observer_snapshot(player, instance))?;
            if let Some(snapshot) = check.wait().await?.1 {
                return Ok(snapshot);
            }
        }
    })
    .await?
}

// A scene takes three private IDs, one empty camera display and two bones.
async fn start(server: &RunningEngine, bot: &mut Bot) -> Result<BTreeSet<i32>> {
    let own = bot.entity_id();
    server.play_scene(bot.uuid(), id(INTRO))?;
    let mut ids = BTreeSet::new();
    let (mut attached, mut playing, mut title) = (false, false, false);
    bot.wait_for(
        |event| {
            match event {
                BotEvent::DisplaySpawned { entity_id, .. } => {
                    ids.insert(*entity_id);
                }
                BotEvent::Camera(id) if *id != own => {
                    assert!(ids.contains(id), "camera attached before its display");
                    attached = true;
                }
                BotEvent::Heard(SoundPacket::Play { name, channel, .. })
                    if name == "harbor:track" && channel == "records" =>
                {
                    playing = true
                }
                BotEvent::Hud(HudPacket::Title(text)) if text == "Opening" => title = true,
                _ => {}
            }
            ids.len() == 3 && attached && playing && title
        },
        WAIT,
    )
    .await?;
    assert_eq!(server.active_scenes(), 1);
    assert_eq!(server.actors().list().len(), 1);
    Ok(ids)
}

// A marker on a separate slider follows the last actor unpair. Count all the
// releases until then, including any duplicates from a second end notification.
async fn released(
    server: &RunningEngine,
    sounds: &Sounds,
    bot: &mut Bot,
    ids: BTreeSet<i32>,
    expected_camera: i32,
    expected_title: &str,
) -> Result {
    timeout(WAIT, async {
        loop {
            let actors = server.actors();
            let check = server.commands().try_enqueue(move |_| {
                let stats = actors.stats();
                stats.actors == 0
                    && stats.displays == 0
                    && stats.display_spawns == stats.removals
                    && actors.list().is_empty()
            })?;
            if check.wait().await?.1 {
                return Result::Ok(());
            }
        }
    })
    .await??;
    let viewer = PlayerId(bot.uuid());
    let marker = sounds.play(&[viewer], &SoundRequest::new(id(TRACK), SoundChannel::Ui))?;
    let (mut cameras, mut gone, mut stops, mut titles) =
        (vec![], Vec::<i32>::new(), vec![], vec![]);
    bot.wait_for(
        |event| {
            match event {
                BotEvent::Camera(id) => cameras.push(*id),
                BotEvent::EntitiesRemoved(removed) => {
                    gone.extend(removed.iter().copied().filter(|id| ids.contains(id)))
                }
                BotEvent::Heard(SoundPacket::Play { channel, .. }) if channel == "ui" => {
                    return true;
                }
                BotEvent::Heard(stop @ SoundPacket::Stop { .. }) => stops.push(stop.clone()),
                BotEvent::Hud(HudPacket::Title(text)) => titles.push(text.clone()),
                BotEvent::Hud(HudPacket::ClearTitles) => titles.push(String::new()),
                _ => {}
            }
            false
        },
        WAIT,
    )
    .await?;
    sounds.stop(marker)?;
    assert_eq!(cameras, [expected_camera]);
    gone.sort_unstable();
    assert_eq!(gone, ids.into_iter().collect::<Vec<_>>());
    assert_eq!(
        stops,
        [SoundPacket::Stop {
            name: Some("harbor:track".into()),
            channel: Some("records".into())
        }]
    );
    // Both release and a HUD takeover reset the borrowed title timings
    // before showing the HUD. A late clear would overwrite the new title.
    assert_eq!(titles.len(), 2, "{titles:?}");
    assert!(titles[0].is_empty(), "{titles:?}");
    assert!(
        titles
            .last()
            .is_some_and(|text| text.contains(expected_title)),
        "{titles:?}"
    );
    Ok(())
}

pub(super) fn flight(starts: serde_json::Value) -> Result<atoll_content::Scene> {
    Ok(serde_json::from_value(json!({
        "duration_ticks":400, "cancellation":"skippable", "starts":starts,
        "tracks":[
            {"kind":"camera","cues":[{"tick":0,"value":{"position":[0,2,0],"yaw":90,"pitch":0}}]},
            {"kind":"text","cues":[{"tick":0,"value":[{"text":"Over the gate"}]}]},
            {"kind":"display","cues":[{"tick":0,"value":[{
                "kind":"block","block":"minecraft:black_concrete","position":[2,1,1],
                "scale":[1,3,0.02],"brightness":0
            }]}]}
        ]
    }))?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_flight_yields_to_sneak_and_does_not_repeat_on_return() -> Result {
    let dir = tempfile::tempdir()?;
    let (server, _huds) = hud::start(dir.path(), None, true).await?;
    let flight = flight(json!({"arrival":"once"}))?;
    // This marker can play only after the join edge, on an idle viewer.
    let marker = serde_json::from_value(json!({
        "duration_ticks":3, "cancellation":"skippable",
        "starts":{"interval":{"min_ticks":10,"max_ticks":10}},
        "tracks":[{"kind":"text","cues":[{"tick":0,"value":[{"text":"On the road"}]}]}]
    }))?;
    server.install_scenes(SceneContent {
        scenes: [
            (id(INTRO), ("demo:flight".parse()?, flight)),
            (id(NEXT), ("demo:road".parse()?, marker)),
        ]
        .into(),
        ..Default::default()
    })?;
    let mut viewer = Bot::connect_embedded(&server, BotOptions::named("Viewer")).await?;
    let (own, player) = (viewer.entity_id(), viewer.uuid());
    let (mut attached, mut shutter) = (false, None);
    viewer
        .wait_for(
            |event| {
                match event {
                    BotEvent::Camera(id) if *id != own => attached = true,
                    BotEvent::OtherSpawned {
                        entity_id,
                        kind: "block_display",
                    } => shutter = Some(*entity_id),
                    _ => {}
                }
                attached && shutter.is_some()
            },
            WAIT,
        )
        .await?;
    viewer.input(atoll_wire::serverbound::SNEAK).await?;
    viewer.input(0).await?;
    let (mut home, mut clear) = (false, false);
    viewer
        .wait_for(
            |event| {
                match event {
                    BotEvent::Camera(id) if *id == own => home = true,
                    BotEvent::EntitiesRemoved(ids)
                        if shutter.is_some_and(|id| ids.contains(&id)) =>
                    {
                        clear = true
                    }
                    _ => {}
                }
                home && clear
            },
            WAIT,
        )
        .await?;
    viewer.disconnect().await?;
    timeout(WAIT, async {
        while !server.online_players().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let mut returning = Bot::connect_embedded(&server, BotOptions::named("Viewer")).await?;
    assert_eq!(returning.uuid(), player);
    let own = returning.entity_id();
    returning
        .wait_for(
            |event| {
                assert!(
                    !matches!(event, BotEvent::Camera(id) if *id != own),
                    "flight repeated"
                );
                matches!(event, BotEvent::Hud(HudPacket::Title(text)) if text == "On the road")
            },
            WAIT,
        )
        .await?;
    returning.disconnect().await?;
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interruptions_release_only_the_resources_of_their_scene() -> Result {
    let dir = tempfile::tempdir()?;
    let (server, huds) = hud::start(dir.path(), None, true).await?;
    let sounds = install(&server, &huds)?;
    let mut bot = Bot::connect_embedded(
        &server,
        BotOptions {
            observe_sounds: true,
            auto_respawn: false,
            ..BotOptions::named("Viewer")
        },
    )
    .await?;
    let target = Bot::connect_embedded(&server, BotOptions::named("Target")).await?;
    let instance = InstanceId::generate();
    let (player, watched) = (bot.uuid(), target.uuid());
    let own = bot.entity_id();
    let viewer = PlayerId(player);
    let home = present(&server, player, instance).await?;
    present(&server, watched, instance).await?;
    assert!(home.own_camera);
    let handle = HudHandle {
        viewer,
        scope: huds.open_scope(viewer, HudScope::Server)?,
        id: HudHandleId::generate(),
    };
    let release = ReleaseId::generate();
    huds.apply(HudCommand::Create {
        handle,
        view: hud::view(release, hud::TITLE, "en", 3),
    })?;
    // Same event, a different playback owned by the game.
    let other = sounds.play(
        &[viewer],
        &SoundRequest::new(id(TRACK), SoundChannel::Voice),
    )?;

    // A rejected replacement must leave the first scene intact. A successful
    // replacement owns its own future cue and can be stopped exactly once.
    let ids = start(&server, &mut bot).await?;
    assert_eq!(sounds.active(viewer), 2);
    assert!(matches!(
        server.play_scene(player, id(99)),
        Err(SceneError::Unknown)
    ));
    assert_eq!(sounds.active(viewer), 2);
    server
        .run_console_command("give Viewer minecraft:stick 2")
        .await?;
    let after_give = server.inventory(player)?;
    assert!(
        after_give
            .values()
            .any(|stack| stack.material == "minecraft:stick" && stack.count == 2)
    );
    server.play_scene(player, id(NEXT))?;
    released(&server, &sounds, &mut bot, ids, own, "Welcome 3").await?;
    assert_eq!(server.active_scenes(), 1);
    assert!(server.stop_scene(player));
    assert!(!server.stop_scene(player));
    assert_eq!(server.inventory(player)?, after_give);
    assert_eq!(sounds.active(viewer), 1);
    assert_eq!(present(&server, player, instance).await?, home);

    // The HUD and staff console both take over mid-scene. Losing the camera
    // ends the scene, without reattaching it or clearing the updated HUD.
    let ids = start(&server, &mut bot).await?;
    huds.apply(HudCommand::Update {
        handle,
        view: hud::view(release, hud::TITLE, "en", 8),
    })?;
    let switched = server
        .commands()
        .try_enqueue(move |ctx| ctx.apply_observation(player, watched, true))?;
    assert!(switched.wait().await?.1);
    released(
        &server,
        &sounds,
        &mut bot,
        ids,
        target.entity_id(),
        "Welcome 8",
    )
    .await?;
    assert!(!server.stop_scene(player));
    assert_eq!(server.active_scenes(), 0);
    assert_eq!(sounds.active(viewer), 1);
    assert_eq!(server.inventory(player)?, after_give);
    let current = present(&server, player, instance).await?;
    assert_eq!(current.game_mode, GameMode::Spectator);
    assert!(!current.own_camera);
    assert!(matches!(
        server.play_scene(player, id(INTRO)),
        Err(SceneError::Camera)
    ));
    let restore = home.clone();
    let restored = server
        .commands()
        .try_enqueue(move |ctx| ctx.restore_observer(player, &restore))?;
    assert!(restored.wait().await?.1);
    assert_eq!(present(&server, player, instance).await?, home);
    sounds.stop(other)?;
    assert_eq!(sounds.active(viewer), 0);

    // Stay on the death screen until the dead connection has been cleaned.
    let ids = start(&server, &mut bot).await?;
    server.run_console_command("kill Viewer").await?;
    released(&server, &sounds, &mut bot, ids, own, "Welcome 8").await?;
    assert_eq!(server.active_scenes(), 0);
    assert!(!server.stop_scene(player));
    assert_eq!(sounds.active(viewer), 0);
    assert!(matches!(
        server.play_scene(player, id(INTRO)),
        Err(SceneError::Offline)
    ));
    bot.respawn().await?;
    // The HUD restores after the world changes. Let it finish before the
    // next scene takes the title surface.
    let (mut respawned, mut restored) = (false, false);
    bot.wait_for(
        |event| {
            match event {
                BotEvent::Player(PlayerPacket::Respawn { .. }) => respawned = true,
                BotEvent::Hud(HudPacket::Title(text)) if text.contains("Welcome 8") => {
                    restored = true
                }
                _ => {}
            }
            respawned && restored
        },
        WAIT,
    )
    .await?;
    let revived = present(&server, player, instance).await?;
    assert_eq!(revived.game_mode, home.game_mode);
    assert!(revived.own_camera);

    let ids = start(&server, &mut bot).await?;
    assert_eq!(server.end_scenes(SceneEnd::Reload), 1);
    assert_eq!(server.end_scenes(SceneEnd::Reload), 0);
    released(&server, &sounds, &mut bot, ids, own, "Welcome 8").await?;
    assert_eq!(server.active_scenes(), 0);
    assert_eq!(sounds.active(viewer), 0);
    assert!(matches!(
        server.play_scene(player, id(INTRO)),
        Err(SceneError::Unknown)
    ));
    assert_eq!(present(&server, player, instance).await?, revived);

    // A live update takes the scene away before anything else changes and
    // offers the scenes of the next release afterwards.
    server.install_scenes(content(&sounds, &huds)?)?;
    let ids = start(&server, &mut bot).await?;
    let next = PreparedScenes::new(content(&sounds, &huds)?, &sounds.registry())?;
    let (end, offer) = server.switch_scenes(Some(next), false);
    assert_eq!(server.active_scenes(), 1);
    end();
    released(&server, &sounds, &mut bot, ids, own, "Welcome 8").await?;
    assert_eq!(server.active_scenes(), 0);
    assert!(matches!(
        server.play_scene(player, id(INTRO)),
        Err(SceneError::Unknown)
    ));
    offer();
    assert_eq!(present(&server, player, instance).await?, revived);
    let ids = start(&server, &mut bot).await?;
    // An update that leaves the whole pack as it is does not end the scene.
    let same = PreparedScenes::new(content(&sounds, &huds)?, &sounds.registry())?;
    let (end, offer) = server.switch_scenes(Some(same), true);
    end();
    offer();
    assert_eq!(server.active_scenes(), 1);
    assert_eq!(server.end_scenes(SceneEnd::Reload), 1);
    released(&server, &sounds, &mut bot, ids, own, "Welcome 8").await?;

    bot.disconnect().await?;
    target.disconnect().await?;
    server.shutdown().await?;
    Ok(())
}
