//! CT-044, CT-053–055. Follow the packets of two colocated clients through a
//! published scene, a skip, a fresh login and a move between managed servers.

use std::collections::BTreeSet;

use atoll_wire::{
    effects::Effect,
    hud::HudPacket,
    menus::{ClickMode, WindowPacket},
    player::PlayerPacket,
    sounds::SoundPacket,
};

use super::*;

const BELL: &str = "pier:bell";
const TITLE: &str = "Leaving port";
const OGG: &[u8] = include_bytes!("../../../atoll-pack/tests/fixtures/short.ogg");

async fn publish(staff: &Client, arcade: &Ready) -> Result<(String, Vec<Value>)> {
    let mut texture = Vec::new();
    let mut writer = png::Encoder::new(&mut texture, 2, 2).write_header()?;
    writer.write_image_data(&[90; 4])?;
    writer.finish()?;
    register(staff, "pier:textures/buoy.png", "texture", texture).await?;
    let face = json!({"texture": 0, "uv": [0, 0, 16, 16]});
    let project = serde_json::to_vec(&json!({
        "meta": {"format_version": "5.0"}, "resolution": {"width": 16, "height": 16},
        "textures": [{"id": "skin", "name": "buoy.png", "relative_path": "textures/buoy.png"}],
        "outliner": [{"uuid": "body", "name": "body", "origin": [0, 0, 0], "children": ["cube"]}],
        "elements": [{"uuid": "cube", "from": [-4, 0, -4], "to": [4, 12, 4],
            "faces": {"north": face, "south": face}}],
        "animations": [{"name": "rock", "length": 1, "loop": "loop", "animators": {
            "body": {"keyframes": [
                {"time": 0, "channel": "rotation", "data_points": [{"x": 0, "y": 0, "z": 0}]},
                {"time": 0.5, "channel": "rotation", "data_points": [{"x": 0, "y": 0, "z": 30}]},
                {"time": 1, "channel": "rotation", "data_points": [{"x": 0, "y": 0, "z": 0}]}
            ]}
        }}]
    }))?;
    let model = register(staff, "pier:buoy.bbmodel", "blockbench", project).await?;
    let audio = register(staff, "pier:sounds/bell.ogg", "sound", OGG.to_vec()).await?;
    let rig = |_: &[Value]| json!({"model": {"path": model["path"], "hash": model["hash"]}});
    let sound = |_: &[Value]| {
        json!({"variants": [{"source": {"kind": "file",
        "asset": {"path": audio["path"], "hash": audio["hash"]}}}]})
    };
    // Spawn is at x = 0.5. The second leg crosses into chunk -1 and is too
    // long for a single display interpolation window on the pinned client.
    let scene = |ids: &[Value]| {
        json!({
            "duration_ticks": 145, "cancellation": "skippable", "tracks": [
                {"kind": "camera", "cues": [
                    {"tick": 0, "value": {"position": [2,2,0], "yaw": 90, "pitch": 10}},
                    {"tick": 15, "value": {"position": [1,3,2], "yaw": 135, "pitch": 20}},
                    {"tick": 135, "value": {"position": [-3,2,0], "yaw": 270, "pitch": 10}}
                ]},
                {"kind": "actor", "actor": {"kind": "rig", "id": ids[0]},
                    "cues": [{"tick": 0, "value": "rock"}]},
                {"kind": "sound", "cues": [{"tick": 1, "value": ids[1]}]},
                {"kind": "particle", "cues": [{"tick": 2, "value": {
                    "particle": "minecraft:flame", "position": [0,1,1], "count": 7}}]},
                {"kind": "text", "cues": [{"tick": 3, "value": [{"text": TITLE}]}]},
                {"kind": "fade", "cues": [{"tick": 10, "value": {
                    "fade_in_ticks": 4, "stay_ticks": 5, "fade_out_ticks": 8}}]}
            ]
        })
    };
    let settings = |_: &[Value]| json!({"routes": {"arcade": arcade.group_id}});
    let item =
        |_: &[Value]| json!({"display_name": [{"text": "Ticket"}], "material": "minecraft:paper"});
    let text = |line: &str| json!({"translations": {}, "packaged": line});
    let menu = |ids: &[Value]| {
        json!({
            "locales": {"network_default": "en", "required": []},
            "pages": [{"title": text("Travel"), "rows": 1, "slots": [
                {"index": 0, "item": ids[4], "label": text("Arcade"),
                 "action": {"kind": "transfer", "network": ids[3], "route": "arcade"}}
            ]}]
        })
    };
    publish_entries(
        staff,
        &[
            ("pier:buoy", "atoll.rig", &rig),
            (BELL, "atoll.sound", &sound),
            ("pier:departure", "atoll.scene", &scene),
            ("pier:routes", "atoll.network_settings", &settings),
            ("pier:ticket", "atoll.item", &item),
            ("pier:travel", "atoll.menu", &menu),
        ],
    )
    .await
}

