//! Interaction children of actors: one packet-only entity per hitbox.
//!
//! A child is paired and removed together with its actor's displays, for each
//! viewer, and never reaches the world or its save. A click names an entity
//! ID. The ID only selects the actor to test. [`Hitboxes::check`] decides at
//! the tick boundary what was hit, from positions and views the server has.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};

use atoll_model::rig::{
    Affine, Aim, Attempt, ClickZone, Hitboxes, Interaction, Refusal, RigInstance, Sight, ViewerId,
    VolumeChange, VolumeFeed,
};
use atoll_types::PlayerId;
use bytes::Bytes;
use pumpkin_core::{
    entity::{EntityBase, player::Player},
    plugin::{
        BoxFuture, EventRwHandler,
        player::player_interact_unknown_entity_event::PlayerInteractUnknownEntityEvent,
    },
    server::Server,
};
use pumpkin_protocol::java::server::play::ActionType;
use pumpkin_util::GameMode;
use uuid::Uuid;

use super::{ActorId, Inner, Metrics, Queue, Session, State, Step, Total, lock, wire};

/// Clicks on actors one viewer can have waiting, including one kept for a
/// second boundary. Vanilla sends one per tick.
pub const MAX_CLICKS: usize = 8;

/// One box of one actor incarnation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HitboxId {
    /// Owning actor.
    pub actor: ActorId,
    /// Position in [`super::ActorSpec::hitboxes`].
    pub index: usize,
}

/// A click that passed the checks for pairing, world, view ray, reach and
/// permission. With [`Interaction::Attack`] this is the actor's one damage
/// event for this player and tick.
///
/// Obstacles are not checked. A click can come through a wall within reach, as
/// it can for entities in the plain game. A game that cares must check the
/// blocks along [`Self::ray`] itself, as [`crate::mobs`] does.
///
/// There is no cooldown either. The only limit is one attack per player, actor
/// and tick, so a modified client can cause 20 per second. Attack charge and
/// invulnerability time are not applied. Limit the damage, not only the event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActorHit {
    /// Runtime tick whose boundary accepted the click.
    pub tick: u64,
    /// Who clicked.
    pub player: PlayerId,
    /// The first box the player's view ray met.
    pub hitbox: HitboxId,
    /// Attack or use.
    pub action: Interaction,
    /// Blocks from the player's eye to the box.
    pub distance: f64,
    /// The player's eye and the point on the box, in world blocks.
    pub ray: [[f64; 3]; 2],
}

/// Lifecycle and input of interaction children, in observation order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HitboxEvent {
    /// This player can now see and click the box.
    Paired(PlayerId, HitboxId),
    /// The box was withdrawn from this player, or the player left.
    Removed(PlayerId, HitboxId),
    /// An accepted click.
    Hit(ActorHit),
}

/// Runs like [`super::Listener`]: on the ticker, outside the runtime lock. It
/// has to return at once, see [`super::Actors::subscribe_hitboxes`].
pub type HitboxListener = Arc<dyn Fn(&HitboxEvent) + Send + Sync>;

/// An untrusted click, resolved to the actor that owned the ID on arrival.
pub(super) struct Click {
    viewer: ViewerId,
    actor: ActorId,
    action: Interaction,
    aim: Aim,
    reach: f64,
}

pub(super) struct Children {
    actor: ActorId,
    pub(super) boxes: Hitboxes,
    /// Entity ID and UUID per box, shared by all viewers.
    pub(super) entities: Vec<(i32, Uuid)>,
    pub(super) permission: Option<String>,
    /// Volumes the paired viewers have.
    feed: VolumeFeed,
    /// Last target dimensions advertised by a single-entity renderer.
    size: Option<(f32, f32)>,
    players: BTreeMap<ViewerId, PlayerId>,
}

impl Children {
    /// Only reveal the interaction entities paired with this connection.
    pub(super) fn visible(&self, viewer: ViewerId) -> &[atoll_model::rig::Volume] {
        if self.players.contains_key(&viewer) {
            self.feed.current()
        } else {
            &[]
        }
    }

    pub(super) fn new(
        actor: ActorId,
        boxes: Hitboxes,
        entities: Vec<(i32, Uuid)>,
        permission: Option<String>,
    ) -> Self {
        Self {
            actor,
            boxes,
            entities,
            permission,
            feed: VolumeFeed::default(),
            size: None,
            players: BTreeMap::new(),
        }
    }

