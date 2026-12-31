//! Kraken `atoll.menu` entries of the pinned release as engine windows, the
//! reserved `menu.open` and `menu.close` console lines (`atoll:menu `), the
//! viewer's values in bound text, paging controls and the click actions. A
//! menu can show the list of a part instead of pages of its own.
//! Actions outside the game go to the control plane, see [`crate::network`].

mod cast;
mod list;
mod player_list;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use atoll_content::{
    ContentId, HudRegistry, ItemRegistry, SPACE_FONT,
    rich_text::{Kind, Template, Value, Values, normalize_locale},
    space_advances,
};
use atoll_control::DIRECT_CLICK;
use atoll_kraken::{
    builtin::{
        Action, Furniture, Game, Kit, KitSlot, Menu, MenuPage, NetworkSettings, RenderedPage,
    },
    client::View,
};
use atoll_ops::{
    actors::REGISTRY_ARTIFACT,
    menu_live::{Command, PREFIX},
};
use atoll_pack::compiler::{release_hud_registry, release_registries};
use atoll_pumpkin::{
    EMIT_PERMISSION, FigureEvent, KIT_PERMISSION, MenuError, MenuEvent, MenuEventKind, MenuStack,
    MenuView, MenuViewer, Menus, OPEN_PERMISSION, OPERATION_PERMISSION, RunningEngine,
    TRANSFER_PERMISSION,
    furniture::FurnitureUse,
    items::{GivenStack, ItemActionKind, ItemError, ItemEvent, ItemGiver, ItemListener},
};
use atoll_types::{PlayerId, ReleaseId, Timestamp, players::SessionEpoch};
use serde::Serialize;
use serde_json::{Value as Json, json};
use tokio::sync::mpsc;
use tracing::warn;

use crate::{
    games::MatchGames,
    network::{Network, Purpose},
};
use cast::Cast;
pub(crate) use cast::Site;

/// Paging action IDs, above every slot index.
const PREVIOUS: u32 = 100;
const NEXT: u32 = 101;

/// Shortest time between two refreshes of an open page. All value changes in
/// between are shown by one update.
const REFRESH: Duration = Duration::from_secs(1);

/// How often the answer to a click is looked for.
const ANSWERS: Duration = Duration::from_millis(200);

/// Shortest time between two log lines about rejected requests of one player.
const REPORT: Duration = Duration::from_secs(10);

/// When a rejected request of each player was last logged, and how many were
/// left out since.
#[derive(Default)]
struct Rejections(HashMap<PlayerId, (Instant, u32)>);

impl Rejections {
    /// The number of requests left out before this one if it is to be logged.
    fn report(&mut self, player: PlayerId, now: Instant) -> Option<u32> {
        let recent = |last: Instant| now.saturating_duration_since(last) < REPORT;
        if let Some((last, skipped)) = self.0.get_mut(&player)
            && recent(*last)
        {
            *skipped = skipped.saturating_add(1);
            return None;
        }
        let skipped = self.0.remove(&player).map_or(0, |(_, skipped)| skipped);
        self.0.retain(|_, (last, _)| recent(*last));
        self.0.insert(player, (now, 0));
        Some(skipped)
    }
}

/// Menus of the pinned release.
#[derive(Default)]
struct Content {
    menus: BTreeMap<ContentId, Menu>,
    games: BTreeMap<ContentId, Game>,
    kits: BTreeMap<ContentId, Kit>,
    settings: BTreeMap<ContentId, NetworkSettings>,
    /// What a use of each placed kind does.
    furniture: BTreeMap<ContentId, Action>,
}

/// What an allowed click still has to do after the menu state is unlocked.
#[derive(Debug, PartialEq)]
enum Signal {
    /// Send an event to the player's game.
    Event {
        player: PlayerId,
        component: String,
        event: String,
    },
    /// Hand out a kit.
    Kit { player: PlayerId, kit: ContentId },
}

/// Where an action was clicked, as the control plane finds it in the release:
/// a slot of a menu page, a reply of an NPC's dialogue node, or the figure or
/// piece of furniture itself with [`atoll_control::DIRECT_CLICK`].
#[derive(Clone, Copy)]
struct Source {
    arrival: Option<SessionEpoch>,
    entry: ContentId,
    page: u8,
    slot: u8,
    /// The click came from an open menu window.
    window: bool,
}

/// Turns the allowed use of an item into a request to open its menu. The
/// request leaves the engine's network task before anything is rendered.
struct ItemUse {
    menus: Menus,
    bindings: Arc<Mutex<Bindings>>,
    requests: mpsc::Sender<(PlayerId, ContentId, Option<ReleaseId>)>,
}

#[derive(Default)]
struct Bindings {
    release: Option<ReleaseId>,
    by_item: BTreeMap<ContentId, ContentId>,
}

impl ItemListener for ItemUse {
    fn on_item(&self, event: &ItemEvent) {
        if event.action == ItemActionKind::Use
            && event.refused.is_none()
            && let Ok(bindings) = self.bindings.lock()
            && let Some(menu) = bindings.by_item.get(&event.item)
            && self.menus.admit(PlayerId(event.player))
        {
            let _ = self
                .requests
                .try_send((PlayerId(event.player), *menu, bindings.release));
        }
    }
}

struct Open {
    menu: ContentId,
    page: usize,
    locale: String,
    /// First revision that shows this page. Refreshes keep its actions, so a
    /// click made just before one still counts.
    since: u64,
    revision: u64,
    page_view: PageView,
}

/// What a viewer sees, and the values it was rendered with.
struct PageView {
    values: Values,
    /// The viewer has the release's pack, so models and glyphs are shown.
    pack: bool,
    view: MenuView,
}

/// The bindings a page shows in any locale. None if a text does not parse.
fn used(page: &MenuPage) -> Option<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for text in std::iter::once(&page.title).chain(page.slots.iter().map(|slot| &slot.label)) {
        for source in text.translations.values().chain([&text.packaged]) {
            let template = Template::parse(source).ok()?;
            names.extend(template.placeholders().map(|(name, _)| name.to_owned()));
        }
    }
    Some(names)
}

/// Whether a page with these bindings can look different with the new values.
fn affected(used: Option<&BTreeSet<String>>, old: &Values, new: &Values) -> bool {
    used.map_or(old != new, |names| {
        names.iter().any(|name| old.get(name) != new.get(name))
    })
}

struct State {
    content: Content,
    bindings: Arc<Mutex<Bindings>>,
    /// Bindings of each page, so a refresh renders only what can change.
    used: BTreeMap<(ContentId, usize), BTreeSet<String>>,
    items: Option<ItemRegistry>,
    huds: Option<HudRegistry>,
    release: Option<ReleaseId>,
    network: Network,
    /// When each player got a kit with a waiting time.
    given: HashMap<(PlayerId, ContentId), Instant>,
    open: BTreeMap<PlayerId, Open>,
    /// Lists of parts. A player has either one of these or a menu above.
    lists: BTreeMap<PlayerId, list::Shown>,
    cast: Cast,
    captions: player_list::Captions,
}

/// Menu runtime of one managed generation.
#[derive(Clone, Default)]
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
/// title, then the cursor returns for the localized title. A viewer without
/// the pack gets each icon's base material and no background, never the
/// client's placeholder for a missing model or glyph.
fn window(
    page: &RenderedPage,
    items: Option<&ItemRegistry>,
    huds: Option<&HudRegistry>,
    locale: &str,
    pack: bool,
) -> MenuView {
    let mut title = vec![];
    if pack
        && let Some(background) = &page.background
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
                // An item without a model shows as its base material.
                model: stack
                    .as_ref()
                    .filter(|_| pack)
                    .and_then(|s| s.item_model.as_ref())
                    .map(ToString::to_string),
                count: 1,
                name: slot.label.component.clone(),
                lines: Vec::new(),
                action: slot.action.is_some().then_some(u32::from(slot.index)),
            }
        })
        .collect();
    MenuView {
        title: json!({"text": "", "extra": title}),
        rows: page.rows,
        list: false,
        slots,
    }
}

