//! Project the display planner's pairing and cadence onto a single client entity.
//! The first interaction ID selects the actor. As on Java, the server raycasts
//! all its posed boxes, independently of the ID supplied in the click.

use std::collections::BTreeMap;

use atoll_model::rig::Volume;
use bytes::Bytes;
use pumpkin_core::net::bedrock::BedrockClient;
use pumpkin_protocol::{
    BClientPacket,
    bedrock::client::{
        CAddActor, CMoveActorDelta, CRemoveActor, CSetActorData,
        MOVE_ACTOR_DELTA_FLAG_HAS_HEAD_YAW, MOVE_ACTOR_DELTA_FLAG_HAS_X,
        MOVE_ACTOR_DELTA_FLAG_HAS_Y, MOVE_ACTOR_DELTA_FLAG_HAS_YAW, MOVE_ACTOR_DELTA_FLAG_HAS_Z,
        MetadataValue as Value, SyncedActorDataList, entity_data_flag as flag,
        entity_data_key as key,
    },
    bedrock::server::actor_event::{ActorEventID, SActorEvent},
    codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
    serial::PacketWrite,
};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};

use super::{Actor, DisplayChange, Queue, Reaction, Step, TickPlan, ViewerId};

fn encode(packet: &impl BClientPacket) -> Option<Bytes> {
    let mut bytes = Vec::new();
    BedrockClient::write_raw_packet(packet, &mut bytes).ok()?;
    Some(bytes.into())
}

// Bedrock targets a single upright square prism centred on the model.
// Enclose off-centre boxes too. The extra space can never score a hit.
pub(super) fn bounds([x, y, z]: [f64; 3], volumes: &[Volume]) -> (f32, f32) {
    let mut width = 0_f32;
    let mut height = 0_f32;
    for volume in volumes {
        let [a, b, c] = volume.position;
        width = width.max(volume.width + 2. * (a - x).abs().max((c - z).abs()) as f32);
        height = height.max(volume.height + (b - y) as f32);
    }
    (width, height)
}

pub(super) fn resize(entity: i32, (width, height): (f32, f32)) -> Option<Bytes> {
    let mut actor_data = SyncedActorDataList::new();
    actor_data.set(key::WIDTH, Value::Float(width));
    actor_data.set(key::HEIGHT, Value::Float(height));
    encode(&CSetActorData {
        target_runtime_id: VarULong(entity as u64),
        actor_data,
        synced_properties: Default::default(),
        tick: VarULong(0),
    })
}

struct Model {
    entity: i32,
    at: [f64; 3],
    yaw: f32,
}

impl Model {
    fn spawn(&self, identifier: &str, boxes: &[Volume], name: Option<&str>) -> Option<Bytes> {
        let (width, height) = bounds(self.at, boxes);
        let mut data = SyncedActorDataList::new();
        data.set_actor_flag(flag::NO_AI, true);
        data.set_actor_flag(flag::SILENT, true);
        data.set(key::WIDTH, Value::Float(width));
        data.set(key::HEIGHT, Value::Float(height));
        if let Some(name) = name {
            data.set_actor_flag(flag::SHOW_NAME, true);
            data.set_actor_flag(flag::ALWAYS_SHOW_NAME, true);
            data.set(key::ALWAYS_SHOW_NAME_TAG, Value::Byte(1));
            data.set(key::NAME, Value::String(name.into()));
        }
        let [x, y, z] = self.at.map(|v| v as f32);
        encode(&CAddActor {
            target_actor_id: VarLong(i64::from(self.entity)),
            target_runtime_id: VarULong(self.entity as u64),
            actor_type: identifier.to_owned(),
            position: Vector3::new(x, y, z),
            velocity: Vector3::default(),
            rotation: Vector2::new(0., self.yaw),
            y_head_rotation: self.yaw,
            y_body_rotation: self.yaw,
            attributes_list: Vec::new(),
            actor_data: data,
            synced_properties: Default::default(),
            actor_links: Vec::new(),
            passenger_of_block: None,
        })
    }

