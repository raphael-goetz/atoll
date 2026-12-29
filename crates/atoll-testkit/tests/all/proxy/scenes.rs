//! A real region crossing borrows the viewer's camera and title. Interrupt
//! it through gameplay, then check both the next step and the next HUD update.

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use atoll_content::{HudCommand, HudHandle, HudHandleId};
use atoll_proxy::{Backend, Proxy, StaticDirectory};
use atoll_pumpkin::{
    Engine, EngineConfig, HudContent, HudScope, Huds, RunningEngine, SceneContent, WorldKind,
};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_types::{ContentId, InstanceId, PlayerId, ReleaseId};
use atoll_wire::{hud::HudPacket, player::PlayerPacket};
use serde_json::json;
use tokio::{net::TcpListener, time::timeout};

use super::{Result, Sessions, forwarded_config, launch, offline, secret};
use crate::{
    hud,
    scenes::{flight, present},
};

const WAIT: Duration = Duration::from_secs(30);

struct Title {
    huds: Huds,
    handle: HudHandle,
    release: ReleaseId,
    instance: InstanceId,
}

impl Title {
    async fn show(server: &RunningEngine, bot: &mut Bot) -> Result<Self> {
        let instance = InstanceId::generate();
        let viewer = PlayerId(bot.uuid());
        assert!(present(server, viewer.0, instance).await?.own_camera);
        let huds = server.install_huds(HudContent {
            registry: Arc::new(hud::registry()?),
            release: None,
            direct_pack: true,
        })?;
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
        bot.wait_for(welcome, WAIT).await?;
        Ok(Self {
            huds,
            handle,
            release,
            instance,
        })
    }

    async fn enter_gate(&self, server: &RunningEngine, bot: &mut Bot) -> Result<i32> {
        let [x, y, z] = bot.position();
        let gate = x.floor() + 1.;
        server.bind_scene_map("ab".repeat(32).parse()?, move |name, dimension, [x, ..]| {
            name == "gate" && dimension == "minecraft:overworld" && x >= gate
        });
        server.install_scenes(SceneContent {
            scenes: [(
                ContentId::generate(),
                ("demo:flight".parse()?, flight(json!({"enter":"gate"}))?),
            )]
            .into(),
            huds: Some(self.huds.clone()),
            ..Default::default()
        })?;
        // Establish the outside sample before the bot crosses the boundary.
        server.commands().try_enqueue(|_| ())?.wait().await?;
        let before = present(server, bot.uuid(), self.instance).await?;
        assert!(before.own_camera && before.position[0] < gate);
        bot.move_to(gate, y, z).await?;
        let own = bot.entity_id();
        let (mut attached, mut title, mut shutter) = (false, false, None);
        bot.wait_for(
            |event| {
                match event {
                    BotEvent::Camera(id) if *id != own => attached = true,
                    BotEvent::Hud(HudPacket::Title(text)) if text == "Over the gate" => {
                        title = true
                    }
                    BotEvent::OtherSpawned {
                        entity_id,
                        kind: "block_display",
                    } => shutter = Some(*entity_id),
                    _ => {}
                }
                attached && title && shutter.is_some()
            },
            WAIT,
        )
        .await?;
        assert_eq!(server.active_scenes(), 1);
        assert!(!present(server, bot.uuid(), self.instance).await?.own_camera);
        Ok(shutter.ok_or("missing scene display")?)
    }

    async fn step(&self, server: &RunningEngine, bot: &mut Bot, world: &str) -> Result {
        assert_eq!(server.active_scenes(), 0);
        let before = present(server, bot.uuid(), self.instance).await?;
        assert_eq!(before.world, world);
        assert!(before.own_camera);
        let [x, y, z] = before.position;
        let target = [x + 0.2, y, z];
        bot.step(target, 0., 0., true).await?;
        timeout(WAIT, async {
            loop {
                let after = present(server, bot.uuid(), self.instance).await?;
                assert!(after.own_camera);
                if (after.position[0] - target[0]).abs() < 0.01 {
                    return Result::Ok(());
                }
            }
        })
        .await??;
        self.huds.apply(HudCommand::Update {
            handle: self.handle,
            view: hud::view(self.release, hud::TITLE, "en", 8),
        })?;
        bot.wait_for(
            |event| {
                matches!(event,
                    BotEvent::Hud(HudPacket::Title(text)) if text.contains("Welcome 8")
                )
            },
            WAIT,
        )
        .await?;
        Ok(())
    }
}

