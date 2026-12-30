//! NPCs, holograms and their dialogues, shown to one viewer at a time.
//!
//! A figure is packet-only: it never joins the world or its save. The host
//! names a place, and every world of that place shows the figure to the
//! players in range. The host supplies the text per viewer. Only the packet
//! adapter chooses how to show a character, caption or dialogue.
//!
//! A click names an entity ID. The ID only selects the figure to test, and
//! the same box check as for [actors](crate::actors) decides at the tick
//! boundary. Java dialogue buttons send a random token
//! and Bedrock answers name a per-connection form. Both identify one screen
//! on one visit, and only while the player can see its figure.

mod wire;
pub(crate) use wire::send as send_display;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
};

use atoll_content::{Key, SoundPlacement};
use atoll_model::rig::{
    ActorId, Affine, Aim, Attempt, HitboxShape, Hitboxes, RigError, ViewerId, Volume, WorldId,
};
use atoll_types::{PlayerId, ReleaseId, TemplateId, players::SessionEpoch};
use bytes::Bytes;
use pumpkin_core::{
    entity::player::Player,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        api::events::dialog::dialog_click_action::DialogClickActionEvent,
        player::{
            bedrock_form_response::BedrockFormResponseEvent,
            player_interact_unknown_entity_event::PlayerInteractUnknownEntityEvent,
        },
        server::server_tick_end::ServerTickEndEvent,
    },
    server::Server,
};
use pumpkin_util::{
    GameMode,
    math::{pack_degrees, vector2::Vector2},
};
use serde_json::Value as Json;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    EngineError, RunningEngine,
    actors::{MAX_CLICKS, sight},
    arena::Arena,
};

/// Figures per engine, counted once for all worlds of their place.
pub const MAX_FIGURES: usize = 1024;
/// Replies of one dialogue screen.
pub const MAX_CHOICES: usize = 8;
/// Ticks in which more clicks of a player on the same figure count as one. Uses
/// of furniture follow the same rule.
/// The client reports one press of the use key up to four times.
pub(crate) const REPEAT: u64 = 5;
/// Prefix of the custom click IDs of dialogue buttons.
const PREFIX: &str = "atoll:dialogue/";
/// Size of a standing player.
const CHARACTER: (f32, f32) = (0.6, 1.8);

/// What a figure looks like.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    /// A player model with a nameplate.
    Character {
        /// Texture in the release's pack, as [`atoll_content::Npc::texture`]
        /// names it. A viewer without the pack sees a default look.
        skin: Option<String>,
        /// The skin has slim arms.
        slim: bool,
        /// Turn the head towards each nearby viewer.
        follow_viewer: bool,
    },
    /// Floating text.
    Text {
        /// Pixels after which the client wraps a line.
        line_width: u16,
        /// Turn to each viewer.
        follow_viewer: bool,
        /// Width and height of the clickable box in blocks, if it has one.
        clickable: Option<(f32, f32)>,
    },
}

/// One figure at one spot.
#[derive(Clone, Debug, PartialEq)]
pub struct FigureSpec {
    /// Look.
    pub body: Body,
    /// Map or server template whose worlds show it.
    pub place: SoundPlacement,
    /// Dimension. Absent for the server's default world and for the world of
    /// a match.
    pub world: Option<Key>,
    /// World coordinates.
    pub position: [f64; 3],
    /// Facing in degrees.
    pub yaw: f32,
    /// Range in blocks.
    pub view_range: f64,
    /// Stays away from every world until [`Figures::switch`] shows it there.
    pub hidden: bool,
}

/// One shown figure of this run. IDs are never used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FigureId(u64);

/// One dialogue screen as sent. Valid for a single answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialogueToken(Uuid);

/// One screen of a conversation, as JSON text components.
#[derive(Clone, Debug, PartialEq)]
pub struct Dialogue {
    /// Name of the speaker.
    pub title: Json,
    /// Speech.
    pub text: Json,
    /// Labels of the replies. Without any the screen only has a close button.
    pub choices: Vec<Json>,
}