    /// Follow the pairings and the pose the display planner just settled.
    pub(super) fn step(
        &mut self,
        step: &Step<'_>,
        instance: &RigInstance,
        bones: &[Affine],
        queues: &mut BTreeMap<ViewerId, Queue>,
        events: &mut Vec<HitboxEvent>,
        metrics: &Metrics,
    ) {
        let actor = self.actor;
        let mut viewers: BTreeSet<ViewerId> = instance.paired().collect();
        if viewers.is_empty() && self.players.is_empty() {
            return;
        }
        if !viewers.is_empty() {
            metrics.add(Total::HitboxPoses, 1);
            if let Err(error) = self.boxes.advance(instance.transform, bones) {
                tracing::warn!(actor = actor.0, %error, "Actor hitboxes withdrawn");
                viewers.clear();
            }
        }
        let volumes = if viewers.is_empty() {
            Vec::new()
        } else {
            self.boxes.volumes()
        };
        // Only a viewer who can click soon needs the boxes every tick.
        let zone = ClickZone::new(&volumes);
        let close: BTreeMap<ViewerId, bool> = viewers
            .iter()
            .map(|&viewer| {
                let close = zone.is_some_and(|zone| {
                    step.sessions.get(&viewer).is_some_and(|session| {
                        let (eye, reach) = session.clicker();
                        zone.is_close(eye, reach)
                    })
                });
                (viewer, close)
            })
            .collect();
        // Actors take turns, so their distant updates do not share one tick.
        let due = (step.tick + actor.0).is_multiple_of(u64::from(instance.tracking.far_ticks));
        let (entered, left) = self.boxes.pair(viewers);
        let hitbox = |index| HitboxId { actor, index };
        for viewer in left {
            if let Some(player) = self.players.remove(&viewer) {
                events.extend(
                    (0..self.entities.len()).map(|i| HitboxEvent::Removed(player, hitbox(i))),
                );
            }
            if !step.java(&viewer) {
                continue;
            }
            let gone = self.entities.iter().map(|&(entity, _)| entity);
            queues
                .entry(viewer)
                .or_default()
                .hitboxes_removed
                .extend(gone);
        }

        for batch in self.feed.step(&volumes, due, &close) {
            let mut java = batch.viewers.iter().filter(|id| step.java(id)).peekable();
            if java.peek().is_none() {
                continue;
            }
            let packets = self.moves(&batch.changes);
            for viewer in java {
                let queue = queues.entry(*viewer).or_default();
                queue.packets.extend(packets.iter().cloned());
                queue.hitbox_updates += packets.len() as u64;
            }
        }

        if step.native
            && let Some(&(entity, _)) = self.entities.first()
        {
            let size = super::bedrock::bounds(instance.transform.translation, &volumes);
            if self
                .size
                .is_some_and(|(w, h)| (size.0 - w).abs().max((size.1 - h).abs()) > 1. / 64.)
            {
                let packet = std::cell::OnceCell::new();
                for viewer in self.players.keys().filter(|id| !step.java(id)) {
                    let packet = packet.get_or_init(|| super::bedrock::resize(entity, size));
                    queues
                        .entry(*viewer)
                        .or_default()
                        .packets
                        .extend(packet.iter().cloned());
                }
                self.size = Some(size);
            } else if self.size.is_none() {
                self.size = Some(size);
            }
        }
        if entered.is_empty() {
            return;
        }
        let volumes = self.feed.current();
        let packets = std::cell::OnceCell::new();
        for viewer in entered {
            let Some(session) = step.sessions.get(&viewer) else {
                continue;
            };
            let player = PlayerId(session.player.gameprofile.id);
            self.players.insert(viewer, player);
            events.extend((0..self.entities.len()).map(|i| HitboxEvent::Paired(player, hitbox(i))));
            if session.native.is_some() {
                continue;
            }
            let packets = packets.get_or_init(|| {
                let mut packets = Vec::with_capacity(volumes.len() * 2);
                for (&(entity, uuid), volume) in self.entities.iter().zip(volumes) {
                    packets.extend(
                        wire::interaction(entity, uuid, volume)
                            .into_iter()
                            .flatten(),
                    );
                }
                packets
            });
            let queue = queues.entry(viewer).or_default();
            queue.packets.extend(packets.iter().cloned());
            queue.hitbox_spawns += self.entities.len() as u64;
        }
    }

    /// Packets for changed volumes, shared by one group of viewers.
    fn moves(&self, changes: &[VolumeChange]) -> Vec<Bytes> {
        let mut packets = Vec::with_capacity(changes.len());
        for change in changes {
            let Some(&(entity, _)) = self.entities.get(change.hitbox) else {
                continue;
            };
            packets.extend(wire::interaction_move(entity, &change.volume));
            if change.resized {
                packets.extend(wire::interaction_size(entity, &change.volume));
            }
        }
        packets
    }
}

