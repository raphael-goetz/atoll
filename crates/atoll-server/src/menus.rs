//! Kraken `atoll.menu` entries of the pinned release as engine windows, the
//! reserved `menu.open` and `menu.close` console lines (`atoll:menu `), the
//! viewer's values in bound text, paging controls and the click actions.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

use anyhow::{Context, Result, ensure};
use atoll_content::{
    ContentId, HudRegistry, ItemRegistry, SPACE_FONT,
    rich_text::{Value, Values, normalize_locale},
    space_advances,
};
use atoll_kraken::{
    builtin::{Action, Menu, RenderedPage},
    client::View,
};
use atoll_ops::{
    actors::REGISTRY_ARTIFACT,
    menu_live::{Command, PREFIX},
};
use atoll_pack::compiler::{release_hud_registry, release_registries};
use atoll_pumpkin::{
    MenuError, MenuEvent, MenuEventKind, MenuStack, MenuView, MenuViewer, Menus, OPEN_PERMISSION,
    RunningEngine,
    items::{ItemActionKind, ItemEvent, ItemListener},
};
use atoll_types::{PlayerId, ReleaseId, Timestamp};
use serde_json::{Value as Json, json};
use tokio::sync::mpsc;
use tracing::{info, warn};

/// Paging action IDs, above every slot index.
const PREVIOUS: u32 = 100;
const NEXT: u32 = 101;

/// Menus of the pinned release.
#[derive(Default)]
struct Content {
    menus: BTreeMap<ContentId, Menu>,
}

/// Turns the allowed use of an item into a request to open its menu. The
/// request leaves the engine's network task before anything is rendered.
struct ItemUse {
    menus: BTreeMap<ContentId, ContentId>,
    requests: mpsc::UnboundedSender<(PlayerId, ContentId)>,
}

impl ItemListener for ItemUse {
    fn on_item(&self, event: &ItemEvent) {
        if event.action == ItemActionKind::Use
            && event.refused.is_none()
            && let Some(menu) = self.menus.get(&event.item)
        {
            let _ = self.requests.send((PlayerId(event.player), *menu));
        }
    }
}

struct Open {
    menu: ContentId,
    page: usize,
    locale: String,
    revision: u64,
}

struct State {
    content: Content,
    items: Option<ItemRegistry>,
    huds: Option<HudRegistry>,
    open: BTreeMap<PlayerId, Open>,
}

/// Menu runtime of one managed generation.
#[derive(Default)]
pub(crate) struct Commands {
    runtime: Option<(Menus, Arc<Mutex<State>>)>,
}

/// A signed cursor movement in the shared space font.
fn shift(mut pixels: f32) -> Json {
    let mut table: Vec<(char, f32)> = space_advances().into_iter().collect();
    table.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
    let mut text = String::new();
    for (ch, advance) in table {
        while pixels != 0.0 && advance.signum() == pixels.signum() && advance.abs() <= pixels.abs()
        {
            text.push(ch);
            pixels -= advance;
        }
    }
    json!({"font": SPACE_FONT, "text": text})
}

/// Turn a rendered page into an engine window. Each clickable slot reports
/// its own index as the action ID. The background bitmap is drawn from the
/// title's origin, eight pixels left of the label like the vanilla chest
/// title, then the cursor returns for the localized title.
fn window(
    page: &RenderedPage,
    items: Option<&ItemRegistry>,
    huds: Option<&HudRegistry>,
    locale: &str,
) -> MenuView {
    let mut title = vec![];
    if let Some(background) = &page.background
        && let Some(font) = huds.and_then(|h| h.font(background.font))
        && let Some(glyph) = font.glyphs.get(&background.glyph)
    {
        title.push(shift(-8.0));
        title
            .push(json!({"font": font.key, "text": glyph.character.to_string(), "color": "white"}));
        title.push(shift(8.0 - glyph.advance as f32));
    }
    title.push(page.title.component.clone());
    let slots = page
        .slots
        .iter()
        .map(|slot| {
            let stack = items.and_then(|r| r.stack(slot.item, 1, locale).ok());
            MenuStack {
                index: slot.index,
                item: stack
                    .as_ref()
                    .map_or_else(|| "minecraft:paper".to_owned(), |s| s.material.to_string()),
                model: stack.as_ref().map(|s| s.item_model.to_string()),
                count: 1,
                name: slot.label.component.clone(),
                action: slot.action.is_some().then_some(u32::from(slot.index)),
            }
        })
        .collect();
    MenuView {
        title: json!({"text": "", "extra": title}),
        rows: page.rows,
        slots,
    }
}