    fn travel(&self) -> Option<Bytes> {
        let yaw = (self.yaw.rem_euclid(360.) * (256. / 360.)) as u8;
        let [x, y, z] = self.at.map(|v| v as f32);
        encode(&CMoveActorDelta::new(
            VarULong(self.entity as u64),
            MOVE_ACTOR_DELTA_FLAG_HAS_X
                | MOVE_ACTOR_DELTA_FLAG_HAS_Y
                | MOVE_ACTOR_DELTA_FLAG_HAS_Z
                | MOVE_ACTOR_DELTA_FLAG_HAS_YAW
                | MOVE_ACTOR_DELTA_FLAG_HAS_HEAD_YAW,
            x,
            y,
            z,
            0,
            yaw,
            yaw,
        ))
    }
}

pub(super) fn project(
    actor: &Actor,
    plan: &TickPlan,
    step: &Step<'_>,
    queues: &mut BTreeMap<ViewerId, Queue>,
) {
    let Some((id, turn)) = actor.model else {
        return;
    };
    let Some(&(entity, _)) = actor
        .children
        .as_ref()
        .and_then(|c| c.entities.first())
        .or_else(|| actor.entities.values().next())
    else {
        return;
    };
    let model = Model {
        entity,
        at: actor.instance.transform.translation,
        // The rig at rest looks north. Minecraft yaw zero faces south.
        yaw: (180. - actor.yaw - turn) as f32,
    };
    let motion = std::cell::OnceCell::new();
    for batch in &plan.batches {
        // A rig's display nodes never change during its lifetime. Each
        // batch thus either pairs, updates, or withdraws the whole model.
        let Some(change) = batch.changes.first() else {
            continue;
        };
        for viewer in &batch.viewers {
            let Some(tables) = step.sessions.get(viewer).and_then(|s| s.native.as_ref()) else {
                continue;
            };
            let packet = match change {
                DisplayChange::Spawn(_) => {
                    let Some(definition) = tables.actor(id) else {
                        continue;
                    };
                    let volumes = actor
                        .children
                        .as_ref()
                        .map_or(&[][..], |c| c.visible(*viewer));
                    model.spawn(
                        &definition.identifier,
                        volumes,
                        actor.creature.as_ref().map(|c| c.text.as_str()),
                    )
                }
                DisplayChange::Remove(_) => encode(&CRemoveActor::new(VarLong(i64::from(entity)))),
                DisplayChange::Update { .. } if step.tick <= actor.travel_until => {
                    motion.get_or_init(|| model.travel()).clone()
                }
                DisplayChange::Update { .. } => None,
            };
            if let Some(packet) = packet {
                queues.entry(*viewer).or_default().packets.push(packet);
            }
        }
    }
}

// Protocol 2259, AnimateEntityPacket. Unlike locomotion (the client entity's
// speed controller), these clips are one-shots triggered by the shared clock.
fn animate(entity: i32, animation: &str) -> Option<Bytes> {
    let mut bytes = Vec::new();
    VarUInt(158).write(&mut bytes).ok()?;
    animation.write(&mut bytes).ok()?;
    "default".write(&mut bytes).ok()?;
    "query.any_animation_finished".write(&mut bytes).ok()?;
    0_i32.write(&mut bytes).ok()?;
    "controller.animation.atoll.action".write(&mut bytes).ok()?;
    0.1_f32.write(&mut bytes).ok()?;
    VarUInt(1).write(&mut bytes).ok()?;
    VarULong(entity as u64).write(&mut bytes).ok()?;
    Some(bytes.into())
}

pub(super) fn reaction(
    queue: &mut Vec<Bytes>,
    entity: i32,
    cue: Reaction,
    clip: Option<&str>,
    text: &str,
) {
    let runtime = VarULong(entity as u64);
    if cue != Reaction::Attack {
        let mut actor_data = SyncedActorDataList::new();
        actor_data.set(key::NAME, Value::String(text.into()));
        queue.extend(encode(&CSetActorData {
            target_runtime_id: runtime,
            actor_data,
            synced_properties: Default::default(),
            tick: VarULong(0),
        }));
    }
    if let Some(clip) = clip {
        queue.extend(animate(entity, clip));
    } else {
        queue.extend(encode(&SActorEvent {
            target_runtime_id: runtime,
            event_id: match cue {
                Reaction::Attack => ActorEventID::StartAttacking,
                Reaction::Hurt => ActorEventID::Hurt,
                Reaction::Death => ActorEventID::Death,
            },
            data: VarInt(0),
            fire_at_position: None,
        }));
    }
}
