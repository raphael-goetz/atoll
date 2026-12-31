//! Viewer-specific HUD delivery. [`HudCommand`]s from the host create, update
//! and remove presentations on one viewer's connection. The layout comes from
//! [`HudRegistry::preview`], the same code Studio uses. Each surface is sent
//! as the vanilla packets a stock client renders without shaders: action bar
//! text, a boss bar title, title and subtitle lines and one sidebar row per
//! handle. A notice covers the action bar until it expires. A viewer without
//! the release's base pack gets the text runs only, without icons or spaces.
//!
//! Handles live in scopes the engine mints. A server scope ends when the
//! viewer leaves this server, a match scope also when the viewer leaves the
//! world it was opened in. A respawn sends every live presentation again.

mod bedrock;
mod player_list;
mod sidebar;

use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex, PoisonError, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use atoll_content::{
    HudCommand, HudError, HudHandle, HudHandleId, HudRegistry, HudScopeId, HudSurface, HudView,
};
use atoll_types::{PlayerId, ReleaseId};
use pumpkin_core::{
    entity::player::Player,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        player::{
            player_changed_world::PlayerChangedWorldEvent, player_join::PlayerJoinEvent,
            player_leave::PlayerLeaveEvent, player_respawn::PlayerRespawnEvent,
        },
    },
    server::Server,
};
use pumpkin_data::scoreboard::ScoreboardDisplaySlot;
use pumpkin_protocol::{
    NumberFormat, VarInt,
    java::client::play::{
        BosseventAction, CActionBar, CBossEvent, CClearTitle, CDisplayObjective, CResetScore,
        CSubtitle, CTitleAnimation, CTitleText, CUpdateObjectives, CUpdateScore, Mode, RenderType,
    },
};
use pumpkin_util::text::TextComponent;
use serde_json::Value as Json;
use uuid::Uuid;

use crate::{EngineError, RunningEngine};

/// Objective that carries every sidebar row of one viewer.
const SIDEBAR: &str = "atoll_hud";
/// The client hides an action bar after about three seconds. Resend earlier.
const ACTION_BAR_REFRESH: Duration = Duration::from_secs(2);
/// Granularity of notice expiry and action bar refresh.
const SWEEP: Duration = Duration::from_millis(50);
/// A persistent title stays this many ticks, about 13.6 years of play.
const TITLE_STAY: i32 = i32::MAX / 4;
/// Boss bar color white, no notches.
const BAR_COLOR: i32 = 6;

/// Released fonts and HUDs for this instance.
#[derive(Clone)]
pub struct HudContent {
    /// Measured fonts and HUD definitions of the pinned release.
    pub registry: Arc<HudRegistry>,
    /// Release whose base pack carries the fonts. Views must name it.
    pub release: Option<ReleaseId>,
    /// Treat connections without a proxy pack report as having the pack.
    /// Use only where every client is known to load the same release.
    pub direct_pack: bool,
}

/// What ends a scope, besides the viewer leaving this server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudScope {
    /// Lives until the viewer leaves this server or switches to another one.
    Server,
    /// Also ends when the viewer leaves the world (match) it was opened in.
    Match,
}

/// A HUD command was refused. Nothing was sent.
#[derive(Debug, thiserror::Error)]
pub enum HudDeliveryError {
    /// HUDs are not installed or the engine stopped.
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// The viewer is not online on this server.
    #[error("viewer offline")]
    Offline,
    /// The scope is unknown, ended or owned by another viewer.
    #[error("unknown or ended HUD scope")]
    Scope,
    /// Create reused a live handle, or update and remove named an unknown one.
    #[error("unknown or duplicate HUD handle")]
    Handle,
    /// The view names another release than the installed one.
    #[error("HUD view names another release")]
    Release,
    /// The layout rejected the view.
    #[error(transparent)]
    Layout(#[from] HudError),
}

/// One live presentation, for inspection tools and tests.
#[derive(Clone, Debug, PartialEq)]
pub struct ShownHud {
    /// Full identity.
    pub handle: HudHandle,
    /// Destination surface.
    pub surface: HudSurface,
    /// Locale used for the text.
    pub locale: String,
    /// Plain text as sent, icons included when the viewer has the pack.
    pub text: String,
}

/// Cloneable handle to the HUD runtime of one engine.
#[derive(Clone)]
pub struct Huds {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Huds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Huds").finish_non_exhaustive()
    }
}

