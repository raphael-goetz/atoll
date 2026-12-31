//! NPCs, text displays and dialog screens as a stock client sees them, and
//! the answers it sends. Test bots use this to read and to click them.

use pumpkin_data::{
    entity::EntityType,
    meta_data_type::MetaDataType,
    packet::{CURRENT_MC_VERSION, PacketId, clientbound::play as id},
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::{
    java::{client::play::CSpawnEntity, server::play::SCustomClickAction},
    ser::{NetworkReadExt, NetworkReadSliceExt},
};
use pumpkin_util::text::TextComponent;

use crate::{WireError, encode, play::component, read_varint};

/// Fields of one entity data update. Absent ones did not change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FigureData {
    /// Head direction in degrees, from -180 to 180.
    pub head_yaw: Option<f32>,
    /// Nameplate as plain text.
    pub name: Option<String>,
    /// Text of a text display as plain text, lines separated by `\n`.
    pub text: Option<String>,
    /// Look of a player-like entity: the texture in the pack, or `None`
    /// inside for the client's default look.
    pub skin: Option<Option<String>>,
}

/// A dialog screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DialogScreen {
    /// Title as plain text.
    pub title: String,
    /// Body as plain text.
    pub text: String,
    /// Label and custom click ID of every button.
    pub buttons: Vec<(String, String)>,
}

/// One decoded packet.
#[derive(Clone, Debug, PartialEq)]
pub enum FigurePacket {
    /// A player-like entity or a text display entered view.
    Spawned {
        /// World-local entity ID.
        entity: i32,
        /// `mannequin` or `text_display`.
        kind: &'static str,
        /// Position in blocks.
        position: [f64; 3],
        /// Facing in degrees, from -180 to 180.
        yaw: f32,
    },
    /// Text or look of an entity.
    Data {
        /// World-local entity ID.
        entity: i32,
        /// What changed.
        data: FigureData,
    },
    /// A dialog screen opened, in place of any other.
    Dialog(DialogScreen),
    /// The server closed the dialog screen.
    DialogClosed,
}

/// The texture of a profile that names no account. Any other profile is
/// refused, because the client would ask an account service about it.
fn look(input: &mut &[u8]) -> Result<Option<String>, WireError> {
    let flag = |input: &mut &[u8]| input.get_bool().map_err(WireError::codec);
    // A complete profile, a name, an account ID.
    for _ in 0..3 {
        if flag(input)? {
            return Err(WireError::Invalid("skin of an account"));
        }
    }
    if read_varint(input)? != 0 {
        return Err(WireError::Invalid("skin with account data"));
    }
    let texture = |input: &mut &[u8]| -> Result<Option<String>, WireError> {
        if !flag(input)? {
            return Ok(None);
        }
        let name = input.get_str_borrowed().map_err(WireError::codec)?;
        Ok(Some(name.to_owned()))
    };
    let skin = texture(input)?;
    // Cape and elytra.
    texture(input)?;
    texture(input)?;
    if flag(input)? {
        read_varint(input)?;
    }
    Ok(skin)
}

fn data(input: &mut &[u8]) -> Result<Option<FigurePacket>, WireError> {
    let entity = read_varint(input)?;
    let is = |found: i32, expected: MetaDataType| found == expected.id(CURRENT_MC_VERSION);
    let mut data = FigureData::default();
    loop {
        let index = input.get_u8().map_err(WireError::codec)?;
        if index == 0xff {
            break;
        }
        let kind = read_varint(input)?;
        if is(kind, MetaDataType::INT) {
            read_varint(input)?;
        } else if is(kind, MetaDataType::FLOAT) {
            input.get_f32_be().map_err(WireError::codec)?;
        } else if is(kind, MetaDataType::BYTE) || is(kind, MetaDataType::BOOLEAN) {
            input.get_u8().map_err(WireError::codec)?;
        } else if is(kind, MetaDataType::COMPONENT) {
            let text = component(input)?;
            if index == 23 {
                data.text = Some(text);
            }
        } else if is(kind, MetaDataType::OPTIONAL_COMPONENT) {
            let text = if input.get_bool().map_err(WireError::codec)? {
                component(input)?
            } else {
                String::new()
            };
            if index == 2 {
                data.name = Some(text);
            }
        } else if is(kind, MetaDataType::RESOLVABLE_PROFILE) {
            data.skin = Some(look(input)?);
        } else {
            // Another kind of entity.
            return Ok(None);
        }
    }
    Ok((data != FigureData::default()).then_some(FigurePacket::Data { entity, data }))
}

