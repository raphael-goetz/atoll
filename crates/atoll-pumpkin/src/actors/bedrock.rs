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
        CAddActor, CMoveActorDelta, CRemoveActor, MOVE_ACTOR_DELTA_FLAG_HAS_HEAD_YAW,
        MOVE_ACTOR_DELTA_FLAG_HAS_X, MOVE_ACTOR_DELTA_FLAG_HAS_Y, MOVE_ACTOR_DELTA_FLAG_HAS_YAW,
        MOVE_ACTOR_DELTA_FLAG_HAS_Z, MetadataValue as Value, SyncedActorDataList,
        entity_data_flag as flag, entity_data_key as key,
    },
    codec::{var_long::VarLong, var_ulong::VarULong},
};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};

use super::{Actor, DisplayChange, Queue, Session, TickPlan, ViewerId};

fn encode(packet: &impl BClientPacket) -> Option<Bytes> {
    let mut bytes = Vec::new();
    BedrockClient::write_raw_packet(packet, &mut bytes).ok()?;
    Some(bytes.into())
}

// Bedrock targets a single upright square prism centred on the model.
// Enclose off-centre boxes too. The extra space can never score a hit.
fn bounds([x, y, z]: [f64; 3], volumes: &[Volume]) -> (f32, f32) {
    let mut width = 0_f32;
    let mut height = 0_f32;
    for volume in volumes {
        let [a, b, c] = volume.position;
        width = width.max(volume.width + 2. * (a - x).abs().max((c - z).abs()) as f32);
        height = height.max(volume.height + (b - y) as f32);
    }
    (width, height)
}

struct Model {
    entity: i32,
    at: [f64; 3],
    yaw: f32,
}

impl Model {
    fn spawn(&self, identifier: &str, boxes: &[Volume]) -> Option<Bytes> {
        let (width, height) = bounds(self.at, boxes);
        let mut data = SyncedActorDataList::new();
        data.set_actor_flag(flag::NO_AI, true);
        data.set_actor_flag(flag::SILENT, true);
        data.set(key::WIDTH, Value::Float(width));
        data.set(key::HEIGHT, Value::Float(height));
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
    sessions: &BTreeMap<ViewerId, Session>,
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
            let Some(tables) = sessions.get(viewer).and_then(|s| s.native.as_ref()) else {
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
                    model.spawn(&definition.identifier, volumes)
                }
                DisplayChange::Remove(_) => encode(&CRemoveActor::new(VarLong(i64::from(entity)))),
                DisplayChange::Update { .. } if actor.travels => {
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
