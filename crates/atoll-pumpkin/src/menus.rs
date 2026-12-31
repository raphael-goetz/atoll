//! Server-owned inventory menus. The host renders a [`MenuView`] (title,
//! rows, decorative stacks and the action ID of each clickable slot) and the
//! engine shows it in a generic chest window. Stacks never move: every click,
//! drag, shift-click, hotbar swap, throw and clone is answered with a full
//! resync. Only a plain left click on a slot with an action, made against
//! contents that offered the current actions, reports that action, once,
//! together with the server-owned view revision. Patch P064 exposes the state
//! ID the client clicked against.

mod bedrock;

use std::{
    any::Any,
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use atoll_types::{PlayerId, ReleaseId, players::SessionEpoch};
use pumpkin_core::{entity::player::Player, server::Server};
use pumpkin_data::{
    data_component_impl::{CustomNameImpl, ItemModelImpl, LoreImpl},
    item::Item,
    item_stack::ItemStack,
    screen::WindowType,
};
use pumpkin_inventory::{
    Inventory,
    inventory::SimpleInventory,
    player::player_inventory::PlayerInventory,
    screen_handler::{InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour},
    slot::NormalSlot,
};
use pumpkin_protocol::java::server::play::SlotActionType;
use pumpkin_util::{
    GameMode,
    permission::{Permission, PermissionDefault},
    text::TextComponent,
};
use serde_json::Value as Json;
use tokio::sync::mpsc;
use tracing::warn;
use uuid::Uuid;

use crate::{EngineError, RunningEngine};

/// One displayed stack.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuStack {
    /// Zero-based row-major slot.
    pub index: u8,
    /// Vanilla item shown, such as `minecraft:paper`.
    pub item: String,
    /// `minecraft:item_model` for a custom icon from the release's pack.
    pub model: Option<String>,
    /// Stack count, 1 to 64.
    pub count: u8,
    /// Java text component for the stack name.
    pub name: Json,
    /// Java text components below the name, one per line.
    pub lines: Vec<Json>,
    /// Action reported for a valid click. Absent for decoration.
    pub action: Option<u32>,
}

/// A complete window as the host rendered it for one viewer.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuView {
    /// Java text component for the window title, including any background
    /// glyphs from the font allocator.
    pub title: Json,
    /// Number of nine-slot rows, 1 to 6.
    pub rows: u8,
    /// The slots are entries to read one after the other, not a picture. A
    /// client with a list of its own shows them there with all their lines,
    /// and a stack without an action as text above them.
    pub list: bool,
    /// Occupied slots.
    pub slots: Vec<MenuStack>,
}

/// What happened in an open menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuEventKind {
    /// A valid click on a slot bound to this action.
    Action(u32),
    /// A click was refused: stale, not a plain click, or on an unbound slot.
    /// Clicks above the player's allowance report nothing at all.
    Refused,
    /// The viewer closed the window or another window replaced it.
    Closed,
}

/// One event of a menu session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuEvent {
    /// Viewer.
    pub player: PlayerId,
    /// Reservation that opened this window, absent on unmanaged servers.
    pub arrival: Option<SessionEpoch>,
    /// Server-owned view revision the event refers to. Never used twice, so
    /// a late event of a closed window cannot match a newer one.
    pub revision: u64,
    /// Outcome.
    pub kind: MenuEventKind,
}