/// Every viewer binding. Values from outside this server come from the
/// control plane. One that is missing or too old is unknown and shows as a
/// dash, so it never keeps a page from opening. No source of ranks exists.
fn bindings(viewer: MenuViewer, now: Timestamp, player: PlayerId, state: &State) -> Values {
    let online = i64::try_from(viewer.server_online).unwrap_or(i64::MAX);
    let live = state.network.current(now);
    let count = |n: Option<u32>| n.map_or(Value::Unknown(Kind::Int), |n| Value::Int(n.into()));
    let text =
        |s: Option<&String>| s.map_or(Value::Unknown(Kind::Text), |s| Value::Text(s.clone()));
    let maintenance = state.content.settings.values().any(|settings| {
        settings
            .maintenance
            .as_ref()
            .is_some_and(|m| m.starts_at <= now && now < m.ends_at)
    });
    [
        ("online", count(live.map(|l| l.online))),
        ("group_online", count(live.map(|l| l.group_online))),
        ("server", text(live.map(|l| &l.server))),
        ("group", text(live.map(|l| &l.group))),
        ("rank", Value::Unknown(Kind::Text)),
        (
            "queue_position",
            count(live.and_then(|l| l.queue.get(&player).copied())),
        ),
        ("maintenance", Value::Bool(maintenance)),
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

/// Name of a paging arrow in the menu's locale. The server has no copy of the
/// client's language files, so a language missing here uses the client's own
/// translation, in the language the player selected.
fn arrow_name(locale: &str, next: bool) -> Json {
    let mut tags = locale.split('-');
    let language = tags.next().unwrap_or_default();
    let traditional = tags.any(|tag| matches!(tag, "Hant" | "TW" | "HK" | "MO"));
    let (previous, following) = match language {
        "en" => ("Previous Page", "Next Page"),
        "cs" => ("Předchozí strana", "Další strana"),
        "da" => ("Forrige side", "Næste side"),
        "de" => ("Vorherige Seite", "Nächste Seite"),
        "es" => ("Página anterior", "Página siguiente"),
        "fr" => ("Page précédente", "Page suivante"),
        "it" => ("Pagina precedente", "Pagina successiva"),
        "ja" => ("前のページ", "次のページ"),
        "ko" => ("이전 페이지", "다음 페이지"),
        "nl" => ("Vorige pagina", "Volgende pagina"),
        "pl" => ("Poprzednia strona", "Następna strona"),
        "pt" => ("Página anterior", "Próxima página"),
        "ru" => ("Предыдущая страница", "Следующая страница"),
        "sv" => ("Föregående sida", "Nästa sida"),
        "tr" => ("Önceki sayfa", "Sonraki sayfa"),
        "uk" => ("Попередня сторінка", "Наступна сторінка"),
        "zh" if traditional => ("上一頁", "下一頁"),
        "zh" => ("上一页", "下一页"),
        _ if next => return json!({"translate": "book.page_button.next"}),
        _ => return json!({"translate": "book.page_button.previous"}),
    };
    json!({"text": if next { following } else { previous }})
}

/// Add arrows to the neighbouring pages in the last row: previous at the
/// left, next at the right, each in the free slot closest to its corner. A
/// last row without room gets one more row below it. Returns false if all
/// six rows are full and an arrow is missing.
fn add_paging(view: &mut MenuView, page: usize, pages: usize, locale: &str) -> bool {
    let arrows = [
        page.checked_sub(1).map(|to| (PREVIOUS, to)),
        (page + 1 < pages).then_some((NEXT, page + 1)),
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
    for (action, to) in arrows.into_iter().flatten() {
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
            name: json!({"text": "", "extra": [
                arrow_name(locale, action == NEXT), {"text": format!(" ({}/{pages})", to + 1)}
            ]}),
            lines: Vec::new(),
            action: Some(action),
        });
    }
    complete
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    fn new(
        content: Content,
        items: Option<ItemRegistry>,
        huds: Option<HudRegistry>,
        release: Option<ReleaseId>,
        network: Network,
    ) -> Self {
        let mut bindings = BTreeMap::new();
        let mut by_item = BTreeMap::new();
        for (id, menu) in &content.menus {
            // Iteration is ordered. The oldest menu wins a duplicate binding.
            for item in &menu.opened_by {
                if let Some(first) = by_item.insert(*item, *id) {
                    warn!(%item, menu = %first, ignored = %id, "item already opens another menu");
                    by_item.insert(*item, first);
                }
            }
            for (index, page) in menu.pages.iter().enumerate() {
                if let Some(names) = used(page) {
                    bindings.insert((*id, index), names);
                }
            }
        }
        Self {
            content,
            bindings: Arc::new(Mutex::new(Bindings { release, by_item })),
            used: bindings,
            items,
            huds,
            release,
            network,
            given: HashMap::new(),
            open: BTreeMap::new(),
            lists: BTreeMap::new(),
            cast: Cast::default(),
            captions: player_list::Captions::default(),
        }
    }

    fn menu(&self, id: ContentId) -> Result<&Menu> {
        self.content
            .menus
            .get(&id)
            .context("menu not in the active release")
    }

    /// Open the first page for a player who used an item or furniture, or talked
    /// to an NPC.
    fn open_for(&mut self, menus: &Menus, player: PlayerId, menu: ContentId) -> Result<()> {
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
    ) -> Result<PageView> {
        let menu = self.menu(menu)?;
        let values = bindings(menus.viewer(player)?, Timestamp::now(), player, self);
        let pack = menus.sees_pack(player, self.release);
        let rendered = menu.render_page(page, locale, &values).map_err(|p| {
            anyhow::anyhow!("menu page cannot be rendered: {}: {}", p.path, p.message)
        })?;
        let mut view = window(
            &rendered,
            self.items.as_ref(),
            self.huds.as_ref(),
            locale,
            pack,
        );
        if !add_paging(&mut view, page, menu.pages.len(), locale) {
            warn!(page, "menu page has no free slot for its paging controls");
        }
        Ok(PageView { values, pack, view })
    }

    /// Update every open page whose values changed since it was rendered.
    fn refresh(&mut self, menus: &Menus) {
        // Whoever left without closing the window needs no rows any more.
        self.lists.retain(|player, _| menus.viewer(*player).is_ok());
        let players: Vec<_> = self.open.keys().copied().collect();
        for player in players {
            if let Err(error) = self.refresh_one(menus, player) {
                warn!(error = format!("{error:#}"), "menu page not refreshed");
            }
        }
    }

    fn refresh_one(&mut self, menus: &Menus, player: PlayerId) -> Result<()> {
        let Some(open) = self.open.get(&player) else {
            return Ok(());
        };
        let Ok(viewer) = menus.viewer(player) else {
            // The viewer left without closing the window.
            self.open.remove(&player);
            return Ok(());
        };
        let values = bindings(viewer, Timestamp::now(), player, self);
        let used = self.used.get(&(open.menu, open.page));
        // The pack often finishes loading while the first menu is open.
        let pack = menus.sees_pack(player, self.release);
        if pack == open.page_view.pack && !affected(used, &open.page_view.values, &values) {
            return Ok(());
        }
        let next = self.render(menus, player, open.menu, open.page, &open.locale);
        let Some(open) = self.open.get_mut(&player) else {
            return Ok(());
        };
        // Also after an error, so one bad value is reported once.
        open.page_view.values = values;
        open.page_view.pack = pack;
        let next = next?;
        if next.view != open.page_view.view {
            match menus.refresh(player, &next.view) {
                // The close event is on its way.
                Err(MenuError::NotOpen) => return Ok(()),
                result => open.revision = result?,
            }
        }
        open.page_view = next;
        Ok(())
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
        if let Some(list) = self.menu(menu)?.list.clone() {
            let locale = locale.clone();
            return self.open_list(menus, player, Some(menu), list, locale, true);
        }
        let page_view = self.render(menus, player, menu, page, locale)?;
        let revision = match menus.update(player, &page_view.view) {
            Err(MenuError::NotOpen) => return Ok(()),
            result => result?,
        };
        if let Some(open) = self.open.get_mut(&player) {
            open.menu = menu;
            open.page = page;
            open.since = revision;
            open.revision = revision;
            open.page_view = page_view;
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
        if let Some(list) = self.menu(menu)?.list.clone() {
            return self.open_list(menus, player, Some(menu), list, locale, false);
        }
        let page_view = self.render(menus, player, menu, page, &locale)?;
        let view = &page_view.view;
        let revision = match self.open.get(&player) {
            Some(_) => menus
                .update(player, view)
                .or_else(|_| menus.open(player, view))?,
            None => menus.open(player, view)?,
        };
        self.leave_list(player);
        self.open.insert(
            player,
            Open {
                menu,
                page,
                locale,
                since: revision,
                revision,
                page_view,
            },
        );
        Ok(())
    }

    // Each event refers to the revision it was made against. Anything for
    // another page is ignored; the engine already refused stale clicks.
    fn event(&mut self, menus: &Menus, event: MenuEvent) -> Result<Option<Signal>> {
        let Some(open) = self.open.get(&event.player) else {
            self.list_event(menus, event)?;
            return Ok(None);
        };
        if !(open.since..=open.revision).contains(&event.revision) {
            return Ok(None);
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
                let source = Source {
                    arrival: event.arrival,
                    entry: open.menu,
                    page: u8::try_from(open.page)?,
                    slot: u8::try_from(index)?,
                    window: true,
                };
                return self.act(menus, event.player, action, source);
            }
        }
        Ok(None)
    }

    /// Carry out the action of a valid click. The player's permission counts
    /// at this moment.
    fn act(
        &mut self,
        menus: &Menus,
        player: PlayerId,
        action: Action,
        source: Source,
    ) -> Result<Option<Signal>> {
        if menus.arrival(player) != source.arrival {
            return Ok(None);
        }
        match action {
            Action::OpenMenu { menu } if source.window => {
                ensure!(
                    menus.allows(player, OPEN_PERMISSION),
                    "player may not open menus"
                );
                self.turn(menus, player, menu, 0)?;
            }
            Action::OpenMenu { menu } => self.open_for(menus, player, menu)?,
            Action::EmitEvent { game, event } => {
                ensure!(
                    menus.allows(player, EMIT_PERMISSION),
                    "player may not send game events"
                );
                let game = self
                    .content
                    .games
                    .get(&game)
                    .context("game not in the active release")?;
                ensure!(game.has_event(&event), "game does not declare the event");
                return Ok(Some(Signal::Event {
                    player,
                    component: game.component.to_string(),
                    event,
                }));
            }
            Action::Interact { .. } => {
                self.ask(menus, player, source, EMIT_PERMISSION, Purpose::Word)?;
            }
            Action::RunOperation { .. } => {
                self.ask(menus, player, source, OPERATION_PERMISSION, Purpose::Click)?;
            }
            Action::Transfer { network, route } => {
                ensure!(
                    self.content
                        .settings
                        .get(&network)
                        .is_some_and(|settings| settings.has_route(&route)),
                    "route not in the active release"
                );
                self.ask(menus, player, source, TRANSFER_PERMISSION, Purpose::Click)?;
            }
            Action::GiveKit { kit } => {
                if !menus.allows(player, KIT_PERMISSION) {
                    menus.tell(player, NOT_ALLOWED);
                    bail!("player may not receive kits");
                }
                return Ok(Some(Signal::Kit { player, kit }));
            }
            Action::GiveReward { .. } => {
                // Use the same game permission as a kit. The network host
                // re-reads the reward and checks its publisher before paying.
                self.ask(menus, player, source, KIT_PERMISSION, Purpose::Click)?;
            }
        }
        Ok(None)
    }

    /// The action of a placed piece of furniture that a player used.
    fn furniture(&mut self, menus: &Menus, used: &FurnitureUse) -> Result<Option<Signal>> {
        let Some(action) = self.content.furniture.get(&used.definition).cloned() else {
            return Ok(None);
        };
        let source = Source {
            arrival: used.arrival,
            entry: used.definition,
            page: 0,
            slot: DIRECT_CLICK,
            window: false,
        };
        self.act(menus, used.player, action, source)
    }

    /// Hand the click to the control plane, which reads the action from the
    /// release itself. The player hears the answer once.
    fn ask(
        &mut self,
        menus: &Menus,
        player: PlayerId,
        source: Source,
        permission: &str,
        purpose: Purpose,
    ) -> Result<()> {
        if !menus.allows(player, permission) {
            menus.tell(player, NOT_ALLOWED);
            bail!("player lacks {permission}");
        }
        let place = (source.entry, source.page, source.slot);
        let asked = self
            .network
            .click(player, source.arrival, self.release, place, purpose);
        if asked.is_err() {
            menus.tell(player, UNAVAILABLE);
        }
        asked
    }

    /// Tell players how their clicks ended, and show the lists they opened.
    fn answers(&mut self, menus: &Menus) {
        for ended in self.network.answers() {
            if let Err(error) = self.answered(menus, ended) {
                warn!(error = format!("{error:#}"), "answer to a click not shown");
            }
        }
    }

    /// Seconds until the player may have the kit again.
    fn waiting(&self, player: PlayerId, kit: ContentId, now: Instant) -> Option<u64> {
        let pause = Duration::from_secs(self.content.kits.get(&kit)?.cooldown_seconds?.into());
        let left =
            pause.checked_sub(now.saturating_duration_since(*self.given.get(&(player, kit))?))?;
        (!left.is_zero()).then(|| left.as_secs() + 1)
    }
}

const NOT_ALLOWED: &str = "You are not allowed to do that.";
const UNAVAILABLE: &str = "This is not available right now. Please try again later.";

/// Give the stacks of a kit, all or none. Clicks are handled one after the
/// other, so two quick ones cannot both pass the waiting time.
async fn give(
    menus: &Menus,
    items: &ItemGiver,
    state: &Mutex<State>,
    player: PlayerId,
    id: ContentId,
) -> Result<()> {
    let stacks: Vec<_> = {
        let state = lock(state);
        if let Some(seconds) = state.waiting(player, id, Instant::now()) {
            menus.tell(
                player,
                &format!("You can get this kit again in {seconds} seconds."),
            );
            return Ok(());
        }
        let kit = state.content.kits.get(&id);
        kit.context("kit not in the active release")?
            .entries
            .iter()
            .map(|entry| {
                let (slot, worn) = match entry.slot {
                    KitSlot::Inventory(slot) => (Some(slot), None),
                    KitSlot::Equipment(slot) => (None, Some(slot)),
                };
                GivenStack {
                    item: entry.item,
                    count: entry.quantity,
                    slot,
                    worn,
                }
            })
            .collect()
    };
    match items.give_all(player.0, &stacks).await {
        Ok(()) => {}
        Err(ItemError::InventoryFull) => {
            menus.tell(
                player,
                "There is not enough room in your inventory for this kit.",
            );
            return Ok(());
        }
        Err(ItemError::PackUnavailable) => {
            menus.tell(player, "This kit needs the server resource pack.");
            return Ok(());
        }
        Err(error) => {
            menus.tell(player, UNAVAILABLE);
            return Err(error).context("kit not given");
        }
    }
    let mut state = lock(state);
    let now = Instant::now();
    if state
        .content
        .kits
        .get(&id)
        .is_some_and(|kit| kit.cooldown_seconds.is_some())
    {
        // Forget waiting times that are over.
        let over: Vec<_> = state
            .given
            .keys()
            .filter(|(player, kit)| state.waiting(*player, *kit, now).is_none())
            .copied()
            .collect();
        for key in over {
            state.given.remove(&key);
        }
        state.given.insert((player, id), now);
    }
    menus.tell(player, "You received the kit.");
    Ok(())
}

/// Start the menus, NPCs and holograms of the pinned release. Item icons and window
/// backgrounds come from the release's registry artifact, or from `staged`,
/// the verified registry of its Java build.
pub(crate) fn install(
    engine: &RunningEngine,
    active: Option<&(View, ReleaseId)>,
    staged: Option<Arc<[u8]>>,
    games: Option<Arc<MatchGames>>,
    network: Network,
    mut site: Site<'_>,
) -> Result<Commands> {
    let Some((view, release)) = active else {
        return Ok(Commands::default());
    };
    let mut state = definitions(view, *release, staged.as_deref(), network)?;
    let furniture = site.furniture.take();
    let (cast, clicks) = cast::install(engine, view, *release, staged, site)?;
    state.cast = cast;
    Ok(start(engine, state, games, clicks, furniture))
}

fn definitions(
    view: &View,
    release: ReleaseId,
    staged: Option<&[u8]>,
    network: Network,
) -> Result<State> {
    let registry = view.artifact(REGISTRY_ARTIFACT).or(staged);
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
        games: view
            .iter::<Game>()
            .map(|(id, game)| (id, game.clone()))
            .collect(),
        kits: view
            .iter::<Kit>()
            .map(|(id, kit)| (id, kit.clone()))
            .collect(),
        settings: view
            .iter::<NetworkSettings>()
            .map(|(id, settings)| (id, settings.clone()))
            .collect(),
        furniture: view
            .iter::<Furniture>()
            .filter_map(|(id, piece)| Some((id, piece.on_use.clone()?)))
            .collect(),
    };
    let mut state = State::new(content, items, huds, Some(release), network);
    state.captions.load(view);
    Ok(state)
}