/// What happened to a figure for one player, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FigureEvent {
    /// The player sees it now or needs text from a new release. Answer with
    /// [`Figures::set_text`].
    Paired(PlayerId, FigureId),
    /// The player no longer sees it, or left. Its dialogue is closed.
    Unpaired(PlayerId, FigureId),
    /// A click that passed the checks for pairing, world, view ray and reach,
    /// with the release and the managed visit that produced the click.
    Clicked(PlayerId, FigureId, Option<ReleaseId>, Option<SessionEpoch>),
    /// The player chose this reply of a dialogue open on this visit.
    Answered(
        PlayerId,
        FigureId,
        DialogueToken,
        usize,
        Option<SessionEpoch>,
    ),
}

/// Why a figure, text or dialogue was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FigureError {
    /// A value is out of range or not a text component.
    #[error("invalid {0}")]
    Invalid(&'static str),
    /// The engine shows [`MAX_FIGURES`] already.
    #[error("too many figures")]
    Full,
    /// The player does not see the figure now.
    #[error("figure is not shown to this player")]
    NotShown,
    /// The engine stopped.
    #[error("engine stopped")]
    Stopped,
}

/// Counters since the installation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FigureStats {
    /// Accepted clicks and answers.
    pub accepted: u64,
    /// Refused clicks and answers.
    pub refused: u64,
}

/// Where this server's own worlds and packs come from.
#[derive(Clone, Copy, Debug, Default)]
pub struct FigureContent {
    /// Server template of this instance. Without it only figures of match
    /// maps are shown.
    pub template: Option<TemplateId>,
    /// Release whose base pack carries the skins.
    pub release: Option<ReleaseId>,
}

/// Cloneable handle to the figures of one engine.
#[derive(Clone)]
pub struct Figures {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Figures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Figures").finish_non_exhaustive()
    }
}

struct Inner {
    server: Weak<Server>,
    arena: Option<Weak<Arena>>,
    own: Option<SoundPlacement>,
    events: mpsc::UnboundedSender<FigureEvent>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    skins: wire::Skins,
    visits: Arc<crate::transport::Visits>,
    release: Option<ReleaseId>,
    tick: u64,
    next: u64,
    figures: BTreeMap<FigureId, Arc<FigureSpec>>,
    /// Worlds in which a figure was shown or hidden on purpose.
    switched: HashMap<(FigureId, Uuid), bool>,
    /// Every figure in every world that shows it.
    shown: BTreeMap<(FigureId, Uuid), Shown>,
    /// Entity IDs that can be clicked.
    targets: HashMap<i32, (FigureId, Uuid)>,
    clicks: Vec<Click>,
    /// Last accepted click of a player per figure.
    recent: HashMap<(PlayerId, FigureId), u64>,
    dialogues: HashMap<PlayerId, Open>,
    /// Match worlds by UUID. Kept until a world closes, because a reset match
    /// has already given up its old world while players still leave it.
    maps: HashMap<Uuid, SoundPlacement>,
    stats: FigureStats,
}