/// The viewer bindings this server can supply. Network-wide counts, the rank
/// and the queue position are not known here, so text using them is refused.
fn bindings(viewer: MenuViewer, now: Timestamp) -> Values {
    let online = i64::try_from(viewer.server_online).unwrap_or(i64::MAX);
    [
        ("player", Value::Text(viewer.name)),
        ("spectator", Value::Bool(viewer.spectator)),
        ("server_online", Value::Int(online)),
        (
            "time",
            Value::Text(now.into_jiff().strftime("%H:%M").to_string()),
        ),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into()
}

/// Add arrows to the neighbouring pages in the last row: previous at the
/// left, next at the right, each in the free slot closest to its corner. A
/// last row without room gets one more row below it. Returns false if all
/// six rows are full and an arrow is missing.
fn add_paging(view: &mut MenuView, page: usize, pages: usize) -> bool {
    let arrows = [
        page.checked_sub(1)
            .map(|to| (PREVIOUS, "book.page_button.previous", to)),
        (page + 1 < pages).then_some((NEXT, "book.page_button.next", page + 1)),
    ];
    let needed = arrows.iter().flatten().count();
    let free = |view: &MenuView| -> Vec<u8> {
        let end = view.rows * 9;
        (end.saturating_sub(9)..end)
            .filter(|i| view.slots.iter().all(|slot| slot.index != *i))
            .collect()
    };
    let mut slots = free(view);
    if slots.len() < needed && view.rows < 6 {
        view.rows += 1;
        slots = free(view);
    }
    let mut complete = true;
    for (action, key, to) in arrows.into_iter().flatten() {
        let index = if action == PREVIOUS {
            (!slots.is_empty()).then(|| slots.remove(0))
        } else {
            slots.pop()
        };
        let Some(index) = index else {
            complete = false;
            continue;
        };
        view.slots.push(MenuStack {
            index,
            item: "minecraft:arrow".into(),
            model: None,
            count: 1,
            // The client translates its own key, in its own language.
            name: json!({"text": "", "extra": [
                {"translate": key}, {"text": format!(" ({}/{pages})", to + 1)}
            ]}),
            action: Some(action),
        });
    }
    complete
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    fn new(content: Content, items: Option<ItemRegistry>, huds: Option<HudRegistry>) -> Self {
        Self {
            content,
            items,
            huds,
            open: BTreeMap::new(),
        }
    }

    fn menu(&self, id: ContentId) -> Result<&Menu> {
        self.content
            .menus
            .get(&id)
            .context("menu not in the active release")
    }

    /// Open the first page for a player who used an item.
    fn open_with_item(&mut self, menus: &Menus, player: PlayerId, menu: ContentId) -> Result<()> {
        ensure!(
            menus.allows(player, OPEN_PERMISSION),
            "player may not open menus"
        );
        let locale = menus.viewer(player)?.locale;
        self.show(
            menus,
            player,
            menu,
            0,
            locale.unwrap_or_else(|| "en".into()),
        )
    }

    /// Render a page with the viewer's current values.
    fn render(
        &self,
        menus: &Menus,
        player: PlayerId,
        menu: ContentId,
        page: usize,
        locale: &str,
    ) -> Result<MenuView> {
        let menu = self.menu(menu)?;
        let values = bindings(menus.viewer(player)?, Timestamp::now());
        let rendered = menu.render_page(page, locale, &values).map_err(|p| {
            anyhow::anyhow!("menu page cannot be rendered: {}: {}", p.path, p.message)
        })?;
        let mut view = window(&rendered, self.items.as_ref(), self.huds.as_ref(), locale);
        if !add_paging(&mut view, page, menu.pages.len()) {
            warn!(page, "menu page has no free slot for its paging controls");
        }
        Ok(view)
    }

    /// Switch the window a viewer clicked in to another page or menu. A
    /// viewer who closed it in the meantime does not get it back.
    fn turn(
        &mut self,
        menus: &Menus,
        player: PlayerId,
        menu: ContentId,
        page: usize,
    ) -> Result<()> {
        let locale = &self.open.get(&player).context("no menu open")?.locale;
        let view = self.render(menus, player, menu, page, locale)?;
        let revision = match menus.update(player, &view) {
            Err(MenuError::NotOpen) => return Ok(()),
            result => result?,
        };
        if let Some(open) = self.open.get_mut(&player) {
            open.menu = menu;
            open.page = page;
            open.revision = revision;
        }
        Ok(())
    }

    fn show(
        &mut self,
        menus: &Menus,
        player: PlayerId,
        menu: ContentId,
        page: usize,
        locale: String,
    ) -> Result<()> {
        let view = self.render(menus, player, menu, page, &locale)?;
        let revision = match self.open.get(&player) {
            Some(_) => menus
                .update(player, &view)
                .or_else(|_| menus.open(player, &view))?,
            None => menus.open(player, &view)?,
        };
        self.open.insert(
            player,
            Open {
                menu,
                page,
                locale,
                revision,
            },
        );
        Ok(())
    }

    // Each event refers to the revision it was made against. Anything for
    // an older view is ignored; the engine already refused stale clicks.
    fn event(&mut self, menus: &Menus, event: MenuEvent) -> Result<()> {
        let Some(open) = self.open.get(&event.player) else {
            return Ok(());
        };
        if open.revision != event.revision {
            return Ok(());
        }
        match event.kind {
            MenuEventKind::Closed => {
                self.open.remove(&event.player);
            }
            MenuEventKind::Refused => {}
            MenuEventKind::Action(PREVIOUS) => {
                let (menu, page) = (open.menu, open.page);
                let page = page.checked_sub(1).context("no previous page")?;
                self.turn(menus, event.player, menu, page)?;
            }
            MenuEventKind::Action(NEXT) => {
                let (menu, page) = (open.menu, open.page + 1);
                self.turn(menus, event.player, menu, page)?;
            }
            MenuEventKind::Action(index) => {
                let action = self
                    .menu(open.menu)?
                    .pages
                    .get(open.page)
                    .and_then(|page| page.slots.iter().find(|s| u32::from(s.index) == index))
                    .and_then(|slot| slot.action.clone())
                    .context("action not bound at this revision")?;
                match action {
                    Action::OpenMenu { menu } => {
                        ensure!(
                            menus.allows(event.player, OPEN_PERMISSION),
                            "player may not open menus"
                        );
                        self.turn(menus, event.player, menu, 0)?;
                    }
                    other => {
                        // Operation, game event, kit and reward dispatch are
                        // not wired to the menu runtime yet.
                        info!(action = ?std::mem::discriminant(&other), "menu action not dispatched");
                    }
                }
            }
        }
        Ok(())
    }
}

/// Start the menu runtime for the pinned release. Item icons and window
/// backgrounds come from the release's registry artifact.
pub(crate) fn install(
    engine: &RunningEngine,
    active: Option<&(View, ReleaseId)>,
) -> Result<Commands> {
    let Some((view, _)) = active else {
        return Ok(Commands::default());
    };
    let registry = view.artifact(REGISTRY_ARTIFACT);
    let items = registry
        .map(release_registries)
        .transpose()
        .map_err(|d| anyhow::anyhow!("{}", d.message))?
        .map(|(_, items, _)| items);
    let huds = registry
        .map(release_hud_registry)
        .transpose()
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let content = Content {
        menus: view
            .iter::<Menu>()
            .map(|(id, menu)| (id, menu.clone()))
            .collect(),
    };
    Ok(start(engine, content, items, huds))
}

fn start(
    engine: &RunningEngine,
    content: Content,
    items: Option<ItemRegistry>,
    huds: Option<HudRegistry>,
) -> Commands {
    let (menus, mut events) = engine.install_menus();
    let (requests, mut uses) = mpsc::unbounded_channel();
    // The map is ordered, so the oldest of two menus with the same item wins.
    let mut by_item = BTreeMap::new();
    for (id, menu) in &content.menus {
        for item in &menu.opened_by {
            if let Some(first) = by_item.insert(*item, *id) {
                warn!(%item, menu = %first, ignored = %id, "item already opens another menu");
                by_item.insert(*item, first);
            }
        }
    }
    engine.subscribe_items(Arc::new(ItemUse {
        menus: by_item,
        requests,
    }));
    let state = Arc::new(Mutex::new(State::new(content, items, huds)));
    let (pump, shared) = (menus.clone(), Arc::clone(&state));
    tokio::spawn(async move {
        loop {
            // Clicks go first, so they meet the view they were made against.
            let result = tokio::select! {
                biased;
                event = events.recv() => {
                    let Some(event) = event else { return };
                    lock(&shared).event(&pump, event).context("menu action")
                }
                Some((player, menu)) = uses.recv() => {
                    lock(&shared).open_with_item(&pump, player, menu).context("menu item")
                }
            };
            if let Err(error) = result {
                warn!(error = format!("{error:#}"), "menu request rejected");
            }
        }
    });
    Commands {
        runtime: Some((menus, state)),
    }
}

impl Commands {
    /// Only lines outside the reserved prefix return false. A malformed
    /// reserved line never reaches the game command dispatcher.
    pub(crate) fn handle(
        &mut self,
        line: &str,
        locale: impl Fn(PlayerId) -> Option<String>,
    ) -> Result<bool> {
        let Some(payload) = line.strip_prefix(PREFIX) else {
            ensure!(line != PREFIX.trim_end(), "missing menu command");
            return Ok(false);
        };
        let command = serde_json::from_str::<Command>(payload).context("invalid menu command")?;
        let (menus, state) = self.runtime.as_ref().context("no content release")?;
        let mut state = lock(state);
        match command {
            Command::Open {
                player,
                menu,
                page,
                locale: requested,
            } => {
                let locale = requested
                    .or_else(|| locale(player))
                    .and_then(|l| normalize_locale(&l))
                    .unwrap_or_else(|| "en".into());
                state.show(menus, player, menu, usize::from(page), locale)?;
            }
            Command::Close { player } => {
                state.open.remove(&player);
                menus.close(player)?;
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_pumpkin::{Engine, EngineConfig, WorldKind};
    use atoll_testkit::{Bot, BotEvent, BotOptions};
    use atoll_wire::menus::{ClickMode, WindowPacket, WindowStack};
    use tokio::time::{Instant, sleep, timeout};

    use super::*;

    const WAIT: Duration = Duration::from_secs(20);

    struct Window {
        id: i32,
        state: i32,
        slots: Vec<Option<WindowStack>>,
    }

    impl Window {
        fn name(&self, slot: usize) -> Option<&str> {
            self.slots.get(slot)?.as_ref()?.name.as_deref()
        }
    }

    async fn contents(bot: &mut Bot) -> Result<Window> {
        let event = bot
            .wait_for(
                |e| matches!(e, BotEvent::Window(WindowPacket::Content { slots, .. }) if slots.len() > 36),
                WAIT,
            )
            .await?;
        match event {
            BotEvent::Window(WindowPacket::Content {
                window,
                state,
                slots,
                ..
            }) => Ok(Window {
                id: window,
                state,
                slots,
            }),
            _ => unreachable!(),
        }
    }

    /// Click a slot until contents with this text in slot 0 arrive. The
    /// answer to a refused click carries the state for the next attempt.
    async fn click_to(bot: &mut Bot, mut window: Window, slot: i16, text: &str) -> Result<Window> {
        loop {
            bot.click_window(window.id, window.state, slot, 0, ClickMode::Pickup)
                .await?;
            window = contents(bot).await?;
            if window.name(0) == Some(text) {
                return Ok(window);
            }
        }
    }

    /// The first contents after a menu window opened.
    async fn menu_contents(bot: &mut Bot) -> Result<Window> {
        bot.wait_for(
            |e| matches!(e, BotEvent::Window(WindowPacket::Open { .. })),
            WAIT,
        )
        .await?;
        contents(bot).await
    }

    /// Reports whether each item use was allowed.
    struct Uses(mpsc::UnboundedSender<bool>);

    impl ItemListener for Uses {
        fn on_item(&self, event: &ItemEvent) {
            if event.action == ItemActionKind::Use {
                let _ = self.0.send(event.refused.is_none());
            }
        }
    }

    async fn next_window(bot: &mut Bot) -> Result<i32> {
        let event = bot
            .wait_for(
                |e| matches!(e, BotEvent::Window(WindowPacket::Open { .. })),
                WAIT,
            )
            .await?;
        let BotEvent::Window(WindowPacket::Open { window, title, .. }) = event else {
            unreachable!()
        };
        assert_eq!(title, "Shop");
        Ok(window)
    }

    async fn engine(dir: &std::path::Path) -> Result<RunningEngine> {
        Ok(Engine::start(EngineConfig {
            data_dir: dir.to_owned(),
            port: 0,
            online_mode: false,
            view_distance: 2,
            simulation_distance: 2,
            world: WorldKind::Flat,
            ..Default::default()
        })
        .await?)
    }

    fn menu(pages: Json) -> Result<Menu> {
        Ok(serde_json::from_value(json!({
            "locales": {"network_default": "en", "required": [], "fallbacks": {}},
            "pages": pages,
        }))?)
    }

    async fn online(engine: &RunningEngine, count: usize) {
        let started = Instant::now();
        while engine.online_players().len() != count && started.elapsed() < WAIT {
            sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(engine.online_players().len(), count);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pages_bind_the_viewer_and_turn_through_their_controls() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = engine(dir.path()).await?;
        let (shop, ranks, item) = (
            ContentId::generate(),
            ContentId::generate(),
            ContentId::generate(),
        );
        let text = |packaged: &str| json!({"translations": {}, "packaged": packaged});
        let menus = BTreeMap::from([
            (
                shop,
                menu(json!([
                    {"title": text("Shop of <player>"), "rows": 1, "slots": [
                        {"index": 0, "item": item, "label": text("<player>: <server_online:int> online")},
                        {"index": 8, "item": item, "label": text("Info")}]},
                    {"title": text("Page two"), "rows": 1, "slots": [
                        {"index": 4, "item": item, "label":
                            {"translations": {"de": "Silber"}, "packaged": "Silver"}}]}
                ]))?,
            ),
            (
                ranks,
                menu(json!([{"title": text("Rank <rank>"), "rows": 1, "slots": [
                    {"index": 0, "item": item, "label": text("Info")}]}]))?,
            ),
        ]);
        let mut commands = start(&engine, Content { menus }, None, None);
        let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
        let other = Bot::connect(engine.local_addr(), BotOptions::named("Other")).await?;
        online(&engine, 2).await;
        let player = PlayerId(bot.uuid());
        let open = |menu| -> Result<String> {
            let command = Command::Open {
                player,
                menu,
                page: 0,
                locale: Some("de".into()),
            };
            Ok(format!("{PREFIX}{}", serde_json::to_string(&command)?))
        };

        // A binding this server cannot supply names its field.
        let refused = commands.handle(&open(ranks)?, |_| None).unwrap_err();
        assert!(refused.to_string().contains("/pages/0/title"), "{refused}");

        assert!(commands.handle(&open(shop)?, |_| None)?);
        bot.wait_for(
            |e| matches!(e, BotEvent::Window(WindowPacket::Open { title, .. }) if title == "Shop of Viewer"),
            WAIT,
        )
        .await?;
        let first = contents(&mut bot).await?;
        assert_eq!(first.slots.len(), 9 + 36);
        assert_eq!(first.name(0), Some("Viewer: 2 online"));
        // The authored corner stays. The control takes the slot beside it.
        assert_eq!(first.name(8), Some("Info"));
        assert_eq!(first.name(7), Some("Next Page (2/2)"));

        let second = click_to(&mut bot, first, 7, "Previous Page (1/2)").await?;
        assert_eq!(second.name(4), Some("Silber"));
        assert_eq!(second.slots.iter().flatten().count(), 2);

        // Turning back renders the values of that moment.
        other.disconnect().await?;
        online(&engine, 1).await;
        let back = click_to(&mut bot, second, 0, "Viewer: 1 online").await?;
        assert_eq!(back.name(7), Some("Next Page (2/2)"));
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    // The runtime handles the close event of the first window only after the
    // second one opened.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_late_close_event_leaves_the_reopened_window_usable() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = engine(dir.path()).await?;
        let shop = ContentId::generate();
        let item = ContentId::generate();
        let page = |name: &str| {
            json!({"title": {"translations": {}, "packaged": name}, "rows": 1, "slots": [
                {"index": 0, "item": item, "label": {"translations": {}, "packaged": name}}]})
        };
        let menu = menu(json!([page("One"), page("Two")]))?;
        let content = Content {
            menus: BTreeMap::from([(shop, menu)]),
        };
        let mut state = State::new(content, None, None);
        let (menus, mut events) = engine.install_menus();
        let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
        online(&engine, 1).await;
        let player = PlayerId(bot.uuid());

        state.show(&menus, player, shop, 0, "en".into())?;
        let first = menu_contents(&mut bot).await?;
        bot.close_window(first.id).await?;
        let closed = timeout(WAIT, events.recv()).await?.context("events")?;
        assert_eq!(closed.kind, MenuEventKind::Closed);
        state.show(&menus, player, shop, 0, "en".into())?;
        state.event(&menus, closed)?;

        let mut window = menu_contents(&mut bot).await?;
        loop {
            bot.click_window(window.id, window.state, 8, 0, ClickMode::Pickup)
                .await?;
            let event = timeout(WAIT, events.recv()).await?.context("events")?;
            state.event(&menus, event)?;
            if matches!(event.kind, MenuEventKind::Action(_)) {
                break;
            }
            window = contents(&mut bot).await?;
        }
        assert_eq!(state.open.get(&player).map(|open| open.page), Some(1));
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn using_an_item_opens_its_menu_only_with_permission() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = engine(dir.path()).await?;
        let (compass, pass, shop) = (
            ContentId::generate(),
            ContentId::generate(),
            ContentId::generate(),
        );
        let hash = "a".repeat(64);
        let entry = |id: ContentId, key: &str, permission: Option<&str>| {
            json!({"id": id, "key": key, "schema_version": 1, "definition": {"kind": "item", "data": {
                "material": "minecraft:compass", "display_name": [{"text": "Menu"}],
                "model": {"path": "demo:models/menu.json", "hash": hash},
                "permission": permission
            }}})
        };
        let set = serde_json::from_value(json!({
            "assets": {"demo:models/menu.json": hash},
            "entries": [entry(compass, "demo:compass", None), entry(pass, "demo:pass", Some("demo:vip"))]
        }))?;
        let selectors = BTreeMap::from([
            (compass, "demo:compass".parse()?),
            (pass, "demo:pass".parse()?),
        ]);
        let registry = ItemRegistry::compile(&set, &selectors)
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        engine.install_items(Arc::new(registry), "en").await?;
        let mut menu = menu(json!([
            {"title": {"translations": {}, "packaged": "Shop"}, "rows": 1, "slots": [
                {"index": 0, "item": compass, "label": {"translations": {}, "packaged": "Gold"}}]}
        ]))?;
        menu.opened_by = vec![compass, pass];
        let menus = BTreeMap::from([(shop, menu)]);
        let _commands = start(&engine, Content { menus }, None, None);
        let (sender, mut used) = mpsc::unbounded_channel();
        engine.subscribe_items(Arc::new(Uses(sender)));
        let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
        let mut denied = Bot::connect(engine.local_addr(), BotOptions::named("Denied")).await?;
        online(&engine, 2).await;
        for item in [pass, compass] {
            engine.give_item(bot.uuid(), item, 1).await?;
        }
        engine.give_item(denied.uuid(), compass, 1).await?;

        // Without the item's node nothing opens. Window IDs count up from 1,
        // so the first allowed use shows that no window came before it.
        bot.use_item(0, 1).await?;
        assert_eq!(timeout(WAIT, used.recv()).await?, Some(false));
        bot.select_hotbar(1).await?;
        bot.use_item(0, 2).await?;
        assert_eq!(timeout(WAIT, used.recv()).await?, Some(true));
        assert_eq!(next_window(&mut bot).await?, 1);
        bot.close_window(1).await?;

        // With the node the same item opens the menu.
        engine.set_player_permission(bot.uuid(), "demo:vip", true);
        bot.select_hotbar(0).await?;
        bot.use_item(0, 3).await?;
        assert_eq!(timeout(WAIT, used.recv()).await?, Some(true));
        assert_eq!(next_window(&mut bot).await?, 2);
        bot.close_window(2).await?;

        // A player who may not open menus gets nothing from an allowed item.
        // Requests are handled in order: the other bot's window comes later.
        engine.set_player_permission(denied.uuid(), OPEN_PERMISSION, false);
        denied.use_item(0, 1).await?;
        assert_eq!(timeout(WAIT, used.recv()).await?, Some(true));
        bot.use_item(0, 4).await?;
        assert_eq!(next_window(&mut bot).await?, 3);
        engine.set_player_permission(denied.uuid(), OPEN_PERMISSION, true);
        denied.use_item(0, 2).await?;
        assert_eq!(next_window(&mut denied).await?, 1);
        denied.disconnect().await?;
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    #[test]
    fn paging_controls_never_cover_authored_slots() {
        let full = |rows: u8| MenuView {
            title: json!({"text": ""}),
            rows,
            slots: (0..rows * 9)
                .map(|index| MenuStack {
                    index,
                    item: "minecraft:paper".into(),
                    model: None,
                    count: 1,
                    name: json!({"text": ""}),
                    action: None,
                })
                .collect(),
        };
        let controls = |view: &MenuView| -> Vec<(u8, u32)> {
            view.slots
                .iter()
                .filter_map(|slot| Some((slot.index, slot.action?)))
                .collect()
        };
        // A full last row grows by one, except on the sixth.
        let mut view = full(2);
        assert!(add_paging(&mut view, 1, 3));
        assert_eq!(
            (view.rows, controls(&view)),
            (3, vec![(18, PREVIOUS), (26, NEXT)])
        );
        let mut view = full(6);
        assert!(!add_paging(&mut view, 1, 3));
        assert_eq!((view.rows, controls(&view)), (6, vec![]));
        // A single page gets no controls and no extra row.
        let mut view = full(1);
        assert!(add_paging(&mut view, 0, 1));
        assert_eq!((view.rows, controls(&view)), (1, vec![]));
    }

    #[test]
    fn bindings_match_the_declared_viewer_types() {
        let viewer = MenuViewer {
            name: "Viewer".into(),
            spectator: true,
            server_online: 3,
            locale: None,
        };
        let catalog = atoll_kraken::builtin::BindingCatalog::default();
        let types = catalog.types(atoll_kraken::builtin::Scope::Viewer);
        let values = bindings(viewer, "2026-12-22T09:05:59Z".parse().unwrap());
        for (name, value) in &values {
            assert_eq!(types.get(name), Some(&value.kind()), "{name}");
        }
        assert_eq!(values["time"], Value::Text("09:05".into()));
    }

    #[test]
    fn shifts_compose_exact_signed_movements() {
        let advances = space_advances();
        for pixels in [-8.0_f32, 8.0, -175.5, 3.0] {
            let text = shift(pixels)["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let total: f32 = text.chars().map(|c| advances[&c]).sum();
            assert_eq!(total, pixels);
        }
    }
}