struct Viewer {
    bot: Bot,
    sequence: i32,
    mode: Option<i32>,
    camera: Option<i32>,
    chunks: BTreeSet<[i32; 2]>,
    seen: Vec<BotEvent>,
}

impl Viewer {
    async fn join(ready: &Ready, staff: &Client, name: &str, players: u64) -> Result<Self> {
        let options = BotOptions {
            observe_sounds: true,
            observe_effects: true,
            observe_chunks: true,
            connect_timeout: WAIT,
            ..collector(name)
        };
        let bot = Bot::connect(ready.public, options).await?;
        client_rollout::seated(ready, staff, players).await?;
        let mut client = Self {
            bot,
            sequence: 0,
            mode: None,
            camera: None,
            chunks: BTreeSet::new(),
            seen: Vec::new(),
        };
        client.barrier(&format!("{name} aboard")).await?;
        client.assert_home();
        Ok(client)
    }

    fn assert_home(&self) {
        assert_eq!(self.bot.position(), [0.5, 64.0, 0.5]);
        assert_eq!(self.mode, Some(2), "lobby adventure mode");
        assert_eq!(self.camera, Some(self.bot.entity_id()), "own camera");
    }

    // The proxy can echo chat before backend packets arrive. Both lobbies
    // acknowledge an out-of-reach block use on the following server tick,
    // including the transfer destination without any scene installed.
    async fn barrier(&mut self, text: &str) -> Result<()> {
        self.sequence += 1;
        let sequence = self.sequence;
        self.bot.use_item_on([0, 2000, 0], sequence).await?;
        self.read_until(
            text,
            |seen| matches!(seen.last(), Some(BotEvent::BlockAck(n)) if *n == sequence),
        )
        .await
    }

    async fn read_until(&mut self, what: &str, done: impl Fn(&[BotEvent]) -> bool) -> Result<()> {
        timeout(WAIT, async {
            while !done(&self.seen) {
                let event = self.bot.events().recv().await?;
                match &event {
                    BotEvent::Disconnect { reason } => anyhow::bail!("disconnected: {reason}"),
                    BotEvent::Player(PlayerPacket::Login {
                        entity_id,
                        game_mode,
                        ..
                    }) => {
                        // Each Join Game creates a new local player and camera.
                        self.camera = Some(*entity_id);
                        self.mode = Some(*game_mode);
                        self.chunks.clear();
                    }
                    BotEvent::Player(PlayerPacket::Respawn { game_mode, .. }) => {
                        self.mode = Some(*game_mode)
                    }
                    BotEvent::GameMode(mode) => self.mode = Some((*mode).into()),
                    BotEvent::Camera(id) => {
                        if *id != self.bot.entity_id() {
                            ensure!(
                                self.chunks.contains(&[0, 0]),
                                "attached before the spawn chunk"
                            );
                        }
                        self.camera = Some(*id);
                    }
                    BotEvent::EntityPosition {
                        entity_id,
                        position,
                    } if self.camera == Some(*entity_id) => {
                        let chunk =
                            [position[0], position[2]].map(|x| (x.floor() as i32).div_euclid(16));
                        ensure!(
                            self.chunks.contains(&chunk),
                            "camera moved before chunk {chunk:?}"
                        );
                    }
                    BotEvent::Chunk { position, .. } => {
                        self.chunks.insert(*position);
                        continue;
                    }
                    _ => {}
                }
                self.seen.push(event);
            }
            anyhow::Ok(())
        })
        .await
        .with_context(|| format!("waiting for {what}, saw {:?}", self.seen))?
    }

