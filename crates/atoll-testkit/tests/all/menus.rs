//! Server-owned inventory menus in a running engine, observed and clicked
//! through real Java packets.

use std::{error::Error, path::PathBuf, time::Duration};

use atoll_pumpkin::{
    Engine, EngineConfig, MenuEvent, MenuEventKind, MenuStack, MenuView, RunningEngine, WorldKind,
};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_types::PlayerId;
use atoll_wire::menus::{ClickMode, WindowPacket, WindowStack};
use serde_json::json;
use tokio::{
    sync::mpsc::UnboundedReceiver,
    time::{Instant, sleep, timeout},
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const WAIT: Duration = Duration::from_secs(20);
const BUY: u32 = 1;
const NEXT: u32 = 2;

/// A one-row shop page as a host would render it from Kraken data.
fn page(title: &str, ware: &str, price: i64) -> MenuView {
    MenuView {
        title: json!({"text": title}),
        rows: 1,
        list: false,
        slots: vec![
            MenuStack {
                index: 0,
                item: "minecraft:gold_ingot".into(),
                model: None,
                count: 1,
                name: json!({"text": format!("{ware} {price}")}),
                lines: Vec::new(),
                action: Some(BUY),
            },
            MenuStack {
                index: 4,
                item: "minecraft:paper".into(),
                model: None,
                count: 1,
                name: json!({"text": "Info"}),
                lines: Vec::new(),
                action: None,
            },
            MenuStack {
                index: 8,
                item: "minecraft:arrow".into(),
                model: None,
                count: 1,
                name: json!({"text": "Next"}),
                lines: Vec::new(),
                action: Some(NEXT),
            },
        ],
    }
}

struct Window {
    id: i32,
    state: i32,
    slots: Vec<Option<WindowStack>>,
    carried: Option<WindowStack>,
}

/// Wait until a window with this title opens, then return its contents.
async fn opened(bot: &mut Bot, title: &str) -> Result<Window> {
    let event = bot
        .wait_for(
            |e| matches!(e, BotEvent::Window(WindowPacket::Open { title: t, .. }) if t == title),
            WAIT,
        )
        .await?;
    let BotEvent::Window(WindowPacket::Open { window, .. }) = event else {
        unreachable!()
    };
    contents(bot, window).await
}

/// The next full contents of this window. The server also sends the player's
/// own inventory (window 0), after a join even while a menu is open.
async fn contents(bot: &mut Bot, id: i32) -> Result<Window> {
    let mut latest = bot
        .wait_for(
            |e| matches!(e, BotEvent::Window(WindowPacket::Content { window, .. }) if *window == id),
            WAIT,
        )
        .await?;
    // Take the newest contents once the server has settled.
    sleep(Duration::from_millis(150)).await;
    while let Ok(event) = bot.events().try_recv() {
        if matches!(event, BotEvent::Window(WindowPacket::Content { window, .. }) if window == id) {
            latest = event;
        }
    }
    match latest {
        BotEvent::Window(WindowPacket::Content {
            window,
            state,
            slots,
            carried,
        }) => Ok(Window {
            id: window,
            state,
            slots,
            carried,
        }),
        _ => unreachable!(),
    }
}

fn name(window: &Window, slot: usize) -> Option<&str> {
    window.slots.get(slot)?.as_ref()?.name.as_deref()
}

/// Nothing left its slot: the menu row is intact, the player's own 36 slots
/// are empty and the cursor holds nothing.
fn intact(window: &Window, ware: &str) {
    assert_eq!(window.slots.len(), 9 + 36);
    assert_eq!(name(window, 0), Some(ware));
    assert_eq!(name(window, 4), Some("Info"));
    assert_eq!(name(window, 8), Some("Next"));
    assert!(window.slots[9..].iter().all(Option::is_none));
    assert!(window.carried.is_none());
}

async fn event(events: &mut UnboundedReceiver<MenuEvent>) -> Result<MenuEvent> {
    Ok(timeout(WAIT, events.recv())
        .await?
        .ok_or("menu events closed")?)
}

async fn engine(data_dir: PathBuf, max_players: u32) -> Result<RunningEngine> {
    let config = EngineConfig {
        data_dir,
        port: 0,
        online_mode: false,
        view_distance: 2,
        simulation_distance: 2,
        world: WorldKind::Flat,
        max_players,
        ..Default::default()
    };
    Ok(Engine::start(config).await?)
}

async fn online(engine: &RunningEngine, count: usize) {
    let started = Instant::now();
    while engine.online_players().len() != count && started.elapsed() < WAIT {
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(engine.online_players().len(), count);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_close_packet_leaves_the_next_menu_usable() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = engine(dir.path().to_owned(), 20).await?;
    let (menus, mut events) = engine.install_menus();
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Shopper")).await?;
    let viewer = PlayerId(bot.uuid());
    online(&engine, 1).await;
    menus.open(viewer, &page("One", "Gold", 5))?;
    let first = opened(&mut bot, "One").await?;
    menus.update(viewer, &page("Two", "Gold", 5))?;
    let second = opened(&mut bot, "Two").await?;

    // The client closed the first window before it saw the second one.
    bot.close_window(first.id).await?;
    bot.click_window(second.id, second.state, 0, 0, ClickMode::Pickup)
        .await?;
    let clicked = event(&mut events).await?;
    assert_eq!(
        (clicked.revision, clicked.kind),
        (2, MenuEventKind::Action(BUY))
    );
    // Its own close still ends it.
    bot.close_window(second.id).await?;
    assert_eq!(event(&mut events).await?.kind, MenuEventKind::Closed);
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn menu_clicks_run_only_current_actions_and_never_move_stacks() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = engine(dir.path().to_owned(), 20).await?;
    let (menus, mut events) = engine.install_menus();
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Shopper")).await?;
    let viewer = PlayerId(bot.uuid());
    online(&engine, 1).await;

    assert_eq!(menus.open(viewer, &page("Shop 1/2", "Gold", 5))?, 1);
    let first = opened(&mut bot, "Shop 1/2").await?;
    intact(&first, "Gold 5");

    // An allowed click runs its action exactly once, at revision 1.
    bot.click_window(first.id, first.state, 0, 0, ClickMode::Pickup)
        .await?;
    let clicked = event(&mut events).await?;
    assert_eq!(
        (clicked.player, clicked.revision, clicked.kind),
        (viewer, 1, MenuEventKind::Action(BUY))
    );
    let after = contents(&mut bot, first.id).await?;
    intact(&after, "Gold 5");

    // An updated bound entry is visible in place under a new revision.
    assert_eq!(menus.update(viewer, &page("Shop 1/2", "Gold", 7))?, 2);
    let updated = contents(&mut bot, after.id).await?;
    intact(&updated, "Gold 7");

    // A click against the previous contents is stale: refused, no action.
    bot.click_window(after.id, after.state, 0, 0, ClickMode::Pickup)
        .await?;
    assert_eq!(event(&mut events).await?.kind, MenuEventKind::Refused);
    let mut current = contents(&mut bot, updated.id).await?;
    intact(&current, "Gold 7");

    // Drags, shift-clicks, hotbar swaps, throws, right clicks and clicks on
    // decoration or the player's own slots never run an action or move a stack.
    let refused: [(i16, i8, ClickMode); 9] = [
        (-999, 0, ClickMode::QuickCraft),
        (0, 1, ClickMode::QuickCraft),
        (-999, 2, ClickMode::QuickCraft),
        (0, 0, ClickMode::QuickMove),
        (0, 0, ClickMode::Swap),
        (0, 0, ClickMode::Throw),
        (0, 1, ClickMode::Pickup),
        (4, 0, ClickMode::Pickup),
        (20, 0, ClickMode::Pickup),
    ];
    for (slot, button, mode) in refused {
        bot.click_window(current.id, current.state, slot, button, mode)
            .await?;
        let seen = event(&mut events).await?;
        assert_eq!(
            seen.kind,
            MenuEventKind::Refused,
            "{slot} {button} {mode:?}"
        );
        current = contents(&mut bot, current.id).await?;
        intact(&current, "Gold 7");
    }

    // A page switch (and a locale switch, which changes the title) reopens
    // the window with the other page's contents.
    bot.click_window(current.id, current.state, 8, 0, ClickMode::Pickup)
        .await?;
    assert_eq!(event(&mut events).await?.kind, MenuEventKind::Action(NEXT));
    assert_eq!(menus.update(viewer, &page("Laden 2/2", "Silber", 3))?, 3);
    let second = opened(&mut bot, "Laden 2/2").await?;
    intact(&second, "Silber 3");
    assert_ne!(second.id, current.id);
    // The old window's state is stale after the switch.
    bot.click_window(second.id, current.state, 0, 0, ClickMode::Pickup)
        .await?;
    assert_eq!(event(&mut events).await?.kind, MenuEventKind::Refused);
    let latest = contents(&mut bot, second.id).await?;
    bot.click_window(latest.id, latest.state, 0, 0, ClickMode::Pickup)
        .await?;
    let bought = event(&mut events).await?;
    assert_eq!(
        (bought.revision, bought.kind),
        (3, MenuEventKind::Action(BUY))
    );

    // Every click produced exactly one event.
    sleep(Duration::from_millis(300)).await;
    assert!(events.try_recv().is_err());
    menus.close(viewer)?;
    assert_eq!(event(&mut events).await?.kind, MenuEventKind::Closed);
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_clicking_player_does_not_hold_up_another() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = engine(dir.path().to_owned(), 20).await?;
    let (menus, mut events) = engine.install_menus();
    let mut busy = Bot::connect(engine.local_addr(), BotOptions::named("Busy")).await?;
    let mut calm = Bot::connect(engine.local_addr(), BotOptions::named("Calm")).await?;
    let players = [PlayerId(busy.uuid()), PlayerId(calm.uuid())];
    online(&engine, 2).await;
    for player in players {
        menus.open(player, &page("Shop", "Gold", 5))?;
    }
    let spam = opened(&mut busy, "Shop").await?;
    let shop = opened(&mut calm, "Shop").await?;

    // Each accepted click raises the state by one, so a client can send the
    // next click without waiting for the answer.
    let started = Instant::now();
    for i in 0..500 {
        busy.click_window(spam.id, spam.state + i, 0, 0, ClickMode::Pickup)
            .await?;
        if i == 250 {
            calm.click_window(shop.id, shop.state, 8, 0, ClickMode::Pickup)
                .await?;
        }
        sleep(Duration::from_millis(2)).await;
    }
    // The other player's click counts while the busy one is over the limit.
    let mut seen = Vec::new();
    while !seen.iter().any(|e: &MenuEvent| e.player == players[1]) {
        seen.push(event(&mut events).await?);
    }
    // Let the server finish the last clicks.
    sleep(Duration::from_millis(500)).await;
    let limit = 11 + started.elapsed().as_millis() / 100;
    while let Ok(event) = events.try_recv() {
        seen.push(event);
    }
    let of = |player| seen.iter().filter(move |e| e.player == player);
    let kinds: Vec<_> = of(players[1]).map(|e| e.kind).collect();
    assert_eq!(kinds, [MenuEventKind::Action(NEXT)]);
    let count = of(players[0]).count() as u128;
    assert!((10..=limit).contains(&count), "{count} of at most {limit}");
    assert!(of(players[0]).any(|e| e.kind == MenuEventKind::Action(BUY)));
    busy.disconnect().await?;
    calm.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

/// An engine in which this offline player is an operator.
async fn operated(data_dir: PathBuf, name: &str) -> Result<RunningEngine> {
    let digest = md5::compute(format!("OfflinePlayer:{name}")).0;
    let id = uuid::Builder::from_md5_bytes(digest).into_uuid();
    std::fs::create_dir_all(data_dir.join("data"))?;
    std::fs::write(
        data_dir.join("data/ops.json"),
        json!([{"uuid": id, "name": name, "level": 4}]).to_string(),
    )?;
    engine(data_dir, 20).await
}

async fn command(bot: &mut Bot, text: &str, answer: &str) -> Result {
    bot.command(text).await?;
    bot.wait_for(
        |e| matches!(e, BotEvent::SystemMessage(text) if text.contains(answer)),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_renamed_stack_can_leave_a_chest_and_change_again_on_the_cursor() -> Result {
    use super::items::{id, registry};
    let dir = tempfile::tempdir()?;
    let engine = operated(dir.path().to_owned(), "Keeper").await?;
    engine.install_items(registry(&[5], false)?, "en").await?;
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Keeper")).await?;
    online(&engine, 1).await;
    bot.wait_for(|e| matches!(e, BotEvent::ChunkBatchFinished), WAIT)
        .await?;
    command(&mut bot, "setblock ~2 ~ ~ chest", "Changed the block at").await?;
    let [x, y, z] = bot.position().map(|v| v.floor() as i32);
    bot.use_item_on([x + 2, y, z], 1).await?;
    let BotEvent::Window(WindowPacket::Open { window, .. }) = bot
        .wait_for(
            |e| matches!(e, BotEvent::Window(WindowPacket::Open { .. })),
            WAIT,
        )
        .await?
    else {
        unreachable!()
    };
    let chest = contents(&mut bot, window).await?;
    let old = engine.give_item(bot.uuid(), id(5)?, 2).await?.stack;
    bot.click_window(window, chest.state + 9, 0, 0, ClickMode::Swap)
        .await?;
    let stored = contents(&mut bot, window).await?;
    assert!(stored.slots[0].is_some());
    assert!(engine.inventory(bot.uuid())?.is_empty());
    engine.install_items(registry(&[5], true)?, "en").await?;
    let renamed = engine.describe_item(id(5)?, 2)?;
    assert_ne!(old, renamed);
    bot.click_window(window, stored.state + 9, 0, 0, ClickMode::Pickup)
        .await?;
    let taken = contents(&mut bot, window).await?;
    assert!(taken.slots[0].is_none());
    let carried = taken.carried.unwrap();
    assert_eq!(carried.name.as_deref(), Some("Glyph"));
    assert_eq!(carried.count, 2);
    engine.install_items(registry(&[5], false)?, "en").await?;
    bot.click_window(window, taken.state + 9, 54, 0, ClickMode::Pickup)
        .await?;
    let placed = contents(&mut bot, window).await?;
    assert!(placed.carried.is_none());
    assert_eq!(engine.inventory(bot.uuid())?.get(&0), Some(&old));
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_menu_leaves_a_chest_open() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = operated(dir.path().to_owned(), "Shopper").await?;
    let (menus, mut events) = engine.install_menus();
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Shopper")).await?;
    let viewer = PlayerId(bot.uuid());
    online(&engine, 1).await;
    bot.wait_for(|e| matches!(e, BotEvent::ChunkBatchFinished), WAIT)
        .await?;
    command(&mut bot, "setblock ~2 ~ ~ chest", "Changed the block at").await?;

    menus.open(viewer, &page("Shop", "Gold", 5))?;
    let shop = opened(&mut bot, "Shop").await?;
    assert_eq!(menus.viewer_count(), 1);
    bot.close_window(shop.id).await?;
    assert_eq!(event(&mut events).await?.kind, MenuEventKind::Closed);
    assert_eq!(menus.viewer_count(), 0);

    let [x, y, z] = bot.position().map(|v| v.floor() as i32);
    bot.use_item_on([x + 2, y, z], 1).await?;
    let opened = bot
        .wait_for(
            |e| matches!(e, BotEvent::Window(WindowPacket::Open { .. })),
            WAIT,
        )
        .await?;
    let BotEvent::Window(WindowPacket::Open { window, .. }) = opened else {
        unreachable!()
    };
    let chest = contents(&mut bot, window).await?;
    menus.close(viewer)?;
    // The server answers an outdated click only in the player's open window.
    bot.click_window(chest.id, chest.state + 9, 0, 0, ClickMode::Pickup)
        .await?;
    assert_eq!(contents(&mut bot, chest.id).await?.slots.len(), 27 + 36);

    bot.close_window(chest.id).await?;
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_kept_for_viewers_who_closed_or_left() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = engine(dir.path().to_owned(), 100).await?;
    let (menus, _events) = engine.install_menus();
    let mut bots = Vec::new();
    for i in 0..100 {
        let name = format!("Visitor{i}");
        bots.push(Bot::connect(engine.local_addr(), BotOptions::named(&name)).await?);
    }
    online(&engine, 100).await;
    for bot in &bots {
        menus.open(PlayerId(bot.uuid()), &page("Shop", "Gold", 5))?;
    }
    assert_eq!(menus.viewer_count(), 100);
    // Half of them close the window first, the others leave with it open.
    // The first window of a player always has ID 1.
    for bot in bots.iter().step_by(2) {
        bot.close_window(1).await?;
    }
    let started = Instant::now();
    while menus.viewer_count() != 50 && started.elapsed() < WAIT {
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(menus.viewer_count(), 50);
    for bot in bots {
        bot.disconnect().await?;
    }
    online(&engine, 0).await;
    let started = Instant::now();
    while menus.viewer_count() != 0 && started.elapsed() < WAIT {
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(menus.viewer_count(), 0);
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_menu_never_takes_the_players_own_items() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = operated(dir.path().to_owned(), "Shopper").await?;
    let (menus, mut events) = engine.install_menus();
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Shopper")).await?;
    let viewer = PlayerId(bot.uuid());
    online(&engine, 1).await;
    // Diamonds in the first hotbar slot, stone in the rest and beyond it.
    command(&mut bot, "give Shopper diamond 5", "Gave 5").await?;
    command(&mut bot, "give Shopper stone 640", "Gave 640").await?;
    let before = engine.inventory(viewer.0)?;
    assert_eq!(before.len(), 11);

    menus.open(viewer, &page("Shop", "Gold", 5))?;
    let mut window = opened(&mut bot, "Shop").await?;
    // The menu row is 0 to 8, the main inventory 9 to 35, the hotbar 36 to 44.
    let clicks: [(i16, i8, ClickMode); 22] = [
        (36, 0, ClickMode::Pickup),
        (0, 1, ClickMode::Pickup),
        (36, 1, ClickMode::Pickup),
        (-999, 0, ClickMode::Pickup),
        (36, 0, ClickMode::QuickMove),
        (9, 0, ClickMode::QuickMove),
        (0, 0, ClickMode::QuickMove),
        (0, 0, ClickMode::Swap),
        (1, 0, ClickMode::Swap),
        (37, 0, ClickMode::Swap),
        (0, 40, ClickMode::Swap),
        (36, 40, ClickMode::Swap),
        (36, 0, ClickMode::Throw),
        (36, 1, ClickMode::Throw),
        (0, 1, ClickMode::Throw),
        (36, 2, ClickMode::Clone),
        (36, 0, ClickMode::PickupAll),
        (0, 0, ClickMode::PickupAll),
        (-999, 0, ClickMode::QuickCraft),
        (36, 1, ClickMode::QuickCraft),
        (1, 1, ClickMode::QuickCraft),
        (-999, 2, ClickMode::QuickCraft),
    ];
    for (slot, button, mode) in clicks {
        bot.click_window(window.id, window.state, slot, button, mode)
            .await?;
        let seen = event(&mut events).await?;
        assert_eq!(
            seen.kind,
            MenuEventKind::Refused,
            "{slot} {button} {mode:?}"
        );
        window = contents(&mut bot, window.id).await?;
        assert!(window.carried.is_none(), "{slot} {button} {mode:?}");
        assert_eq!(name(&window, 0), Some("Gold 5"));
        assert_eq!(window.slots.iter().flatten().count(), 3 + 11);
        assert_eq!(
            engine.inventory(viewer.0)?,
            before,
            "{slot} {button} {mode:?}"
        );
    }
    bot.close_window(window.id).await?;
    assert_eq!(event(&mut events).await?.kind, MenuEventKind::Closed);
    assert_eq!(engine.inventory(viewer.0)?, before);
    assert!(engine.item_entities().is_empty());
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_click_sent_during_a_refresh_counts_once() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = engine(dir.path().to_owned(), 20).await?;
    let (menus, mut events) = engine.install_menus();
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Shopper")).await?;
    let viewer = PlayerId(bot.uuid());
    online(&engine, 1).await;
    menus.open(viewer, &page("Shop", "Gold", 5))?;
    let seen = opened(&mut bot, "Shop").await?;

    // Both clicks were made against the contents before the refreshes.
    menus.refresh(viewer, &page("Shop", "Gold", 6))?;
    menus.refresh(viewer, &page("Shop", "Gold", 7))?;
    for expected in [MenuEventKind::Action(BUY), MenuEventKind::Refused] {
        bot.click_window(seen.id, seen.state, 0, 0, ClickMode::Pickup)
            .await?;
        let clicked = event(&mut events).await?;
        assert_eq!((clicked.revision, clicked.kind), (3, expected));
    }

    // Other actions on the slots make earlier clicks invalid.
    let latest = contents(&mut bot, seen.id).await?;
    let mut other = page("Shop", "Gold", 7);
    other.slots[0].action = Some(NEXT);
    menus.refresh(viewer, &other)?;
    bot.click_window(latest.id, latest.state, 0, 0, ClickMode::Pickup)
        .await?;
    assert_eq!(event(&mut events).await?.kind, MenuEventKind::Refused);
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spectators_click_in_menus_and_nowhere_else() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = operated(dir.path().to_owned(), "Shopper").await?;
    let (menus, mut events) = engine.install_menus();
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Shopper")).await?;
    let viewer = PlayerId(bot.uuid());
    online(&engine, 1).await;
    command(&mut bot, "give Shopper diamond 5", "Gave 5").await?;
    let before = engine.inventory(viewer.0)?;
    command(&mut bot, "gamemode spectator", "game mode").await?;
    assert!(menus.viewer(viewer)?.spectator);

    menus.open(viewer, &page("Shop", "Gold", 5))?;
    let shop = opened(&mut bot, "Shop").await?;
    bot.click_window(shop.id, shop.state, 0, 0, ClickMode::Pickup)
        .await?;
    assert_eq!(event(&mut events).await?.kind, MenuEventKind::Action(BUY));
    let shop = contents(&mut bot, shop.id).await?;
    bot.click_window(shop.id, shop.state, 36, 0, ClickMode::Throw)
        .await?;
    assert_eq!(event(&mut events).await?.kind, MenuEventKind::Refused);
    bot.close_window(shop.id).await?;
    assert_eq!(event(&mut events).await?.kind, MenuEventKind::Closed);

    // The player's own inventory only answers with its contents.
    while bot.events().try_recv().is_ok() {}
    bot.click_window(0, 0, 36, 0, ClickMode::Throw).await?;
    contents(&mut bot, 0).await?;
    assert_eq!(engine.inventory(viewer.0)?, before);
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
