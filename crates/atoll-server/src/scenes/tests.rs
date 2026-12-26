use std::{sync::Arc, time::Duration};

use atoll_content::{HudCommand, HudHandle, HudHandleId, HudRegistry, HudView, rich_text::Value};
use atoll_pumpkin::{HudContent, HudScope, Huds, SCENE_PERMISSION, SceneEnd, SceneError};
use atoll_testkit::{Bot, BotEvent, BotOptions, run_scenario};
use atoll_types::{InstanceId, PlayerId, ReleaseId};
use atoll_wire::hud::HudPacket;
use serde_json::json;

use super::*;
use crate::actors::tests::{Released, provision};

const WAIT: Duration = Duration::from_secs(20);

fn welcome(engine: &RunningEngine, huds: Option<Huds>) -> Result<ContentId> {
    let scene = ContentId::generate();
    let timeline = serde_json::from_value(json!({
        "duration_ticks":2400, "cancellation":"runtime_only",
        "tracks":[{"kind":"text","cues":[{"tick":0,"value":[{"text":"Welcome aboard"}]}]}]
    }))?;
    engine.install_scenes(SceneContent {
        scenes: BTreeMap::from([(scene, ("demo:welcome".parse()?, timeline))]),
        huds,
        ..Default::default()
    })?;
    Ok(scene)
}

async fn viewer(engine: &RunningEngine, name: &str) -> Result<Bot> {
    let mut bot = Bot::connect_embedded(engine, BotOptions::named(name)).await?;
    bot.first_batch_at(WAIT).await?;
    let player = bot.uuid();
    let server = InstanceId::generate();
    tokio::time::timeout(WAIT, async {
        loop {
            let (_, ready) = engine
                .commands()
                .try_enqueue(move |ctx| ctx.observer_snapshot(player, server).is_some())?
                .wait()
                .await?;
            if ready {
                return anyhow::Ok(());
            }
        }
    })
    .await??;
    Ok(bot)
}

async fn title(bot: &mut Bot, expected: &str) -> Result<()> {
    bot.wait_for(
        |e| matches!(e, BotEvent::Hud(HudPacket::Title(line)) if line.contains(expected)),
        WAIT,
    )
    .await?;
    Ok(())
}

async fn denied(bot: &mut Bot, command: &str) -> Result<()> {
    bot.command(command).await?;
    bot.wait_for(
        |e| matches!(e, BotEvent::SystemMessage(text) if text.contains("You cannot manage scenes.")),
        WAIT,
    ).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_scene_command_checks_the_senders_current_permission_for_each_action() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        welcome(engine, None)?;
        let mut staff = viewer(engine, "Director").await?;
        let mut target = viewer(engine, "Visitor").await?;
        let sender = staff.uuid();
        let grant = |allowed| engine.set_player_permission(sender, SCENE_PERMISSION, allowed);
        let play = "/scene play demo:welcome Visitor";
        let stop = "/scene stop Visitor";
        denied(&mut staff, play).await?;
        assert_eq!(engine.active_scenes(), 0);
        grant(true);
        staff.command(play).await?;
        title(&mut target, "Welcome aboard").await?;
        grant(false);
        denied(&mut staff, stop).await?;
        assert_eq!(engine.active_scenes(), 1, "a refused stop ended the scene");
        grant(true);
        staff.command(stop).await?;
        target
            .wait_for(|e| matches!(e, BotEvent::Hud(HudPacket::ClearTitles)), WAIT)
            .await?;
        assert!(!engine.stop_scene(target.uuid()));
        target.disconnect().await?;
        staff.disconnect().await?;
        Ok(())
    })
    .await
}