/// Whether both releases have this entry with the same content.
fn same<T: Serialize>(old: Option<T>, next: Option<T>) -> bool {
    old.zip(next).is_some_and(|(old, next)| {
        serde_json::to_value(old)
            .ok()
            .zip(serde_json::to_value(next).ok())
            .is_some_and(|(old, next)| old == next)
    })
}

/// A precomputed replacement. No new listeners or event pumps are installed.
pub(crate) struct Prepared(State);

pub(crate) fn prepare(
    (view, release): &(View, ReleaseId),
    staged: Option<&[u8]>,
) -> Result<Prepared> {
    let mut next = definitions(view, *release, staged, Network::default())?;
    next.cast = Cast::prepare(view.iter(), view.iter())?;
    Ok(Prepared(next))
}

impl Commands {
    /// Try once at a tick boundary. A menu worker doing network file I/O
    /// must never hold up simulation. Retry intact on the following tick.
    pub(crate) fn switch(
        &self,
        expected: ReleaseId,
        prepared: &mut Prepared,
        same_build: bool,
        activate: impl FnOnce(),
    ) -> Result<bool> {
        let (menus, shared) = self.runtime.as_ref().context("no menu runtime")?;
        let mut state = match shared.try_lock() {
            Ok(state) => state,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(false),
            Err(std::sync::TryLockError::Poisoned(_)) => bail!("menu runtime stopped"),
        };
        ensure!(
            state.release == Some(expected),
            "content release changed during preparation"
        );
        let next = &mut prepared.0;
        let release = next.release.context("release missing from menu snapshot")?;
        ensure!(state.cast.same_places(&next.cast), "placed figures changed");
        // All fallible checks precede the first change. Never interpret a
        // queued event for an old window against new slot actions. A window
        // whose menu, icons and glyphs all stay the same can stay open. The
        // next refresh brings values that changed for another reason.
        let (kept, closed): (_, BTreeMap<_, _>) = std::mem::take(&mut state.open)
            .into_iter()
            .partition(|(_, open)| {
                same_build
                    && same(
                        state.content.menus.get(&open.menu),
                        next.content.menus.get(&open.menu),
                    )
            });
        for &player in closed.keys() {
            let _ = menus.close(player);
        }
        state.open = kept;
        next.open = closed;
        let (kept, closed): (_, BTreeMap<_, _>) = std::mem::take(&mut state.lists)
            .into_iter()
            .partition(|(_, shown)| {
                shown.menu.is_none_or(|menu| {
                    same(
                        state.content.menus.get(&menu),
                        next.content.menus.get(&menu),
                    )
                })
            });
        for &player in closed.keys() {
            let _ = menus.close(player);
        }
        state.lists = kept;
        next.lists = closed;
        // Keep the click spool, cooldowns, cast and listener. Return retired
        // maps to the supervisor for destruction outside the tick.
        std::mem::swap(&mut state.content, &mut next.content);
        std::mem::swap(&mut state.items, &mut next.items);
        std::mem::swap(&mut state.huds, &mut next.huds);
        std::mem::swap(&mut state.used, &mut next.used);
        std::mem::swap(&mut state.release, &mut next.release);
        std::mem::swap(
            &mut *state
                .bindings
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            &mut *next.bindings.lock().unwrap_or_else(PoisonError::into_inner),
        );
        state.cast.replace(&mut next.cast, release);
        state.captions.replace(&mut next.captions);
        activate();
        Ok(true)
    }
}

fn start(
    engine: &RunningEngine,
    state: State,
    games: Option<Arc<MatchGames>>,
    clicks: Option<mpsc::UnboundedReceiver<FigureEvent>>,
    furniture: Option<mpsc::Receiver<FurnitureUse>>,
) -> Commands {
    if let (Some(games), Some(switch)) = (&games, state.cast.switch()) {
        games.set_figures(switch);
    }
    // Without figures or furniture nothing ever arrives here.
    let mut figures = clicks.unwrap_or_else(|| mpsc::unbounded_channel().1);
    let mut pieces = furniture.unwrap_or_else(|| mpsc::channel(1).1);
    let (menus, mut events) = engine.install_menus();
    let (mut commands, mut typed) = engine.install_commands();
    let mut visits = engine.scene_visits();
    let (requests, mut uses) = mpsc::channel(256);
    engine.subscribe_items(Arc::new(ItemUse {
        menus: menus.clone(),
        bindings: Arc::clone(&state.bindings),
        requests,
    }));
    let giver = engine.item_giver();
    let state = Arc::new(Mutex::new(state));
    let (pump, shared) = (menus.clone(), Arc::clone(&state));
    tokio::spawn(async move {
        let mut refresh = tokio::time::interval(REFRESH);
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut answers = tokio::time::interval(ANSWERS);
        answers.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut rejections = Rejections::default();
        loop {
            // In no fixed order, so clicks cannot hold up item uses and
            // refreshes. A refresh keeps the clicks made before it valid.
            let (player, result) = tokio::select! {
                Some(visit) = visits.recv() => {
                    let mut state = lock(&shared);
                    if state.release == Some(visit.release) && !visit.answer.is_closed() {
                        let player = visit.player;
                        (player, state.network.visit(visit).context("first scene visit"))
                    } else {
                        continue;
                    }
                }
                event = events.recv() => {
                    let Some(event) = event else { return };
                    let signal = lock(&shared).event(&pump, event);
                    let result = finish(&pump, &giver, &shared, games.clone(), signal).await;
                    (event.player, result.context("menu action"))
                }
                Some(event) = figures.recv() => {
                    let signal = lock(&shared).figure(&pump, event);
                    let result = finish(&pump, &giver, &shared, games.clone(), signal).await;
                    let (FigureEvent::Paired(player, _)
                    | FigureEvent::Unpaired(player, _)
                    | FigureEvent::Clicked(player, ..)
                    | FigureEvent::Answered(player, ..)) = event;
                    (player, result.context("NPC or hologram action"))
                }
                Some(used) = pieces.recv() => {
                    if !pump.admit(used.player) {
                        continue;
                    }
                    let signal = lock(&shared).furniture(&pump, &used);
                    let result = finish(&pump, &giver, &shared, games.clone(), signal).await;
                    (used.player, result.context("furniture action"))
                }
                Some((player, menu, release)) = uses.recv() => {
                    let mut state = lock(&shared);
                    if state.release != release {
                        continue;
                    }
                    let result = state.open_for(&pump, player, menu);
                    (player, result.context("menu item"))
                }
                Some((player, name)) = typed.recv() => {
                    if !pump.admit(player) {
                        continue;
                    }
                    let result = lock(&shared).command(&pump, player, &name);
                    (player, result.context("command of a list"))
                }
                _ = refresh.tick() => {
                    let mut state = lock(&shared);
                    state.network.read();
                    if let Some(live) = state.network.current(Timestamp::now()) {
                        commands.set(live.commands.keys().map(String::as_str));
                    }
                    state.answers(&pump);
                    state.refresh(&pump);
                    state.refresh_cast(&pump);
                    continue;
                }
                _ = answers.tick() => {
                    let mut state = lock(&shared);
                    state.refresh_captions(&pump);
                    if state.network.waits() {
                        state.network.read();
                        state.answers(&pump);
                    }
                    continue;
                }
            };
            if let Err(error) = result
                && let Some(skipped) = rejections.report(player, Instant::now())
            {
                warn!(
                    error = format!("{error:#}"),
                    skipped, "menu request rejected"
                );
            }
        }
    });
    Commands {
        runtime: Some((menus, state)),
    }
}

/// Do what an allowed click asked for outside the menu state.
async fn finish(
    menus: &Menus,
    giver: &ItemGiver,
    state: &Mutex<State>,
    games: Option<Arc<MatchGames>>,
    signal: Result<Option<Signal>>,
) -> Result<()> {
    match signal? {
        Some(Signal::Event {
            player,
            component,
            event,
        }) => send(games, player, component, event).await,
        Some(Signal::Kit { player, kit }) => give(menus, giver, state, player, kit).await,
        None => Ok(()),
    }
}