struct Inner {
    arrivals: AtomicU64,
    server: Weak<Server>,
    content: RwLock<HudContent>,
    viewers: Mutex<HashMap<Uuid, Viewer>>,
}

#[derive(Default)]
struct Viewer {
    scopes: BTreeMap<HudScopeId, (HudScope, Uuid)>,
    shown: BTreeMap<HudHandleId, Shown>,
    sent: Sent,
    /// The game's short notice temporarily covers the ordinary HUD.
    game_action: Option<Uuid>,
    next: u64,
}

struct Shown {
    handle: HudHandle,
    view: HudView,
    surface: HudSurface,
    component: TextComponent,
    plain: String,
    packed: bool,
    expires: Option<Instant>,
    order: u64,
}

/// Last line sent on each single-line surface, to skip identical resends.
#[derive(Default)]
struct Sent {
    action_bar: Option<(TextComponent, Instant)>,
    title: Option<TextComponent>,
    subtitle: Option<TextComponent>,
    sidebar: bool,
    template: Option<sidebar::Template>,
    list: Option<[TextComponent; 2]>,
}

/// Remove every child drawn in a custom font: icons, bars and spaces. What
/// remains is the localized text, readable without the pack.
fn fallback(component: &Json) -> Json {
    let mut root = component.clone();
    if let Some(extra) = root.get_mut("extra").and_then(Json::as_array_mut) {
        extra.retain(|child| child.get("font").is_none());
    }
    root
}

fn key(handle: &HudHandle) -> [u8; 32] {
    *blake3::hash(handle.id.to_string().as_bytes()).as_bytes()
}

fn bar_uuid(handle: &HudHandle) -> Uuid {
    let hash = key(handle);
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash[..16]);
    uuid::Builder::from_random_bytes(bytes).into_uuid()
}

