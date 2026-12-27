//! NPCs, holograms and dialogues in front of protocol bots.

use atoll_kraken::builtin::Hologram;
use atoll_pumpkin::MAX_FIGURES;
use atoll_types::TemplateId;
use atoll_wire::{
    figures::{DialogScreen, FigurePacket},
    player::PlayerPacket,
};

use super::*;
use crate::menus::cast::Cast;

/// What a bot sees of the cast: entity IDs by text, and the skin of an NPC.
#[derive(Default)]
struct Scene {
    entities: BTreeMap<String, i32>,
    skins: BTreeMap<i32, Option<String>>,
    /// Click entity of the one clickable hologram.
    click: Option<i32>,
}

impl Scene {
    async fn read(bot: &mut Bot, texts: usize) -> Result<Self> {
        let mut scene = Self::default();
        while scene.entities.len() < texts || scene.click.is_none() {
            let event = bot
                .wait_for(
                    |e| matches!(e, BotEvent::Figure(_) | BotEvent::Interaction(_)),
                    WAIT,
                )
                .await?;
            match event {
                BotEvent::Interaction(atoll_testkit::InteractionChange::Spawned(id, _)) => {
                    scene.click = Some(id);
                }
                BotEvent::Figure(FigurePacket::Data { entity, data }) => {
                    if let Some(skin) = data.skin {
                        scene.skins.insert(entity, skin);
                    }
                    if let Some(text) = data.name.or(data.text) {
                        scene.entities.insert(text, entity);
                    }
                }
                _ => {}
            }
        }
        Ok(scene)
    }

    fn entity(&self, text: &str) -> Result<i32> {
        let seen: Vec<_> = self.entities.keys().collect();
        let entity = self.entities.get(text).copied();
        entity.with_context(|| format!("{text:?} not among {seen:?}"))
    }
}

async fn dialogue(bot: &mut Bot) -> Result<DialogScreen> {
    let event = bot
        .wait_for(
            |e| matches!(e, BotEvent::Figure(FigurePacket::Dialog(_))),
            WAIT,
        )
        .await?;
    let BotEvent::Figure(FigurePacket::Dialog(screen)) = event else {
        unreachable!()
    };
    Ok(screen)
}