/// A menu operation was refused.
#[derive(Debug, thiserror::Error)]
pub enum MenuError {
    /// The engine stopped.
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// The viewer is not online.
    #[error("viewer offline")]
    Offline,
    /// The viewer has no menu of this runtime open.
    #[error("no menu open")]
    NotOpen,
    /// The view is malformed: rows, slot index, count or item.
    #[error("invalid menu view: {0}")]
    Invalid(&'static str),
}

/// Permission node to open a menu with an item or from another menu. Granted
/// by default. Deny it per player with [`RunningEngine::set_player_permission`].
pub const OPEN_PERMISSION: &str = "atoll:menu.open";

/// Permission node to send a game event with a menu click. Granted by default,
/// deniable per player like [`OPEN_PERMISSION`].
pub const EMIT_PERMISSION: &str = "atoll:menu.emit";

/// Permission node to be moved to another group with a menu click. Granted by
/// default, deniable per player like [`OPEN_PERMISSION`].
pub const TRANSFER_PERMISSION: &str = "atoll:menu.transfer";

/// Permission node to start an approved operation with a menu click. Granted
/// by default, deniable per player like [`OPEN_PERMISSION`].
pub const OPERATION_PERMISSION: &str = "atoll:menu.operation";

/// Permission node to receive a kit with a menu click. Granted by default,
/// deniable per player like [`OPEN_PERMISSION`].
pub const KIT_PERMISSION: &str = "atoll:menu.kit";

/// What this server knows about a viewer, for text bound in a menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuViewer {
    /// Current profile name.
    pub name: String,
    /// The viewer is in spectator mode.
    pub spectator: bool,
    /// Players on this server, the viewer included.
    pub server_online: usize,
    /// Client locale as a canonical tag such as `de-AT`.
    pub locale: Option<String>,
}

/// Menu actions one player may cause per second.
const RATE: f64 = 10.0;

/// Actions a player who paused may cause at once.
const BURST: f64 = 10.0;

/// Shortest time between two log lines about one player over the limit.
const REPORT: Duration = Duration::from_secs(30);

struct Allowance {
    left: f64,
    at: Instant,
    dropped: u32,
    reported: Option<Instant>,
}

/// What each player may still cause. Checked before anything is queued, since
/// all players of a server share the queues behind it.
#[derive(Default)]
struct Limits(Mutex<HashMap<Uuid, Allowance>>);

impl Limits {
    fn admit(&self, player: Uuid, now: Instant) -> bool {
        let mut players = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !players.contains_key(&player) {
            // Whoever was quiet this long has a full allowance again.
            players.retain(|_, a| now.saturating_duration_since(a.at) < REPORT);
        }
        let allowance = players.entry(player).or_insert(Allowance {
            left: BURST,
            at: now,
            dropped: 0,
            reported: None,
        });
        let passed = now.saturating_duration_since(allowance.at).as_secs_f64();
        allowance.left = (allowance.left + passed * RATE).min(BURST);
        allowance.at = now;
        if allowance.left >= 1.0 {
            allowance.left -= 1.0;
            return true;
        }
        allowance.dropped = allowance.dropped.saturating_add(1);
        if allowance
            .reported
            .is_none_or(|last| now.saturating_duration_since(last) >= REPORT)
        {
            warn!(
                dropped = allowance.dropped,
                "a player causes too many menu actions, the excess is ignored"
            );
            allowance.dropped = 0;
            allowance.reported = Some(now);
        }
        false
    }
}

/// Cloneable handle to the menu runtime of one engine.
#[derive(Clone)]
pub struct Menus {
    server: Weak<Server>,
    visits: Arc<crate::transport::Visits>,
    events: mpsc::UnboundedSender<MenuEvent>,
    open: Arc<OpenMenus>,
    revisions: Arc<AtomicU64>,
    limits: Arc<Limits>,
}

impl std::fmt::Debug for Menus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Menus").finish_non_exhaustive()
    }
}

/// The open menu of each viewer, removed when its window closes.
#[derive(Default)]
struct OpenMenus(Mutex<HashMap<Uuid, Arc<Mutex<MenuHandler>>>>);

impl OpenMenus {
    // Never lock a handler while holding this: a closing handler comes here.
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Arc<Mutex<MenuHandler>>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forget a closed handler, but not the one that replaced it.
    fn forget(&self, viewer: PlayerId, closed: *const ()) {
        let mut open = self.lock();
        if open
            .get(&viewer.0)
            .is_some_and(|handler| address(handler) == closed)
        {
            open.remove(&viewer.0);
        }
    }
}

fn address<T: ?Sized>(handler: &Arc<Mutex<T>>) -> *const () {
    Arc::as_ptr(handler).cast()
}

/// Whether the engine still shows this handler to the player.
fn is_current(player: &Player, handler: &Arc<Mutex<MenuHandler>>) -> bool {
    let current = player
        .current_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    address(&current) == address(handler)
}