fn row(handle: &HudHandle) -> String {
    key(handle)[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn send(player: &Player, packet: &impl pumpkin_protocol::ClientPacket) {
    if crate::scenes::connected(player)
        && let Some(java) = player.client.java()
    {
        // A full queue closes the connection. Its leave event drops the viewer.
        let _ = java.try_send_packet(packet);
    }
}

/// Both persistent HUDs and games own bars, including their lifetime. The
/// recipient determines only how to display a particular change.
pub(crate) fn boss(player: &Player, id: Uuid, action: BosseventAction) {
    if let Some(client) = player.client.bedrock() {
        bedrock::boss(client, player, id, action);
    } else {
        send(player, &CBossEvent::new(&id, action));
    }
}

fn action_bar(player: &Player, line: &TextComponent) {
    if let Some(client) = player.client.bedrock() {
        bedrock::action(client, player, line);
    } else {
        send(player, &CActionBar::new(line));
    }
}

fn clear_sidebar(player: &Player) {
    if let Some(client) = player.client.bedrock() {
        bedrock::remove_sidebar(client);
    } else {
        send(player, &remove_sidebar());
    }
}

fn component(json: Json) -> Result<TextComponent, HudError> {
    serde_json::from_value(json).map_err(|_| HudError::Values)
}

fn empty() -> TextComponent {
    TextComponent::text("")
}

impl HudContent {
    fn has_pack(&self, server: &Server, viewer: PlayerId) -> bool {
        let Some(release) = self.release else {
            return self.direct_pack;
        };
        match crate::packs::current(server, viewer) {
            Some(gate) => crate::packs::usable(&gate, release),
            None => self.direct_pack,
        }
    }

    fn render(
        &self,
        packed: bool,
        view: &HudView,
    ) -> Result<(HudSurface, TextComponent, String), HudDeliveryError> {
        if self.release.is_some_and(|r| r != view.release) {
            return Err(HudDeliveryError::Release);
        }
        let preview = self
            .registry
            .preview(view.hud, &view.locale, &view.values)?;
        let json = if packed {
            preview.component
        } else {
            fallback(&preview.component)
        };
        let component: TextComponent =
            serde_json::from_value(json).map_err(|_| HudError::Values)?;
        let plain = component.clone().get_text();
        Ok((preview.surface, component, plain))
    }

    fn expiry(&self, view: &HudView, now: Instant) -> Option<Instant> {
        self.registry
            .hud(view.hud)?
            .hud
            .duration_ticks
            .map(|t| now + Duration::from_millis(u64::from(t) * 50))
    }
}

impl Viewer {
    // Re-render only on a release or pack transition. Layout runs on the
    // ordinary HUD worker, away from the simulation. Keep notice deadlines,
    // scope, stacking order and the latest values supplied by the host.
    fn refresh(&mut self, player: &Player, content: &HudContent, packed: bool, now: Instant) {
        let stale: Vec<_> = self
            .shown
            .iter()
            .filter_map(|(id, shown)| {
                (shown.packed != packed || content.release.is_some_and(|r| r != shown.view.release))
                    .then_some(*id)
            })
            .collect();
        for id in stale {
            let Some(mut shown) = self.shown.remove(&id) else {
                continue;
            };
            if let Some(release) = content.release {
                shown.view.release = release;
            }
            let Ok((surface, component, plain)) = content.render(packed, &shown.view) else {
                // Deleted definitions and layouts with incompatible inputs
                // release their surface. The next show can reuse the slot.
                self.hide(player, &shown);
                continue;
            };
            let moved = shown.surface != surface;
            if moved {
                self.hide(player, &shown);
                shown.expires = content.expiry(&shown.view, now);
            }
            shown.surface = surface;
            shown.component = component;
            shown.plain = plain;
            shown.packed = packed;
            self.shown.insert(id, shown);
            self.show(player, id, moved);
        }
    }

    // The newest live line of a single-line surface. A notice covers the action bar.
    fn top(&self, surfaces: &[HudSurface]) -> Option<&Shown> {
        surfaces.iter().find_map(|surface| {
            self.shown
                .values()
                .filter(|s| s.surface == *surface)
                .max_by_key(|s| s.order)
        })
    }

    /// Bring single-line surfaces up to date. `force` resends unchanged lines.
    fn flush(&mut self, player: &Player, now: Instant, force: bool) {
        let action = self
            .top(&[HudSurface::Notice, HudSurface::ActionBar])
            .map(|s| s.component.clone());
        let due = |sent: &Option<(TextComponent, Instant)>| match (sent, &action) {
            (Some((text, at)), Some(line)) => {
                force || text != line || now.duration_since(*at) >= ACTION_BAR_REFRESH
            }
            (None, Some(_)) => true,
            (Some(_), None) => true,
            (None, None) => false,
        };
        if self.game_action.is_none() && due(&self.sent.action_bar) {
            let line = action.clone().unwrap_or_else(empty);
            action_bar(player, &line);
            self.sent.action_bar = action.map(|line| (line, now));
        }
        let title = self.top(&[HudSurface::Title]).map(|s| s.component.clone());
        let subtitle = self
            .top(&[HudSurface::Subtitle])
            .map(|s| s.component.clone());
        if force || title != self.sent.title || subtitle != self.sent.subtitle {
            let _owner = player.take_title();
            write_title(player, title.as_ref(), subtitle.as_ref());
            self.sent.title = title;
            self.sent.subtitle = subtitle;
        }
    }

    /// Show a multi-line presentation (boss bar or sidebar row) or refresh it.
    fn show(&mut self, player: &Player, id: HudHandleId, fresh: bool) {
        let Some(shown) = self.shown.remove(&id) else {
            return;
        };
        match shown.surface {
            HudSurface::BossBar => {
                let action = if fresh {
                    BosseventAction::Add {
                        title: shown.component.clone(),
                        health: 1.0,
                        color: VarInt(BAR_COLOR),
                        division: VarInt(0),
                        flags: 0,
                    }
                } else {
                    BosseventAction::UpdateTile(shown.component.clone())
                };
                boss(player, bar_uuid(&shown.handle), action);
            }
            HudSurface::Sidebar => self.sidebar_row(player, &shown),
            _ => {}
        }
        self.shown.insert(id, shown);
    }

    fn hide(&mut self, player: &Player, shown: &Shown) {
        match shown.surface {
            HudSurface::BossBar => boss(player, bar_uuid(&shown.handle), BosseventAction::Remove),
            HudSurface::Sidebar => {
                sidebar::Row::Handle(&shown.handle).send(player, None);
                if self.sent.sidebar
                    && self.sent.template.is_none()
                    && !self
                        .shown
                        .values()
                        .any(|s| s.surface == HudSurface::Sidebar)
                {
                    clear_sidebar(player);
                    self.sent.sidebar = false;
                }
            }
            _ => {}
        }
    }

    /// Send everything again, for a client that lost its HUD state.
    fn restore(&mut self, player: &Player, now: Instant) {
        if self.sent.sidebar {
            clear_sidebar(player);
            self.sent.sidebar = false;
        }
        if let Some(board) = self.sent.template.take() {
            self.template(player, Some(board));
        }
        if let Some(lines) = self.sent.list.take() {
            self.list(player, Some(lines));
        }
        // Clients stack boss bars in arrival order. Handle IDs do not keep it.
        let mut ids: Vec<_> = self.shown.iter().map(|(id, s)| (s.order, *id)).collect();
        ids.sort_unstable_by_key(|(order, _)| *order);
        for (_, id) in ids {
            self.show(player, id, true);
        }
        self.flush(player, now, true);
    }
}

/// A temporary owner supplies the whole card under the connection's title guard.
pub(crate) fn write_card(
    player: &Player,
    [fade_in, stay, fade_out]: [i32; 3],
    title: &TextComponent,
    subtitle: &TextComponent,
) {
    if let Some(client) = player.client.bedrock() {
        return bedrock::card(client, player, [fade_in, stay, fade_out], title, subtitle);
    }
    send(player, &CTitleAnimation::new(fade_in, stay, fade_out));
    send(player, &CSubtitle::new(subtitle));
    send(player, &CTitleText::new(title));
}

/// Keep HUD refreshes from overwriting the notice, then show the latest
/// underlying line on expiry, including changes made while it was covered.
pub(crate) fn game_action(huds: Option<&Huds>, player: &Player, owner: Uuid, text: Option<&str>) {
    let id = player.gameprofile.id;
    let mut viewers = huds.map(Huds::viewers);
    if let Some(text) = text {
        if let Some(viewers) = &mut viewers {
            viewers.entry(id).or_default().game_action = Some(owner);
        }
        action_bar(player, &TextComponent::text(text.to_owned()));
        return;
    }
    let connected = crate::scenes::connected(player);
    let mut line = None;
    if let Some(viewers) = &mut viewers
        && let Some(viewer) = viewers.get_mut(&id)
    {
        // The HUD service might have been installed after the game wrote
        // directly to this player. Leave any new owner's line alone.
        if viewer.game_action.is_some_and(|active| active != owner)
            || (viewer.game_action.is_none() && viewer.sent.action_bar.is_some())
        {
            return;
        }
        viewer.game_action = None;
        if connected {
            line = viewer
                .top(&[HudSurface::Notice, HudSurface::ActionBar])
                .map(|s| s.component.clone());
        }
        viewer.sent.action_bar = line.clone().map(|text| (text, Instant::now()));
        if viewer.scopes.is_empty()
            && viewer.shown.is_empty()
            && viewer.sent.list.is_none()
            && viewer.sent.template.is_none()
        {
            viewers.remove(&id);
        }
    }
    if connected {
        action_bar(player, &line.unwrap_or_else(empty));
    }
}

fn write_title(player: &Player, title: Option<&TextComponent>, subtitle: Option<&TextComponent>) {
    if let Some(client) = player.client.bedrock() {
        if title.is_none() && subtitle.is_none() {
            bedrock::clear(client);
        } else {
            let blank = empty();
            bedrock::card(
                client,
                player,
                [0, TITLE_STAY, 0],
                title.unwrap_or(&blank),
                subtitle.unwrap_or(&blank),
            );
        }
        return;
    }
    if title.is_none() && subtitle.is_none() {
        send(player, &CClearTitle::new(false));
    } else {
        send(player, &CTitleAnimation::new(0, TITLE_STAY, 0));
        if let Some(line) = subtitle {
            send(player, &CSubtitle::new(line));
        }
        // The client shows a subtitle only together with a title.
        let line = title.cloned().unwrap_or_else(empty);
        send(player, &CTitleText::new(&line));
    }
}

// Keep the same lock order as Viewer::flush. Read live HUD state instead
// of replaying a snapshot which may have expired while the scene ran.
pub(crate) fn restore_title(huds: Option<&Huds>, player: &Player, owner: Uuid, keep_claim: bool) {
    let viewers = huds.map(Huds::viewers);
    let mut current = player
        .title_owner
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if *current != Some(owner) {
        return;
    }
    if !keep_claim {
        *current = None;
    }
    if !crate::scenes::connected(player) {
        return;
    }
    if let Some(client) = player.client.bedrock() {
        bedrock::clear(client);
    } else {
        send(player, &CClearTitle::new(true));
    }
    if let Some(viewer) = viewers.as_ref().and_then(|v| v.get(&player.gameprofile.id))
        && (viewer.sent.title.is_some() || viewer.sent.subtitle.is_some())
    {
        write_title(
            player,
            viewer.sent.title.as_ref(),
            viewer.sent.subtitle.as_ref(),
        );
    }
}

fn remove_sidebar() -> CUpdateObjectives {
    CUpdateObjectives::new(
        SIDEBAR.into(),
        Mode::Remove,
        empty(),
        RenderType::Integer,
        None,
    )
}

impl Huds {
    /// Changes after each join, including a reconnect with the same UUID.
    /// A template scheduler can draw for new viewers before its next deadline.
    pub fn arrivals(&self) -> u64 {
        self.inner.arrivals.load(Ordering::Acquire)
    }

    // Render outside the HUD lock. A missing value withdraws only the surface
    // owned by this callback, including on a release or audience change.
    fn update_visible<T>(
        &self,
        mut render: impl FnMut(PlayerId) -> Option<Result<T, HudError>>,
        apply: fn(&mut Viewer, &Player, Option<T>),
    ) -> Result<(), HudDeliveryError> {
        let server = self.server()?;
        let mut result = Ok(());
        server.for_each_player(|player| {
            if !crate::scenes::connected(player) {
                return;
            }
            let id = player.gameprofile.id;
            let value = match render(PlayerId(id)).transpose() {
                Ok(value) => value,
                Err(error) => {
                    result = Err(HudDeliveryError::Layout(error));
                    None
                }
            };
            let mut viewers = self.viewers();
            if !crate::scenes::connected(player) || (value.is_none() && !viewers.contains_key(&id))
            {
                return;
            }
            apply(viewers.entry(id).or_default(), player, value);
        });
        result
    }

    /// Render a released title directly under the match's temporary title
    /// claim. No persistent HUD handle can outlive that claim.
    pub(crate) fn picture(&self, player: &Player, key: &str) -> Option<TextComponent> {
        let content = self.snapshot();
        let server = self.inner.server.upgrade()?;
        if !content.has_pack(&server, PlayerId(player.gameprofile.id)) {
            return None;
        }
        let key: atoll_content::Key = key.parse().ok()?;
        let hud = content.registry.huds().find(|hud| hud.key == key)?;
        if hud.hud.surface != HudSurface::Title || hud.hud.layers.is_empty() {
            return None;
        }
        let locale = player.config.load().locale.replace('_', "-");
        let image = content
            .registry
            .preview(hud.id, &locale, &Default::default())
            .ok()?;
        serde_json::from_value(image.component).ok()
    }

    // Take only the immutable registry handle and its matching pack policy.
    // Delivery, including waiting for the viewer lock, owns no read guard.
    fn snapshot(&self) -> HudContent {
        self.inner
            .content
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Snapshot of the installed fonts and layouts.
    pub fn registry(&self) -> Arc<HudRegistry> {
        self.snapshot().registry
    }

    /// Switch the prepared fonts and layouts at a content boundary. Existing
    /// handles are redrawn on the normal delivery sweep.
    pub fn replace(&self, mut content: HudContent) {
        std::mem::swap(
            &mut *self
                .inner
                .content
                .write()
                .unwrap_or_else(PoisonError::into_inner),
            &mut content,
        );
    }

    fn server(&self) -> Result<Arc<Server>, HudDeliveryError> {
        self.inner
            .server
            .upgrade()
            .ok_or(HudDeliveryError::Engine(EngineError::InvalidConfig(
                "engine stopped",
            )))
    }

    fn player(&self, server: &Server, viewer: PlayerId) -> Result<Arc<Player>, HudDeliveryError> {
        let player = server
            .get_player_by_uuid(viewer.0)
            .ok_or(HudDeliveryError::Offline)?;
        if player.client.closed() {
            return Err(HudDeliveryError::Offline);
        }
        Ok(player)
    }

    fn viewers(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Viewer>> {
        self.inner
            .viewers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Mint a fresh scope for an online viewer. A match scope is bound to the
    /// world the viewer is in now.
    pub fn open_scope(
        &self,
        viewer: PlayerId,
        scope: HudScope,
    ) -> Result<HudScopeId, HudDeliveryError> {
        let server = self.server()?;
        let player = self.player(&server, viewer)?;
        let world = player.world().uuid;
        let id = HudScopeId::generate();
        self.viewers()
            .entry(viewer.0)
            .or_default()
            .scopes
            .insert(id, (scope, world));
        Ok(id)
    }

    /// End a scope early and remove its presentations.
    pub fn close_scope(&self, viewer: PlayerId, scope: HudScopeId) -> Result<(), HudDeliveryError> {
        let server = self.server()?;
        let player = server.get_player_by_uuid(viewer.0);
        let mut viewers = self.viewers();
        let state = viewers.get_mut(&viewer.0).ok_or(HudDeliveryError::Scope)?;
        state.scopes.remove(&scope).ok_or(HudDeliveryError::Scope)?;
        let ended: Vec<_> = state
            .shown
            .iter()
            .filter(|(_, s)| s.handle.scope == scope)
            .map(|(id, _)| *id)
            .collect();
        for id in ended {
            if let Some(shown) = state.shown.remove(&id)
                && let Some(player) = &player
            {
                state.hide(player, &shown);
            }
        }
        if let Some(player) = &player {
            state.flush(player, Instant::now(), false);
        }
        Ok(())
    }

    /// The viewer's client locale as a canonical tag such as `de-AT`.
    pub fn locale(&self, viewer: PlayerId) -> Option<String> {
        let server = self.inner.server.upgrade()?;
        let player = server.get_player_by_uuid(viewer.0)?;
        let raw = player.config.load().locale.replace('_', "-");
        atoll_content::rich_text::normalize_locale(&raw)
    }

    /// Apply one command. The full handle identity must match a live scope
    /// of the same viewer, otherwise nothing is sent.
    pub fn apply(&self, command: HudCommand) -> Result<(), HudDeliveryError> {
        let server = self.server()?;
        let handle = match &command {
            HudCommand::Create { handle, .. }
            | HudCommand::Update { handle, .. }
            | HudCommand::Remove { handle } => *handle,
        };
        let player = self.player(&server, handle.viewer)?;
        let content = self.snapshot();
        let packed = content.has_pack(&server, handle.viewer);
        let rendered = match &command {
            HudCommand::Create { view, .. } | HudCommand::Update { view, .. } => {
                Some(content.render(packed, view)?)
            }
            HudCommand::Remove { .. } => None,
        };
        let now = Instant::now();
        let mut viewers = self.viewers();
        let state = viewers
            .get_mut(&handle.viewer.0)
            .ok_or(HudDeliveryError::Scope)?;
        if !state.scopes.contains_key(&handle.scope) {
            return Err(HudDeliveryError::Scope);
        }
        match (command, rendered) {
            (HudCommand::Create { view, .. }, Some((surface, component, plain))) => {
                if state.shown.contains_key(&handle.id) {
                    return Err(HudDeliveryError::Handle);
                }
                state.next += 1;
                let shown = Shown {
                    handle,
                    expires: content.expiry(&view, now),
                    view,
                    surface,
                    component,
                    plain,
                    packed,
                    order: state.next,
                };
                state.shown.insert(handle.id, shown);
                state.show(&player, handle.id, true);
            }
            (HudCommand::Update { view, .. }, Some((surface, component, plain))) => {
                let shown = state
                    .shown
                    .get_mut(&handle.id)
                    .filter(|s| s.handle == handle)
                    .ok_or(HudDeliveryError::Handle)?;
                let moved = shown.surface != surface;
                if moved {
                    let old = state
                        .shown
                        .remove(&handle.id)
                        .ok_or(HudDeliveryError::Handle)?;
                    state.hide(&player, &old);
                    let shown = Shown {
                        expires: content.expiry(&view, now),
                        view,
                        surface,
                        component,
                        plain,
                        packed,
                        ..old
                    };
                    state.shown.insert(handle.id, shown);
                } else {
                    shown.view = view;
                    shown.component = component;
                    shown.plain = plain;
                    shown.packed = packed;
                }
                state.show(&player, handle.id, moved);
            }
            (HudCommand::Remove { .. }, None) => {
                if state
                    .shown
                    .get(&handle.id)
                    .is_none_or(|s| s.handle != handle)
                {
                    return Err(HudDeliveryError::Handle);
                }
                if let Some(shown) = state.shown.remove(&handle.id) {
                    state.hide(&player, &shown);
                }
            }
            _ => return Err(HudDeliveryError::Handle),
        }
        state.flush(&player, now, false);
        Ok(())
    }

    /// Live presentations of a viewer in creation order.
    pub fn shown(&self, viewer: PlayerId) -> Vec<ShownHud> {
        let viewers = self.viewers();
        let Some(state) = viewers.get(&viewer.0) else {
            return Vec::new();
        };
        let mut shown: Vec<_> = state.shown.values().collect();
        shown.sort_by_key(|s| s.order);
        shown
            .into_iter()
            .map(|s| ShownHud {
                handle: s.handle,
                surface: s.surface,
                locale: s.view.locale.clone(),
                text: s.plain.clone(),
            })
            .collect()
    }

    /// Number of viewers with any scope, for leak checks.
    pub fn viewer_count(&self) -> usize {
        self.viewers().len()
    }

    /// Send every live presentation of this viewer again, for example after
    /// a reconfiguration that cleared the client.
    pub fn restore(&self, viewer: PlayerId) -> Result<(), HudDeliveryError> {
        let server = self.server()?;
        let player = self.player(&server, viewer)?;
        if let Some(state) = self.viewers().get_mut(&viewer.0) {
            state.restore(&player, Instant::now());
        }
        Ok(())
    }

    // Expire notices, restore what they covered and keep action bars visible.
    fn sweep(&self, server: &Server) {
        let now = Instant::now();
        let ids: Vec<_> = self.viewers().keys().copied().collect();
        for id in ids {
            let Some(player) = server
                .get_player_by_uuid(id)
                .filter(|p| crate::scenes::connected(p))
            else {
                continue;
            };
            let mut viewers = self.viewers();
            let Some(state) = viewers.get_mut(&id) else {
                continue;
            };
            state
                .shown
                .retain(|_, s| s.expires.is_none_or(|at| at > now));
            if !state.shown.is_empty() {
                let content = self.snapshot();
                let packed = content.has_pack(server, PlayerId(id));
                state.refresh(&player, &content, packed, now);
            }
            state.flush(&player, now, false);
        }
    }

    fn leave(&self, player: Uuid) {
        self.viewers().remove(&player);
    }

    fn changed_world(&self, player: &Player, to: Uuid) {
        let mut viewers = self.viewers();
        let Some(state) = viewers.get_mut(&player.gameprofile.id) else {
            return;
        };
        let ended: Vec<_> = state
            .scopes
            .iter()
            .filter(|(_, (kind, world))| *kind == HudScope::Match && *world != to)
            .map(|(id, _)| *id)
            .collect();
        for scope in ended {
            state.scopes.remove(&scope);
            let gone: Vec<_> = state
                .shown
                .iter()
                .filter(|(_, s)| s.handle.scope == scope)
                .map(|(id, _)| *id)
                .collect();
            for id in gone {
                if let Some(shown) = state.shown.remove(&id) {
                    state.hide(player, &shown);
                }
            }
        }
        state.flush(player, Instant::now(), false);
    }
}

pub(crate) struct Hooks(Weak<Inner>);

impl Hooks {
    pub(crate) fn huds(&self) -> Option<Huds> {
        self.0.upgrade().map(|inner| Huds { inner })
    }
}

impl EventRwHandler<PlayerJoinEvent> for Hooks {
    fn handle<'a>(&'a self, _: &'a Arc<Server>, _: &'a mut PlayerJoinEvent) -> BoxFuture<'a, ()> {
        if let Some(inner) = self.0.upgrade() {
            inner.arrivals.fetch_add(1, Ordering::Release);
        }
        Box::pin(std::future::ready(()))
    }
}

impl EventRwHandler<PlayerLeaveEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerLeaveEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(huds) = self.huds() {
                huds.leave(event.player.gameprofile.id);
            }
        })
    }
}