#[derive(Clone, Copy)]
enum Reply<'a> {
    Dialog(&'a str),
    Form(u32, Option<&'a str>),
}

struct Open {
    token: DialogueToken,
    figure: FigureId,
    choices: usize,
    viewer: ViewerId,
    form: Option<u32>,
}

struct Click {
    viewer: ViewerId,
    player: PlayerId,
    target: (FigureId, Uuid),
    aim: Aim,
    reach: f64,
}

/// One figure in one world.
struct Shown {
    spec: Arc<FigureSpec>,
    entity: i32,
    uuid: Uuid,
    /// Interaction entity of a clickable text.
    child: Option<(i32, Uuid, Volume)>,
    chunk: Vector2<i32>,
    boxes: Hitboxes,
    incarnation: u64,
    viewers: BTreeMap<ViewerId, Paired>,
}

struct Paired {
    player: PlayerId,
    /// The skin was sent.
    skinned: bool,
    /// Last head angle on this viewer's client, in protocol units.
    head: u8,
}

/// A character looks at each nearby visitor independently. Limit the turn
/// relative to the body, then ease towards that angle by at most 8° per tick.
fn look_at(
    origin: [f64; 3],
    facing: f32,
    viewer: [f64; 3],
    current: u8,
    follow_viewer: bool,
) -> u8 {
    if !follow_viewer {
        return pack_degrees(facing);
    }
    let [dx, dy, dz] = std::array::from_fn(|i| viewer[i] - origin[i]);
    let horizontal = dx * dx + dz * dz;
    let target = if horizontal > 0.01 && horizontal + dy * dy <= 64.0 {
        let yaw = (-dx).atan2(dz).to_degrees() as f32;
        let offset = (yaw - facing + 180.).rem_euclid(360.) - 180.;
        facing + offset.clamp(-75., 75.)
    } else {
        facing
    };
    let turn = pack_degrees(target).wrapping_sub(current) as i8;
    current.wrapping_add_signed(turn.clamp(-5, 5))
}

struct Session {
    player: Arc<Player>,
    world: Uuid,
    position: [f64; 3],
    pack: bool,
}

// A managed Bedrock visitor can return with the same actor ID. Key the
// pairing and any outstanding reply to this socket, even on a fast return.
// Java viewer IDs occupy only the low 32 bits.
fn viewer_id(player: &Player) -> ViewerId {
    player.client.bedrock().map_or_else(
        || crate::actors::viewer_id(player),
        |client| ViewerId(client.id | (1 << 63)),
    )
}

fn floor(value: f64) -> i32 {
    (value / 16.).floor() as i32
}

impl Shown {
    fn new(spec: Arc<FigureSpec>, incarnation: u64) -> Result<Self, RigError> {
        let size = match spec.body {
            Body::Character { .. } => Some(CHARACTER),
            Body::Text { clickable, .. } => clickable,
        };
        let shapes = size
            .map(|(width, height)| {
                let half = f64::from(width) / 2.;
                HitboxShape {
                    min: [-half, 0., -half],
                    max: [half, f64::from(height), half],
                    node: None,
                }
            })
            .into_iter()
            .collect();
        // The incarnation doubles as the world, so a click made in another
        // world never matches.
        let world = WorldId(incarnation);
        let mut boxes = Hitboxes::new(ActorId(incarnation), world, 0, shapes)?;
        boxes.advance(Affine::trs(spec.position, [0.; 3], [1.; 3]), &[])?;
        let child = matches!(spec.body, Body::Text { .. })
            .then(|| boxes.volumes().first().copied())
            .flatten();
        let entity = pumpkin_core::entity::Entity::reserve_ids(1 + i32::from(child.is_some()));
        let [x, _, z] = spec.position;
        Ok(Self {
            entity,
            uuid: Uuid::new_v4(),
            child: child.map(|volume| (entity + 1, Uuid::new_v4(), volume)),
            chunk: Vector2::new(floor(x), floor(z)),
            boxes,
            incarnation,
            viewers: BTreeMap::new(),
            spec,
        })
    }

    fn entities(&self) -> Vec<i32> {
        let child = self.child.iter().map(|(entity, ..)| *entity);
        std::iter::once(self.entity).chain(child).collect()
    }

    /// The entity a click has to name.
    fn target(&self) -> Option<i32> {
        match self.spec.body {
            Body::Character { .. } => Some(self.entity),
            Body::Text { .. } => self.child.as_ref().map(|(entity, ..)| *entity),
        }
    }

    fn sees(&self, session: &Session) -> bool {
        let range: f64 = (0..3)
            .map(|i| (session.position[i] - self.spec.position[i]).powi(2))
            .sum();
        range <= self.spec.view_range.powi(2)
            && session.player.has_client_loaded()
            && session
                .player
                .chunk_sender
                .lock()
                .is_ok_and(|sender| sender.is_chunk_ready(&self.chunk))
    }

    /// Show and withdraw the figure for the players of its world.
    fn step(
        &mut self,
        id: FigureId,
        sessions: &BTreeMap<ViewerId, Session>,
        skins: &mut wire::Skins,
        near: &[ViewerId],
        packets: &mut BTreeMap<ViewerId, Vec<Bytes>>,
        events: &mut Vec<FigureEvent>,
    ) {
        let viewers: BTreeSet<_> = near
            .iter()
            .filter(|viewer| {
                sessions
                    .get(viewer)
                    .is_some_and(|s| self.sees(s) && skins.ready(s, &self.spec.body))
            })
            .copied()
            .collect();
        let (entered, left) = self.boxes.pair(viewers);
        // Without viewers the boxes forget their pose.
        let pose = Affine::trs(self.spec.position, [0.; 3], [1.; 3]);
        if let Err(error) = self.boxes.advance(pose, &[]) {
            tracing::warn!(%error, "Figure cannot be clicked");
        }
        for viewer in left {
            if let Some(paired) = self.viewers.remove(&viewer) {
                events.push(FigureEvent::Unpaired(paired.player, id));
            }
            if let Some(session) = sessions.get(&viewer) {
                packets
                    .entry(viewer)
                    .or_default()
                    .extend(wire::leave(self, session));
            }
        }
        for viewer in entered {
            let Some(session) = sessions.get(&viewer) else {
                continue;
            };
            wire::enter(packets.entry(viewer).or_default(), self, session, skins);
            let player = PlayerId(session.player.gameprofile.id);
            let skinned = session.pack;
            let head = pack_degrees(self.spec.yaw);
            self.viewers.insert(
                viewer,
                Paired {
                    player,
                    skinned,
                    head,
                },
            );
            events.push(FigureEvent::Paired(player, id));
        }
        if let Body::Character {
            skin,
            slim,
            follow_viewer,
        } = &self.spec.body
        {
            for (viewer, paired) in &mut self.viewers {
                let Some(session) = sessions.get(viewer) else {
                    continue;
                };
                let head = look_at(
                    self.spec.position,
                    self.spec.yaw,
                    session.position,
                    paired.head,
                    *follow_viewer,
                );
                if head != paired.head {
                    paired.head = head;
                    packets.entry(*viewer).or_default().extend(wire::turn(
                        &session.player,
                        self.entity,
                        head,
                    ));
                }
                // The pack often finishes loading while the figure is in view.
                let pack = session.pack;
                if let Some(skin) = skin
                    && pack != paired.skinned
                {
                    paired.skinned = pack;
                    packets.entry(*viewer).or_default().extend(wire::skin(
                        &session.player,
                        self.entity,
                        pack.then_some(skin.as_str()),
                        *slim,
                    ));
                }
            }
        }
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the player can act on what they see.
fn able(player: &Player) -> bool {
    player.gamemode.load() != GameMode::Spectator && player.living_entity.health.load() > 0.
}

impl Inner {
    fn sessions(server: &Server, release: Option<ReleaseId>) -> BTreeMap<ViewerId, Session> {
        let mut sessions = BTreeMap::new();
        for world in server.worlds.load().iter() {
            for player in world.players.load().iter() {
                if !crate::arrival::connected(player) {
                    continue;
                }
                let at = player.position();
                // As for menu icons: a server without a proxy that delivers
                // packs cannot know and assumes that players have the pack.
                let pack = server.pack_channel.get().is_none()
                    || release.is_some_and(|release| {
                        crate::packs::on_connection(server, player)
                            .is_some_and(|gate| crate::packs::usable(&gate, release))
                    });
                sessions.insert(
                    viewer_id(player),
                    Session {
                        player: Arc::clone(player),
                        world: world.uuid,
                        position: [at.x, at.y, at.z],
                        pack,
                    },
                );
            }
        }
        sessions
    }

    /// Create the figures of new worlds and drop those of closed worlds and
    /// removed figures. Returns what has to be withdrawn.
    fn settle(&self, server: &Server, state: &mut State) -> Vec<(FigureId, Shown)> {
        let arena = self.arena.as_ref().and_then(Weak::upgrade);
        let worlds = server.worlds.load();
        state
            .maps
            .retain(|uuid, _| worlds.iter().any(|world| world.uuid == *uuid));
        state
            .switched
            .retain(|(_, uuid), _| worlds.iter().any(|world| world.uuid == *uuid));
        let mut wanted = BTreeSet::new();
        for (index, world) in worlds.iter().enumerate() {
            if !state.maps.contains_key(&world.uuid)
                && let Some(map) = arena.as_ref().and_then(|arena| arena.map_of(world.uuid))
            {
                state.maps.insert(world.uuid, SoundPlacement::Map { map });
            }
            let map = state.maps.get(&world.uuid);
            let Some(place) = map.or(self.own.as_ref()) else {
                continue;
            };
            for (id, spec) in &state.figures {
                let here = spec
                    .world
                    .as_ref()
                    .map_or(map.is_some() || index == 0, |w| {
                        w.as_str() == world.dimension.minecraft_name
                    });
                let on = state
                    .switched
                    .get(&(*id, world.uuid))
                    .copied()
                    .unwrap_or(!spec.hidden);
                if here && on && spec.place == *place {
                    wanted.insert((*id, world.uuid));
                }
            }
        }
        let gone: Vec<_> = state
            .shown
            .keys()
            .filter(|key| !wanted.contains(key))
            .copied()
            .collect();
        let mut withdrawn = Vec::with_capacity(gone.len());
        for key in gone {
            if let Some(shown) = state.shown.remove(&key) {
                for entity in shown.entities() {
                    state.targets.remove(&entity);
                }
                withdrawn.push((key.0, shown));
            }
        }
        for key in wanted {
            if state.shown.contains_key(&key) {
                continue;
            }
            let Some(spec) = state.figures.get(&key.0).cloned() else {
                continue;
            };
            state.next += 1;
            match Shown::new(spec, state.next) {
                Ok(shown) => {
                    if let Some(entity) = shown.target() {
                        state.targets.insert(entity, key);
                    }
                    state.shown.insert(key, shown);
                }
                // `show` does not build the box, but it refuses every size
                // and position that would fail here.
                Err(error) => tracing::warn!(%error, "Figure not shown"),
            }
        }
        withdrawn
    }

    /// Decide the queued clicks against what their viewers had before this
    /// tick. A click whose rays met no box waits for exactly one more tick,
    /// because the look packet of the same client tick follows it.
    fn judge(
        state: &mut State,
        sessions: &BTreeMap<ViewerId, Session>,
        events: &mut Vec<FigureEvent>,
    ) {
        let mut clicks = std::mem::take(&mut state.clicks);
        let tick = state.tick;
        state.recent.retain(|_, at| tick - *at < REPEAT);
        clicks.retain_mut(|click| {
            let (Some(shown), Some(session)) = (
                state.shown.get(&click.target),
                sessions.get(&click.viewer).filter(|s| able(&s.player)),
            ) else {
                state.stats.refused += 1;
                return false;
            };
            let here = session.world == click.target.1;
            let (viewer, reach) = (click.viewer, click.reach);
            let result = click.aim.judge(sight(&session.player), |sights| {
                shown.boxes.check(&Attempt {
                    viewer,
                    actor: ActorId(shown.incarnation),
                    world: WorldId(if here { shown.incarnation } else { u64::MAX }),
                    sights,
                    reach,
                    // The host checks permissions per action.
                    permitted: true,
                })
            });
            match result {
                None => return true,
                Some(Ok(_)) => {
                    let key = (click.player, click.target.0);
                    if state.recent.insert(key, tick).is_none() {
                        state.stats.accepted += 1;
                        let arrival = state.visits.arrival(&session.player);
                        events.push(FigureEvent::Clicked(key.0, key.1, state.release, arrival));
                    }
                }
                Some(Err(refusal)) => {
                    tracing::debug!(%refusal, "Figure click refused");
                    state.stats.refused += 1;
                }
            }
            false
        });
        state.clicks = clicks;
    }

    fn tick(&self, server: &Server) {
        let mut state = lock(&self.state);
        if state.figures.is_empty() && state.shown.is_empty() {
            return;
        }
        state.tick += 1;
        let sessions = Self::sessions(server, state.release);
        let mut worlds: HashMap<Uuid, Vec<ViewerId>> = HashMap::new();
        for (viewer, session) in &sessions {
            worlds.entry(session.world).or_default().push(*viewer);
        }
        let mut packets: BTreeMap<ViewerId, Vec<Bytes>> = BTreeMap::new();
        let mut events = Vec::new();
        // Before the figures change: a click refers to what its viewer had.
        Self::judge(&mut state, &sessions, &mut events);
        for (id, mut shown) in self.settle(server, &mut state) {
            shown.step(
                id,
                &sessions,
                &mut state.skins,
                &[],
                &mut packets,
                &mut events,
            );
        }
        let State { shown, skins, .. } = &mut *state;
        for ((id, world), shown) in shown {
            let near = worlds.get(world).map(Vec::as_slice).unwrap_or_default();
            shown.step(*id, &sessions, skins, near, &mut packets, &mut events);
        }
        for event in &events {
            if let FigureEvent::Unpaired(player, figure) = event
                && state
                    .dialogues
                    .get(player)
                    .is_some_and(|open| open.figure == *figure)
                && let Some(open) = state.dialogues.remove(player)
                && let Some(session) = sessions.get(&open.viewer)
            {
                packets
                    .entry(open.viewer)
                    .or_default()
                    .extend(wire::close(&session.player, &open));
            }
        }
        // Sending under the lock keeps the order with texts and dialogues.
        for (viewer, packets) in packets {
            if let Some(session) = sessions.get(&viewer) {
                wire::send(&session.player, packets);
            }
        }
        for event in events {
            // Without a host nobody has to know.
            let _ = self.events.send(event);
        }
    }

    /// Queue a click if the ID belongs to a figure. Other IDs, including
    /// those of removed figures, are not ours and have no effect.
    fn click(&self, player: &Player, entity: i32) -> bool {
        let mut state = lock(&self.state);
        let Some(&target) = state.targets.get(&entity) else {
            return false;
        };
        let viewer = viewer_id(player);
        let queued = state.clicks.iter().filter(|c| c.viewer == viewer).count();
        match sight(player) {
            Some(sight) if able(player) && queued < MAX_CLICKS => state.clicks.push(Click {
                viewer,
                player: PlayerId(player.gameprofile.id),
                target,
                aim: Aim::new(sight),
                reach: player.entity_interaction_range(),
            }),
            _ => state.stats.refused += 1,
        }
        true
    }

    /// Take the answer to a dialogue. It counts once, only for the screen this
    /// player was sent last, and not from the dead or from spectators. The
    /// distance counted when the dialogue opened.
    fn answer(&self, connection: &Player, reply: Reply<'_>) {
        let player = PlayerId(connection.gameprofile.id);
        let mut state = lock(&self.state);
        let available = state
            .dialogues
            .get(&player)
            .filter(|open| open.viewer == viewer_id(connection));
        let choice = match reply {
            Reply::Dialog(id) => id.split_once('/').and_then(|(token, choice)| {
                let open = available?;
                if open.form.is_some() || open.token.0 != Uuid::try_parse(token).ok()? {
                    return None;
                }
                choice.parse::<usize>().ok()
            }),
            Reply::Form(id, data) => {
                let Some(open) = available.filter(|open| open.form == Some(id)) else {
                    // Another form owner, or a reply to a replaced screen.
                    return;
                };
                if data.is_none() || open.choices == 0 || !wire::latest_form(connection, id) {
                    state.dialogues.remove(&player);
                    return;
                }
                data.and_then(|json| serde_json::from_str::<usize>(json).ok())
            }
        };
        let accepted = available.zip(choice).filter(|(open, choice)| {
            able(connection)
                && *choice < open.choices
                && state.paired(connection, open.figure).is_some()
        });
        let Some((open, choice)) = accepted else {
            if matches!(reply, Reply::Form(..)) {
                // Pumpkin consumes a form response even for a malformed choice.
                state.dialogues.remove(&player);
            }
            tracing::debug!("Dialogue answer refused");
            state.stats.refused += 1;
            return;
        };
        let (figure, token) = (open.figure, open.token);
        state.dialogues.remove(&player);
        state.stats.accepted += 1;
        let arrival = state.visits.arrival(connection);
        let _ = self.events.send(FigureEvent::Answered(
            player, figure, token, choice, arrival,
        ));
    }
}

pub(crate) fn send(player: &Player, packets: impl IntoIterator<Item = Bytes>) {
    if let Some(java) = player.client.java() {
        for packet in packets {
            // A full queue closes the connection, which unpairs it next tick.
            if !crate::scenes::connected(player) || !java.try_enqueue_packet_data(packet) {
                return;
            }
        }
    }
}

impl Figures {
    /// Keep the existing figures and ask for new captions. Close the dialogue
    /// of everyone except the players for whom `talks_on` holds. Skins wait
    /// for each viewer's pack. Call at the content boundary.
    pub fn repin(&self, release: ReleaseId, talks_on: impl Fn(PlayerId) -> bool) {
        let mut state = lock(&self.inner.state);
        state.release = Some(release);
        // A queued click must never be judged against a different action.
        state.stats.refused += state.clicks.len() as u64;
        state.clicks.clear();
        if let Some(server) = self.inner.server.upgrade() {
            for (player, open) in state
                .dialogues
                .iter()
                .filter(|(player, _)| !talks_on(**player))
            {
                if let Some(player) = server.get_player_by_uuid(player.0) {
                    wire::send(&player, wire::close(&player, open));
                }
            }
        }
        state.dialogues.retain(|player, _| talks_on(*player));
        for ((id, _), shown) in &state.shown {
            for paired in shown.viewers.values() {
                let _ = self
                    .inner
                    .events
                    .send(FigureEvent::Paired(paired.player, *id));
            }
        }
    }

    fn server(&self) -> Result<Arc<Server>, FigureError> {
        self.inner
            .server
            .upgrade()
            .filter(|server| !server.stop_token.is_cancelled())
            .ok_or(FigureError::Stopped)
    }

    /// Supply the pinned release's PNGs by texture name before showing any
    /// figures. The loader runs once off the tick, only for a client which
    /// needs native player profiles. Missing textures use the default look.
    pub fn skin_source(&self, load: impl FnOnce() -> BTreeMap<String, Vec<u8>> + Send + 'static) {
        lock(&self.inner.state).skins = wire::Skins::Waiting(Box::new(load));
    }

    /// Show a figure in every world of its place from the next tick on.
    pub fn show(&self, spec: FigureSpec) -> Result<FigureId, FigureError> {
        if !spec.position.iter().all(|v| v.is_finite()) || !spec.yaw.is_finite() {
            return Err(FigureError::Invalid("position or facing"));
        }
        if !(1.0..=512.0).contains(&spec.view_range) {
            return Err(FigureError::Invalid("view range"));
        }
        if let Body::Text {
            clickable: Some((width, height)),
            ..
        } = spec.body
            && !(width.is_finite() && height.is_finite() && width > 0. && height > 0.)
        {
            return Err(FigureError::Invalid("clickable box"));
        }
        let mut state = lock(&self.inner.state);
        if state.figures.len() >= MAX_FIGURES {
            return Err(FigureError::Full);
        }
        state.next += 1;
        let id = FigureId(state.next);
        state.figures.insert(id, Arc::new(spec));
        Ok(id)
    }

    /// Withdraw a figure from every viewer on the next tick. Clicks on it and
    /// answers to its dialogue are refused from now on. Returns false if it
    /// was unknown or already removed.
    pub fn remove(&self, id: FigureId) -> bool {
        let mut state = lock(&self.inner.state);
        let known = state.figures.remove(&id).is_some();
        if known {
            let before = state.clicks.len();
            state.clicks.retain(|click| click.target.0 != id);
            state.targets.retain(|_, target| target.0 != id);
            state.switched.retain(|(figure, _), _| *figure != id);
            state.stats.refused += (before - state.clicks.len()) as u64;
            // The entry stays until the tick closes the screen, but no
            // answer to it counts any more.
            for open in state.dialogues.values_mut().filter(|o| o.figure == id) {
                open.choices = 0;
            }
        }
        known
    }

    /// Show or hide a figure in one world of its place from the next tick on.
    /// This holds until the world closes. Returns false for an unknown figure.
    pub fn switch(&self, id: FigureId, world: Uuid, shown: bool) -> bool {
        let mut state = lock(&self.inner.state);
        let known = state.figures.contains_key(&id);
        if known {
            state.switched.insert((id, world), shown);
        }
        known
    }

    /// Set the nameplate or the text of a figure for one player who sees it.
    pub fn set_text(
        &self,
        player: PlayerId,
        figure: FigureId,
        text: &Json,
    ) -> Result<(), FigureError> {
        let target = self
            .server()?
            .get_player_by_uuid(player.0)
            .ok_or(FigureError::NotShown)?;
        let state = lock(&self.inner.state);
        let shown = state.paired(&target, figure).ok_or(FigureError::NotShown)?;
        let packet = wire::caption(&target, shown, text)?;
        wire::send(&target, [packet]);
        Ok(())
    }

    /// Open a dialogue screen, replacing the one the player has. The token
    /// comes back with the answer.
    pub fn open_dialogue(
        &self,
        player: PlayerId,
        figure: FigureId,
        dialogue: &Dialogue,
    ) -> Result<DialogueToken, FigureError> {
        if dialogue.choices.len() > MAX_CHOICES {
            return Err(FigureError::Invalid("number of replies"));
        }
        let target = self
            .server()?
            .get_player_by_uuid(player.0)
            .ok_or(FigureError::NotShown)?;
        let token = DialogueToken(Uuid::new_v4());
        let mut state = lock(&self.inner.state);
        if !state.figures.contains_key(&figure) || state.paired(&target, figure).is_none() {
            return Err(FigureError::NotShown);
        }
        let previous = state.dialogues.get(&player);
        let form = wire::open(&target, dialogue, token, previous)?;
        let open = Open {
            token,
            figure,
            choices: dialogue.choices.len(),
            viewer: viewer_id(&target),
            form,
        };
        state.dialogues.insert(player, open);
        Ok(token)
    }

    /// Counters since the installation.
    pub fn stats(&self) -> FigureStats {
        lock(&self.inner.state).stats
    }
}

impl State {
    fn paired(&self, player: &Player, figure: FigureId) -> Option<&Shown> {
        self.shown
            .get(&(figure, player.world().uuid))
            .filter(|shown| shown.viewers.contains_key(&viewer_id(player)))
    }
}

struct Hooks(Weak<Inner>);

impl EventRwHandler<ServerTickEndEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _: &'a mut ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        if let Some(inner) = self.0.upgrade() {
            inner.tick(server);
        }
        Box::pin(async {})
    }
}

