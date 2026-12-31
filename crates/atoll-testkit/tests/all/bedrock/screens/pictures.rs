use super::*;
use crate::{proxy::bedrock::resources::screen_visit, sounds::id};
use atoll_content::{HudCommand, HudHandle, HudHandleId, HudView, SoundChannel, SoundRequest};
use atoll_pack::compiler::release_sound_registry;
use atoll_pumpkin::{Distro, HudContent, HudScope, MenuStack, MenuView, SoundClock, SoundContent};
use atoll_wire::{hud::HudPacket, menus::WindowPacket, sounds::SoundPacket};
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_shifted_title_and_menu_use_their_own_published_pictures() -> Result<()> {
    // Exercise the real tellraw parser on a profile that provides commands.
    screen_visit(Distro::Build, async |engine, java, bed, player, pack, release| {
        let index = &pack.bedrock.as_ref().context("missing companion")?.index;
        let allocations = &pack.manifest.allocations;
        let glyph = allocations.glyphs[&id(4)]["coin"];
        let picture = index.pictures[&id(4)]["coin"].character;
        ensure!(picture != glyph);
        let text = json!({"text":"Collected ","extra":[{"font":"demo:icons","text":glyph}]});
        engine.run_console_command(&format!("tellraw @a {text}")).await?;
        java.wait_for(|e| matches!(e, BotEvent::SystemMessage(t) if t.contains("Collected") && t.contains(glyph)),WAIT).await?;
        bed.wait_until(|s| s.chat.iter().any(|line| line.contains("Collected") && line.contains(picture) && !line.contains(glyph)), WAIT).await?;

        let huds = engine.install_huds(HudContent {
            registry: Arc::new(pack.manifest.hud_registry(&pack.registry)?),
            release: Some(release), direct_pack: false,
        })?;
        let (menus, _events) = engine.install_menus();
        let menu = MenuView {
            title: json!({"text":"Prizes"}), rows:1, list:false,
            slots:vec![MenuStack {
                index:0, item:"minecraft:paper".into(), model:Some(allocations.item_models[&id(0)].to_string()),
                count:1, name:text, lines:Vec::new(), action:Some(1),
            }]
        };
        for viewer in [PlayerId(java.uuid()),PlayerId(player)] {
            let scope = huds.open_scope(viewer,HudScope::Server)?;
            huds.apply(HudCommand::Create {
                handle: HudHandle { viewer,scope,id:HudHandleId::generate() },
                view: HudView {release, hud:id(5),locale:"en".into(),values:Default::default()},
            })?;
        }
        java.wait_for(|e| matches!(e, BotEvent::Hud(HudPacket::Title(t)) if t.contains("Bonus") && t.contains(glyph)),WAIT).await?;
        bed.wait_until(|s| s.titles.title.contains("Bonus") && s.titles.title.contains(picture),WAIT).await?;
        menus.open(PlayerId(java.uuid()),&menu)?;
        menus.open(PlayerId(player),&menu)?;
        java.wait_for(|e| matches!(e,BotEvent::Window(WindowPacket::Content{window,slots,..}) if *window != 0 &&
            slots.first().and_then(Option::as_ref).and_then(|item|item.name.as_deref()).is_some_and(|t|t.contains(glyph))),WAIT).await?;
        let path = format!("textures/items/i{}",index.entries[&id(0)].number);
        bed.wait_until(|s| s.form.as_ref().is_some_and(|form| {
            let button = &form.content["buttons"][0];
            button["image"]["data"].as_str()==Some(path.as_str()) && button["text"].as_str().is_some_and(|s| s.contains(picture))
        }),WAIT).await?;
        Ok(())
    }).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_published_music_category_stops_without_stopping_the_same_effect() -> Result<()> {
    screen_visit(Distro::Lobby, async |engine, java, bed, player, pack, release| {
        let index = &pack.bedrock.as_ref().context("missing companion")?.index;
        let events = &index.sound_channels[&index.entries[&id(6)].name];
        let (music, effect) = (&events["music"], &events["blocks"]);
        ensure!(music != effect);
        let sounds = engine.install_sounds(SoundContent {
            registry: Arc::new(release_sound_registry(&pack.registry)?.context("missing sounds")?),
            release:Some(release), direct_pack:false, template:None, seed:7, clock:SoundClock::Manual,
        })?;
        let both = [PlayerId(java.uuid()),PlayerId(player)];
        sounds.play(&both, &SoundRequest::new(id(6),SoundChannel::Blocks))?;
        let track = sounds.play(&both, &SoundRequest::new(id(6),SoundChannel::Music))?;
        for slider in ["blocks","music"] {
            java.wait_for(|e| matches!(e,BotEvent::Heard(SoundPacket::Play{name,channel,..}) if name=="demo:tune" && channel==slider),WAIT).await?;
        }
        bed.wait_until(|s| [music,effect].iter().all(|name| s.sounds.iter().any(|sound| sound.name == **name)), WAIT).await?;
        sounds.stop(track)?;
        java.wait_for(|e| matches!(e, BotEvent::Heard(SoundPacket::Stop{name:Some(name),channel:Some(channel)}) if name=="demo:tune" && channel=="music"), WAIT).await?;
        bed.wait_until(|s| s.stopped_sounds.iter().flatten().any(|name| name==music), WAIT).await?;
        ensure!(!bed.state().stopped_sounds.iter().flatten().any(|name| name==effect));
        Ok(())
    }).await
}