/// The next answer to a click: a line of chat or the title of a window.
async fn answer(bot: &mut Bot) -> Result<String> {
    let event = bot
        .wait_for(
            |e| {
                matches!(e, BotEvent::SystemMessage(text) if [NOT_ALLOWED, UNAVAILABLE].contains(&text.as_str()))
                    || matches!(e, BotEvent::Window(WindowPacket::Open { .. }))
            },
            WAIT,
        )
        .await?;
    match event {
        BotEvent::SystemMessage(text) => Ok(text),
        BotEvent::Window(WindowPacket::Open { title, .. }) => Ok(title),
        _ => unreachable!(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn figures_speak_the_viewers_language_and_clicks_pass_the_menu_checks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = engine(dir.path()).await?;
    let probe = Bot::connect(engine.local_addr(), BotOptions::named("Probe")).await?;
    let [x, y, z] = probe.position();
    probe.disconnect().await?;
    online(&engine, 0).await;

    let ids: [ContentId; 5] = std::array::from_fn(|_| ContentId::generate());
    let [shop, guide, clerk, board, item] = ids;
    let template = TemplateId::generate();
    let text = |en: &str, de: &str| json!({"translations": {"en": en, "de": de}, "packaged": en});
    let locales = json!({"network_default": "en", "required": ["en", "de"], "fallbacks": {}});
    let place = |position: [f64; 3]| json!([{"place": {"kind": "template", "template": template}, "position": position}]);
    let menus = BTreeMap::from([(
        shop,
        menu(
            json!([{"title": {"translations": {}, "packaged": "Shop"}, "rows": 1, "slots": [
            {"index": 0, "item": item, "label": {"translations": {}, "packaged": "Gold"}}]}]),
        )?,
    )]);
    let open = json!({"kind": "open_menu", "menu": shop});
    let npcs = BTreeMap::from([
        (
            guide,
            serde_json::from_value(json!({
                "locales": locales, "name": text("Guide", "Führer"),
                "skin": {"path": "demo:guide.png", "hash": "a".repeat(64)},
                "placements": place([x, y, z + 2.]),
                "dialogue": [
                    {"id": "welcome", "text": text("Welcome, <player>!", "Willkommen, <player>!"),
                        "choices": [
                            {"label": text("Games", "Spiele"), "action": open},
                            {"label": text("Help", "Hilfe"), "next": "help"}]},
                    {"id": "help", "text": text("Step on the plate.", "Tritt auf die Platte.")}]
            }))?,
        ),
        (
            clerk,
            serde_json::from_value(json!({
                "locales": locales, "name": text("Clerk", "Beamter"), "dialogue": [],
                "placements": place([x, y, z - 2.]),
                "on_click": {"kind": "run_operation", "operation": "system.info", "parameters": {}}
            }))?,
        ),
    ]);
    let holograms = BTreeMap::from([(
        board,
        serde_json::from_value(json!({
            "locales": locales, "lines": [text("Hello <player>", "Hallo <player>"), text("Click", "Klick")],
            "placements": place([x + 2., y + 1.4, z]), "on_click": open
        }))?,
    )]);
    let (cast, events) = Cast::of(&engine, template, npcs, holograms)?;
    let mut state = state(only(menus));
    state.cast = cast;
    let commands = start(&engine, state, None, Some(events), None);
    let (_, shared) = commands.runtime.as_ref().context("no menu runtime")?;

    let german = BotOptions {
        locale: "de_de".into(),
        ..BotOptions::named("Denied")
    };
    let mut viewer = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
    let mut denied = Bot::connect(engine.local_addr(), german).await?;
    engine.set_player_permission(denied.uuid(), OPERATION_PERMISSION, false);
    for bot in [&mut viewer, &mut denied] {
        bot.move_to(x, y, z).await?;
        bot.look(0., 0.).await?;
    }

    // Everyone reads their own language, and the skin comes from the pack.
    let seen = Scene::read(&mut viewer, 3).await?;
    let other = Scene::read(&mut denied, 3).await?;
    seen.entity("Hello Viewer\nClick")?;
    other.entity("Hallo Denied\nKlick")?;
    let (guide_id, clerk_id) = (seen.entity("Guide")?, seen.entity("Clerk")?);
    assert_eq!(other.entity("Führer")?, guide_id);
    let skin = format!("atoll:npc/{}", "a".repeat(64));
    assert_eq!(seen.skins.get(&guide_id), Some(&Some(skin)));
    assert_eq!(seen.skins.get(&clerk_id), Some(&None));

    // One branch of the dialogue leads on, the other opens the menu.
    viewer.interact(guide_id).await?;
    let screen = dialogue(&mut viewer).await?;
    assert_eq!(
        (screen.title.as_str(), screen.text.as_str()),
        ("Guide", "Welcome, Viewer!")
    );
    let labels: Vec<_> = screen.buttons.iter().map(|(label, _)| label).collect();
    assert_eq!(labels, ["Games", "Help"]);
    viewer.answer_dialog(&screen.buttons[1].1).await?;
    let help = dialogue(&mut viewer).await?;
    assert_eq!(
        (help.text.as_str(), help.buttons.len()),
        ("Step on the plate.", 0)
    );
    denied.interact(guide_id).await?;
    let screen = dialogue(&mut denied).await?;
    assert_eq!(screen.text, "Willkommen, Denied!");
    denied.answer_dialog(&screen.buttons[0].1).await?;
    assert_eq!(answer(&mut denied).await?, "Shop");

    // An answer counts once.
    let refused = || lock(shared).cast.stats().refused;
    let before = refused();
    denied.answer_dialog(&screen.buttons[0].1).await?;
    timeout(WAIT, async {
        while refused() != before + 1 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;

    // The permission is read at the click. Without a control plane an
    // allowed operation is unavailable.
    for (bot, expected) in [(&mut denied, NOT_ALLOWED), (&mut viewer, UNAVAILABLE)] {
        bot.look(180., 0.).await?;
        bot.interact(clerk_id).await?;
        assert_eq!(answer(bot).await?, expected);
    }

    // A click on a figure that is gone does nothing. The answer to the click
    // after it comes first.
    lock(shared).cast.withdraw(clerk);
    viewer
        .wait_for(
            |e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&clerk_id)),
            WAIT,
        )
        .await?;
    viewer.interact(clerk_id).await?;
    viewer.look(-90., 0.).await?;
    let click = seen.click.context("no click entity")?;
    viewer.interact(click).await?;
    assert_eq!(answer(&mut viewer).await?, "Shop");

    viewer.disconnect().await?;
    denied.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

/// A release must never keep a server from starting, also one that was
/// published before validation knew every limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn figures_that_cannot_be_shown_are_left_out_and_the_rest_appears() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = engine(dir.path()).await?;
    let probe = Bot::connect(engine.local_addr(), BotOptions::named("Probe")).await?;
    let [x, y, z] = probe.position();
    probe.disconnect().await?;
    online(&engine, 0).await;

    let template = TemplateId::generate();
    let board = |text: &str, view_range: u16, place: Json, places: usize| -> Result<Hologram> {
        Ok(serde_json::from_value(json!({
            "locales": {"network_default": "en", "required": [], "fallbacks": {}},
            "lines": [{"translations": {}, "packaged": text}], "view_range": view_range,
            "placements": vec![json!({"place": place, "position": [x, y, z + 2.]}); places]
        }))?)
    };
    let here = json!({"kind": "template", "template": template});
    let elsewhere = json!({"kind": "template", "template": TemplateId::generate()});
    let map = json!({"kind": "map", "map": "duel"});
    // Entries are placed in the order of their IDs.
    let mut ids: [ContentId; 6] = std::array::from_fn(|_| ContentId::generate());
    ids.sort();
    let [unreadable, heavy, invalid, other, valid, many] = ids;
    // More than 4 KiB for a client, without any width.
    let hidden = format!("{}x", "<hover:x></hover>".repeat(481));
    let holograms = BTreeMap::from([
        (unreadable, board("Hello <nobody>", 32, here.clone(), 1)?),
        (heavy, board(&hidden, 32, here.clone(), 1)?),
        (invalid, board("Too far", 1000, here.clone(), 1)?),
        // Would fill the server if it counted here.
        (other, board("Elsewhere", 32, elsewhere, MAX_FIGURES)?),
        (valid, board("Welcome", 32, here, 1)?),
        (many, board("Match", 32, map, MAX_FIGURES + 1)?),
    ]);
    let (cast, events) = Cast::of(&engine, template, BTreeMap::new(), holograms)?;
    assert_eq!(cast.places(valid), 1);
    assert_eq!(cast.places(many), MAX_FIGURES - 1);
    for left_out in [unreadable, heavy, invalid, other] {
        assert_eq!(cast.places(left_out), 0);
    }
    let mut state = state(Content::default());
    state.cast = cast;
    let _commands = start(&engine, state, None, Some(events), None);

    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
    bot.wait_for(
        |e| matches!(e, BotEvent::Figure(FigurePacket::Data { data, .. }) if data.text.as_deref() == Some("Welcome")),
        WAIT,
    )
    .await?;
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

/// Where a bot joins, on an engine without any other content.
async fn start_point(engine: &RunningEngine) -> Result<[f64; 3]> {
    let probe = Bot::connect(engine.local_addr(), BotOptions::named("Probe")).await?;
    let at = probe.position();
    probe.disconnect().await?;
    online(engine, 0).await;
    Ok(at)
}

/// An NPC with two dialogue nodes at some places of a template.
fn guide(
    name: &str,
    view_range: u16,
    template: TemplateId,
    places: &[[f64; 3]],
) -> Result<atoll_kraken::builtin::Npc> {
    let text = |text: &str| json!({"translations": {}, "packaged": text});
    let placements: Vec<_> = places
        .iter()
        .map(|at| json!({"place": {"kind": "template", "template": template}, "position": at}))
        .collect();
    Ok(serde_json::from_value(json!({
        "locales": {"network_default": "en", "required": [], "fallbacks": {}},
        "name": text(name), "view_range": view_range, "placements": placements,
        "dialogue": [
            {"id": "welcome", "text": text("Welcome!"),
                "choices": [{"label": text("Help"), "next": "help"}]},
            {"id": "help", "text": text("Step on the plate.")}]
    }))?)
}

/// The next figures this bot sees, with their positions.
async fn spawned(bot: &mut Bot, count: usize) -> Result<Vec<(i32, [f64; 3])>> {
    let mut figures = Vec::new();
    let mut named = 0;
    // The server knows a viewer before it sends the name.
    while named < count {
        let event = bot
            .wait_for(|e| matches!(e, BotEvent::Figure(_)), WAIT)
            .await?;
        match event {
            BotEvent::Figure(FigurePacket::Spawned {
                entity, position, ..
            }) => figures.push((entity, position)),
            BotEvent::Figure(FigurePacket::Data { data, .. }) if data.name.is_some() => named += 1,
            _ => {}
        }
    }
    Ok(figures)
}

fn at(figures: &[(i32, [f64; 3])], z: f64) -> Result<i32> {
    let found = figures.iter().find(|(_, at)| (at[2] - z).abs() < 0.01);
    Ok(found.context("no figure there")?.0)
}

/// Wait until the engine refused this many clicks and replies in all.
async fn refused(state: &Mutex<State>, count: u64) -> Result<()> {
    timeout(WAIT, async {
        while lock(state).cast.stats().refused < count {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(lock(state).cast.stats().refused, count);
    Ok(())
}

async fn gone(bot: &mut Bot, entity: i32) -> Result<()> {
    bot.wait_for(
        |e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&entity)),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_captions_keep_figure_ids_and_close_the_previous_dialogue() -> Result<()> {
    async fn pair(bot: &mut Bot, name: &str, text: &str) -> Result<(i32, i32)> {
        let (mut npc, mut sign) = (None, None);
        loop {
            let event = bot
                .wait_for(
                    |e| {
                        matches!(e, BotEvent::Figure(FigurePacket::Data { data, .. })
                    if data.name.as_deref() == Some(name) || data.text.as_deref() == Some(text))
                    },
                    WAIT,
                )
                .await?;
            if let BotEvent::Figure(FigurePacket::Data { entity, data }) = event {
                if data.name.as_deref() == Some(name) {
                    npc = Some(entity);
                } else {
                    sign = Some(entity);
                }
            }
            if let (Some(npc), Some(sign)) = (npc, sign) {
                return Ok((npc, sign));
            }
        }
    }

    let dir = tempfile::tempdir()?;
    let engine = engine(dir.path()).await?;
    let [x, y, z] = start_point(&engine).await?;
    let template = TemplateId::generate();
    let (npc, sign) = (ContentId::generate(), ContentId::generate());
    let (old, next) = (ReleaseId::generate(), ReleaseId::generate());
    let speaker = |name| guide(name, 32, template, &[[x, y, z + 2.]]);
    let board = |text: &str| -> Result<Hologram> {
        Ok(serde_json::from_value(json!({
            "locales": {"network_default": "en", "required": [], "fallbacks": {}},
            "lines": [{"translations": {}, "packaged": text}],
            "placements": [{"place": {"kind": "template", "template": template},
                "position": [x + 2., y, z]}]
        }))?)
    };
    let (cast, events) = Cast::pinned(
        &engine,
        template,
        Some(old),
        BTreeMap::from([(npc, speaker("Guide")?)]),
        BTreeMap::from([(sign, board("Station")?)]),
    )?;
    let snapshot = |release| {
        State::new(
            Content::default(),
            None,
            None,
            Some(release),
            Network::default(),
        )
    };
    let mut initial = snapshot(old);
    initial.cast = cast;
    let commands = start(&engine, initial, None, Some(events), None);
    let (_, shared) = commands.runtime.as_ref().context("no menus")?;
    let mut viewer = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
    let mut visitor = Bot::connect(engine.local_addr(), BotOptions::named("Visitor")).await?;
    for bot in [&mut viewer, &mut visitor] {
        bot.move_to(x, y, z).await?;
        bot.look(0., 0.).await?;
    }
    let ids = pair(&mut viewer, "Guide", "Station").await?;
    assert_eq!(pair(&mut visitor, "Guide", "Station").await?, ids);
    viewer.interact(ids.0).await?;
    let old_screen = dialogue(&mut viewer).await?;
    assert_eq!(old_screen.title, "Guide");

    let mut speaker = speaker("Conductor")?;
    speaker.dialogue[0].text.packaged = "Tickets please!".into();
    assert!(Cast::prepare([(npc, &speaker)], [(sign, &board("<nobody>")?)]).is_err());
    let mut moved = board("Platform")?;
    moved.placements[0].position[0] += 1.;
    let different = Cast::prepare([(npc, &speaker)], [(sign, &moved)])?;
    assert!(!lock(shared).cast.same_places(&different));
    let mut edited = snapshot(next);
    edited.cast = Cast::prepare([(npc, &speaker)], [(sign, &board("Platform")?)])?;
    let mut pending = Prepared(edited);
    timeout(WAIT, async {
        loop {
            let target = commands.clone();
            let receipt = engine.commands().try_enqueue_content(move |_| {
                let result = target.switch(old, &mut pending, || {});
                (pending, result)
            })?;
            let (_, (previous, applied)) = receipt.wait().await?;
            if applied? {
                return Ok::<(), anyhow::Error>(());
            }
            pending = previous;
        }
    })
    .await??;
    viewer
        .wait_for(
            |e| matches!(e, BotEvent::Figure(FigurePacket::DialogClosed)),
            WAIT,
        )
        .await?;
    assert_eq!(pair(&mut viewer, "Conductor", "Platform").await?, ids);
    assert_eq!(pair(&mut visitor, "Conductor", "Platform").await?, ids);
    viewer.answer_dialog(&old_screen.buttons[0].1).await?;
    refused(shared, 1).await?;
    visitor.interact(ids.0).await?;
    let current = dialogue(&mut visitor).await?;
    assert_eq!(current.title, "Conductor");
    assert_eq!(current.text, "Tickets please!");
    viewer.disconnect().await?;
    visitor.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dialogue_goes_on_when_the_same_npc_elsewhere_leaves_the_view() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = engine(dir.path()).await?;
    let [x, y, z] = start_point(&engine).await?;
    let template = TemplateId::generate();
    let npc = guide("Guide", 8, template, &[[x, y, z + 2.], [x, y, z - 6.]])?;
    let npcs = BTreeMap::from([(ContentId::generate(), npc)]);
    let (cast, events) = Cast::of(&engine, template, npcs, BTreeMap::new())?;
    let mut state = state(Content::default());
    state.cast = cast;
    let _commands = start(&engine, state, None, Some(events), None);

    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
    bot.move_to(x, y, z).await?;
    bot.look(0., 0.).await?;
    let figures = spawned(&mut bot, 2).await?;
    bot.interact(at(&figures, z + 2.)?).await?;
    let screen = dialogue(&mut bot).await?;
    bot.move_to(x + 3., y, z + 2.).await?;
    gone(&mut bot, at(&figures, z - 6.)?).await?;
    bot.answer_dialog(&screen.buttons[0].1).await?;
    assert_eq!(dialogue(&mut bot).await?.text, "Step on the plate.");
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_dead_cannot_reply_and_spectators_can_neither_click_nor_reply() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = engine(dir.path()).await?;
    let [x, y, z] = start_point(&engine).await?;
    let template = TemplateId::generate();
    let npc = guide("Guide", 32, template, &[[x, y, z + 2.]])?;
    let npcs = BTreeMap::from([(ContentId::generate(), npc)]);
    let (cast, events) = Cast::of(&engine, template, npcs, BTreeMap::new())?;
    let mut state = state(Content::default());
    state.cast = cast;
    let commands = start(&engine, state, None, Some(events), None);
    let (_, shared) = commands.runtime.as_ref().context("no menu runtime")?;

    let options = BotOptions {
        auto_respawn: false,
        ..BotOptions::named("Viewer")
    };
    let mut bot = Bot::connect(engine.local_addr(), options).await?;
    bot.move_to(x, y, z).await?;
    bot.look(0., 0.).await?;
    let npc = at(&spawned(&mut bot, 1).await?, z + 2.)?;
    bot.interact(npc).await?;
    let screen = dialogue(&mut bot).await?;

    engine
        .run_console_command("gamemode spectator Viewer")
        .await?;
    bot.answer_dialog(&screen.buttons[0].1).await?;
    refused(shared, 1).await?;
    bot.interact(npc).await?;
    refused(shared, 2).await?;
    // The refusal does not use the screen up.
    engine
        .run_console_command("gamemode survival Viewer")
        .await?;
    bot.answer_dialog(&screen.buttons[0].1).await?;
    assert_eq!(dialogue(&mut bot).await?.text, "Step on the plate.");

    // Clicks of a few ticks count as one, so the first may be too early.
    let screen = loop {
        bot.interact(npc).await?;
        if let Ok(screen) = timeout(Duration::from_secs(1), dialogue(&mut bot)).await {
            break screen?;
        }
    };
    engine.run_console_command("kill Viewer").await?;
    bot.wait_for(
        |e| matches!(e, BotEvent::Player(PlayerPacket::Health { health, .. }) if *health <= 0.),
        WAIT,
    )
    .await?;
    bot.answer_dialog(&screen.buttons[0].1).await?;
    refused(shared, 3).await?;
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_figure_in_reach_and_the_own_open_dialogue_take_a_click() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = engine(dir.path()).await?;
    let [x, y, z] = start_point(&engine).await?;
    let template = TemplateId::generate();
    let npcs = BTreeMap::from([
        (
            ContentId::generate(),
            guide("Near", 5, template, &[[x, y, z + 2.]])?,
        ),
        (
            ContentId::generate(),
            guide("Far", 32, template, &[[x, y, z + 8.]])?,
        ),
    ]);
    let (cast, events) = Cast::of(&engine, template, npcs, BTreeMap::new())?;
    let mut state = state(Content::default());
    state.cast = cast;
    let commands = start(&engine, state, None, Some(events), None);
    let (_, shared) = commands.runtime.as_ref().context("no menu runtime")?;

    let mut viewer = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
    let mut other = Bot::connect(engine.local_addr(), BotOptions::named("Other")).await?;
    for bot in [&mut viewer, &mut other] {
        bot.move_to(x, y, z).await?;
        bot.look(0., 0.).await?;
    }
    let figures = spawned(&mut viewer, 2).await?;
    let (near, far) = (at(&figures, z + 2.)?, at(&figures, z + 8.)?);

    // Seen and looked at, but too far away.
    viewer.interact(far).await?;
    refused(shared, 1).await?;
    // Not shown any more.
    other.move_to(x - 6., y, z).await?;
    gone(&mut other, near).await?;
    other.interact(near).await?;
    refused(shared, 2).await?;

    viewer.interact(near).await?;
    let screen = dialogue(&mut viewer).await?;
    let reply = &screen.buttons[0].1;
    // The screen of somebody else, and replies the screen does not have.
    other.answer_dialog(reply).await?;
    refused(shared, 3).await?;
    let (token, _) = reply.rsplit_once('/').context("no reply number")?;
    for (number, count) in [("1", 4), ("99", 5), ("-1", 6)] {
        viewer.answer_dialog(&format!("{token}/{number}")).await?;
        refused(shared, count).await?;
    }
    viewer.answer_dialog(reply).await?;
    assert_eq!(dialogue(&mut viewer).await?.text, "Step on the plate.");

    viewer.disconnect().await?;
    other.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn destination_sign_follows_the_route_and_never_treats_stale_counts_as_zero() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = engine(&dir.path().join("engine")).await?;
    let [x, y, z] = start_point(&engine).await?;
    let template = TemplateId::generate();
    let network = ContentId::generate();
    let group = atoll_types::GroupId::generate();
    let sign: Hologram = serde_json::from_value(json!({
        "locales": {"network_default":"en","required":[]},
        "lines": [{"translations":{}, "packaged":"Inside: <destination_online:int>"}],
        "destination": {"network":network,"route":"game",
            "empty":{"translations":{},"packaged":"No players yet"}},
        "placements":[{"place":{"kind":"template","template":template},"position":[x,y,z+2.]}]
    }))?;
    let boards = BTreeMap::from([(ContentId::generate(), sign)]);
    let (cast, events) = Cast::of(&engine, template, BTreeMap::new(), boards)?;
    let link = (atoll_types::InstanceId::generate(), 1);
    let mut state = state(Content::default());
    state.content.settings.insert(
        network,
        serde_json::from_value(json!({"routes":{"game":group}}))?,
    );
    state.network = Network::open(dir.path(), link)?;
    state.cast = cast;
    super::answer(dir.path(), Timestamp::now(), link, 5, &[])?;
    let path = dir.path().join(atoll_control::LIVE_FILE);
    let mut file: atoll_control::LiveFile = serde_json::from_slice(&std::fs::read(&path)?)?;
    let _commands = start(&engine, state, None, Some(events), None);
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
    let mut sign_id = None;
    for (count, stale, expected) in [
        (0, false, "No players yet"),
        (2, false, "Inside: 2"),
        (0, true, "Inside: –"),
    ] {
        file.at = Timestamp::now()
            .checked_sub(Duration::from_secs(if stale { 60 } else { 0 }))
            .context("time")?;
        file.values.destination_online.insert(group, count);
        let next = dir.path().join("next");
        std::fs::write(&next, serde_json::to_vec(&file)?)?;
        std::fs::rename(next, &path)?;
        let event = bot.wait_for(
            |e| matches!(e, BotEvent::Figure(FigurePacket::Data { data, .. }) if data.text.as_deref() == Some(expected)),
            WAIT,
        ).await.with_context(|| format!("waiting for sign {expected}"))?;
        let BotEvent::Figure(FigurePacket::Data { entity, .. }) = event else {
            unreachable!()
        };
        assert_eq!(*sign_id.get_or_insert(entity), entity);
    }
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