pub(crate) fn viewer_id(player: &Player) -> ViewerId {
    ViewerId(u64::from(player.get_entity().entity_id.cast_unsigned()))
}

/// Where the player looks from now.
pub(crate) fn sight(player: &Player) -> Option<Sight> {
    let eye = player.eye_position();
    let (yaw, pitch) = player.rotation();
    Sight::new([eye.x, eye.y, eye.z], yaw, pitch)
}

/// Feeds clicks on IDs outside the world into the next tick boundary.
pub(super) struct Clicks(pub(super) Weak<Inner>);

impl EventRwHandler<PlayerInteractUnknownEntityEvent> for Clicks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerInteractUnknownEntityEvent,
    ) -> BoxFuture<'a, ()> {
        let action = match event.action {
            ActionType::Attack => Interaction::Attack,
            ActionType::Interact | ActionType::InteractAt => Interaction::Use,
        };
        if let Some(inner) = self.0.upgrade()
            && inner.click(&event.player, event.entity_id, action)
        {
            event.cancelled = true;
        }
        Box::pin(async {})
    }
}

impl Inner {
    /// Queue a click if the ID belongs to a live hitbox. Other IDs, including
    /// those of removed actors, are not ours and have no effect.
    fn click(&self, player: &Player, entity: i32, action: Interaction) -> bool {
        let mut state = lock(&self.state);
        let Some(&actor) = state.targets.get(&entity) else {
            return false;
        };
        let viewer = viewer_id(player);
        let able = player.gamemode.load() != GameMode::Spectator
            && player.living_entity.health.load() > 0.;
        let queued = state.clicks.iter().filter(|c| c.viewer == viewer).count();
        // The view of this moment. The look packet of the client tick that
        // clicked follows the click, so the boundary adds the later view. If
        // the look misses that boundary too, `Aim` waits for the next one.
        match sight(player) {
            Some(sight) if able && queued < MAX_CLICKS => state.clicks.push(Click {
                viewer,
                actor,
                action,
                aim: Aim::new(sight),
                reach: player.entity_interaction_range(),
            }),
            _ => self.metrics.add(Total::Refused, 1),
        }
        true
    }

    /// Decide the queued clicks against the poses viewers had before this
    /// tick's step. One player causes at most one hit per actor, action and
    /// tick, however many boxes the clicks named. A click whose rays met
    /// no box within reach stays queued for exactly one more boundary.
    pub(super) fn judge(
        &self,
        server: &Server,
        state: &mut State,
        sessions: &BTreeMap<ViewerId, Session>,
        events: &mut Vec<HitboxEvent>,
    ) {
        let mut clicks = std::mem::take(&mut state.clicks);
        let current: &State = state;
        let (hits, refused) = settle(&mut clicks, events, |click| {
            decide(server, current, sessions, click)
        });
        self.metrics.add(Total::Kept, clicks.len() as u64);
        state.clicks = clicks;
        self.metrics.add(Total::Hits, hits);
        self.metrics.add(Total::Refused, refused);
    }
}

/// Apply one boundary's decisions. Clicks without a decision stay in the
/// queue. Returns how many were accepted and refused.
fn settle(
    clicks: &mut Vec<Click>,
    events: &mut Vec<HitboxEvent>,
    mut decide: impl FnMut(&mut Click) -> Option<Result<ActorHit, Refusal>>,
) -> (u64, u64) {
    let mut accepted = BTreeSet::new();
    let (mut hits, mut refused) = (0, 0);
    clicks.retain_mut(|click| {
        match decide(click) {
            None => return true,
            Some(Ok(hit)) => {
                let attack = click.action == Interaction::Attack;
                if accepted.insert((click.viewer, click.actor, attack)) {
                    hits += 1;
                    events.push(HitboxEvent::Hit(hit));
                } else {
                    refused += 1;
                }
            }
            Some(Err(refusal)) => {
                tracing::debug!(actor = click.actor.0, %refusal, "Actor click refused");
                refused += 1;
            }
        }
        false
    });
    (hits, refused)
}