// Guests run under the lock the signal needs, so wait on a blocking worker.
// Waiting for the result keeps the order of a player's clicks.
async fn send(
    games: Option<Arc<MatchGames>>,
    player: PlayerId,
    component: String,
    event: String,
) -> Result<()> {
    let games = games.context("no game runs on this server")?;
    tokio::task::spawn_blocking(move || games.signal_from(player, &component, &event)).await?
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
                state.leave_list(player);
                menus.close(player)?;
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use atoll_game_host::{Capability, GameManifest, HostPolicy, testing};
    use atoll_kraken::builtin::MESSAGE;
    use atoll_pack::compiler::{CompileOptions, Target, compile};
    use atoll_pumpkin::{Distro, Engine, EngineConfig, MatchTemplate, WorldKind};
    use atoll_store::{Storage, Store};
    use atoll_testkit::{Bot, BotEvent, BotOptions};
    use atoll_types::NetworkId;
    use atoll_wire::menus::{ClickMode, WindowPacket, WindowStack};
    use tokio::time::{Instant, sleep, timeout};

    use super::*;
    use crate::content::{self, support};

    mod cast;
    mod list;
    mod permissions;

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

    /// The next contents of a menu. Window 0 is the player's own inventory,
    /// which the server also sends after a join, even while a menu is open.
    async fn contents(bot: &mut Bot) -> Result<Window> {
        let event = bot
            .wait_for(
                |e| matches!(e, BotEvent::Window(WindowPacket::Content { window, .. }) if *window != 0),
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

    /// Click once and wait for the contents that answer the click. They carry
    /// the state the next click needs.
    async fn press(bot: &mut Bot, window: Window, slot: i16) -> Result<Window> {
        bot.click_window(window.id, window.state, slot, 0, ClickMode::Pickup)
            .await?;
        contents(bot).await
    }

    /// Click a paging arrow once and wait for the other page.
    async fn turn(bot: &mut Bot, window: Window, slot: i16, text: &str) -> Result<Window> {
        let mut window = press(bot, window, slot).await?;
        while window.name(0) != Some(text) {
            window = contents(bot).await?;
        }
        Ok(window)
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
    async fn one_caption_refresh_shares_a_count_but_keeps_each_viewers_name() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = engine(dir.path()).await?;
        let (menus, _events) = engine.install_menus();
        let first = Bot::connect(engine.local_addr(), BotOptions::named("First")).await?;
        online(&engine, 1).await;
        let id = PlayerId(first.uuid());
        {
            let frame = menus.viewer_batch();
            let header = frame(id)?;
            assert_eq!(header.name, "First");
            assert_eq!(header.server_online, 1);
            // A join between rendering the list and the sidebar must not
            // change this frame's count or leak the first viewer's name.
            let next = Bot::connect(engine.local_addr(), BotOptions::named("Next")).await?;
            online(&engine, 2).await;
            let other = PlayerId(next.uuid());
            let sidebar = frame(other)?;
            assert_eq!(sidebar.name, "Next");
            assert_eq!(sidebar.server_online, header.server_online);
            assert_eq!(menus.viewer_batch()(id)?.server_online, 2);
            next.disconnect().await?;
            online(&engine, 1).await;
            assert!(matches!(frame(other), Err(MenuError::Offline)));
        }
        first.disconnect().await?;
        online(&engine, 0).await;
        engine.shutdown().await?;
        Ok(())
    }

    // A managed server's snapshot has no registry artifact of its own; the
    // verified registry of the release's Java build supplies the icons.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_release_without_the_artifact_takes_icons_from_its_java_build() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("instance");
        let store = Store::open(root.path().join("publisher"))?;
        let model = store
            .blobs()
            .put(br#"{"parent":"minecraft:item/generated"}"#)?;
        let item = ContentId::generate();
        let set = serde_json::from_value(json!({
            "assets": {"demo:coin.json": model},
            "entries": [{"id": item, "schema_version": 1, "key": "demo:coin",
                "definition": {"kind": "item", "data": {
                    "display_name": [{"text": "Coin"}], "material": "minecraft:paper",
                    "model": {"path": "demo:coin.json", "hash": model},
                    "components": {"max_stack_size": 64}}}}]
        }))?;
        let pack = compile(&set, store.blobs(), CompileOptions::new(Target::Java26_4_1))?;
        let pin = support::provision_with_artifacts(
            store,
            NetworkId::generate(),
            &data,
            &[],
            BTreeMap::new(),
        )
        .await?;
        let settings = serde_json::from_value(json!({
            "consumer": "hub", "environment": "dev", "projection": pin.projection,
            "required_entry": pin.entry, "schema": MESSAGE
        }))?;
        let active = content::load(
            Some(settings),
            &data,
            &Default::default(),
            Some(pin.release),
        )
        .await?
        .context("no verified release")?;
        let pinned = (active.view, active.release);
        let engine = Engine::start(EngineConfig {
            data_dir: root.path().join("engine"),
            port: 0,
            online_mode: false,
            view_distance: 2,
            world: WorldKind::Flat,
            ..Default::default()
        })
        .await?;
        for (staged, known) in [(None, false), (Some(Arc::from(pack.registry)), true)] {
            let commands = install(
                &engine,
                Some(&pinned),
                staged,
                None,
                Network::default(),
                Site::default(),
            )?;
            let (_, state) = commands.runtime.as_ref().context("no menu runtime")?;
            let state = state.lock().unwrap_or_else(PoisonError::into_inner);
            let stack = state.items.as_ref().map(|r| r.stack(item, 1, "en"));
            assert_eq!(stack.is_some_and(|s| s.is_ok()), known);
            assert_eq!(state.huds.is_some(), known);
        }
        engine.shutdown().await?;
        Ok(())
    }

    /// Publish the shop, its kit and the viewer's captions. Provision them
    /// with the server's own schemas as a node does before it receives a pack.
    async fn provision_menus(
        store: &Store,
        data: &std::path::Path,
    ) -> Result<(
        atoll_kraken::ReleaseManifest,
        atoll_store::BlobId,
        [ContentId; 3],
    )> {
        use atoll_kraken::{
            DraftEdit, Kraken,
            builtin::{BindingCatalog, INTERACTION_VERSION, ITEM, KIT, MENU},
            client::{Cache, Client, Compiler},
            distribution::{ConsumerKind, Grant, ServerMessage},
        };

        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network).with_binding_permissions(["cms.write"]);
        cms.register_builtins(&BindingCatalog::default())?;
        let model = store
            .blobs()
            .put(br#"{"parent":"minecraft:item/generated"}"#)?;
        let item = cms.create(
            "demo:gem".parse()?,
            ITEM,
            1,
            json!({"display_name": [{"text": "Gem"}], "material": "minecraft:emerald",
                "model": {"path": "demo:gem.json", "hash": model},
                "components": {"max_stack_size": 16}}),
        )?;
        let text = |value: &str| json!({"translations": {}, "packaged": value});
        let menu = |label: &str, action: Json| {
            json!({"locales": {"network_default": "en", "required": []},
                "pages": [{"title": text(label), "rows": 1, "slots": [
                    {"index": 0, "item": item.id, "label": text(label), "action": action}]}]})
        };
        let inner = cms.create(
            "demo:inner".parse()?,
            MENU,
            INTERACTION_VERSION,
            menu("Inside", Json::Null),
        )?;
        let open = json!({"kind": "open_menu", "menu": inner.id});
        let outer = cms.create(
            "demo:outer".parse()?,
            MENU,
            INTERACTION_VERSION,
            menu("Outside", open),
        )?;
        let kit = cms.create(
            "demo:starter".parse()?,
            KIT,
            1,
            json!({"inventory_slots": 9, "entries": [
                {"id": "kitentry_01J00000000000000000000001", "slot": 0, "item": item.id,
                    "quantity": 4}]}),
        )?;
        let author = atoll_types::AccountId::generate();
        let draft = cms.create_draft("dev", "Shop", author)?;
        let board = cms.create(
            "demo:sidebar".parse()?,
            atoll_kraken::builtin::SIDEBAR,
            1,
            json!({"locales":{"network_default":"en","required":[]}, "refresh_ticks":1200,
                "title":text("Shop"), "visible_if":{"binding":"spectator", "equals":false},
                "lines":[{"text":text("Shopper <player>")}]}),
        )?;
        let roster = cms.create(
            "demo:list".parse()?,
            atoll_kraken::builtin::TAB_LIST,
            1,
            json!({"locales":{"network_default":"en","required":[]}, "refresh_ticks":1200,
                "header":text("Welcome <player>"), "footer":text("Online <server_online:int>"),
                "name_format":text("<player>"), "sorting_groups":[]}),
        )?;
        let pins = [&item, &inner, &outer, &kit, &board, &roster]
            .map(|row| DraftEdit::Pin(row.reference()));
        let draft = cms.save_draft(draft.id, draft.edit_version, &pins)?;
        let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
        let release = cms.publish(draft.id, candidate.digest, author)?;

        let compiler = Compiler::server(&BindingCatalog::default())?;
        let grant = compiler.schemas().fold(
            Grant::new("hub", ConsumerKind::Server, "dev"),
            Grant::allow_schema,
        );
        let snapshot = grant.pinned(&cms, &grant.hello(), release.release)?;
        assert_eq!(snapshot.entries.len(), pins.len());
        let projection = snapshot.cursor.projection;
        let cache = Cache::open(data)?;
        let mut client = Client::open(cache, grant.hello(), projection, Arc::new(compiler)).await?;
        client.receive(ServerMessage::Snapshot(snapshot)).await?;
        Ok((release, projection, [outer.id, kit.id, item.id]))
    }

    // The proxy delivers the pack. The server still needs every definition
    // that refers to an item, and resolves it against the Java build.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn menus_and_kits_of_a_provisioned_release_use_its_items() -> Result<()> {
        use atoll_kraken::builtin::Kit;
        use atoll_wire::items::ItemPacket;

        let root = tempfile::tempdir()?;
        let data = root.path().join("instance");
        let store = Store::open(root.path().join("publisher"))?;
        let (release, projection, [outer, kit, item]) = provision_menus(&store, &data).await?;
        let model = atoll_store::BlobId::digest(br#"{"parent":"minecraft:item/generated"}"#);
        let set = atoll_kraken::Kraken::new(store.clone(), NetworkId::generate()).hud_content(
            &release.content,
            serde_json::from_value(json!({"demo:gem.json": model}))?,
        )?;
        let pack = compile(&set, store.blobs(), CompileOptions::new(Target::Java26_4_1))?;

        let settings = serde_json::from_value(json!({
            "consumer": "hub", "environment": "dev", "projection": projection
        }))?;
        let required = Some(release.release);
        let active = content::load(Some(settings), &data, &Default::default(), required)
            .await?
            .context("no verified release")?;
        let (engine, address) = Engine::start_bedrock_test(EngineConfig {
            data_dir: root.path().join("engine"),
            port: 0,
            online_mode: false,
            april_fools: false,
            view_distance: 4,
            simulation_distance: 2,
            world: WorldKind::Flat,
            ..Default::default()
        })
        .await?;
        let (_, items, _) =
            release_registries(&pack.registry).map_err(|d| anyhow::anyhow!("{}", d.message))?;
        engine.install_items(Arc::new(items), "en").await?;
        let pinned = (active.view.clone(), active.release);
        let mut commands = install(
            &engine,
            Some(&pinned),
            Some(Arc::from(pack.registry.as_slice())),
            None,
            Network::default(),
            Site::default(),
        )?;
        let huds = crate::hud::install(&engine, Some(&pinned), Some(&pack.registry))?;
        commands.bind_captions(huds.huds().context("missing HUD runtime")?);
        let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
        online(&engine, 1).await;

        use atoll_wire::hud::HudPacket;
        let (mut list, mut board) = (false, false);
        bot.wait_for(
            |event| {
                match event {
                    BotEvent::Hud(HudPacket::PlayerList { header, footer }) => {
                        list |= header == "Welcome Viewer" && footer == "Online 1";
                    }
                    BotEvent::Hud(HudPacket::Score {
                        display: Some(line),
                        ..
                    }) => {
                        board |= line == "Shopper Viewer";
                    }
                    _ => {}
                }
                list && board
            },
            WAIT,
        )
        .await?;

        // Both refresh periods exceed WAIT. A second viewer still gets their
        // own first frame, and the original viewer sees the new count.
        use atoll_testkit::bedrock;
        let bed = bedrock::Bot::connect(address, bedrock::BotOptions::named("Visitor")).await?;
        // A placeholder is a separate component. Bedrock resets style
        // between the caption and its value without drawing a character.
        bed.wait_until(
            |s| {
                s.bars
                    .values()
                    .any(|b| b.title.replace("§r", "") == "Welcome Visitor · Online 2")
                    && s.scores.get("atoll_hud").is_some_and(|rows| {
                        rows.values().any(|r| {
                            r.label
                                .as_deref()
                                .is_some_and(|t| t.replace("§r", "") == "Shopper Visitor")
                        })
                    })
            },
            WAIT,
        )
        .await
        .context("Bedrock visitor sees the released list captions and sidebar")?;
        bot.wait_for(
            |event| {
                matches!(event, BotEvent::Hud(HudPacket::PlayerList { header, footer })
            if header == "Welcome Viewer" && footer == "Online 2")
            },
            WAIT,
        )
        .await?;
        bed.disconnect().await?;

        let command = Command::Open {
            player: PlayerId(bot.uuid()),
            menu: outer,
            page: 0,
            locale: None,
        };
        let line = format!("{PREFIX}{}", serde_json::to_string(&command)?);
        assert!(commands.handle(&line, |_| None)?);
        // The contents of the player's own inventory came before this window.
        bot.wait_for(
            |e| matches!(e, BotEvent::Window(WindowPacket::Open { title, .. }) if title == "Outside"),
            WAIT,
        )
        .await?;
        let first = contents(&mut bot).await?;
        assert_eq!(first.name(0), Some("Outside"));
        assert_eq!(
            first.slots[0].as_ref().map(|s| s.item.as_str()),
            Some("emerald")
        );
        let second = turn(&mut bot, first, 0, "Inside").await?;
        assert_eq!(
            second.slots[0].as_ref().map(|s| s.item.as_str()),
            Some("emerald")
        );

        // The release's kit resolves its items the same way.
        let (menus, shared) = commands.runtime.as_ref().context("no menu runtime")?;
        let giver = engine.item_giver();
        assert!(active.view.get::<Kit>(kit).is_some());
        give(menus, &giver, shared, PlayerId(bot.uuid()), kit).await?;
        let matches = |stack: &atoll_wire::items::SlotStack| {
            stack.material == "minecraft:emerald"
                && stack.count == 4
                && stack
                    .component("minecraft:custom_data")
                    .is_some_and(|data| data.contains(&item.to_string()))
        };
        bot.wait_for(
            |event| match event {
                BotEvent::Item(ItemPacket::Slot {
                    stack: Some(stack), ..
                }) => matches(stack),
                BotEvent::Item(ItemPacket::Content { slots, .. }) => {
                    slots.iter().flatten().any(matches)
                }
                _ => false,
            },
            WAIT,
        )
        .await?;
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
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
        let mut commands = start(&engine, state(only(menus)), None, None, None);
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

        // A value nobody can supply shows as a dash and refuses nothing.
        assert!(commands.handle(&open(ranks)?, |_| None)?);
        bot.wait_for(
            |e| matches!(e, BotEvent::Window(WindowPacket::Open { title, .. }) if title == "Rank –"),
            WAIT,
        )
        .await?;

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
        assert_eq!(first.name(7), Some("Nächste Seite (2/2)"));

        let second = click_to(&mut bot, first, 7, "Vorherige Seite (1/2)").await?;
        assert_eq!(second.name(4), Some("Silber"));
        assert_eq!(second.slots.iter().flatten().count(), 2);

        // Turning back renders the values of that moment.
        other.disconnect().await?;
        online(&engine, 1).await;
        let back = click_to(&mut bot, second, 0, "Viewer: 1 online").await?;
        assert_eq!(back.name(7), Some("Nächste Seite (2/2)"));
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
        let mut state = state(only(BTreeMap::from([(shop, menu)])));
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
        let _commands = start(&engine, state(only(menus)), None, None, None);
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

        // Fast uses of an item without a cooldown stay within the allowance.
        let (requests, mut queued) = mpsc::channel(256);
        let uses = ItemUse {
            menus: engine.install_menus().0,
            bindings: Arc::new(Mutex::new(Bindings {
                by_item: BTreeMap::from([(compass, shop)]),
                release: None,
            })),
            requests,
        };
        let started = Instant::now();
        for _ in 0..500 {
            uses.on_item(&ItemEvent {
                player: bot.uuid(),
                item: compass,
                key: None,
                action: ItemActionKind::Use,
                refused: None,
            });
        }
        let limit = 11 + started.elapsed().as_millis() / 100;
        let mut count = 0;
        while queued.try_recv().is_ok() {
            count += 1;
        }
        assert!((10..=limit).contains(&count), "{count} of at most {limit}");
        denied.disconnect().await?;
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    fn only(menus: BTreeMap<ContentId, Menu>) -> Content {
        Content {
            menus,
            ..Content::default()
        }
    }

    fn state(content: Content) -> State {
        State::new(content, None, None, None, Network::default())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_the_first_snapshot_based_on_the_current_release_reaches_a_tick() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = engine(dir.path()).await?;
        let (old, first, second) = (
            ReleaseId::generate(),
            ReleaseId::generate(),
            ReleaseId::generate(),
        );
        let (item, shop) = (ContentId::generate(), ContentId::generate());
        let player = PlayerId(offline_uuid("Viewer"));
        let cooldown = (player, ContentId::generate());
        let prepared = |release, name: &str| -> Result<Prepared> {
            let mut menu = menu(
                json!([{"title":{"translations": {}, "packaged":name}, "rows":1,
                "slots":[{"index":0,"item":item,"label":{"translations":{},"packaged":name}}]}]),
            )?;
            menu.opened_by = vec![item];
            Ok(Prepared(State::new(
                only(BTreeMap::from([(shop, menu)])),
                None,
                None,
                Some(release),
                Network::default(),
            )))
        };
        let mut initial = prepared(old, "Old")?.0;
        initial.given.insert(cooldown, std::time::Instant::now());
        let commands = Commands {
            runtime: Some((engine.install_menus().0, Arc::new(Mutex::new(initial)))),
        };
        let (_, shared) = commands.runtime.as_ref().context("missing menus")?;
        let mut candidate = prepared(first, "First")?;
        {
            let guard = lock(shared);
            assert!(!commands.switch(old, &mut candidate, true, || panic!("busy switch"))?);
            assert_eq!(guard.release, Some(old));
        }
        let changes = Arc::new(Mutex::new(Vec::new()));
        let offer = |base, mut next: Prepared| {
            let commands = commands.clone();
            let changes = Arc::clone(&changes);
            let pin = next.0.release;
            engine.commands().try_enqueue_content(move |ctx| {
                commands.switch(base, &mut next, true, || {
                    changes.lock().unwrap().push((ctx.tick, pin))
                })
            })
        };
        let win = offer(old, candidate)?;
        let late = offer(old, prepared(second, "Stale")?)?;
        let (tick, won) = win.wait().await?;
        assert!(won?);
        assert!(late.wait().await?.1.is_err());
        assert_eq!(*changes.lock().unwrap(), [(tick, Some(first))]);
        let retry = offer(first, prepared(second, "Second")?)?;
        assert!(retry.wait().await?.1?);
        {
            let state = lock(shared);
            assert_eq!(state.release, Some(second));
            assert_eq!(state.menu(shop)?.pages[0].title.packaged, "Second");
            assert_eq!(state.bindings.lock().unwrap().release, Some(second));
            assert!(state.given.contains_key(&cooldown));
        }
        engine.shutdown().await?;
        Ok(())
    }

    /// Install a snapshot at a tick boundary, as a live update does.
    async fn apply(
        engine: &RunningEngine,
        commands: &Commands,
        base: ReleaseId,
        next: State,
        same_build: bool,
    ) -> Result<()> {
        let mut pending = Prepared(next);
        timeout(WAIT, async {
            loop {
                let target = commands.clone();
                let receipt = engine.commands().try_enqueue_content(move |_| {
                    let result = target.switch(base, &mut pending, same_build, || {});
                    (pending, result)
                })?;
                let (_, (previous, applied)) = receipt.wait().await?;
                if applied? {
                    return Ok(());
                }
                pending = previous;
            }
        })
        .await?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_open_window_stays_open_until_something_in_it_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = engine(dir.path()).await?;
        let (item, shop) = (ContentId::generate(), ContentId::generate());
        let snapshot = |release, name: &str| -> Result<State> {
            let text = json!({"translations": {}, "packaged": name});
            let menu = menu(json!([
                {"title": text, "rows": 1, "slots": [{"index": 0, "item": item, "label": text}]},
                {"title": {"translations": {}, "packaged": "Second"}, "rows": 1, "slots": []}
            ]))?;
            let content = only(BTreeMap::from([(shop, menu)]));
            Ok(State::new(
                content,
                None,
                None,
                Some(release),
                Network::default(),
            ))
        };
        let releases: [ReleaseId; 5] = std::array::from_fn(|_| ReleaseId::generate());
        let mut commands = start(&engine, snapshot(releases[0], "Shop")?, None, None, None);
        let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
        online(&engine, 1).await;
        let command = Command::Open {
            player: PlayerId(bot.uuid()),
            menu: shop,
            page: 0,
            locale: None,
        };
        let line = format!("{PREFIX}{}", serde_json::to_string(&command)?);
        let closed = async |bot: &mut Bot| {
            let close = |e: &BotEvent| matches!(e, BotEvent::Window(WindowPacket::Close(_)));
            bot.wait_for(close, WAIT).await.map(|_| ())
        };

        assert!(commands.handle(&line, |_| None)?);
        let first = menu_contents(&mut bot).await?;
        assert_eq!(first.name(0), Some("Shop"));
        // Something else changed. The same window still turns its pages.
        apply(
            &engine,
            &commands,
            releases[0],
            snapshot(releases[1], "Shop")?,
            true,
        )
        .await?;
        let second = turn(&mut bot, first, 8, "Previous Page (1/2)").await?;
        turn(&mut bot, second, 0, "Shop").await?;
        // Its own text changed.
        apply(
            &engine,
            &commands,
            releases[1],
            snapshot(releases[2], "Store")?,
            true,
        )
        .await?;
        closed(&mut bot).await?;
        assert!(commands.handle(&line, |_| None)?);
        assert_eq!(menu_contents(&mut bot).await?.name(0), Some("Store"));
        // Its icons can look different.
        apply(
            &engine,
            &commands,
            releases[2],
            snapshot(releases[3], "Store")?,
            false,
        )
        .await?;
        closed(&mut bot).await?;
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    fn offline_uuid(name: &str) -> uuid::Uuid {
        let digest = md5::compute(format!("OfflinePlayer:{name}")).0;
        uuid::Builder::from_md5_bytes(digest).into_uuid()
    }

    /// The next text a game sent.
    async fn game_text(bot: &mut Bot) -> Result<String> {
        let event = bot
            .wait_for(
                |e| matches!(e, BotEvent::SystemMessage(text) if text.contains(" ok")),
                WAIT,
            )
            .await?;
        let BotEvent::SystemMessage(text) = event else {
            unreachable!()
        };
        Ok(text)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_click_sends_one_event_to_the_game_of_the_viewers_match() -> Result<()> {
        // Share the built guests with the integration tests of this package.
        let binary = std::env::current_exe()?;
        let target = binary
            .ancestors()
            .find(|dir| dir.join(".rustc_info.json").exists())
            .context("target directory")?
            .join("tmp");
        let guests = tokio::task::spawn_blocking(move || testing::fixtures(&target))
            .await?
            .map_err(anyhow::Error::msg)?;
        let bytes = std::fs::read(&guests.first)?;
        let dir = tempfile::tempdir()?;
        let mut config = Distro::Arena.settings();
        config.data_dir = dir.path().join("arena");
        config.port = 0;
        config.online_mode = false;
        config.view_distance = 2;
        config.simulation_distance = 2;
        let engine = Engine::start(config).await?;
        let games = MatchGames::new(HostPolicy::default())?;
        let manifest = GameManifest::new("fixture", "1")
            .with_capability(Capability::Messages)
            .with_capability(Capability::Figures);
        let component = games.host().activate(manifest, &bytes)?.0.digest();
        let template = MatchTemplate {
            map: "duel".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        };
        let played = engine.create_match(template).await?.id;
        games.attach(played, 1, "fixture")?;
        let driver = games.spawn(engine.commands());

        let (shop, game, kit) = (
            ContentId::generate(),
            ContentId::generate(),
            ContentId::generate(),
        );
        let slot = |index: u8, name: &str, action: Json| {
            json!({"index": index, "item": kit, "action": action,
                "label": {"translations": {}, "packaged": name}})
        };
        let emit = |event: &str| json!({"kind": "emit_event", "game": game, "event": event});
        let page = |slots: Json| json!({"title": {"translations": {}, "packaged": "Shop"}, "rows": 1, "slots": slots});
        let menu = menu(json!([
            page(json!([
                slot(0, "Greet", emit("greet")),
                slot(1, "Kit", json!({"kind": "give_kit", "kit": kit})),
            ])),
            page(json!([slot(0, "Again", emit("again"))])),
        ]))?;
        let definition: Game = serde_json::from_value(json!({
            "component": component,
            "map": {"id": ContentId::generate(), "revision": 1,
                "spawns": {"start": {"purpose": "start", "team": null}}, "regions": []},
            "players": {"min": 1, "max": 2},
            "initial_phase": "run", "phases": {"run": []},
            "events": ["greet", "again"], "settings_schema": {}, "settings": {}
        }))?;
        let content = Content {
            menus: BTreeMap::from([(shop, menu)]),
            games: BTreeMap::from([(game, definition)]),
            ..Content::default()
        };
        // Every player of the match starts at the same point.
        engine.place_player(offline_uuid("Probe"), played)?;
        let probe = Bot::connect(engine.local_addr(), BotOptions::named("Probe")).await?;
        let [x, y, z] = probe.position();
        probe.disconnect().await?;
        online(&engine, 0).await;
        let guide = ContentId::generate();
        let npc = serde_json::from_value(json!({
            "locales": {"network_default": "en", "required": [], "fallbacks": {}},
            "name": {"translations": {}, "packaged": "Guide"}, "dialogue": [], "hidden": true,
            "on_click": emit("greet"),
            "placements": [{"place": {"kind": "map", "map": "duel"}, "position": [x, y, z + 2.]}]
        }))?;
        let (cast, clicks) = Cast::of(
            &engine,
            atoll_types::TemplateId::generate(),
            BTreeMap::from([(guide, npc)]),
            BTreeMap::new(),
        )?;
        let mut state = state(content);
        state.cast = cast;
        let mut commands = start(&engine, state, Some(Arc::clone(&games)), Some(clicks), None);
        engine.place_player(offline_uuid("Alpha"), played)?;
        let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Alpha")).await?;
        let deadline = Instant::now() + WAIT;
        while games.with(played, |game| game.players().len()) != Some(1) {
            assert!(Instant::now() < deadline, "game never saw the player");
            sleep(Duration::from_millis(20)).await;
        }
        let open = format!(
            "atoll:menu {}",
            json!({"open": {"player": bot.uuid(), "menu": shop, "page": 0}})
        );

        // One click, one event. The kit click after it does nothing, and the
        // event of the second page is the next thing the game says.
        assert!(commands.handle(&open, |_| None)?);
        let window = menu_contents(&mut bot).await?;
        let window = press(&mut bot, window, 0).await?;
        assert!(game_text(&mut bot).await?.contains("greet ok"));
        let window = press(&mut bot, window, 1).await?;
        let window = turn(&mut bot, window, 8, "Again").await?;
        let window = press(&mut bot, window, 0).await?;
        assert!(game_text(&mut bot).await?.contains("again ok"));

        // Denied: the page turn back shows that the click before it was
        // handled. After the grant the next text is the new event.
        engine.set_player_permission(bot.uuid(), EMIT_PERMISSION, false);
        let window = press(&mut bot, window, 0).await?;
        let window = turn(&mut bot, window, 1, "Greet").await?;
        engine.set_player_permission(bot.uuid(), EMIT_PERMISSION, true);
        press(&mut bot, window, 0).await?;
        assert!(game_text(&mut bot).await?.contains("greet ok"));

        // The hidden NPC stands there once the game shows it. Its click is an
        // event for the same game, which then takes it away.
        use atoll_wire::figures::FigurePacket;
        bot.move_to(x, y, z).await?;
        bot.look(0., 0.).await?;
        games.signal(played, "show", &guide.to_string());
        let event = bot
            .wait_for(
                |e| matches!(e, BotEvent::Figure(FigurePacket::Spawned { .. })),
                WAIT,
            )
            .await?;
        let BotEvent::Figure(FigurePacket::Spawned { entity, .. }) = event else {
            unreachable!()
        };
        // Its name arrives after the server knows that the bot sees it.
        bot.wait_for(
            |e| matches!(e, BotEvent::Figure(FigurePacket::Data { data, .. }) if data.name.is_some()),
            WAIT,
        )
        .await?;
        // Somebody in the lobby is not shown it and cannot click it. Clicks before the server has
        // the client loaded do not count, so the bot repeats them.
        let lobby = Bot::connect(engine.local_addr(), BotOptions::named("Lobby")).await?;
        let (_, shared) = commands.runtime.as_ref().context("no menu runtime")?;
        let refusals = || lock(shared).cast.stats().refused;
        let (before, deadline) = (refusals(), Instant::now() + WAIT);
        while refusals() == before {
            assert!(Instant::now() < deadline, "click from the lobby counted");
            lobby.interact(entity).await?;
            sleep(Duration::from_millis(250)).await;
        }
        lobby.disconnect().await?;
        assert_eq!(lock(shared).cast.stats().accepted, 0);
        bot.interact(entity).await?;
        assert!(game_text(&mut bot).await?.contains("greet ok"));
        games.signal(played, "remove", &guide.to_string());
        bot.wait_for(
            |e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&entity)),
            WAIT,
        )
        .await?;
        driver.abort();
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    #[test]
    fn rejected_requests_of_one_player_are_logged_once_per_interval() {
        let mut rejections = Rejections::default();
        let (busy, other) = (
            PlayerId(uuid::Uuid::from_u128(1)),
            PlayerId(uuid::Uuid::from_u128(2)),
        );
        let start = std::time::Instant::now();
        assert_eq!(rejections.report(busy, start), Some(0));
        for _ in 0..500 {
            assert_eq!(rejections.report(busy, start), None);
        }
        assert_eq!(rejections.report(other, start), Some(0));
        assert_eq!(rejections.report(busy, start + REPORT), Some(500));
        assert_eq!(rejections.0.len(), 1);
    }

    #[test]
    fn only_bindings_a_page_shows_can_change_it() -> Result<()> {
        let item = ContentId::generate();
        let page = |title: &str, label: &str| {
            json!({"title": {"translations": {}, "packaged": title}, "rows": 1, "slots": [
                {"index": 0, "item": item, "label":
                    {"translations": {"de": label}, "packaged": "Info"}}]})
        };
        let menu = menu(json!([
            page("Shop", "Info"),
            page(
                "Shop of <player>",
                "<color:gold><server_online:int> da</color>"
            ),
            page("<", "Info"),
        ]))?;
        let used: Vec<_> = menu.pages.iter().map(used).collect();
        let names = ["player".to_owned(), "server_online".to_owned()];
        assert_eq!(used[0], Some(BTreeSet::new()));
        assert_eq!(used[1], Some(BTreeSet::from(names)));
        assert_eq!(used[2], None);

        let values = |online: i64, time: &str| -> Values {
            [
                ("server_online".to_owned(), Value::Int(online)),
                ("time".to_owned(), Value::Text(time.to_owned())),
            ]
            .into()
        };
        let old = values(1, "10:00");
        let affects = |new: &Values| -> Vec<bool> {
            let page = |used: &Option<_>| affected(used.as_ref(), &old, new);
            used.iter().map(page).collect()
        };
        assert_eq!(affects(&values(1, "10:01")), [false, false, true]);
        assert_eq!(affects(&values(2, "10:00")), [false, true, true]);
        assert_eq!(affects(&old), [false, false, false]);
        Ok(())
    }

    #[test]
    fn arrow_names_follow_the_locale_or_the_client() {
        assert_eq!(arrow_name("de-AT", true), json!({"text": "Nächste Seite"}));
        assert_eq!(arrow_name("zh-TW", false), json!({"text": "上一頁"}));
        let client = json!({"translate": "book.page_button.previous"});
        assert_eq!(arrow_name("fi", false), client);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_open_page_follows_its_values_and_keeps_a_click_in_flight() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = engine(dir.path()).await?;
        let (shop, item) = (ContentId::generate(), ContentId::generate());
        let page = |name: &str| {
            json!({"title": {"translations": {}, "packaged": "Shop"}, "rows": 1, "slots": [
                {"index": 0, "item": item, "label": {"translations": {}, "packaged": name}}]})
        };
        let menu = menu(json!([page("<server_online:int> online"), page("Two")]))?;
        let content = only(BTreeMap::from([(shop, menu)]));
        let mut state = state(content);
        let (menus, mut events) = engine.install_menus();
        let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
        online(&engine, 1).await;
        let player = PlayerId(bot.uuid());
        state.show(&menus, player, shop, 0, "en".into())?;
        let window = menu_contents(&mut bot).await?;
        assert_eq!(window.name(0), Some("1 online"));

        // The engine accepts the click. Before the runtime handles it, the
        // page is refreshed. The click still turns the page, once.
        press(&mut bot, window, 8).await?;
        let click = timeout(WAIT, events.recv()).await?.context("events")?;
        assert_eq!(click.kind, MenuEventKind::Action(NEXT));
        let other = Bot::connect(engine.local_addr(), BotOptions::named("Other")).await?;
        online(&engine, 2).await;
        state.refresh(&menus);
        assert_eq!(contents(&mut bot).await?.name(0), Some("2 online"));
        state.event(&menus, click)?;
        assert_eq!(contents(&mut bot).await?.name(0), Some("Two"));
        // The same click again belongs to a page that is gone.
        state.event(&menus, click)?;
        assert_eq!(state.open.get(&player).map(|open| open.page), Some(1));

        // Nothing is sent when no shown text changed, and a viewer who left
        // is forgotten.
        let before = state.open.get(&player).map(|open| open.revision);
        other.disconnect().await?;
        online(&engine, 1).await;
        state.refresh(&menus);
        assert_eq!(state.open.get(&player).map(|open| open.revision), before);
        bot.disconnect().await?;
        online(&engine, 0).await;
        state.refresh(&menus);
        assert!(state.open.is_empty());
        engine.shutdown().await?;
        Ok(())
    }

    /// What a node writes after an exchange.
    fn answer(
        data: &std::path::Path,
        at: Timestamp,
        link: (atoll_types::InstanceId, u64),
        group_online: u32,
        answers: &[atoll_control::ClickAnswer],
    ) -> Result<()> {
        let file = atoll_control::LiveFile {
            at,
            values: atoll_control::LiveValues {
                reload: None,
                instance_id: link.0,
                generation: link.1,
                server: "lobby-1".into(),
                group: "lobby".into(),
                online: 7,
                group_online,
                destination_online: BTreeMap::new(),
                queue: BTreeMap::new(),
                answers: answers.to_vec(),
                lists: Vec::new(),
                commands: Default::default(),
                figures: Default::default(),
                deferred: Vec::new(),
            },
        };
        let next = data.join("next");
        std::fs::write(&next, serde_json::to_vec(&file)?)?;
        std::fs::rename(next, data.join(atoll_control::LIVE_FILE))?;
        Ok(())
    }

    async fn system(bot: &mut Bot, text: &str) -> Result<()> {
        bot.wait_for(
            |e| matches!(e, BotEvent::SystemMessage(told) if told.contains(text)),
            WAIT,
        )
        .await
        .with_context(|| format!("waiting for {text:?}"))?;
        Ok(())
    }

    /// Click once and wait for the new contents and for this text in the chat,
    /// which may come in any order.
    async fn press_told(bot: &mut Bot, window: Window, slot: i16, text: &str) -> Result<Window> {
        bot.click_window(window.id, window.state, slot, 0, ClickMode::Pickup)
            .await?;
        let (mut next, mut told) = (None, false);
        while next.is_none() || !told {
            let event = bot
                .wait_for(
                    |e| match e {
                        BotEvent::SystemMessage(line) => line.contains(text),
                        BotEvent::Window(WindowPacket::Content { window, .. }) => *window != 0,
                        _ => false,
                    },
                    WAIT,
                )
                .await
                .with_context(|| format!("contents: {}, {text:?}: {told}", next.is_some()))?;
            match event {
                BotEvent::Window(WindowPacket::Content {
                    window,
                    state,
                    slots,
                    ..
                }) => {
                    next = Some(Window {
                        id: window,
                        state,
                        slots,
                    });
                }
                _ => told = true,
            }
        }
        next.context("no contents")
    }

    fn click_files(data: &std::path::Path) -> Result<Vec<atoll_control::MenuClick>> {
        let mut clicks = Vec::new();
        for entry in std::fs::read_dir(data.join(atoll_control::CLICKS_DIR))? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                clicks.push(serde_json::from_slice(&std::fs::read(path)?)?);
            }
        }
        Ok(clicks)
    }

    #[test]
    fn first_visit_files_keep_the_originating_arrival_before_the_first_report() -> Result<()> {
        let data = tempfile::tempdir()?;
        let link = (atoll_types::InstanceId::generate(), 1);
        let mut network = Network::open(data.path(), link)?;
        let player = PlayerId(Default::default());
        let release = ReleaseId::generate();
        let scene = ContentId::generate();
        let mut send = |arrival| {
            let (answer, response) = tokio::sync::oneshot::channel();
            network.visit(atoll_pumpkin::SceneVisit {
                player,
                arrival: Some(arrival),
                scene,
                release,
                answer,
            })?;
            Ok::<_, anyhow::Error>(response)
        };
        let old = SessionEpoch::generate();
        let new = SessionEpoch::generate();
        let mut abandoned = send(old)?;
        let mut current = send(new)?;
        let mut files = click_files(data.path())?;
        files.sort_by_key(|click| click.sequence);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].arrival, Some(old));
        assert_eq!(files[1].arrival, Some(new));
        assert!(
            files
                .iter()
                .all(|click| click.menu == Some(scene) && click.release == Some(release))
        );
        answer(
            data.path(),
            Timestamp::now(),
            link,
            1,
            &[
                atoll_control::ClickAnswer {
                    sequence: files[1].sequence,
                    outcome: atoll_control::ClickOutcome::Done,
                },
                atoll_control::ClickAnswer {
                    sequence: files[0].sequence,
                    outcome: atoll_control::ClickOutcome::Expired,
                },
            ],
        )?;
        network.read();
        assert!(network.answers().is_empty());
        assert_eq!(
            current.try_recv()?,
            atoll_pumpkin::SceneVisitDecision::First
        );
        assert!(matches!(
            abandoned.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        ));
        Ok(())
    }

    #[test]
    fn queued_click_files_and_replies_keep_their_own_visit() -> Result<()> {
        let data = tempfile::tempdir()?;
        let link = (atoll_types::InstanceId::generate(), 1);
        let mut network = Network::open(data.path(), link)?;
        answer(data.path(), Timestamp::now(), link, 1, &[])?;
        network.read();
        let player = PlayerId(Default::default());
        let slot = (ContentId::generate(), 0, 0);
        let visits = [
            Some(SessionEpoch::generate()),
            Some(SessionEpoch::generate()),
        ];
        for arrival in visits {
            network.click(player, arrival, None, slot, Purpose::Click)?;
        }
        let mut files = click_files(data.path())?;
        files.sort_by_key(|click| click.sequence);
        assert_eq!(
            files.iter().map(|click| click.arrival).collect::<Vec<_>>(),
            visits
        );
        let answers: Vec<_> = files
            .iter()
            .rev()
            .map(|click| atoll_control::ClickAnswer {
                sequence: click.sequence,
                outcome: atoll_control::ClickOutcome::Done,
            })
            .collect();
        answer(data.path(), Timestamp::now(), link, 1, &answers)?;
        network.read();
        let ended = network.answers();
        let told: Vec<_> = ended
            .iter()
            .map(|ended| {
                assert_eq!(ended.player, player);
                assert!(matches!(ended.reply, crate::network::Reply::Told("Done.")));
                ended.arrival
            })
            .collect();
        assert_eq!(told, [visits[1], visits[0]]);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn part_and_reward_clicks_send_only_the_permitted_slot_and_release() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("link");
        std::fs::create_dir(&data)?;
        let link = (atoll_types::InstanceId::generate(), 3);
        let release = ReleaseId::generate();
        let engine = engine(&dir.path().join("engine")).await?;
        let (menus, _events) = engine.install_menus();
        let bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
        online(&engine, 1).await;
        let player = PlayerId(bot.uuid());
        let mut network = Network::open(&data, link)?;
        answer(&data, Timestamp::now(), link, 1, &[])?;
        network.read();
        let mut state = State::new(Content::default(), None, None, Some(release), network);
        let menu = ContentId::generate();
        let actions = [
            (
                EMIT_PERMISSION,
                Action::Interact {
                    family: "events.session".into(),
                    entry: ContentId::generate(),
                    action: "join".into(),
                    place: None,
                },
            ),
            (
                KIT_PERMISSION,
                Action::GiveReward {
                    reward: ContentId::generate(),
                },
            ),
        ];
        for (index, (permission, action)) in actions.into_iter().enumerate() {
            let source = Source {
                arrival: menus.arrival(player),
                entry: menu,
                page: 1,
                slot: u8::try_from(index)?,
                window: true,
            };
            engine.set_player_permission(bot.uuid(), permission, false);
            assert!(state.act(&menus, player, action.clone(), source).is_err());
            assert_eq!(click_files(&data)?.len(), index);
            engine.set_player_permission(bot.uuid(), permission, true);
            assert!(state.act(&menus, player, action, source)?.is_none());
            let mut files = click_files(&data)?;
            assert_eq!(files.len(), index + 1);
            files.sort_by_key(|click| click.sequence);
            let click = &files[index];
            assert_eq!((click.player, click.arrival), (player, source.arrival));
            assert_eq!((click.instance_id, click.generation), link);
            assert_eq!(click.release, Some(release));
            let place = (click.menu, click.page, click.slot);
            assert_eq!(place, (Some(menu), 1, source.slot));
        }
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn values_and_clicks_travel_through_the_node_and_end_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("link");
        std::fs::create_dir(&data)?;
        let engine = engine(&dir.path().join("engine")).await?;
        let link = (atoll_types::InstanceId::generate(), 4);
        let (shop, settings, item) = (
            ContentId::generate(),
            ContentId::generate(),
            ContentId::generate(),
        );
        let text = |packaged: &str| json!({"translations": {}, "packaged": packaged});
        let menu = menu(json!([{"title": text("Shop"), "rows": 1, "slots": [
            {"index": 0, "item": item, "label": text("<group>: <group_online:int> of <online:int>")},
            {"index": 3, "item": item, "label": text("Duel"),
                "action": {"kind": "transfer", "network": settings, "route": "duel"}}]}]))?;
        let content = Content {
            menus: BTreeMap::from([(shop, menu)]),
            settings: BTreeMap::from([(
                settings,
                serde_json::from_value(json!({"routes":
                    {"duel": atoll_types::GroupId::generate()}}))?,
            )]),
            ..Content::default()
        };
        let state = State::new(content, None, None, None, Network::open(&data, link)?);
        let mut commands = start(&engine, state, None, None, None);
        let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
        online(&engine, 1).await;
        let player = PlayerId(bot.uuid());
        let open = Command::Open {
            player,
            menu: shop,
            page: 0,
            locale: None,
        };
        let line = format!("{PREFIX}{}", serde_json::to_string(&open)?);
        assert!(commands.handle(&line, |_| None)?);
        let mut window = menu_contents(&mut bot).await?;
        assert_eq!(window.name(0), Some("–: – of –"));

        // Nobody could carry this out, so the click is refused at once.
        window = press_told(&mut bot, window, 3, UNAVAILABLE).await?;
        assert_eq!(click_files(&data)?, []);

        // Values for another lifetime or from long ago stay unknown. The open
        // page follows the current ones by itself.
        let now = Timestamp::now();
        let old = now.checked_sub(Duration::from_secs(60)).context("time")?;
        answer(&data, now, (link.0, 3), 1, &[])?;
        sleep(REFRESH * 2).await;
        answer(&data, old, link, 2, &[])?;
        sleep(REFRESH * 2).await;
        answer(&data, now, link, 3, &[])?;
        while window.name(0) != Some("lobby: 3 of 7") {
            assert_eq!(window.name(0), Some("–: – of –"));
            window = contents(&mut bot).await?;
        }

        // Without the node the click goes nowhere. With it there is one file.
        engine.set_player_permission(bot.uuid(), TRANSFER_PERMISSION, false);
        window = press_told(&mut bot, window, 3, NOT_ALLOWED).await?;
        assert_eq!(click_files(&data)?, []);
        engine.set_player_permission(bot.uuid(), TRANSFER_PERMISSION, true);
        press(&mut bot, window, 3).await?;
        let started = Instant::now();
        let clicks = loop {
            let clicks = click_files(&data)?;
            if !clicks.is_empty() {
                break clicks;
            }
            assert!(started.elapsed() < WAIT, "no click file");
            sleep(Duration::from_millis(20)).await;
        };
        let [click] = clicks.as_slice() else {
            panic!("{clicks:?}");
        };
        assert_eq!((click.instance_id, click.generation), link);
        assert_eq!((click.player, click.menu), (player, Some(shop)));
        assert_eq!((click.page, click.slot), (0, 3));

        // The control plane repeats an answer for a while. It is told once.
        let ended = atoll_control::ClickAnswer {
            sequence: click.sequence,
            outcome: atoll_control::ClickOutcome::Full,
        };
        answer(&data, Timestamp::now(), link, 3, &[ended])?;
        system(&mut bot, "There is no free place").await?;
        sleep(REFRESH * 2).await;
        let repeated = bot
            .wait_for(
                |e| matches!(e, BotEvent::SystemMessage(told) if told.contains("no free place")),
                Duration::from_secs(1),
            )
            .await;
        assert!(repeated.is_err());
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_kit_comes_whole_once_per_click_and_waits_for_its_cooldown() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = engine(dir.path()).await?;
        let (shop, kit, free, item) = (
            ContentId::generate(),
            ContentId::generate(),
            ContentId::generate(),
            ContentId::generate(),
        );
        let set = serde_json::from_value(json!({
            "assets": {},
            "entries": [{"id": item, "key": "demo:gem", "schema_version": 1,
                "definition": {"kind": "item", "data": {
                    "display_name": [{"text": "Gem"}], "material": "minecraft:emerald",
                    "components": {"max_stack_size": 16}}}}]
        }))?;
        let registry = ItemRegistry::compile(&set, &BTreeMap::new())
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        engine.install_items(Arc::new(registry), "en").await?;
        let entries = |slots: std::ops::Range<u8>| -> Vec<Json> {
            slots
                .map(|slot| {
                    json!({"id": format!("kitentry_01J0000000000000000000{:04}", slot),
                        "slot": slot, "item": item, "quantity": 2})
                })
                .collect()
        };
        let text = |packaged: &str| json!({"translations": {}, "packaged": packaged});
        let slot = |index: u8, kit: ContentId| {
            json!({"index": index, "item": item, "label": text("Kit"),
                "action": {"kind": "give_kit", "kit": kit}})
        };
        let menu = menu(
            json!([{"title": text("Shop"), "rows": 1, "slots": [slot(0, kit), slot(1, free)]}]),
        )?;
        let content = Content {
            menus: BTreeMap::from([(shop, menu)]),
            kits: BTreeMap::from([
                (
                    kit,
                    serde_json::from_value(json!({"inventory_slots": 36,
                        "entries": entries(3..5), "cooldown_seconds": 600}))?,
                ),
                (
                    free,
                    serde_json::from_value(json!({"inventory_slots": 36,
                        "entries": entries(0..20)}))?,
                ),
            ]),
            ..Content::default()
        };
        let mut commands = start(&engine, state(content), None, None, None);
        let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
        online(&engine, 1).await;
        let open = Command::Open {
            player: PlayerId(bot.uuid()),
            menu: shop,
            page: 0,
            locale: None,
        };
        let line = format!("{PREFIX}{}", serde_json::to_string(&open)?);
        assert!(commands.handle(&line, |_| None)?);
        let window = menu_contents(&mut bot).await?;

        // A lost permission gives nothing.
        engine.set_player_permission(bot.uuid(), KIT_PERMISSION, false);
        let window = press_told(&mut bot, window, 0, NOT_ALLOWED).await?;
        engine.set_player_permission(bot.uuid(), KIT_PERMISSION, true);
        assert_eq!(engine.inventory(bot.uuid())?.len(), 0);

        // The stacks land in their slots, and a second click has to wait.
        let window = press_told(&mut bot, window, 0, "You received the kit").await?;
        assert_eq!(
            engine
                .inventory(bot.uuid())?
                .into_keys()
                .collect::<Vec<_>>(),
            [3, 4]
        );
        let window = press_told(&mut bot, window, 0, "You can get this kit again in").await?;
        assert_eq!(engine.inventory(bot.uuid())?.len(), 2);

        // Taken slots are avoided. Without room for all, nothing is given.
        let window = press_told(&mut bot, window, 1, "You received the kit").await?;
        assert_eq!(engine.inventory(bot.uuid())?.len(), 22);
        press_told(&mut bot, window, 1, "not enough room").await?;
        assert_eq!(engine.inventory(bot.uuid())?.len(), 22);
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_burst_of_joins_reaches_an_open_page_in_few_updates() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = engine(dir.path()).await?;
        let (shop, item) = (ContentId::generate(), ContentId::generate());
        let menu = menu(json!([
            {"title": {"translations": {}, "packaged": "Shop"}, "rows": 1, "slots": [
                {"index": 0, "item": item, "label":
                    {"translations": {}, "packaged": "<server_online:int> online"}}]}
        ]))?;
        let content = only(BTreeMap::from([(shop, menu)]));
        let mut commands = start(&engine, state(content), None, None, None);
        let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
        online(&engine, 1).await;
        let open = Command::Open {
            player: PlayerId(bot.uuid()),
            menu: shop,
            page: 0,
            locale: None,
        };
        let line = format!("{PREFIX}{}", serde_json::to_string(&open)?);
        assert!(commands.handle(&line, |_| None)?);
        assert_eq!(menu_contents(&mut bot).await?.name(0), Some("1 online"));
        let started = Instant::now();
        let mut others = Vec::new();
        for name in ["Ada", "Ben", "Cam", "Dee"] {
            others.push(Bot::connect(engine.local_addr(), BotOptions::named(name)).await?);
        }
        let mut updates = 1;
        while contents(&mut bot).await?.name(0) != Some("5 online") {
            updates += 1;
        }
        let limit = started.elapsed().as_secs() + 2;
        assert!(
            updates <= limit,
            "{updates} updates, at most {limit} expected"
        );
        for other in others {
            other.disconnect().await?;
        }
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    #[test]
    fn a_button_whose_item_has_no_model_shows_the_vanilla_item() -> Result<()> {
        let (plain, modeled) = (ContentId::generate(), ContentId::generate());
        let set: atoll_content::ContentSet = serde_json::from_value(json!({
            "assets": {"demo:coin.json": "a".repeat(64)},
            "entries": [
                {"id": plain, "key": "demo:blade", "schema_version": 1,
                    "definition": {"kind": "item", "data": {
                        "display_name": [{"text": "Blade"}], "material": "minecraft:iron_sword"}}},
                {"id": modeled, "key": "demo:coin", "schema_version": 1,
                    "definition": {"kind": "item", "data": {
                        "display_name": [{"text": "Coin"}], "material": "minecraft:paper",
                        "model": {"path": "demo:coin.json", "hash": "a".repeat(64)}}}},
            ]
        }))?;
        let selectors = BTreeMap::from([(modeled, "demo:coin".parse()?)]);
        let items = ItemRegistry::compile(&set, &selectors)
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let text = |packaged: &str| json!({"translations": {}, "packaged": packaged});
        let menu: Menu = serde_json::from_value(json!({
            "locales": {"network_default": "en", "required": [], "fallbacks": {}},
            "pages": [{"title": text("Shop"), "rows": 1, "slots": [
                {"index": 0, "item": plain, "label": text("Buy blade")},
                {"index": 1, "item": modeled, "label": text("Buy coin")}]}],
        }))?;
        let page = menu
            .render_page(0, "en", &Values::new())
            .map_err(|p| anyhow::anyhow!("{}: {}", p.path, p.message))?;
        // Without the pack the icon is the plain material, with its name.
        for (pack, model) in [(true, Some("demo:coin")), (false, None)] {
            let view = window(&page, Some(&items), None, "en", pack);
            let shown: Vec<_> = view
                .slots
                .iter()
                .map(|slot| (slot.item.as_str(), slot.model.as_deref()))
                .collect();
            assert_eq!(
                shown,
                [("minecraft:iron_sword", None), ("minecraft:paper", model)]
            );
            assert!(view.slots[1].name.to_string().contains("Buy coin"));
        }
        Ok(())
    }

    #[test]
    fn paging_controls_never_cover_authored_slots() {
        let full = |rows: u8| MenuView {
            title: json!({"text": ""}),
            rows,
            list: false,
            slots: (0..rows * 9)
                .map(|index| MenuStack {
                    index,
                    item: "minecraft:paper".into(),
                    model: None,
                    count: 1,
                    name: json!({"text": ""}),
                    lines: Vec::new(),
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
        assert!(add_paging(&mut view, 1, 3, "en"));
        assert_eq!(
            (view.rows, controls(&view)),
            (3, vec![(18, PREVIOUS), (26, NEXT)])
        );
        let mut view = full(6);
        assert!(!add_paging(&mut view, 1, 3, "en"));
        assert_eq!((view.rows, controls(&view)), (6, vec![]));
        // A single page gets no controls and no extra row.
        let mut view = full(1);
        assert!(add_paging(&mut view, 0, 1, "en"));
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
        let now = "2026-12-22T09:05:59Z".parse().unwrap();
        let player = PlayerId(uuid::Uuid::from_u128(1));
        let window = |end: &str| {
            let settings = json!({"routes": {}, "maintenance": {"message": ContentId::generate(),
                "starts_at": "2026-12-22T09:00:00Z", "ends_at": end}});
            state(Content {
                settings: BTreeMap::from([(
                    ContentId::generate(),
                    serde_json::from_value(settings).unwrap(),
                )]),
                ..Content::default()
            })
        };
        for (end, open) in [
            ("2026-12-22T09:05:59Z", false),
            ("2026-12-22T09:06:00Z", true),
        ] {
            let values = bindings(viewer.clone(), now, player, &window(end));
            assert_eq!(values["maintenance"], Value::Bool(open));
        }
        let values = bindings(viewer, now, player, &state(Content::default()));
        // Every declared binding has a value, known or not.
        let kinds: BTreeMap<_, _> = values.iter().map(|(n, v)| (n.clone(), v.kind())).collect();
        assert_eq!(&kinds, types);
        assert_eq!(values["online"], Value::Unknown(Kind::Int));
        assert_eq!(values["maintenance"], Value::Bool(false));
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
