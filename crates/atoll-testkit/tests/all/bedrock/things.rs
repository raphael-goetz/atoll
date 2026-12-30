//! Two clients at one placement. Only the packet observation differs.

mod house;

use std::{io::Write, net::SocketAddr, sync::Arc};

use anyhow::{Context, Result, ensure};
use atoll_content::{
    ContentSet, ItemRegistry, SoundPlacement,
    rich_text::{Template, Value, Values},
};
use atoll_model::{
    RigNode, RuntimeDisplay, RuntimeRig,
    rig::{Audience, Rig},
};
use atoll_pumpkin::{
    Body, Dialogue, FigureContent, FigureEvent, FigureId, FigureSpec, Figures, RunningEngine,
    actors::ActorSpec,
    furniture::{FurnitureContent, FurnitureDefinition, FurnitureTarget},
};
use atoll_testkit::{BotEvent, InteractionChange};
use atoll_types::{ContentId, PlayerId, TemplateId};
use atoll_wire::figures::FigurePacket;
use flate2::{Compression, Crc, write::ZlibEncoder};
use serde_json::json;
use tokio::{sync::mpsc::UnboundedReceiver, time::timeout};
use uuid::Uuid;

use super::{
    WAIT, scenario,
    world::{Pair, near},
};

// A 64 × 64 solid teal test texture. Build the three PNG chunks in memory.
fn skin_png() -> Result<Vec<u8>> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], bytes: &[u8]| {
        let mut crc = Crc::new();
        crc.update(kind);
        crc.update(bytes);
        png.extend((bytes.len() as u32).to_be_bytes());
        png.extend(kind);
        png.extend(bytes);
        png.extend(crc.sum().to_be_bytes());
    };
    chunk(b"IHDR", &[0, 0, 0, 64, 0, 0, 0, 64, 8, 2, 0, 0, 0]);
    let mut data = ZlibEncoder::new(Vec::new(), Compression::fast());
    let row = [0, 144, 128].repeat(64);
    for _ in 0..64 {
        data.write_all(&[0])?;
        data.write_all(&row)?;
    }
    chunk(b"IDAT", &data.finish()?);
    chunk(b"IEND", &[]);
    Ok(png)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_skin_reaches_a_tracking_phone_and_a_later_arrival() -> Result<()> {
    scenario(player_skin).await
}

async fn player_skin(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    use atoll_testkit::bedrock;
    let mut pair = Pair::join_with_locale(server, address, "en_US").await?;
    let profile = pair.java.uuid();
    let entity = pair.java.entity_id();
    // The first player is already tracked when the Java skin finishes loading.
    pair.bed
        .wait_until(
            |s| {
                s.entities.get(&entity).is_some_and(|actor| {
                    actor.profile == Some(profile) && actor.skin.is_some_and(|skin| !skin.colored)
                })
            },
            WAIT,
        )
        .await
        .context("Java placeholder before the download")?;
    server.bedrock_test_java_skin(PlayerId(profile), &skin_png()?, true)?;
    let wearing = |s: &bedrock::State| {
        s.entities.get(&entity).is_some_and(|actor| {
            actor.profile == Some(profile)
                && actor.name == "West"
                && actor
                    .skin
                    .is_some_and(|skin| skin.colored && skin.slim && skin.size == [64, 64])
                && actor.skin.as_ref() == s.skins.get(&profile)
        })
    };
    pair.bed
        .wait_until(wearing, WAIT)
        .await
        .context("skin applied to the live Java player")?;
    // A broken replacement must leave the cached appearance intact.
    ensure!(
        server
            .bedrock_test_java_skin(PlayerId(profile), b"bad image", true)
            .is_err()
    );
    // The next viewer must receive the cached skin in the list before AddPlayer.
    let later = bedrock::Bot::connect(
        address,
        bedrock::BotOptions {
            skin_color: Some([229, 128, 40]),
            ..bedrock::BotOptions::named("North")
        },
    )
    .await?;
    later.wait_until(|s| s.health > 0., WAIT).await?;
    server.run_console_command("tp North 2.5 70 0.5").await?;
    later
        .wait_until(wearing, WAIT)
        .await
        .context("skin in the arrival snapshot")?;
    // Another phone supplies a wide classic skin at login. Its appearance
    // must not change the slim Java profile or the identity seen on Java.
    let north = later.uuid();
    let actor = later.entity_id();
    pair.bed
        .wait_until(
            |s| {
                wearing(s)
                    && s.entities.get(&actor).is_some_and(|other| {
                        other.profile == Some(north)
                            && other.skin.is_some_and(|skin| {
                                skin.colored && !skin.slim && skin.size == [64, 64]
                            })
                    })
            },
            WAIT,
        )
        .await
        .context("classic login skin on the second player")?;
    pair.java.wait_for(
        |e| matches!(e, BotEvent::EntitySpawned { uuid, entity_id, .. } if *uuid == north && *entity_id == actor),
        WAIT,
    ).await.context("same player identity on Java")?;
    later.disconnect().await?;
    pair.leave().await
}