/// `None` if the click has to wait for the next boundary.
fn decide(
    server: &Server,
    state: &State,
    sessions: &BTreeMap<ViewerId, Session>,
    click: &mut Click,
) -> Option<Result<ActorHit, Refusal>> {
    let Some(session) = sessions.get(&click.viewer) else {
        return Some(Err(Refusal::Unpaired));
    };
    let Some(children) = state
        .actors
        .get(&click.actor)
        .filter(|actor| !actor.removing && !actor.creature.as_ref().is_some_and(|c| c.dying))
        .and_then(|actor| actor.children.as_ref())
    else {
        return Some(Err(Refusal::Stale));
    };
    let player = &session.player;
    let uuid = player.gameprofile.id;
    let permitted = children.permission.as_ref().is_none_or(|node| {
        let level = player.permission_lvl.load();
        server.permission_manager.has_permission(&uuid, node, level)
    });
    let (viewer, actor, reach) = (click.viewer, click.actor, click.reach);
    let result = click.aim.judge(sight(player), |sights| {
        children.boxes.check(&Attempt {
            viewer,
            actor,
            world: session.world,
            sights,
            reach,
            permitted,
        })
    })?;
    Some(result.map(|hit| ActorHit {
        tick: state.tick,
        player: PlayerId(uuid),
        hitbox: HitboxId {
            actor,
            index: hit.hitbox,
        },
        action: click.action,
        distance: hit.distance,
        ray: hit.ray(),
    }))
}

#[cfg(test)]
mod tests {
    use atoll_model::rig::{HitboxShape, WorldId};

    use super::*;

    const ACTOR: ActorId = ActorId(1);
    const VIEWER: ViewerId = ViewerId(1);

    fn view(yaw: f32) -> Sight {
        Sight::new([0.; 3], yaw, 0.).unwrap()
    }

    fn click(yaw: f32) -> Click {
        Click {
            viewer: VIEWER,
            actor: ACTOR,
            action: Interaction::Attack,
            aim: Aim::new(view(yaw)),
            reach: 3.,
        }
    }

    /// One boundary at which the player looks along `yaw`.
    fn boundary(clicks: &mut Vec<Click>, yaw: f32) -> (Vec<HitboxEvent>, (u64, u64)) {
        let shape = HitboxShape {
            min: [-0.5, -0.5, 2.],
            max: [0.5, 0.5, 3.],
            node: None,
        };
        let mut boxes = Hitboxes::new(ACTOR, WorldId(0), 0, vec![shape]).unwrap();
        boxes.pair(BTreeSet::from([VIEWER]));
        let origin = Affine::trs([0.; 3], [0.; 3], [1.; 3]);
        boxes.advance(origin, &[]).unwrap();
        let mut events = Vec::new();
        let counts = settle(clicks, &mut events, |click| {
            let action = click.action;
            let result = click.aim.judge(Some(view(yaw)), |sights| {
                boxes.check(&Attempt {
                    viewer: VIEWER,
                    actor: ACTOR,
                    world: WorldId(0),
                    sights,
                    reach: 3.,
                    permitted: true,
                })
            })?;
            Some(result.map(|hit| ActorHit {
                tick: 0,
                player: PlayerId(Uuid::nil()),
                hitbox: HitboxId {
                    actor: ACTOR,
                    index: hit.hitbox,
                },
                action,
                distance: hit.distance,
                ray: hit.ray(),
            }))
        });
        (events, counts)
    }

    #[test]
    fn a_kept_click_stays_queued_and_hits_once_at_the_next_boundary() {
        // The box is at yaw 0. The look packet arrives after the boundary.
        let mut clicks = vec![click(180.)];
        assert_eq!(boundary(&mut clicks, 180.), (vec![], (0, 0)));
        assert_eq!(clicks.len(), 1, "the click was dropped");
        let (events, counts) = boundary(&mut clicks, 0.);
        assert!(matches!(events[..], [HitboxEvent::Hit(_)]));
        assert_eq!(counts, (1, 0));
        assert_eq!(boundary(&mut clicks, 0.), (vec![], (0, 0)));

        // A real miss is counted once, at the second boundary.
        let mut clicks = vec![click(180.)];
        assert_eq!(boundary(&mut clicks, 180.).1, (0, 0));
        assert_eq!(boundary(&mut clicks, 180.).1, (0, 1));
        assert!(clicks.is_empty());
    }

    #[test]
    fn a_kept_and_a_new_click_give_one_hit_at_the_same_boundary() {
        let mut clicks = vec![click(180.)];
        assert_eq!(boundary(&mut clicks, 180.).1, (0, 0));
        clicks.push(click(0.));
        let (events, counts) = boundary(&mut clicks, 0.);
        assert_eq!((events.len(), counts), (1, (1, 1)));
        assert!(clicks.is_empty());
    }
}