struct MenuHandler {
    presentation: Option<Box<bedrock::Window>>,
    this: Weak<Mutex<MenuHandler>>,
    open: Weak<OpenMenus>,
    behaviour: ScreenHandlerBehaviour,
    inventory: Arc<SimpleInventory>,
    actions: BTreeMap<usize, u32>,
    /// Oldest engine state ID a click may name. Raised when the actions
    /// change and by every click that ran one, so none runs twice.
    since: i32,
    revision: u64,
    rows: u8,
    title: Json,
    viewer: PlayerId,
    arrival: Option<SessionEpoch>,
    events: mpsc::UnboundedSender<MenuEvent>,
    limits: Arc<Limits>,
    closed: bool,
}

fn window(rows: u8) -> Option<WindowType> {
    Some(match rows {
        1 => WindowType::Generic9x1,
        2 => WindowType::Generic9x2,
        3 => WindowType::Generic9x3,
        4 => WindowType::Generic9x4,
        5 => WindowType::Generic9x5,
        6 => WindowType::Generic9x6,
        _ => return None,
    })
}

fn locale(player: &Player) -> Option<String> {
    let raw = player.config.load().locale.replace('_', "-");
    atoll_content::rich_text::normalize_locale(&raw)
}

fn component(json: &Json) -> Result<TextComponent, MenuError> {
    serde_json::from_value(json.clone()).map_err(|_| MenuError::Invalid("text component"))
}

/// Engine state IDs count up to this value and start again at 0.
const STATES: i32 = 0x7fff;

type Rendered = (Vec<(usize, ItemStack)>, BTreeMap<usize, u32>);

fn render(view: &MenuView) -> Result<Rendered, MenuError> {
    window(view.rows).ok_or(MenuError::Invalid("rows"))?;
    let size = usize::from(view.rows) * 9;
    let mut stacks = Vec::with_capacity(view.slots.len());
    let mut actions = BTreeMap::new();
    for slot in &view.slots {
        let index = usize::from(slot.index);
        if index >= size || stacks.iter().any(|(i, _)| *i == index) {
            return Err(MenuError::Invalid("slot index"));
        }
        if !(1..=64).contains(&slot.count) {
            return Err(MenuError::Invalid("count"));
        }
        let item = Item::from_registry_key(&slot.item).ok_or(MenuError::Invalid("item"))?;
        let mut stack = ItemStack::new(slot.count, item);
        stack.set_data_component(CustomNameImpl {
            name: component(&slot.name)?,
        });
        if !slot.lines.is_empty() {
            stack.set_data_component(LoreImpl {
                lines: slot.lines.iter().map(component).collect::<Result<_, _>>()?,
            });
        }
        if let Some(model) = &slot.model {
            stack.set_data_component(ItemModelImpl {
                id: model.clone().into(),
            });
            // Otherwise the item hook refuses clicks on a custom item's model.
            stack.set_data_component(crate::items::icon());
        }
        stacks.push((index, stack));
        if let Some(action) = slot.action {
            actions.insert(index, action);
        }
    }
    Ok((stacks, actions))
}

impl MenuHandler {
    fn fill(&mut self, stacks: Vec<(usize, ItemStack)>) {
        for i in 0..self.inventory.size() {
            self.inventory.set_stack(i, ItemStack::EMPTY.clone());
        }
        for (index, stack) in stacks {
            self.inventory.set_stack(index, stack);
        }
    }

    fn state(&self) -> i32 {
        self.behaviour.revision.load(Ordering::Relaxed) as i32 & STATES
    }

    /// Whether the actions are still those the client saw in this state.
    fn is_fresh(&self, click: i32) -> bool {
        let age = |state: i32| self.state().wrapping_sub(state) & STATES;
        (0..=STATES).contains(&click) && age(click) <= age(self.since)
    }

    /// Send the contents. Clicks against earlier ones stay valid only if
    /// asked for, and not long enough for the state counter to come round.
    fn sync(&mut self, keep: bool) {
        if let Some(window) = &mut self.presentation {
            let sync_id = self.behaviour.sync_id;
            window.draw(&self.inventory, &self.actions, sync_id, keep);
            return;
        }
        self.sync_state();
        let state = self.state();
        if !keep || state.wrapping_sub(self.since) & STATES > STATES / 2 {
            self.since = state;
        }
    }

