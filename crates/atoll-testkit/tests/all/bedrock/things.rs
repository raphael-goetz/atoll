//! Two clients at one placement. Only the packet observation differs.

use std::{io::Write, net::SocketAddr};

use anyhow::{Context, Result, ensure};
use atoll_content::{
    SoundPlacement,
    rich_text::{Template, Value, Values},
};
use atoll_pumpkin::{
    Body, Dialogue, FigureContent, FigureEvent, FigureId, FigureSpec, Figures, RunningEngine,
};
use atoll_testkit::{BotEvent, InteractionChange};
use atoll_types::{PlayerId, TemplateId};
use atoll_wire::figures::FigurePacket;
use flate2::{Compression, Crc, write::ZlibEncoder};
use serde_json::json;
use tokio::{sync::mpsc::UnboundedReceiver, time::timeout};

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