struct Scene {
    pair: Pair,
    figures: Figures,
    events: UnboundedReceiver<FigureEvent>,
    id: FigureId,
    display: i32,
    target: i32,
}

impl Scene {
    async fn show(server: &RunningEngine, address: SocketAddr, body: Body, y: f64) -> Result<Self> {
        let mut pair = Pair::join_with_locale(server, address, "de_DE").await?;
        let template = TemplateId::generate();
        let (figures, events) = server.install_figures(FigureContent {
            template: Some(template),
            release: None,
        })?;
        if let Body::Character {
            skin: Some(texture),
            ..
        } = &body
        {
            let png = skin_png()?;
            let texture = texture.clone();
            figures.skin_source(move || [(texture, png)].into());
        }
        let position = [0.5, y, 2.5];
        let sign = matches!(body, Body::Text { .. });
        let id = figures.show(FigureSpec {
            body,
            place: SoundPlacement::Template { template },
            world: None,
            position,
            yaw: 180.,
            view_range: 32.,
            hidden: false,
        })?;
        let event = pair
            .java
            .wait_for(
                |e| matches!(e, BotEvent::Figure(FigurePacket::Spawned { .. })),
                WAIT,
            )
            .await?;
        let BotEvent::Figure(FigurePacket::Spawned {
            entity: display,
            kind,
            position: at,
            ..
        }) = event
        else {
            unreachable!()
        };
        ensure!(near(at, position));
        let target = if sign {
            ensure!(kind == "text_display");
            let event = pair
                .java
                .wait_for(
                    |e| matches!(e, BotEvent::Interaction(InteractionChange::Spawned(..))),
                    WAIT,
                )
                .await?;
            let BotEvent::Interaction(InteractionChange::Spawned(target, _)) = event else {
                unreachable!()
            };
            target
        } else {
            ensure!(kind == "mannequin");
            pair.java.wait_for(|event| {
                matches!(event, BotEvent::Figure(FigurePacket::Data { entity, data })
                    if *entity == display && data.skin.as_ref().and_then(Option::as_deref) == Some("atoll:npc/guide"))
            }, WAIT).await.context("Java guide texture")?;
            display
        };
        let mut scene = Self {
            pair,
            figures,
            events,
            id,
            display,
            target,
        };
        scene
            .both(|player| FigureEvent::Paired(player, id))
            .await
            .context("pairing")?;
        scene
            .pair
            .bed
            .wait_until(
                |s| {
                    s.entities
                        .get(&target)
                        .is_some_and(|e| near(e.position, position))
                },
                WAIT,
            )
            .await
            .context("Bedrock placement")?;
        Ok(scene)
    }

    fn players(&self) -> [PlayerId; 2] {
        [
            PlayerId(self.pair.java.uuid()),
            PlayerId(self.pair.bed.uuid()),
        ]
    }

    async fn both(&mut self, event: impl Fn(PlayerId) -> FigureEvent) -> Result<()> {
        let mut expected = self.players().map(event).to_vec();
        while !expected.is_empty() {
            let got = timeout(WAIT, self.events.recv())
                .await
                .with_context(|| format!("waiting for {expected:?}"))?
                .context("figures stopped")?;
            ensure!(
                expected.contains(&got),
                "expected {expected:?}, got {got:?}"
            );
            expected.retain(|e| *e != got);
        }
        Ok(())
    }