    fn select(&mut self, index: Option<usize>) {
        if self.closed {
            return;
        }
        let action = index.and_then(|i| self.actions.get(&i)).copied();
        let admitted = self.limits.admit(self.viewer.0, Instant::now());
        if admitted {
            self.emit(action.map_or(MenuEventKind::Refused, MenuEventKind::Action));
        }
        // Undo every prediction. A successful click retires the view's tokens.
        *self
            .behaviour
            .cursor_stack
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = ItemStack::EMPTY.clone();
        self.sync(!admitted || action.is_none());
    }

    fn emit(&self, kind: MenuEventKind) {
        let _ = self.events.send(MenuEvent {
            player: self.viewer,
            arrival: self.arrival,
            revision: self.revision,
            kind,
        });
    }
}

impl ScreenHandler for MenuHandler {
    fn bedrock_menu(&mut self) -> Option<&mut dyn pumpkin_inventory::screen_handler::BedrockMenu> {
        self.presentation.as_ref()?;
        Some(self)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.behaviour
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.behaviour
    }

    /// Games offer menus to eliminated players.
    fn serves_spectators(&self) -> bool {
        true
    }

    fn quick_move(&mut self, _: &dyn InventoryPlayer, _: i32) -> ItemStack {
        ItemStack::EMPTY.clone()
    }

    fn on_slot_click(
        &mut self,
        slot_index: i32,
        button: i32,
        action_type: SlotActionType,
        _: &dyn InventoryPlayer,
    ) {
        let click = self.behaviour.click_revision.take();
        let fresh = click.is_some_and(|click| self.is_fresh(click));
        self.select(
            (fresh && action_type == SlotActionType::Pickup && button == 0 && slot_index >= 0)
                .then_some(slot_index as usize),
        );
    }

    fn on_closed(&mut self, _: &dyn InventoryPlayer) {
        if let Some(window) = &mut self.presentation {
            window.close();
        }
        // The cursor never holds a menu stack, so nothing is handed out.
        *self
            .behaviour
            .cursor_stack
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = ItemStack::EMPTY.clone();
        if let Some(open) = self.open.upgrade() {
            open.forget(self.viewer, self.this.as_ptr().cast());
        }
        if !self.closed {
            self.closed = true;
            self.emit(MenuEventKind::Closed);
        }
    }
}

impl Menus {
    fn server(&self) -> Result<Arc<Server>, MenuError> {
        self.server
            .upgrade()
            .ok_or(MenuError::Engine(EngineError::InvalidConfig(
                "engine stopped",
            )))
    }

    fn player(&self, viewer: PlayerId) -> Result<Arc<Player>, MenuError> {
        self.server()?
            .get_player_by_uuid(viewer.0)
            .ok_or(MenuError::Offline)
    }

    /// Current visit for feedback about a click, absent outside managed play.
    pub fn arrival(&self, viewer: PlayerId) -> Option<SessionEpoch> {
        let player = self.player(viewer).ok()?;
        self.visits.arrival(&player)
    }

    /// Current values for text bound to this viewer.
    pub fn viewer(&self, viewer: PlayerId) -> Result<MenuViewer, MenuError> {
        self.viewer_batch()(viewer)
    }