impl EventRwHandler<PlayerChangedWorldEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerChangedWorldEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(huds) = self.huds() {
                huds.changed_world(&event.player, event.to_world.uuid);
            }
        })
    }
}

impl EventRwHandler<PlayerRespawnEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerRespawnEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // The event fires before the respawn packet resets the client.
            // Restore once that packet has been queued.
            let Some(huds) = self.huds() else {
                return;
            };
            let viewer = PlayerId(event.player.gameprofile.id);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let _ = huds.restore(viewer);
            });
        })
    }
}

impl RunningEngine {
    /// Install the released fonts and HUDs. Returns the handle that applies
    /// [`HudCommand`]s. Keep it for the lifetime of the run: dropping every
    /// clone ends delivery. Install once per run.
    pub fn install_huds(&self, content: HudContent) -> Result<Huds, EngineError> {
        let inner = Arc::new(Inner {
            arrivals: AtomicU64::default(),
            server: Arc::downgrade(&self.server),
            content: RwLock::new(content),
            viewers: Mutex::new(HashMap::new()),
        });
        if self.server.stop_token.is_cancelled() {
            return Err(EngineError::InvalidConfig("engine stopped"));
        }
        let manager = &self.server.plugin_manager;
        let hooks = Arc::new(Hooks(Arc::downgrade(&inner)));
        if let Some(arena) = &self.arena {
            arena.presentation.set_huds(Arc::clone(&hooks));
        }
        manager.register_blocking::<PlayerJoinEvent, _>(hooks.clone(), EventPriority::Lowest, None);
        manager.register_blocking::<PlayerLeaveEvent, _>(
            hooks.clone(),
            EventPriority::Lowest,
            None,
        );
        manager.register_blocking::<PlayerChangedWorldEvent, _>(
            hooks.clone(),
            EventPriority::Lowest,
            None,
        );
        manager.register_blocking::<PlayerRespawnEvent, _>(hooks, EventPriority::Lowest, None);
        let huds = Huds { inner };
        let sweeper = Arc::downgrade(&huds.inner);
        let server = Arc::downgrade(&self.server);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(SWEEP);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let (Some(inner), Some(server)) = (sweeper.upgrade(), server.upgrade()) else {
                    return;
                };
                if server.stop_token.is_cancelled() {
                    return;
                }
                Huds { inner }.sweep(&server);
            }
        });
        Ok(huds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delivery_holds_its_snapshot_without_blocking_a_hud_switch() {
        let old = ReleaseId::generate();
        let next = ReleaseId::generate();
        let content = |release, direct_pack| HudContent {
            release: Some(release),
            direct_pack,
            registry: Arc::default(),
        };
        let huds = Huds {
            inner: Arc::new(Inner {
                arrivals: AtomicU64::default(),
                server: Weak::new(),
                content: RwLock::new(content(old, false)),
                viewers: Mutex::default(),
            }),
        };
        let _delivery = huds.viewers();
        let drawing = huds.snapshot();
        assert!(huds.inner.content.try_write().is_ok());
        huds.replace(content(next, true));
        let current = huds.snapshot();
        assert_eq!((drawing.release, drawing.direct_pack), (Some(old), false));
        assert_eq!((current.release, current.direct_pack), (Some(next), true));
        assert!(!Arc::ptr_eq(&drawing.registry, &current.registry));
    }

    #[test]
    fn fallback_keeps_only_default_font_children() {
        let component = serde_json::json!({"text":"","extra":[
            {"font":"atoll:space","text":"\u{e000}"},
            {"text":"Coins ","color":"gold"},
            {"font":"port:icons","text":"\u{e001}"},
            {"text":"5"}
        ]});
        let plain: TextComponent = serde_json::from_value(fallback(&component)).unwrap();
        assert_eq!(plain.get_text(), "Coins 5");
    }
}