    async fn start(&mut self, staff: &Client, request: &Value) -> Result<[i32; 2]> {
        self.seen.clear();
        let receipt = on_arrival(staff, "scene.play", request.clone()).await?;
        assert_eq!(receipt["state"], "queued");
        self.read_until("fade and animated bone", |events| {
            events.iter().any(
                |e| matches!(e, BotEvent::Hud(HudPacket::Title(line)) if line.contains('\u{e000}')),
            ) && events.iter().any(|e| {
                matches!(e, BotEvent::DisplayData { data, .. }
                    if data.left_rotation.is_some() && data.duration.is_some_and(|t| t > 0))
            })
        })
        .await?;
        let camera = self.camera.context("missing camera")?;
        assert_ne!(camera, self.bot.entity_id());
        let attached = self
            .seen
            .iter()
            .position(|event| *event == BotEvent::Camera(camera))
            .context("no attachment")?;
        assert!(self.seen[..attached].iter().any(|event| matches!(event,
            BotEvent::DisplaySpawned { entity_id, position, .. } if *entity_id == camera && *position == [2.5,66.,0.5])));
        let actor = self
            .seen
            .iter()
            .find_map(|e| match e {
                BotEvent::DisplayData { entity_id, data } if data.item_model.is_some() => {
                    Some(*entity_id)
                }
                _ => None,
            })
            .context("missing actor model")?;
        assert_ne!(camera, actor);
        assert!(self.seen.iter().any(|e| matches!(e,
            BotEvent::DisplaySpawned { entity_id, .. } if *entity_id == actor)));
        assert!(self.seen.iter().any(|e| matches!(e,
            BotEvent::Heard(SoundPacket::Play { name, .. }) if name == BELL)));
        assert!(self.seen.contains(&BotEvent::Effect(Effect::Particles {
            kind: "flame",
            count: 7
        })));
        assert!(
            self.seen
                .contains(&BotEvent::Hud(HudPacket::Title(TITLE.into())))
        );
        assert!(self.seen.contains(&BotEvent::Hud(HudPacket::TitleTimes {
            fade_in: 4,
            stay: 5,
            fade_out: 8,
        })));
        Ok([camera, actor])
    }

    async fn released(&mut self, ids: [i32; 2], finished: bool, marker: &str) -> Result<()> {
        let own = BotEvent::Camera(self.bot.entity_id());
        let removed = |event: &BotEvent, id| matches!(event, BotEvent::EntitiesRemoved(gone) if gone.contains(&id));
        self.read_until("camera, UI and entity cleanup", |seen| {
            seen.contains(&own)
                && seen.contains(&BotEvent::Hud(HudPacket::ClearTitles))
                && ids
                    .iter()
                    .all(|id| seen.iter().any(|event| removed(event, *id)))
        })
        .await?;
        self.barrier(marker).await?;
        self.assert_home();
        assert_eq!(self.seen.iter().filter(|e| **e == own).count(), 1);
        for id in ids {
            assert_eq!(self.seen.iter().filter(|e| removed(e, id)).count(), 1);
        }
        let mut windows = Vec::new();
        let mut moves = Vec::new();
        for event in &self.seen {
            match event {
                BotEvent::DisplayData { entity_id, data }
                    if *entity_id == ids[0]
                        && let Some(ticks) = data.teleport_duration =>
                {
                    assert!((0..=59).contains(&ticks));
                    windows.push(ticks);
                }
                BotEvent::EntityPosition {
                    entity_id,
                    position,
                } if *entity_id == ids[0] => moves.push(*position),
                _ => {}
            }
        }
        assert_eq!(moves.contains(&[-2.5, 66., 0.5]), finished, "{moves:?}");
        if finished {
            assert!(moves.contains(&[1.5, 67., 2.5]), "{moves:?}");
            assert!(
                windows.iter().filter(|&&ticks| ticks > 0).count() >= 4,
                "{windows:?}"
            );
            assert!(self.chunks.contains(&[-1, 0]));
        }
        Ok(())
    }