fn plain(tag: Option<&NbtTag>) -> String {
    tag.map(|tag| TextComponent::from_nbt(tag).get_text())
        .unwrap_or_default()
}

fn compound(tag: &NbtTag) -> Option<&NbtCompound> {
    tag.extract_compound()
}

fn dialog(input: &mut &[u8]) -> Result<Option<FigurePacket>, WireError> {
    // Zero announces an inline dialog, anything else a registered one.
    if read_varint(input)? != 0 {
        return Ok(None);
    }
    let dialog = input
        .get_compound_nbt_borrowed(&CURRENT_MC_VERSION)
        .map_err(WireError::codec)?
        .ok_or(WireError::Invalid("dialog without content"))?;
    let list = |name: &str| dialog.get_list(name).unwrap_or_default().iter();
    let text = list("body")
        .filter_map(compound)
        .map(|body| plain(body.get("contents")))
        .collect::<Vec<_>>()
        .join("\n");
    let buttons = list("actions")
        .filter_map(compound)
        .map(|button| {
            let id = button
                .get_compound("action")
                .and_then(|action| action.get_string("id"))
                .unwrap_or_default();
            (plain(button.get("label")), id.to_owned())
        })
        .collect();
    Ok(Some(FigurePacket::Dialog(DialogScreen {
        title: plain(dialog.get("title")),
        text,
        buttons,
    })))
}

/// Decode a clientbound play packet, including its ID, if it belongs here.
pub fn decode(mut input: &[u8]) -> Result<Option<FigurePacket>, WireError> {
    let packet_id = PacketId(read_varint(&mut input)?);
    let input = &mut input;
    match packet_id {
        id::ADD_ENTITY => {
            let spawn = CSpawnEntity::read_packet_data(input, &CURRENT_MC_VERSION)
                .map_err(WireError::codec)?;
            let kinds = [&EntityType::MANNEQUIN, &EntityType::TEXT_DISPLAY];
            let kind = kinds
                .into_iter()
                .find(|kind| i32::from(kind.id) == spawn.r#type.0);
            Ok(kind.map(|kind| FigurePacket::Spawned {
                entity: spawn.entity_id.0,
                kind: kind.resource_name,
                position: [spawn.position.x, spawn.position.y, spawn.position.z],
                yaw: f32::from(spawn.yaw.cast_signed()) * 360. / 256.,
            }))
        }
        id::SET_ENTITY_DATA => data(input),
        id::ROTATE_HEAD => {
            let entity = read_varint(input)?;
            let angle = input.get_u8().map_err(WireError::codec)?.cast_signed();
            Ok(Some(FigurePacket::Data {
                entity,
                data: FigureData {
                    head_yaw: Some(f32::from(angle) * 360. / 256.),
                    ..FigureData::default()
                },
            }))
        }
        id::SHOW_DIALOG => dialog(input),
        id::CLEAR_DIALOG => Ok(Some(FigurePacket::DialogClosed)),
        _ => Ok(None),
    }
}

/// Press a dialog button that has this custom click ID.
pub fn answer(id: &str) -> Result<Vec<u8>, WireError> {
    encode(&SCustomClickAction {
        action_id: id,
        payload: None,
    })
}