    /// Resolve viewers for one refresh. Count the roster only on the first
    /// successful lookup. Names, languages and presence remain per player.
    pub fn viewer_batch(&self) -> impl Fn(PlayerId) -> Result<MenuViewer, MenuError> + '_ {
        let online = std::cell::OnceCell::new();
        move |viewer: PlayerId| {
            let server = self.server()?;
            let player = server
                .get_player_by_uuid(viewer.0)
                .ok_or(MenuError::Offline)?;
            Ok(MenuViewer {
                name: player.gameprofile.name.clone(),
                spectator: player.gamemode.load() == GameMode::Spectator,
                server_online: *online.get_or_init(|| server.get_player_count()),
                locale: locale(&player),
            })
        }
    }

    /// Take one action from a player's allowance of ten a second, which
    /// clicks use too. Ask before queueing work a player caused another way,
    /// and drop it on `false`. Logs at most one line per player and 30 s.
    pub fn admit(&self, player: PlayerId) -> bool {
        self.limits.admit(player.0, Instant::now())
    }

    /// Whether an online player holds a permission node now.
    pub fn allows(&self, viewer: PlayerId, node: &str) -> bool {
        let (Ok(server), Ok(player)) = (self.server(), self.player(viewer)) else {
            return false;
        };
        let level = player.permission_lvl.load();
        server
            .permission_manager
            .has_permission(&viewer.0, node, level)
    }

    /// Send one line of system chat to a player who is still here.
    pub fn tell(&self, player: PlayerId, text: &str) {
        if let Ok(player) = self.player(player) {
            player.send_system_message(&TextComponent::text(text.to_owned()));
        }
    }

    /// Send a click result only to the connection that made the click.
    pub fn tell_visit(&self, viewer: PlayerId, arrival: Option<SessionEpoch>, text: &str) {
        if let Ok(player) = self.player(viewer)
            && self.visits.arrival(&player) == arrival
        {
            player.send_system_message(&TextComponent::text(text.to_owned()));
        }
    }

    /// Whether the player's client has this release's base pack. The proxy
    /// reports it per connection. A server without a proxy that delivers
    /// packs cannot know and assumes that players have the pack.
    pub fn sees_pack(&self, player: PlayerId, release: Option<ReleaseId>) -> bool {
        self.server().is_ok_and(|server| {
            server.pack_channel.get().is_none()
                || release.is_some_and(|release| {
                    crate::packs::current(&server, player)
                        .is_some_and(|gate| crate::packs::usable(&gate, release))
                })
        })
    }

    fn next_revision(&self) -> u64 {
        self.revisions.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Open a menu, replacing any open window. Returns its view revision.
    /// Revisions increase over all windows of this runtime.
    pub fn open(&self, viewer: PlayerId, view: &MenuView) -> Result<u64, MenuError> {
        let (stacks, actions) = render(view)?;
        let window = window(view.rows).ok_or(MenuError::Invalid("rows"))?;
        let title = component(&view.title)?;
        let player = self.player(viewer)?;
        player.increment_screen_handler_sync_id();
        let sync_id = player.screen_handler_sync_id.load(Ordering::Relaxed);
        let inventory = Arc::new(SimpleInventory::new(usize::from(view.rows) * 9));
        let mut behaviour = ScreenHandlerBehaviour::new(sync_id, Some(window));
        behaviour.allow_grab_items = false;
        behaviour.allow_put_items = false;
        behaviour.container_slots = inventory.size();
        let revision = self.next_revision();
        let mut handler = MenuHandler {
            presentation: bedrock::Window::new(&player, view, &title),
            this: Weak::new(),
            open: Arc::downgrade(&self.open),
            behaviour,
            inventory: Arc::clone(&inventory),
            actions,
            since: 0,
            revision,
            rows: view.rows,
            title: view.title.clone(),
            viewer,
            arrival: self.visits.arrival(&player),
            events: self.events.clone(),
            limits: Arc::clone(&self.limits),
            closed: false,
        };
        for i in 0..inventory.size() {
            let menu: Arc<dyn Inventory> = inventory.clone();
            handler.add_slot(Arc::new(NormalSlot::new(menu, i)));
        }
        let own: Arc<dyn Inventory> = Arc::<PlayerInventory>::clone(&player.inventory);
        handler.add_player_slots(&own);
        handler.fill(stacks);
        let handler = Arc::new_cyclic(|this| {
            handler.this = Weak::clone(this);
            Mutex::new(handler)
        });
        self.open.lock().insert(viewer.0, Arc::clone(&handler));
        let shared: Arc<Mutex<dyn ScreenHandler>> = handler.clone();
        player.open_handled_screen_direct(shared, &title);
        if self.player(viewer).is_err() {
            // The viewer left meanwhile, so nothing closes this window.
            self.open.forget(viewer, address(&handler));
            return Err(MenuError::Offline);
        }
        Ok(revision)
    }

    /// Replace the contents of the open menu in place, for a page switch,
    /// a locale change or an updated binding. A different row count or
    /// title reopens the window, since the client cannot retitle one.
    /// Returns the new view revision. Clicks made against the previous
    /// contents are refused.
    pub fn update(&self, viewer: PlayerId, view: &MenuView) -> Result<u64, MenuError> {
        self.replace(viewer, view, false)
    }

    /// Like [`Menus::update`], for new values on the same page. A click the
    /// client made before it saw them still counts, unless the actions of the
    /// slots changed or the window had to be reopened.
    pub fn refresh(&self, viewer: PlayerId, view: &MenuView) -> Result<u64, MenuError> {
        self.replace(viewer, view, true)
    }

    fn replace(&self, viewer: PlayerId, view: &MenuView, keep: bool) -> Result<u64, MenuError> {
        let (stacks, actions) = render(view)?;
        let player = self.player(viewer)?;
        let handler = self.open.lock().get(&viewer.0).cloned();
        let handler = handler.ok_or(MenuError::NotOpen)?;
        if !is_current(&player, &handler) {
            return Err(MenuError::NotOpen);
        }
        let mut menu = handler.lock().unwrap_or_else(PoisonError::into_inner);
        if menu.closed {
            return Err(MenuError::NotOpen);
        }
        if menu.rows != view.rows
            || menu.title != view.title
            || menu
                .presentation
                .as_ref()
                .is_some_and(|window| !window.matches(view))
        {
            menu.closed = true;
            drop(menu);
            return self.open(viewer, view);
        }
        menu.revision = self.next_revision();
        let keep = keep && menu.actions == actions;
        menu.actions = actions;
        menu.fill(stacks);
        menu.sync(keep);
        Ok(menu.revision)
    }

    /// Close the open menu of this runtime, if any. Any other window the
    /// viewer has open stays.
    pub fn close(&self, viewer: PlayerId) -> Result<(), MenuError> {
        let handler = self.open.lock().remove(&viewer.0);
        let player = self.player(viewer)?;
        if handler.is_some_and(|handler| is_current(&player, &handler)) {
            player.close_handled_screen();
        }
        Ok(())
    }

    /// Number of viewers with an open menu.
    pub fn viewer_count(&self) -> usize {
        self.open.lock().len()
    }
}