fn title_hud(engine: &RunningEngine) -> Result<(Huds, ContentId)> {
    let hud = ContentId::generate();
    let content = serde_json::from_value(json!({
        "entries":[{"id":hud,"schema_version":1,"key":"demo:score","definition":{
            "kind":"hud","data":{"surface":"title","elements":[{"anchor":"center","parts":[
                {"kind":"text","packaged":"Score "},{"kind":"number","value":"points"}
            ]}]}
        }}]
    }))?;
    let registry = HudRegistry::compile(&content, &BTreeMap::new(), &BTreeMap::new())?;
    let huds = engine.install_huds(HudContent {
        registry: Arc::new(registry),
        release: None,
        direct_pack: true,
    })?;
    Ok((huds, hud))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn release_restores_the_underlying_title_and_preserves_a_later_hud_update() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let (huds, hud) = title_hud(engine)?;
        let scene = welcome(engine, Some(huds.clone()))?;
        let mut bot = viewer(engine, "Scorer").await?;
        let player = PlayerId(bot.uuid());
        let handle = HudHandle {
            viewer: player,
            scope: huds.open_scope(player, HudScope::Server)?,
            id: HudHandleId::generate(),
        };
        let release = ReleaseId::generate();
        let view = |score| HudView {
            hud,
            release,
            locale: "en".into(),
            values: [("points".into(), Value::Int(score))].into(),
        };
        huds.apply(HudCommand::Create {
            handle,
            view: view(3),
        })?;
        title(&mut bot, "Score 3").await?;
        let play = || {
            handle_line(
                engine,
                Command::Play {
                    scene,
                    viewers: vec![player],
                },
            )
        };
        let stop = || {
            handle_line(
                engine,
                Command::Stop {
                    viewers: vec![player],
                },
            )
        };
        play()?;
        title(&mut bot, "Welcome aboard").await?;
        stop()?;
        stop()?;
        title(&mut bot, "Score 3").await?;
        play()?;
        title(&mut bot, "Welcome aboard").await?;
        huds.apply(HudCommand::Update {
            handle,
            view: view(8),
        })?;
        title(&mut bot, "Score 8").await?;
        assert_eq!(engine.end_scenes(SceneEnd::Reload), 1);
        assert_eq!(engine.end_scenes(SceneEnd::Reload), 0);
        assert!(matches!(
            engine.play_scene(player.0, scene),
            Err(SceneError::Unknown)
        ));
        // Check the final client state after the release, including a stale
        // clear or restore sent immediately after the new title.
        engine
            .commands()
            .try_enqueue(|ctx| ctx.broadcast("Titles settled"))?
            .wait()
            .await?;
        let mut last = Some("Score 8".to_owned());
        bot.wait_for(
            |event| {
                match event {
                    BotEvent::Hud(HudPacket::Title(line)) => last = Some(line.clone()),
                    BotEvent::Hud(HudPacket::ClearTitles) => last = None,
                    BotEvent::SystemMessage(line) => return line == "Titles settled",
                    _ => {}
                }
                false
            },
            WAIT,
        )
        .await?;
        assert!(last.is_some_and(|line| line.contains("Score 8")));
        let shown = huds.shown(player);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].handle, handle);
        assert!(shown[0].text.contains("Score 8"));
        huds.close_scope(player, handle.scope)?;
        bot.disconnect().await?;
        Ok(())
    })
    .await
}

fn handle_line(engine: &RunningEngine, command: Command) -> Result<()> {
    let line = format!("{PREFIX}{}", serde_json::to_string(&command)?);
    ensure!(handle(engine, &line)?, "scene command escaped");
    Ok(())
}

#[tokio::test]
async fn a_scene_gets_only_the_rig_of_a_released_mob() -> Result<()> {
    let Released { content, rig, mob } = provision().await?;
    let mut content = Arc::into_inner(content).context("shared test release")?;
    let scene = ContentId::generate();
    let actor = |kind: &str, id: ContentId| {
        json!({
            "kind":"actor", "actor":{"kind":kind,"id":id},
            "cues":[{"tick":0,"value":"wave"}]
        })
    };
    let arrival = serde_json::from_value(json!({
        "duration_ticks":40, "cancellation":"skippable",
        "tracks":[actor("mob", mob), actor("rig", rig)]
    }))?;
    content
        .mobs
        .scenes
        .insert(scene, ("demo:arrival".parse()?, arrival));
    let actors = cast(&content)?;
    assert_eq!(actors.len(), 2);
    assert_eq!(actors[&mob].release, Some(content.release));
    assert_eq!(actors[&mob].clips, actors[&rig].clips);
    assert!(actors[&mob].hitboxes.is_empty());
    content.mobs.rigs.remove(&rig);
    assert!(cast(&content).is_err());
    Ok(())
}