    async fn private(&mut self, marker: &str, ids: [i32; 2]) -> Result<()> {
        self.barrier(marker).await?;
        self.assert_home();
        self.no_scene_packets(ids)
    }

    // The staff API can see a ready arcade before the proxy does. Retry
    // only a refused click, using the new revision from that same window.
    async fn transfer(&mut self, window: i32, initial: i32, camera: i32) -> Result<()> {
        let revision = |events: &[BotEvent]| {
            events.iter().rev().find_map(|event| match event {
                BotEvent::Window(WindowPacket::Content {
                    window: id, state, ..
                }) if *id == window => Some(*state),
                _ => None,
            })
        };
        timeout(WAIT, async {
            loop {
                ensure!(self.camera == Some(camera), "scene ended before transfer");
                let state = revision(&self.seen).unwrap_or(initial);
                let before = self.seen.len();
                self.bot
                    .click_window(window, state, 0, 0, ClickMode::Pickup)
                    .await?;
                self.read_until("transfer or refusal", |seen| {
                    let reply = &seen[before..];
                    matches!(reply.last(), Some(BotEvent::Reconfigured { .. }))
                        || (told(reply, "not available right now") && revision(reply).is_some())
                })
                .await?;
                if matches!(self.seen.last(), Some(BotEvent::Reconfigured { .. })) {
                    return anyhow::Ok(());
                }
            }
        })
        .await
        .context("switch while attached")?
    }

    fn no_scene_packets(&mut self, ids: [i32; 2]) -> Result<()> {
        let joined = self
            .seen
            .iter()
            .any(|e| matches!(e, BotEvent::Player(PlayerPacket::Login { .. })));
        for event in self.seen.drain(..) {
            let leaked = match &event {
                BotEvent::Camera(id) if joined && *id == self.bot.entity_id() => false,
                BotEvent::GameMode(2) | BotEvent::Hud(HudPacket::ClearTitles) if joined => false,
                BotEvent::Camera(_)
                | BotEvent::GameMode(_)
                | BotEvent::DisplaySpawned { .. }
                | BotEvent::Hud(
                    HudPacket::Title(_) | HudPacket::TitleTimes { .. } | HudPacket::ClearTitles,
                )
                | BotEvent::Effect(Effect::Particles { .. }) => true,
                BotEvent::DisplayData { entity_id, .. }
                | BotEvent::EntityPosition { entity_id, .. }
                | BotEvent::Effect(Effect::Data { entity_id }) => ids.contains(entity_id),
                BotEvent::EntitiesRemoved(gone) => ids.iter().any(|id| gone.contains(id)),
                BotEvent::Heard(
                    SoundPacket::Play { name, .. }
                    | SoundPacket::Stop {
                        name: Some(name), ..
                    },
                ) => name == BELL,
                _ => false,
            };
            ensure!(
                !leaked,
                "private packet reached the other client: {event:?}"
            );
        }
        Ok(())
    }
}

// Staff can watch the player. The observation must not inherit the player's
// private camera, even while the scene is being detached.
async fn stop_while_watched(
    staff: &Client,
    viewer: &mut Viewer,
    observer: &mut Viewer,
    request: &Value,
) -> Result<()> {
    let code = change(staff, "observe.link", json!({})).await?;
    let command = code["command"].as_str().context("missing link command")?;
    observer.bot.command(command).await?;
    observer
        .read_until("link request", |seen| told(seen, "/link confirm only if"))
        .await?;
    observer.bot.command("link confirm").await?;
    observer
        .read_until("link confirmation", |seen| told(seen, "now linked"))
        .await?;
    let target = located(staff, "Viewer").await?;
    let start = json!({"mode": "spectate", "target": {
        "reference": target["reference"], "epoch": target["session"]["epoch"],
        "destination": target["session"]["destination"],
    }});
    change(staff, "observe.start", start).await?;
    let watched = viewer.bot.entity_id();
    observer
        .read_until("staff camera", |seen| {
            told(seen, "Observation started") && seen.contains(&BotEvent::Camera(watched))
        })
        .await?;
    observer.seen.clear();

    let entities = viewer.start(staff, request).await?;
    let mut stop = request.clone();
    stop.as_object_mut()
        .context("scene request")?
        .remove("scene");
    let receipt = on_arrival(staff, "scene.stop", stop).await?;
    assert_eq!(receipt["state"], "queued");
    viewer.released(entities, false, "Stopped").await?;
    observer.barrier("Still watching").await?;
    assert_eq!(observer.mode, Some(3));
    assert_eq!(observer.camera, Some(watched));
    observer.no_scene_packets(entities)?;

    change(staff, "observe.stop", json!({})).await?;
    let own = observer.bot.entity_id();
    observer
        .read_until("staff restore", |seen| {
            told(seen, "You are back")
                && seen.contains(&BotEvent::Camera(own))
                && seen.contains(&BotEvent::GameMode(2))
        })
        .await?;
    observer.assert_home();
    observer.seen.clear();
    Ok(())
}