impl RunningEngine {
    /// The client locale of an online player as a canonical tag such as `de-AT`.
    pub fn player_locale(&self, player: PlayerId) -> Option<String> {
        locale(&*self.server.get_player_by_uuid(player.0)?)
    }

    /// Start the menu runtime. Events of every menu arrive on the receiver.
    pub fn install_menus(&self) -> (Menus, mpsc::UnboundedReceiver<MenuEvent>) {
        for (node, description) in [
            (
                OPEN_PERMISSION,
                "Open a menu with an item or from another menu",
            ),
            (EMIT_PERMISSION, "Send a game event with a menu click"),
            (
                TRANSFER_PERMISSION,
                "Move to another group with a menu click",
            ),
            (
                OPERATION_PERMISSION,
                "Start an approved operation with a menu click",
            ),
            (KIT_PERMISSION, "Receive a kit with a menu click"),
        ] {
            // A second installation finds the node registered already.
            let _ = self
                .server
                .permission_manager
                .register_permission(Permission::new(node, description, PermissionDefault::Allow));
        }
        let (events, receiver) = mpsc::unbounded_channel();
        (
            Menus {
                server: Arc::downgrade(&self.server),
                visits: Arc::clone(&self.visits),
                events,
                open: Arc::default(),
                revisions: Arc::default(),
                limits: Arc::default(),
            },
            receiver,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_player_gets_a_burst_then_a_steady_rate_and_others_their_own() {
        let limits = Limits::default();
        let (busy, calm) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let start = Instant::now();
        // 500 tries spread over one second.
        let admitted = (0..500)
            .filter(|i| limits.admit(busy, start + Duration::from_millis(i * 2)))
            .count();
        assert!((19..=20).contains(&admitted), "{admitted}");
        assert!(limits.admit(calm, start + Duration::from_secs(1)));

        // Quiet players are forgotten when a new one arrives.
        let later = start + Duration::from_secs(60);
        assert!(limits.admit(Uuid::from_u128(3), later));
        let players = limits.0.lock().unwrap();
        assert_eq!(players.len(), 1);
    }
}
