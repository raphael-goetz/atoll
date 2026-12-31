//! One public connection per visitor, from the forecourt to settlement.
//! Follow the template's actual route around this seed's furniture and
//! doors. The living player carries the keys, regardless of edition.
use super::*;
use atoll_ops::games::{Act, BuildManifest};
use atoll_testkit::{
    TestPlayer,
    bedrock::{Bot as Phone, BotOptions as PhoneOptions, Event as PhoneEvent},
};
use tokio::sync::broadcast::Receiver;

async fn phone_at_gate(address: SocketAddr) -> Result<Phone> {
    let mut phone = Phone::connect(
        address,
        PhoneOptions {
            connect_timeout: WAIT,
            ..PhoneOptions::named("Visitor")
        },
    )
    .await?;
    phone
        .wait_until(|s| s.camera.is_some(), WAIT)
        .await
        .context("Bedrock forecourt flight")?;
    phone
        .wait_until(
            |s| {
                s.camera.is_none()
                    && !s.packs.archives.is_empty()
                    && s.sounds
                        .iter()
                        .any(|e| e.name == "ambient.soulsand_valley.loop")
                    && s.entities
                        .values()
                        .any(|e| e.name.contains("The caretaker"))
                    && s.entities.values().any(|e| e.name.contains("GHOST HOUSE"))
            },
            WAIT,
        )
        .await
        .context("Bedrock forecourt landing, companion, wind and signs")?;
    let caretaker = phone
        .state()
        .entities
        .iter()
        .find_map(|(&id, e)| e.name.contains("The caretaker").then_some(id))
        .context("missing caretaker")?;
    let start = phone.position();
    phone.move_to(0.5, 64., 45.5).await.with_context(|| {
        format!(
            "Bedrock walk down the road from {start:?}, now at {:?}",
            phone.position()
        )
    })?;
    phone
        .move_to(1.5, 64., 44.5)
        .await
        .context("Bedrock approach to the caretaker")?;
    phone.look((-1_f32).atan2(-2.).to_degrees(), 0.).await?;
    timeout(WAIT, async {
        loop {
            phone.interact(caretaker).await?;
            match phone
                .wait_until(|s| s.form.is_some(), Duration::from_secs(1))
                .await
            {
                Ok(()) => break,
                Err(atoll_testkit::bedrock::Error::Timeout(_)) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    })
    .await
    .context("asking the caretaker on Bedrock")??;
    let form = phone
        .state()
        .form
        .clone()
        .context("missing gate dialogue")?;
    let button = form.content["buttons"]
        .as_array()
        .context("choices")?
        .iter()
        .position(|b| {
            b["text"]
                .as_str()
                .is_some_and(|s| s.contains("Open the gate"))
        })
        .context("gate button")?;
    // Watch the switch from the reply onwards, even if Java is still walking.
    let events = phone.events();
    *events = events.resubscribe();
    phone.answer_form(form.id, Some(&json!(button))).await?;
    Ok(phone)
}

async fn java_message(events: &mut Receiver<BotEvent>, choices: &[&str]) -> Result<usize> {
    timeout(WAIT * 3, async {
        loop {
            match events.recv().await {
                Ok(BotEvent::SystemMessage(text)) => {
                    if let Some(i) = choices.iter().position(|choice| text.contains(*choice)) {
                        return Ok(i);
                    }
                }
                Ok(BotEvent::Disconnect { reason }) => anyhow::bail!("Java left: {reason}"),
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => anyhow::bail!("Java connection closed"),
            }
        }
    })
    .await
    .with_context(|| format!("Java message {choices:?}"))?
}

async fn walk(player: &mut impl TestPlayer, [x, y, z]: [f64; 3]) -> Result<()> {
    let [a, b, c] = player.position();
    let (dx, dy, dz) = (x - a, y - b, z - c);
    if dx != 0. || dy != 0. || dz != 0. {
        player
            .look(
                -dx.atan2(dz).to_degrees() as f32,
                -dy.atan2(dx.hypot(dz)).to_degrees() as f32,
            )
            .await?;
        player.move_to(x, y, z).await?;
    }
    Ok(())
}

async fn action(
    player: &mut impl TestPlayer,
    act: &Act,
    manifest: &BuildManifest,
    i: usize,
) -> Result<()> {
    let settings = &manifest.guest.settings;
    match act {
        Act::Walk { to } => {
            walk(player, to.position(settings).context("walk destination")?).await?
        }
        Act::UseItem { slot } => player.select_hotbar(i16::from(*slot)).await?,
        Act::UseBlock { at } => {
            let pos = at.block(settings).context("block under the crosshair")?;
            player.use_item_on(pos, (i as i32 + 1) * 2).await?;
        }
        other => anyhow::bail!("unexpected action {other:?}"),
    }
    Ok(())
}

async fn route(
    manifest: &BuildManifest,
    java: &mut Bot,
    events: &mut Receiver<BotEvent>,
    phone_is_ghost: bool,
    phone: &mut Phone,
) -> Result<()> {
    let mut turns = 0;
    let mut lights = false;
    for (i, step) in manifest.scenario.steps.iter().enumerate() {
        match &step.act {
            act @ (Act::Walk { .. } | Act::UseItem { .. } | Act::UseBlock { .. }) => {
                if phone_is_ghost {
                    action(java, act, manifest, i).await
                } else {
                    action(phone, act, manifest, i).await
                }
                .with_context(|| format!("step {i}: {act:?}"))?;
            }
            Act::Hear { text } if text == "The night begins" => {}
            Act::Hear { text } if text == "Key turned" => {
                turns += 1;
                java_message(events, &[text]).await?;
                phone
                    .wait_until(
                        |s| s.chat.iter().filter(|line| line.contains(text)).count() >= turns,
                        WAIT,
                    )
                    .await?;
                if !phone_is_ghost && turns < 3 {
                    phone
                        .wait_until(
                            |s| {
                                s.inventory()
                                    .get(8)
                                    .is_some_and(|k| usize::from(k.count) == 4 - turns)
                            },
                            WAIT,
                        )
                        .await?;
                }
            }
            Act::Hear { text } if text == "The lights are on" => {
                ensure!(turns == 3, "lights after {turns} keys");
                java_message(events, &[text]).await?;
                phone
                    .wait_until(|s| s.chat.iter().any(|line| line.contains(text)), WAIT)
                    .await?;
                lights = true;
            }
            // The authored route has now led the two players together.
            // Let the ghost strike first and test the caught picture.
            Act::Wait { .. } | Act::Hit { .. } if lights => break,
            other => anyhow::bail!("unexpected step {i}: {other:?}"),
        }
    }
    ensure!(lights, "missing change of sides");
    Ok(())
}

pub(super) async fn visit(
    ready: &Ready,
    staff: &Client,
    game: GroupId,
    address: SocketAddr,
    manifest: BuildManifest,
) -> Result<()> {
    let (mut java, mut bed) = tokio::try_join!(
        async { through_gate(ready, "First", 2.5).await.context("Java gate") },
        async { phone_at_gate(address).await.context("Bedrock gate") }
    )?;
    let roles = ["You are haunted", "You are a ghost"];
    let bedrock_role = async {
        let event = bed
            .wait_for(
                |event| match event {
                    PhoneEvent::Transfer { .. } => true,
                    PhoneEvent::Chat { text } => roles.iter().any(|role| text.contains(*role)),
                    _ => false,
                },
                WAIT * 3,
            )
            .await
            .context("Bedrock role")?;
        let PhoneEvent::Chat { text } = event else {
            anyhow::bail!("The gate asked Bedrock to reload the same pack");
        };
        anyhow::Ok(text)
    };
    let (role, other) = tokio::try_join!(java_message(java.events(), &roles), bedrock_role)?;
    ensure!(
        other.contains(roles[1 - role]),
        "expected opposite roles, got {other}"
    );
    let phone_is_ghost = role == 0;
    java_message(java.events(), &["The night begins"]).await?;
    bed.wait_until(
        |s| s.chat.iter().any(|t| t.contains("The night begins")),
        WAIT,
    )
    .await?;
    let mut events = java.events().resubscribe();
    route(&manifest, &mut java, &mut events, phone_is_ghost, &mut bed).await?;
    // The final walk may have filled the event buffer. Only a picture
    // arriving after the deciding hit can satisfy the catch check.
    let mut events = java.events().resubscribe();
    if phone_is_ghost {
        bed.select_hotbar(0).await?;
        bed.attack(java.entity_id()).await?;
        timeout(WAIT, async {
            loop {
                if let BotEvent::Hud(HudPacket::Title(text)) = events.recv().await?
                    && text.chars().any(|c| ('\u{e000}'..='\u{f8ff}').contains(&c))
                {
                    return anyhow::Ok(());
                }
            }
        })
        .await
        .context("caught picture on Java")??;
    } else {
        java.select_hotbar(0).await?;
        let mut pictures = bed.events().resubscribe();
        java.attack(bed.entity_id()).await?;
        // This fresh network's manor pack has one bitmap glyph, face/caught,
        // allocated the first Bedrock picture slot. The catch lasts 16 ticks.
        timeout(WAIT, async {
            loop {
                if let PhoneEvent::Title {
                    text,
                    times: Some([0, 16, 0]),
                } = pictures.recv().await?
                    && text.contains('\u{e200}')
                {
                    return anyhow::Ok(());
                }
            }
        })
        .await
        .context("caught picture on Bedrock")??;
    }
    java_message(&mut events, &["The ghosts win"]).await?;
    bed.wait_until(
        |s| s.chat.iter().any(|line| line.contains("The ghosts win")),
        WAIT,
    )
    .await?;
    timeout(WAIT * 3, async {
        loop {
            let rows = staff
                .read::<Value>("game.results.list", &json!({"network_id":ready.network_id}))
                .await?
                .output;
            if rows[0]["group_id"] == json!(game) {
                let record = &rows[0]["record"];
                ensure!(
                    record["winner"] == "ghost"
                        && record["outcome"] == "finished"
                        && record["placements"]
                            .as_array()
                            .is_some_and(|p| p.len() == 2),
                    "{record}"
                );
                return anyhow::Ok(());
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .context("published Ghost House result")??;
    bed.disconnect().await?;
    java.disconnect().await?;
    Ok(())
}
