//! Project the display planner's pairing and cadence onto a single client entity.
//! The first interaction ID selects the actor. As on Java, the server raycasts
//! all its posed boxes, independently of the ID supplied in the click.

use std::collections::BTreeMap;

use atoll_model::rig::Volume;
use atoll_types::play::{PropBody, PropTransform};
use bytes::Bytes;
use pumpkin_core::net::bedrock::BedrockClient;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_protocol::{
    BClientPacket,
    bedrock::client::{
        CAddActor, CAddItemActor, CMobArmorEquipment, CMoveActorDelta, CRemoveActor, CSetActorData,
        MOVE_ACTOR_DELTA_FLAG_HAS_HEAD_YAW, MOVE_ACTOR_DELTA_FLAG_HAS_PITCH,
        MOVE_ACTOR_DELTA_FLAG_HAS_X, MOVE_ACTOR_DELTA_FLAG_HAS_Y, MOVE_ACTOR_DELTA_FLAG_HAS_YAW,
        MOVE_ACTOR_DELTA_FLAG_HAS_Z, MetadataValue as Value, SyncedActorDataList,
        entity_data_flag as flag, entity_data_key as key,
    },
    bedrock::server::actor_event::{ActorEventID, SActorEvent},
    codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
    serial::PacketWrite,
};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};

use super::{Actor, Creature, DisplayChange, Queue, Reaction, Step, TickPlan, ViewerId};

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
    pitch: f32,
}

impl Model {
    fn spawn(
        &self,
        identifier: &str,
        boxes: &[Volume],
        creature: Option<&Creature>,
    ) -> Option<Bytes> {
        let (width, height) = bounds(self.at, boxes);
        let mut data = SyncedActorDataList::new();
        data.set_actor_flag(flag::NO_AI, true);
        data.set_actor_flag(flag::SILENT, true);
        data.set(key::WIDTH, Value::Float(width));
        data.set(key::HEIGHT, Value::Float(height));
        if let Some(creature) = creature {
            if boxes.is_empty() {
                // Lift the label without giving the model a clickable width.
                data.set(key::HEIGHT, Value::Float(creature.height as f32));
            }
            data.set_actor_flag(flag::SHOW_NAME, true);
            data.set_actor_flag(flag::ALWAYS_SHOW_NAME, true);
            data.set(key::ALWAYS_SHOW_NAME_TAG, Value::Byte(1));
            data.set(key::NAME, Value::String(creature.text.clone()));
        }
        self.add(identifier, data)
    }

    fn add(&self, identifier: &str, data: SyncedActorDataList) -> Option<Bytes> {
        let [x, y, z] = self.at.map(|v| v as f32);
        encode(&CAddActor {
            target_actor_id: VarLong(i64::from(self.entity)),
            target_runtime_id: VarULong(self.entity as u64),
            actor_type: identifier.to_owned(),
            position: Vector3::new(x, y, z),
            velocity: Vector3::default(),
            rotation: Vector2::new(self.pitch, self.yaw),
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
                | MOVE_ACTOR_DELTA_FLAG_HAS_PITCH
                | MOVE_ACTOR_DELTA_FLAG_HAS_YAW
                | MOVE_ACTOR_DELTA_FLAG_HAS_HEAD_YAW,
            x,
            y,
            z,
            (self.pitch.rem_euclid(360.) * (256. / 360.)) as u8,
            yaw,
            yaw,
        ))
    }
}

pub(crate) fn lightning(entity: i32, at: [f64; 3]) -> Option<Bytes> {
    let model = Model {
        entity,
        at,
        yaw: 0.,
        pitch: 0.,
    };
    model.spawn("minecraft:lightning_bolt", &[], None)
}

pub(crate) fn remove(entity: i32) -> Option<Bytes> {
    encode(&CRemoveActor::new(VarLong(i64::from(entity))))
}

// Head attachables already include the 5/8 head transform. Position the
// stand's head pivot at the authored point on every spawn and glide.
fn prop_model(entity: i32, body: &PropBody) -> (Model, f32) {
    let mut at = body.at;
    let scale = match body.transform {
        PropTransform::Head => {
            let scale = body.scale / 0.625;
            at[1] -= 1.5 * f64::from(scale);
            scale
        }
        PropTransform::Fixed => body.scale,
    };
    (
        Model {
            entity,
            at,
            yaw: body.yaw,
            pitch: body.pitch,
        },
        scale,
    )
}

pub(crate) fn glide(entity: i32, body: &PropBody) -> Option<Bytes> {
    prop_model(entity, body).0.travel()
}

/// Reuse the viewer's inventory mapping. A fixed prop is a packet-only
/// item, never a pickup. A worn prop needs a head bone for its attachable.
pub(crate) fn prop(
    client: &BedrockClient,
    entity: i32,
    body: &PropBody,
    stack: &ItemStack,
    refresh: bool,
) -> Option<Vec<Bytes>> {
    let (model, scale) = prop_model(entity, body);
    let mut data = SyncedActorDataList::new();
    data.set_actor_flag(flag::NO_AI, true);
    data.set_actor_flag(flag::SILENT, true);
    data.set(key::SCALE, Value::Float(scale));
    data.set(key::WIDTH, Value::Float(0.));
    data.set(key::HEIGHT, Value::Float(0.));
    let target_runtime_id = VarULong(entity as u64);
    let mut packets = Vec::with_capacity(2);
    match body.transform {
        PropTransform::Head => {
            if !refresh {
                data.set_actor_flag(flag::INVISIBLE, true);
                if body.full_bright {
                    data.set(key::MARK_VARIANT, Value::Int(1));
                }
                packets.push(model.add("minecraft:armor_stand", data)?);
            }
            packets.push(encode(&CMobArmorEquipment {
                target_runtime_id,
                head: client.item_descriptor(stack),
                chest: Default::default(),
                legs: Default::default(),
                feet: Default::default(),
                body: Default::default(),
            })?);
        }
        PropTransform::Fixed => {
            if refresh {
                packets.push(remove(entity)?);
            }
            let [x, y, z] = model.at.map(|v| v as f32);
            packets.push(encode(&CAddItemActor {
                target_actor_id: VarLong(i64::from(entity)),
                target_runtime_id,
                item: client
                    .resources
                    .get()
                    .and_then(|r| r.item(stack))
                    .unwrap_or_else(|| stack.into()),
                position: Vector3::new(x, y, z),
                velocity: Vector3::default(),
                entity_data: data,
                is_from_fishing: false,
            })?);
        }
    }
    Some(packets)
}

impl Actor {
    // A mob can have goals but no damage targets. In that case the
    // display ID used for spawn must also receive all subsequent cues.
    pub(super) fn bedrock_entity(&self) -> Option<i32> {
        self.children
            .as_ref()
            .and_then(|c| c.entities.first())
            .or_else(|| self.entities.values().next())
            .map(|pair| pair.0)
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
    let Some(entity) = actor.bedrock_entity() else {
        return;
    };
    let model = Model {
        entity,
        at: actor.instance.transform.translation,
        pitch: 0.,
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
                    model.spawn(&definition.identifier, volumes, actor.creature.as_deref())
                }
                DisplayChange::Remove(_) => remove(entity),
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
