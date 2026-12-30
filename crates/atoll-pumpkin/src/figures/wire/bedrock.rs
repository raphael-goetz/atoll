//! Native projections of the same packet-only figures and their dialogues.

use std::{collections::BTreeMap, sync::atomic::Ordering};

use bytes::Bytes;
use pumpkin_core::{entity::player::Player, net::bedrock::BedrockClient};
use pumpkin_protocol::{
    BClientPacket,
    bedrock::client::{
        BuildPlatform, CAddActor, CAddPlayer, CModalFormRequest, CMoveActorDelta, CPlayerList,
        CRemoveActor, CSetActorData, CommandPermissionLevel, GameType,
        MOVE_ACTOR_DELTA_FLAG_HAS_HEAD_YAW, MetadataValue as Value, PlayerListEntry,
        PlayerPermissionLevel, SerializedAbilitiesData, SerializedAbilitiesDataSerializedLayer,
        Skin, SyncedActorDataList, entity_data_flag as flag, entity_data_key as key,
    },
    codec::{var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
    serial::PacketWrite,
};
use pumpkin_util::{
    math::{vector2::Vector2, vector3::Vector3},
    translation::Locale,
};
use serde_json::{Value as Json, json};
use tokio::sync::oneshot;

use super::{Body, Dialogue, FigureError, Session, Shown, component};

type Images = BTreeMap<String, Vec<u8>>;

/// Keep only the checked RGBA pixels once loaded. Geometry and arm style
/// belong to the figure, so one image can serve several different figures.
#[derive(Default)]
pub(in crate::figures) enum Skins {
    #[default]
    Absent,
    Waiting(Box<dyn FnOnce() -> Images + Send>),
    Loading(oneshot::Receiver<Images>),
    Ready(Images),
}

impl Skins {
    pub(in crate::figures) fn ready(&mut self, session: &Session, body: &Body) -> bool {
        if matches!(self, Self::Absent | Self::Ready(_))
            || !session.pack
            || !matches!(body, Body::Character { skin: Some(_), .. })
            || session.player.client.bedrock().is_none()
        {
            return true;
        }
        match self {
            Self::Waiting(_) => {
                let Some(server) = session.player.world().server.upgrade() else {
                    return false;
                };
                let (tx, rx) = oneshot::channel();
                if let Self::Waiting(load) = std::mem::replace(self, Self::Loading(rx)) {
                    drop(server.runtime.spawn_blocking(move || {
                        let images = load()
                            .into_iter()
                            .filter_map(|(name, png)| {
                                let skin = Player::skin_from_png(&png, name.clone(), false)?;
                                (skin.image_height == 64).then_some((name, skin.skin_data))
                            })
                            .collect();
                        let _ = tx.send(images);
                    }));
                }
            }
            Self::Loading(rx) => match rx.try_recv() {
                Ok(images) => *self = Self::Ready(images),
                Err(oneshot::error::TryRecvError::Closed) => *self = Self::Absent,
                Err(oneshot::error::TryRecvError::Empty) => {}
            },
            _ => {}
        }
        !matches!(self, Self::Loading(_))
    }
}

fn encode(packet: &impl BClientPacket) -> Option<Bytes> {
    let mut bytes = Vec::new();
    BedrockClient::write_raw_packet(packet, &mut bytes).ok()?;
    Some(bytes.into())
}

fn label(player: &Player, text: &Json) -> Result<String, FigureError> {
    let locale = player.config.load().locale.parse().unwrap_or(Locale::EnUs);
    Ok(component(text)?.0.to_bedrock_legacy(locale))
}

fn metadata() -> SyncedActorDataList {
    let mut data = SyncedActorDataList::new();
    for bit in [
        flag::SHOW_NAME,
        flag::ALWAYS_SHOW_NAME,
        flag::NO_AI,
        flag::SILENT,
    ] {
        data.set_actor_flag(bit, true);
    }
    data.set(key::ALWAYS_SHOW_NAME_TAG, Value::Byte(1));
    data
}

// A text's clickable child on Java doubles as the visible Bedrock actor.
// Thus a use always names the very ID that the host's hitbox index owns.
fn actor(shown: &Shown) -> i32 {
    shown.target().unwrap_or(shown.entity)
}

pub(super) fn spawn(queue: &mut Vec<Bytes>, shown: &Shown, pack: bool, skins: &Skins) {
    let spec = &shown.spec;
    let [x, y, z] = spec.position.map(|n| n as f32);
    let id = i64::from(actor(shown));
    let runtime = VarULong(id as u64);
    let rotation = Vector2::new(0., spec.yaw);
    let mut data = metadata();
    match spec.body {
        Body::Character { ref skin, slim, .. } => {
            let texture = skin.as_ref().filter(|_| pack);
            let mut skin = Skin::steve();
            if let (Skins::Ready(images), Some(name)) = (skins, texture)
                && let Some(pixels) = images.get(name)
            {
                skin.skin_data.clone_from(pixels);
            }
            skin.set_slim(slim);
            skin.skin_id = format!("atoll:{}", shown.uuid);
            skin.full_id.clone_from(&skin.skin_id);
            // The skin must be in the list before AddPlayer. Withdraw its
            // temporary profile as soon as the actor owns the skin.
            let mut list = CPlayerList {
                action: CPlayerList::ACTION_ADD,
                entries: vec![PlayerListEntry {
                    uuid: shown.uuid,
                    entity_unique_id: VarLong(id),
                    username: String::new(),
                    xuid: String::new(),
                    platform_chat_id: String::new(),
                    build_platform: BuildPlatform::Unknown,
                    skin,
                    is_teacher: false,
                    is_host: false,
                    is_sub_client: false,
                    player_color: [0; 4],
                }],
            };
            let add = CAddPlayer {
                uuid: shown.uuid,
                player_name: String::new(),
                target_runtime_id: runtime,
                platform_chat_id: String::new(),
                position: Vector3::new(
                    x,
                    y + pumpkin_data::entity::EntityType::PLAYER.eye_height,
                    z,
                ),
                velocity: Vector3::default(),
                rotation,
                y_head_rotation: spec.yaw,
                carried_item: Default::default(),
                player_game_type: GameType::Adventure,
                entity_data: data,
                synced_properties: Default::default(),
                abilities_data: SerializedAbilitiesData {
                    target_player_raw_id: id,
                    player_permissions: PlayerPermissionLevel::Visitor,
                    command_permissions: CommandPermissionLevel::Any,
                    layers: vec![SerializedAbilitiesDataSerializedLayer {
                        serialized_layer: 0,
                        abilities_set: 0,
                        ability_value: 0,
                        fly_speed: 0.05,
                        vertical_fly_speed: 0.05,
                        walk_speed: 0.1,
                    }],
                },
                actor_links: Vec::new(),
                passenger_of_block: None,
                device_id: String::new(),
                build_platform: BuildPlatform::Unknown,
            };
            let profile = encode(&list);
            list.action = CPlayerList::ACTION_REMOVE;
            if let (Some(profile), Some(body), Some(remove)) =
                (profile, encode(&add), encode(&list))
            {
                queue.extend([profile, body, remove]);
            }
        }
        Body::Text { clickable, .. } => {
            // Invisible, stationary nameplate. A label with no action has
            // zero dimensions so it does not intercept clicks on other actors.
            let (width, height) = clickable.unwrap_or_default();
            data.set_actor_flag(flag::INVISIBLE, true);
            data.set(key::WIDTH, Value::Float(width));
            data.set(key::HEIGHT, Value::Float(height));
            queue.extend(encode(&CAddActor {
                target_actor_id: VarLong(id),
                target_runtime_id: runtime,
                actor_type: "minecraft:armor_stand".into(),
                position: Vector3::new(x, y, z),
                velocity: Vector3::default(),
                rotation,
                y_head_rotation: spec.yaw,
                y_body_rotation: spec.yaw,
                attributes_list: Vec::new(),
                actor_data: data,
                synced_properties: Default::default(),
                actor_links: Vec::new(),
                passenger_of_block: None,
            }));
        }
    }
}

pub(super) fn remove(shown: &Shown) -> Option<Bytes> {
    encode(&CRemoveActor::new(VarLong(i64::from(actor(shown)))))
}

pub(super) fn head(entity: i32, yaw: u8) -> Option<Bytes> {
    encode(&CMoveActorDelta::new(
        VarULong(entity as u64),
        MOVE_ACTOR_DELTA_FLAG_HAS_HEAD_YAW,
        0.,
        0.,
        0.,
        0,
        0,
        yaw,
    ))
}

pub(super) fn text(player: &Player, shown: &Shown, text: &Json) -> Result<Bytes, FigureError> {
    let mut actor_data = SyncedActorDataList::new();
    actor_data.set(key::NAME, Value::String(label(player, text)?));
    encode(&CSetActorData {
        target_runtime_id: VarULong(actor(shown) as u64),
        actor_data,
        synced_properties: Default::default(),
        tick: VarULong(0),
    })
    .ok_or(FigureError::Invalid("figure caption"))
}

pub(super) fn dialogue(
    player: &Player,
    client: &BedrockClient,
    dialogue: &Dialogue,
) -> Result<(Bytes, u32), FigureError> {
    let mut buttons = Vec::with_capacity(dialogue.choices.len());
    for choice in &dialogue.choices {
        buttons.push(json!({"text": label(player, choice)?}));
    }
    if buttons.is_empty() {
        // There is no action behind the close button of a notice.
        buttons.push(json!({"text":"×"}));
    }
    let body = json!({
        "type":"form", "title":label(player, &dialogue.title)?,
        "content":label(player, &dialogue.text)?, "buttons":buttons,
    });
    let id = client.next_form_id.fetch_add(1, Ordering::Relaxed);
    let packet = encode(&CModalFormRequest {
        form_id: VarUInt(id),
        form_ui_json: body.to_string(),
    })
    .ok_or(FigureError::Invalid("dialogue"))?;
    Ok((packet, id))
}

pub(super) fn latest(client: &BedrockClient, form: u32) -> bool {
    client.next_form_id.load(Ordering::Relaxed) == form.wrapping_add(1)
}

pub(super) fn clear(client: &BedrockClient, form: u32) -> Option<Bytes> {
    // CloseForm clears the entire stack. Do not close a newer menu.
    if !latest(client, form) {
        return None;
    }
    let mut bytes = Vec::new();
    VarUInt(310).write(&mut bytes).ok()?;
    Some(bytes.into())
}