fn welcome(event: &BotEvent) -> bool {
    matches!(event, BotEvent::Hud(HudPacket::Title(text)) if text.contains("Welcome 3"))
}

async fn interrupted(bot: &mut Bot, shutter: i32, changed: impl Fn(&BotEvent) -> bool) -> Result {
    let own = bot.entity_id();
    let (mut ended, mut home, mut clear, mut restored) = (false, false, false, false);
    bot.wait_for(
        |event| {
            ended |= changed(event);
            home |= matches!(event, BotEvent::Camera(id) if *id == own);
            clear |= matches!(event, BotEvent::EntitiesRemoved(ids) if ids.contains(&shutter));
            restored |= welcome(event);
            ended && home && clear && restored
        },
        WAIT,
    )
    .await?;
    Ok(())
}

async fn change_world(nether: bool) -> Result {
    let dir = tempfile::tempdir()?;
    let server = Engine::start(EngineConfig {
        data_dir: dir.path().into(),
        port: 0,
        online_mode: false,
        view_distance: 2,
        simulation_distance: 2,
        nether,
        world: WorldKind::Flat,
        ..Default::default()
    })
    .await?;
    let mut bot = Bot::connect_embedded(
        &server,
        BotOptions {
            auto_respawn: false,
            ..BotOptions::named("Viewer")
        },
    )
    .await?;
    let title = Title::show(&server, &mut bot).await?;
    let shutter = title.enter_gate(&server, &mut bot).await?;
    if nether {
        server
            .run_console_command("execute in minecraft:the_nether run tp Viewer 8.5 160 8.5")
            .await?;
        interrupted(&mut bot, shutter, |e| {
            matches!(e,
                BotEvent::PositionSync { position, .. } if *position == [8.5, 160., 8.5]
            )
        })
        .await?;
        title
            .step(&server, &mut bot, "minecraft:the_nether")
            .await?;
    } else {
        server.run_console_command("kill Viewer").await?;
        interrupted(&mut bot, shutter, |e| {
            matches!(e,
                BotEvent::Player(PlayerPacket::Health { health, .. }) if *health <= 0.
            )
        })
        .await?;
        bot.respawn().await?;
        // The HUD is restored by a separate task during respawn.
        let (mut respawned, mut restored) = (false, false);
        bot.wait_for(
            |e| {
                respawned |= matches!(e, BotEvent::Player(PlayerPacket::Respawn { .. }));
                restored |= welcome(e);
                respawned && restored
            },
            WAIT,
        )
        .await?;
        title.step(&server, &mut bot, "minecraft:overworld").await?;
    }
    bot.disconnect().await?;
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_scene_releases_the_viewer_after_death() -> Result {
    change_world(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_scene_releases_the_viewer_after_changing_worlds() -> Result {
    change_world(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_scene_releases_the_viewer_after_changing_servers() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let terrain = |name: &str| -> Result<EngineConfig> {
        Ok(EngineConfig {
            world: WorldKind::Flat,
            ..forwarded_config(&dir.path().join(name), &key, trusted)?
        })
    };
    let lobby = Engine::start(terrain("lobby")?).await?;
    let game = Engine::start(terrain("game")?).await?;
    let directory = StaticDirectory::new(vec![
        Backend::ready("lobby", 1, lobby.local_addr(), 10),
        Backend {
            lobby: false,
            ..Backend::ready("game", 1, game.local_addr(), 10)
        },
    ])?;
    let config = offline();
    let listener = TcpListener::bind(config.listen).await?;
    let proxy = Proxy::new(
        config,
        key,
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?;
    let edge = launch(listener, proxy)?;
    let mut bot = Bot::connect(edge.addr, BotOptions::named("Viewer")).await?;
    let title = Title::show(&lobby, &mut bot).await?;
    title.enter_gate(&lobby, &mut bot).await?;
    timeout(WAIT, edge.switches.switch(bot.uuid(), "game")).await??;
    // Reconfiguration discards the old world's displays on the same socket.
    bot.wait_for(|event| matches!(event, BotEvent::Reconfigured { .. }), WAIT)
        .await?;
    timeout(WAIT, async {
        while !lobby.online_players().is_empty() || lobby.active_scenes() != 0 {
            lobby.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Result::Ok(())
    })
    .await??;
    let destination = Title::show(&game, &mut bot).await?;
    destination
        .step(&game, &mut bot, "minecraft:overworld")
        .await?;
    bot.disconnect().await?;
    drop(edge);
    game.shutdown().await?;
    lobby.shutdown().await?;
    Ok(())
}