    async fn click(&mut self) -> Result<()> {
        self.pair.java.look(-26.565, 0.).await?;
        self.pair.bed.look(26.565, 0.).await?;
        self.pair.java.interact(self.target).await?;
        self.pair.bed.interact(self.target).await?;
        let id = self.id;
        self.both(|player| FigureEvent::Clicked(player, id, None, None))
            .await
            .context("clicking")
    }

    async fn read(&mut self, java: &str, bed: &str) -> Result<()> {
        self.pair.java.wait_for(|e| {
            matches!(e, BotEvent::Figure(FigurePacket::Data { entity, data })
                if *entity == self.display && data.name.as_deref().or(data.text.as_deref()) == Some(java))
        }, WAIT).await.with_context(|| format!("Java caption {java:?}"))?;
        self.pair
            .bed
            .wait_until(
                |s| {
                    s.entities
                        .get(&self.target)
                        .is_some_and(|e| e.name.replace("§r", "") == bed)
                },
                WAIT,
            )
            .await
            .with_context(|| format!("Bedrock caption {bed:?}"))?;
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn figures_turn_and_take_the_same_dialogue_choice() -> Result<()> {
    scenario(figures).await
}

async fn figures(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let body = Body::Character {
        skin: Some("atoll:npc/guide".into()),
        slim: true,
        follow_viewer: true,
    };
    let mut scene = Scene::show(server, address, body, 70.).await?;
    let [west, east] = scene.players();
    let id = scene.id;
    // The guide turns independently for viewers on opposite sides.
    let display = scene.display;
    scene
        .pair
        .java
        .wait_for(
            |event| {
                let BotEvent::Figure(FigurePacket::Data { entity, data }) = event else {
                    return false;
                };
                *entity == display
                    && data
                        .head_yaw
                        .is_some_and(|yaw| (150.0..156.0).contains(&yaw))
            },
            WAIT,
        )
        .await
        .context("guide turning to the Java viewer")?;
    for player in [west, east] {
        scene
            .figures
            .set_text(player, id, &json!({"text":"Guide"}))?;
    }
    scene.read("Guide", "Guide").await?;
    scene
        .pair
        .bed
        .wait_until(
            |s| {
                s.entities.get(&scene.target).is_some_and(|e| {
                    e.kind == "minecraft:player"
                        && e.skin
                            .is_some_and(|skin| skin.colored && skin.slim && skin.size == [64, 64])
                        && (-156.0..-150.0).contains(&e.head_yaw)
                }) && !s.players.values().any(String::is_empty)
            },
            WAIT,
        )
        .await
        .context("slim guide facing east, absent from the player list")?;
    scene.click().await?;
    let talk = Dialogue {
        title: json!({"text":"Guide"}),
        text: json!({"text":"Where to?"}),
        choices: vec![json!({"text":"Lobby"}), json!({"text":"Games"})],
    };
    let java = scene.figures.open_dialogue(west, id, &talk)?;
    scene.figures.open_dialogue(east, id, &talk)?;
    let event = scene
        .pair
        .java
        .wait_for(
            |e| matches!(e, BotEvent::Figure(FigurePacket::Dialog(_))),
            WAIT,
        )
        .await?;
    let BotEvent::Figure(FigurePacket::Dialog(screen)) = event else {
        unreachable!()
    };
    scene
        .pair
        .bed
        .wait_until(|s| s.form.is_some(), WAIT)
        .await?;
    let form = scene
        .pair
        .bed
        .state()
        .form
        .clone()
        .context("missing dialogue")?;
    // The old answer may cross its replacement in flight. It must neither
    // dispatch an action nor consume the new screen.
    let bed = scene.figures.open_dialogue(east, id, &talk)?;
    scene
        .pair
        .bed
        .wait_until(
            |s| s.form.as_ref().is_some_and(|next| next.id != form.id),
            WAIT,
        )
        .await?;
    scene.pair.bed.answer_form(form.id, Some(&json!(0))).await?;
    let form = scene
        .pair
        .bed
        .state()
        .form
        .clone()
        .context("missing replacement")?;
    ensure!(form.content["title"] == screen.title && form.content["content"] == screen.text);
    ensure!(
        form.content["buttons"][1]["text"] == screen.buttons[1].0 && screen.buttons[1].0 == "Games"
    );
    scene.pair.java.answer_dialog(&screen.buttons[1].1).await?;
    scene.pair.bed.answer_form(form.id, Some(&json!(1))).await?;
    scene
        .both(|player| {
            FigureEvent::Answered(player, id, if player == west { java } else { bed }, 1, None)
        })
        .await?;
    scene.figures.open_dialogue(east, id, &talk)?;
    scene
        .pair
        .bed
        .wait_until(
            |s| s.form.as_ref().is_some_and(|next| next.id != form.id),
            WAIT,
        )
        .await?;
    ensure!(scene.figures.remove(id));
    scene
        .pair
        .bed
        .wait_until(
            |s| s.form.is_none() && !s.entities.contains_key(&scene.target),
            WAIT,
        )
        .await?;
    scene
        .both(|player| FigureEvent::Unpaired(player, id))
        .await?;
    scene.pair.leave().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signs_bind_each_viewers_language_name_and_count() -> Result<()> {
    scenario(signs).await
}

async fn signs(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let body = Body::Text {
        line_width: 200,
        follow_viewer: true,
        clickable: Some((1.5, 0.5)),
    };
    let mut scene = Scene::show(server, address, body, 71.4).await?;
    let (menus, _events) = server.install_menus();
    for count in [2, 7] {
        for player in scene.players() {
            let viewer = menus.viewer(player)?;
            let source = match viewer.locale.as_deref() {
                Some("de-DE") => "Hallo <player>\n<count:int>",
                Some("en-US") => "Hello <player>\n<count:int>",
                other => anyhow::bail!("unexpected locale {other:?}"),
            };
            let values = Values::from([
                ("player".into(), Value::Text(viewer.name)),
                ("count".into(), Value::Int(count)),
            ]);
            scene.figures.set_text(
                player,
                scene.id,
                &Template::parse(source)?.render(&values)?.component,
            )?;
        }
        scene
            .read(
                &format!("Hello West\n{count}"),
                &format!("Hallo East\n{count}"),
            )
            .await?;
    }
    scene.click().await?;
    scene.pair.leave().await
}

fn graph() -> Result<RuntimeRig> {
    Ok(RuntimeRig {
        nodes: vec![RigNode {
            id: "bone:body".into(),
            parent: None,
            pivot: [0., 8., 0.],
            rotation: [0.; 3],
            display: Some(RuntimeDisplay {
                item_model: "test:rig/body".parse()?,
                scale: 1.,
                compensation: 1.,
            }),
        }],
    })
}

fn index(
    server: &RunningEngine,
    pair: &Pair,
    entities: serde_json::Value,
    item: Option<ContentId>,
) -> Result<()> {
    let mut index = json!({
        "entries": {}, "blocks": {}, "items": {}, "entities": entities
    });
    if let Some(item) = item {
        index["entries"][item.to_string()] = json!({"name":"atoll:post_item", "number":12142});
        index["items"][item.to_string()] = json!({"minecraft:max_stack_size":64});
    }
    server.bedrock_test_index(PlayerId(pair.bed.uuid()), &serde_json::to_vec(&index)?)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn furniture_keeps_its_turn_cells_audience_and_clicks() -> Result<()> {
    scenario(furniture).await
}

async fn furniture(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let mut pair = Pair::join_with_locale(server, address, "en_US").await?;
    let id = ContentId::generate();
    let item = ContentId::generate();
    let content: ContentSet = serde_json::from_value(json!({"entries": [
        {"id":item,"key":"test:post","schema_version":1,"definition":{"kind":"item",
            "data":{"material":"minecraft:paper","display_name":[{"text":"Post"}]}}}
    ]}))?;
    let registry = ItemRegistry::compile(&content, &Default::default())
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    server.install_items(Arc::new(registry), "en").await?;
    let piece = Uuid::new_v4();
    let at = [0.5, 70., 2.5];
    let kind = FurnitureDefinition {
        item,
        revision: 1,
        permission: None,
        shape: serde_json::from_value(json!({
            "model":{"path":"test:post.json","hash":"b".repeat(64)}, "rotation":"cardinal",
            "collision_boxes":[{"min":[-0.5,0,-0.5],"max":[0.5,1,0.5]}],
            "interaction_boxes":[{"min":[-0.5,0,-0.5],"max":[0.5,2,0.5]}]
        }))?,
        rig: graph()?,
        java: true,
    };
    let record = kind
        .from_map(piece, id, at, kind.transform(90.))
        .context("map post")?;
    ensure!(record.cells.contains(&[0, 70, 2]));
    // The terrain of a saved map already contains the solid cells.
    server
        .run_console_command("setblock 0 70 2 minecraft:barrier")
        .await?;
    pair.block([0, 70, 2], "barrier").await?;
    let (tx, mut uses) = tokio::sync::mpsc::unbounded_channel();
    server.install_furniture(
        FurnitureContent {
            kinds: [(id, kind)].into(),
            map: vec![record],
            ..Default::default()
        },
        Arc::new(move |event| {
            let _ = tx.send((event.piece, event.player));
        }),
    )?;
    let actors = server.actors();
    let post = *actors.list().first().context("missing post")?;
    let display = actors.display_entities(post)?[0];
    let target = actors.hitbox_entities(post)?[0];
    pair.java
        .wait_for(
            |event| {
                matches!(event, BotEvent::DisplaySpawned { entity_id, position, .. }
                    if *entity_id == display && near(*position, at))
            },
            WAIT,
        )
        .await
        .context("Java post")?;
    pair.java.wait_for(|event| {
        matches!(event, BotEvent::Interaction(InteractionChange::Sized(entity, width, height))
            if *entity == target && (*width - 1.).abs() < 0.01 && (*height - 2.).abs() < 0.01)
    }, WAIT).await.context("Java post interaction")?;
    // The second connection becomes eligible after the original spawn.
    index(
        server,
        &pair,
        json!({(id.to_string()):{"identifier":"atoll:post","runtime_id":10301}}),
        Some(item),
    )?;
    pair.bed
        .wait_until(
            |s| {
                s.entities.get(&target).is_some_and(|e| {
                    e.kind == "atoll:post"
                        && near(e.position, at)
                        && (e.head_yaw - 90.).abs() < 0.01
                        && (1.0..1.1).contains(&e.size[0])
                        && (e.size[1] - 2.).abs() < 0.01
                }) && !s.entities.contains_key(&display)
            },
            WAIT,
        )
        .await
        .context("late Bedrock post")?;
    pair.java.look(-26.565, 0.).await?;
    pair.bed.look(26.565, 0.).await?;
    // Two changes to the same piece must not contend for its edit lock.
    pair.java.interact(target).await?;
    ensure!(timeout(WAIT, uses.recv()).await? == Some((piece, PlayerId(pair.java.uuid()))));
    pair.bed.interact(target).await?;
    ensure!(timeout(WAIT, uses.recv()).await? == Some((piece, PlayerId(pair.bed.uuid()))));

    // Cross both the view radius and the chunk boundary. Re-entry must
    // replay the current turn even when the static model has not changed.
    server.run_console_command("gamemode creative East").await?;
    server.run_console_command("tp East 81.5 70 0.5").await?;
    pair.bed
        .wait_until(
            |s| near(s.position, [81.5, 70., 0.5]) && !s.entities.contains_key(&target),
            WAIT,
        )
        .await
        .context("post out of range")?;
    server.run_console_command("tp East 1.5 70 0.5").await?;
    pair.bed
        .wait_until(
            |s| {
                near(s.position, [1.5, 70., 0.5])
                    && s.entities.get(&target).is_some_and(|e| {
                        near(e.position, at) && e.head_yaw == 90. && e.kind == "atoll:post"
                    })
            },
            WAIT,
        )
        .await
        .context("post on return")?;

    // Each viewer gets a private copy. A later public removal fences both streams.
    let mut private = ActorSpec::new(Arc::new(Rig::new(graph()?)?), Vec::new(), [2.5, 70., 2.5]);
    private.model = Some((id, 0.));
    private.audience = Audience::Player(PlayerId(pair.bed.uuid()));
    let east = actors.spawn(private.clone())?;
    private.audience = Audience::Player(PlayerId(pair.java.uuid()));
    let west = actors.spawn(private)?;
    let east_id = actors.display_entities(east)?[0];
    let west_id = actors.display_entities(west)?[0];
    let mut leaked = false;
    pair.java
        .wait_for(
            |e| {
                if let BotEvent::DisplaySpawned { entity_id, .. } = e {
                    leaked |= *entity_id == east_id;
                    return *entity_id == west_id;
                }
                false
            },
            WAIT,
        )
        .await?;
    pair.bed
        .wait_until(|s| s.entities.contains_key(&east_id), WAIT)
        .await?;
    let removal = server
        .remove_furniture(FurnitureTarget::Piece(piece))
        .context("furniture")?
        .await?;
    ensure!(removal.removed == 1);
    let (mut gone, mut clear) = (false, false);
    pair.java
        .wait_for(
            |e| {
                gone |= matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&display));
                clear |= matches!(e, BotEvent::BlocksChanged { states, .. }
                    if states.contains(&([0, 70, 2], 0)));
                gone && clear
            },
            WAIT,
        )
        .await?;
    let [air, _] = atoll_pumpkin::Engine::bedrock_test_layers(0).context("air")?;
    pair.bed
        .wait_until(
            |s| !s.entities.contains_key(&target) && s.terrain.block([0, 70, 2]) == Some(air),
            WAIT,
        )
        .await?;
    ensure!(!leaked && !pair.bed.state().entities.contains_key(&west_id));
    ensure!(actors.remove(east) && actors.remove(west));
    // Place a fresh piece with the Bedrock player's release item. The test
    // platform is in spawn protection, so grant build rights for placement.
    server.run_console_command("op East").await?;
    server.run_console_command("gamemode survival East").await?;
    server.give_item(pair.bed.uuid(), item, 1).await?;
    pair.bed
        .wait_until(
            |s| {
                s.gamemode == 0
                    && s.inventory()
                        .get(usize::from(s.selected))
                        .is_some_and(|stack| stack.id == 12142 && stack.count == 1)
            },
            WAIT,
        )
        .await
        .context("held furniture")?;
    pair.bed.look(0., 39.).await?;
    pair.bed
        .click_block([1, 69, 2], 1, [0.5, 1., 0.5], false)
        .await?;
    pair.block([1, 70, 2], "barrier").await?;
    pair.bed
        .wait_until(
            |s| {
                s.inventory()
                    .get(usize::from(s.selected))
                    .is_some_and(|stack| stack.count == 0)
                    && s.entities
                        .values()
                        .any(|e| e.kind == "atoll:post" && near(e.position, [1.5, 70., 2.5]))
            },
            WAIT,
        )
        .await
        .context("placed post and consumed the item")?;
    let placed = server.placed_furniture();
    ensure!(placed.len() == 1 && placed[0].owner == pair.bed.uuid() && placed[0].definition == id);
    let actor = *actors.list().first().context("placed actor")?;
    pair.java.look(-45., 0.).await?;
    pair.java
        .interact(actors.hitbox_entities(actor)?[0])
        .await?;
    ensure!(timeout(WAIT, uses.recv()).await? == Some((placed[0].id, PlayerId(pair.java.uuid()))));
    pair.leave().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn creature_moves_plays_clips_and_takes_side_and_top_hits() -> Result<()> {
    scenario(creature).await
}

async fn animation(pair: &mut Pair, entity: i32, action: &str) -> Result<()> {
    let name = format!("animation.atoll.guard.{action}");
    pair.bed
        .wait_for(
            |event| {
                matches!(event,
                    atoll_testkit::bedrock::Event::Animation { clip, targets }
                        if clip == &name && targets.as_slice() == [entity]
                )
            },
            WAIT,
        )
        .await
        .with_context(|| format!("Bedrock {action} clip"))?;
    Ok(())
}

async fn creature(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    use atoll_model::LoopMode;
    use atoll_pumpkin::mobs::{MobContent, MobKind};
    let mut pair = Pair::join_with_locale(server, address, "en_US").await?;
    server.run_console_command("gamemode creative @a").await?;
    pair.bed.wait_until(|s| s.gamemode == 1, WAIT).await?;
    let id = ContentId::generate();
    let mut rig = graph()?;
    let mut arm = rig.nodes[0].clone();
    arm.id = "bone:arm".into();
    arm.parent = Some(0);
    arm.pivot = [4., 4., 0.];
    rig.nodes.push(arm);
    let mut clips = Vec::new();
    let mut animations = json!({});
    for name in ["idle", "walk", "attack", "hurt", "death"] {
        let mut clip = super::super::actors::wave();
        clip.name = name.into();
        if !matches!(name, "idle" | "walk") {
            clip.loop_mode = LoopMode::Once;
        }
        animations[name] = json!(format!("animation.atoll.guard.{name}"));
        clips.push(clip);
    }
    let kind = MobKind::new(
        id,
        "test:guard".parse()?,
        serde_json::from_value(json!({
            "model":ContentId::generate(),
            "stats":{"max_health":6., "movement_speed":0.2,"attack_damage":1.,"hurt_cooldown_ticks":0},
            "goals":[{"kind":"melee","reach":1.,"cooldown_ticks":200,"range":16.}],
            "animations":{"idle":"idle","walk":"walk"},
            "hitboxes":[
                {"min":[-0.5,0,-0.5],"max":[0.5,1,0.5]},
                {"min":[-0.5,1.4,-0.5],"max":[0.5,2.4,0.5],"damage":2.}
            ]
        }))?,
        rig,
        clips,
        &Default::default(),
    )?;
    let sentry = ContentId::generate();
    let untargetable = MobKind::new(
        sentry,
        "test:sentry".parse()?,
        serde_json::from_value(json!({
            "model":ContentId::generate(), "hitboxes":[],
            "stats":{"max_health":2., "movement_speed":0., "attack_damage":1.},
            "goals":[{"kind":"melee","reach":2.,"cooldown_ticks":200,"range":16.}]
        }))?,
        graph()?,
        Vec::new(),
        &Default::default(),
    )?;
    index(
        server,
        &pair,
        json!({
            (id.to_string()):{"identifier":"atoll:guard","runtime_id":10302,"animations":animations},
            (sentry.to_string()):{"identifier":"atoll:sentry","runtime_id":10303}
        }),
        None,
    )?;
    let mobs = server.install_mobs(MobContent {
        release: None,
        kinds: vec![kind, untargetable],
    })?;
    let start = [1.5, 70., 4.5];
    mobs.spawn(id, start, 0.)?;
    let actor = mobs.list()[0].actor;
    let actors = server.actors();
    let boxes = actors.hitbox_entities(actor)?;
    let parts = actors.display_entities(actor)?;
    ensure!(boxes.len() == 2 && parts.len() == 2);
    let entity = boxes[0];
    let mut spawned = Vec::new();
    pair.java.wait_for(|event| {
        if let BotEvent::DisplaySpawned { entity_id, position, .. } = event
            && parts.contains(entity_id) && near(*position, start) {
            spawned.push(*entity_id);
        }
        matches!(event, BotEvent::Interaction(InteractionChange::Spawned(id, _)) if *id == boxes[1])
    }, WAIT).await.context("Java rig and both hitboxes")?;
    ensure!(spawned == parts);
    pair.bed
        .wait_until(
            |s| {
                s.entities.get(&entity).is_some_and(|e| {
                    e.kind == "atoll:guard"
                        && near(e.position, start)
                        && e.name == "guard  6/6 ♥"
                        && (e.size[1] - 2.4).abs() < 0.01
                }) && s
                    .entities
                    .values()
                    .filter(|e| e.kind == "atoll:guard")
                    .count()
                    == 1
                    && !s.entities.contains_key(&boxes[1])
                    && !parts.iter().any(|id| s.entities.contains_key(id))
            },
            WAIT,
        )
        .await
        .context("one Bedrock guard with full health")?;
    // Only the east player can be targeted. Watch the same advance and turn.
    server.run_console_command("gamemode survival East").await?;
    pair.java
        .wait_for(
            |event| {
                matches!(event, BotEvent::Interaction(InteractionChange::Moved(id, at))
                    if *id == entity && at[2] < 3.5)
            },
            WAIT,
        )
        .await
        .context("Java movement")?;
    pair.bed
        .wait_until(
            |s| {
                s.entities
                    .get(&entity)
                    .is_some_and(|e| e.position[2] < 3.5 && e.head_yaw.abs() > 90.)
            },
            WAIT,
        )
        .await
        .context("Bedrock movement and turn")?;
    animation(&mut pair, entity, "attack").await?;
    pair.bed
        .wait_until(|s| s.health < 20., WAIT)
        .await
        .context("guard struck East")?;
    server.run_console_command("gamemode creative East").await?;
    pair.bed.wait_until(|s| s.gamemode == 1, WAIT).await?;
    let idle = async || {
        timeout(WAIT, async {
            while actors.state(actor)?.as_deref() != Some("idle") {
                server.commands().try_enqueue(|_| ())?.wait().await?;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("return to idle")?
    };
    idle().await?;
    let [x, y, z] = mobs.list()[0].position;
    pair.bed
        .wait_until(
            |s| {
                s.entities
                    .get(&entity)
                    .is_some_and(|e| near(e.position, [x, y, z]))
            },
            WAIT,
        )
        .await?;
    // Two opposite horizontal rays meet the same double-damage head. Bedrock
    // names one actor even when the box hit isn't the first one.
    server
        .run_console_command(&format!("tp West {} {y} {z}", x - 2.))
        .await?;
    pair.java
        .wait_for(
            |event| {
                matches!(event, BotEvent::PositionSync { position, .. }
                    if near(*position, [x - 2., y, z]))
            },
            WAIT,
        )
        .await?;
    pair.java.look(-90., 0.).await?;
    pair.java.attack(boxes[1]).await?;
    animation(&mut pair, entity, "hurt").await?;
    ensure!(mobs.list()[0].health == 4.);
    pair.bed
        .wait_until(
            |s| {
                s.entities
                    .get(&entity)
                    .is_some_and(|e| e.name == "guard  4/6 ♥")
            },
            WAIT,
        )
        .await?;
    idle().await?;
    server
        .run_console_command(&format!("tp East {} {y} {z}", x + 2.))
        .await?;
    pair.bed
        .wait_until(|s| near(s.position, [x + 2., y, z]), WAIT)
        .await?;
    pair.bed.look(90., 0.).await?;
    pair.bed.attack(entity).await?;
    animation(&mut pair, entity, "hurt").await?;
    ensure!(mobs.list()[0].health == 2.);
    pair.java
        .wait_for(
            |event| {
                matches!(event, BotEvent::Figure(FigurePacket::Data { data, .. })
                    if data.text.as_deref() == Some("guard  2/6 ♥"))
            },
            WAIT,
        )
        .await
        .context("Java health label")?;
    idle().await?;
    // The top face belongs to that same head box.
    server
        .run_console_command(&format!("tp East {x} {} {z}", y + 3.))
        .await?;
    pair.bed
        .wait_until(|s| near(s.position, [x, y + 3., z]), WAIT)
        .await?;
    pair.bed.look(0., 90.).await?;
    pair.bed.attack(entity).await?;
    animation(&mut pair, entity, "death").await?;
    ensure!(mobs.list().is_empty() && mobs.totals().deaths == 1);
    pair.java
        .wait_for(
            |e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&entity)),
            WAIT,
        )
        .await?;
    pair.bed
        .wait_until(|s| !s.entities.contains_key(&entity), WAIT)
        .await?;
    // A sentry without a damage target still attacks. Its one visual
    // receives the native swing event when the pack has no attack clip.
    mobs.spawn(sentry, [x, y, z], 0.)?;
    let actor = mobs.list()[0].actor;
    ensure!(actors.hitbox_entities(actor)?.is_empty());
    let display = actors.display_entities(actor)?[0];
    pair.java
        .wait_for(
            |e| matches!(e, BotEvent::DisplaySpawned { entity_id, .. } if *entity_id == display),
            WAIT,
        )
        .await?;
    pair.bed
        .wait_until(
            |s| {
                s.entities
                    .get(&display)
                    .is_some_and(|e| e.kind == "atoll:sentry" && e.size == [0., 1.8])
            },
            WAIT,
        )
        .await?;
    server.run_console_command("gamemode survival West").await?;
    pair.bed.wait_for(|e| matches!(e, atoll_testkit::bedrock::Event::Actor { id, action: 4 } if *id == display), WAIT)
        .await.context("sentry attack without a damage target")?;
    pair.leave().await
}