#[tokio::test]
async fn a_private_scene_finishes_skips_reconnects_and_transfers() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let range = free_ports(23_100..23_200)?;
    let (network, ready) =
        Network::start_with_args(data.path(), true, &["--game-ports", &range]).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    let arcade = arcade_group(&staff, &ready).await?;
    let (release, ids) = publish(&staff, &arcade).await?;
    let row = ready.serving_release(&staff, &release).await?;
    let mut viewer = Viewer::join(&ready, &staff, "Viewer", 1).await?;
    let mut other = Viewer::join(&ready, &staff, "Neighbor", 2).await?;
    assert_eq!(viewer.bot.position(), other.bot.position());
    other.seen.clear();
    let mut request = ready.group();
    request["instance_id"] = row["id"].clone();
    request["generation"] = row["generation"].clone();
    request["viewers"] = json!([viewer.bot.uuid()]);
    request["scene"] = ids[2].clone();

    let entities = viewer.start(&staff, &request).await?;
    viewer.released(entities, true, "Arrived").await?;
    other.private("First crossing", entities).await?;

    let entities = viewer.start(&staff, &request).await?;
    viewer.bot.input(SNEAK).await?;
    viewer.released(entities, false, "Skipped").await?;
    viewer.bot.input(0).await?;
    other.private("Second crossing", entities).await?;
    stop_while_watched(&staff, &mut viewer, &mut other, &request).await?;

    let entities = viewer.start(&staff, &request).await?;
    viewer.bot.disconnect().await?;
    left(&staff, "Viewer").await?;
    let mut viewer = Viewer::join(&ready, &staff, "Viewer", 2).await?;
    viewer.private("Back aboard", entities).await?;
    other.private("Third crossing", entities).await?;

    // Open the transfer menu before starting. The click then takes place
    // while the camera is attached, without waiting for another operation.
    let mut scale = arcade.group();
    scale["replicas"] = json!(1);
    placed(&staff, "group.scale", scale).await?;
    let destination = arcade
        .until(&staff, "transfer destination", |row, _| {
            row["phase"] == "ready"
        })
        .await?;
    let mut open = ready.group();
    open["instance_id"] = row["id"].clone();
    open["generation"] = row["generation"].clone();
    open["player"] = json!(viewer.bot.uuid());
    open["menu"] = ids[5].clone();
    on_arrival(&staff, "menu.open", open).await?;
    let (window, state, _) = page(&mut viewer.bot).await?;
    let entities = viewer.start(&staff, &request).await?;
    viewer.transfer(window, state, entities[0]).await?;
    let login = viewer
        .seen
        .iter()
        .position(|e| matches!(e, BotEvent::Player(PlayerPacket::Login { .. })))
        .context("no destination login")?;
    assert!(
        !viewer.seen[..login]
            .iter()
            .any(|e| matches!(e, BotEvent::Camera(id) if *id != entities[0]))
    );
    viewer.seen.drain(..login);
    timeout(WAIT, async {
        while located(&staff, "Viewer").await?["server"] != destination["id"] {
            sleep(Duration::from_millis(100)).await;
        }
        anyhow::Ok(())
    })
    .await
    .context("waiting for the viewer in the arcade")??;
    client_rollout::seated(&ready, &staff, 2).await?;
    viewer.private("Across the water", entities).await?;
    other.private("Fourth crossing", entities).await?;

    viewer.bot.disconnect().await?;
    other.bot.disconnect().await?;
    network.shutdown().await
}