impl EventRwHandler<PlayerInteractUnknownEntityEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerInteractUnknownEntityEvent,
    ) -> BoxFuture<'a, ()> {
        if let Some(inner) = self.0.upgrade()
            && inner.click(&event.player, event.entity_id)
        {
            event.cancelled = true;
        }
        Box::pin(async {})
    }
}

impl EventRwHandler<DialogClickActionEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut DialogClickActionEvent,
    ) -> BoxFuture<'a, ()> {
        if let Some(inner) = self.0.upgrade()
            && let Some(reply) = event.id.strip_prefix(PREFIX)
        {
            inner.answer(&event.player, Reply::Dialog(reply));
            event.cancelled = true;
        }
        Box::pin(async {})
    }
}

impl EventRwHandler<BedrockFormResponseEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BedrockFormResponseEvent,
    ) -> BoxFuture<'a, ()> {
        if let Some(inner) = self.0.upgrade() {
            inner.answer(
                &event.player,
                Reply::Form(event.form_id, event.response_data.as_deref()),
            );
        }
        Box::pin(async {})
    }
}

impl RunningEngine {
    /// Start the figure runtime. Keep the handle for the lifetime of the run:
    /// dropping every clone stops the updates. Install once per run.
    pub fn install_figures(
        &self,
        content: FigureContent,
    ) -> Result<(Figures, mpsc::UnboundedReceiver<FigureEvent>), EngineError> {
        if self.server.stop_token.is_cancelled() {
            return Err(EngineError::InvalidConfig("engine stopped"));
        }
        let (events, receiver) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            server: Arc::downgrade(&self.server),
            arena: self.arena.as_ref().map(Arc::downgrade),
            own: content
                .template
                .map(|template| SoundPlacement::Template { template }),
            events,
            state: Mutex::new(State {
                visits: Arc::clone(&self.visits),
                release: content.release,
                ..State::default()
            }),
        });
        let hooks = Arc::new(Hooks(Arc::downgrade(&inner)));
        let manager = &self.server.plugin_manager;
        manager.register_blocking::<ServerTickEndEvent, _>(
            hooks.clone(),
            EventPriority::Normal,
            None,
        );
        manager.register_blocking::<PlayerInteractUnknownEntityEvent, _>(
            hooks.clone(),
            EventPriority::Normal,
            None,
        );
        manager.register_blocking::<BedrockFormResponseEvent, _>(
            hooks.clone(),
            EventPriority::Normal,
            None,
        );
        manager.register_blocking::<DialogClickActionEvent, _>(hooks, EventPriority::Normal, None);
        Ok((Figures { inner }, receiver))
    }
}

#[cfg(test)]
mod tests;
