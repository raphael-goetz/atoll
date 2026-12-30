//! Project one set of figures, captions and conversations for each viewer.

mod bedrock;

pub(super) use bedrock::Skins;

use bytes::Bytes;
use pumpkin_core::entity::player::Player;
use pumpkin_data::{
    entity::EntityType,
    packet::CURRENT_MC_VERSION,
    tracked_data::{mannequin, text_display},
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::{
    IdOr, VarInt,
    java::client::{
        dialog::DialogNBT,
        play::{CHeadRot, CPlayClearDialog, CPlayShowDialog, CSpawnEntity, MetadataSerializer},
    },
    ser::{NetworkWriteExt, WritingError},
};
use pumpkin_util::{math::vector3::Vector3, text::TextComponent, version::JavaMinecraftVersion};
use serde_json::Value as Json;
use uuid::Uuid;

use super::{Body, Dialogue, DialogueToken, FigureError, FigureSpec, Open, PREFIX, Session, Shown};
use crate::actors::{Entries, encode};

pub(super) fn connected(player: &Player) -> bool {
    if let Some(client) = player.client.bedrock() {
        return !client.is_closed()
            && client
                .ever_loaded
                .load(std::sync::atomic::Ordering::Relaxed);
    }
    crate::scenes::connected(player)
}

pub(super) fn send(player: &Player, packets: impl IntoIterator<Item = Bytes>) {
    if let Some(client) = player.client.bedrock() {
        for packet in packets {
            if !client.try_enqueue_packet_data(packet) {
                break;
            }
        }
    } else {
        super::send(player, packets);
    }
}

pub(super) fn enter(queue: &mut Vec<Bytes>, shown: &Shown, session: &Session, skins: &Skins) {
    if session.player.client.bedrock().is_some() {
        bedrock::spawn(queue, shown, session.pack, skins);
        return;
    }
    queue.extend(spawn(shown.entity, shown.uuid, &shown.spec, session.pack));
    if let Some((entity, uuid, volume)) = &shown.child {
        queue.extend(
            crate::actors::interaction(*entity, *uuid, volume)
                .into_iter()
                .flatten(),
        );
    }
}

pub(super) fn leave(shown: &Shown, session: &Session) -> Option<Bytes> {
    if session.player.client.bedrock().is_some() {
        bedrock::remove(shown)
    } else {
        crate::actors::remove(&shown.entities())
    }
}

pub(super) fn turn(player: &Player, entity: i32, yaw: u8) -> Option<Bytes> {
    if player.client.bedrock().is_some() {
        bedrock::head(entity, yaw)
    } else {
        head(entity, yaw)
    }
}

pub(super) fn caption(player: &Player, shown: &Shown, value: &Json) -> Result<Bytes, FigureError> {
    if player.client.bedrock().is_some() {
        bedrock::text(player, shown, value)
    } else {
        text(shown.entity, &shown.spec.body, value)
    }
}

pub(super) fn open(
    player: &Player,
    talk: &Dialogue,
    token: DialogueToken,
    previous: Option<&Open>,
) -> Result<Option<u32>, FigureError> {
    if let Some(client) = player.client.bedrock() {
        let (packet, id) = bedrock::dialogue(player, client, talk)?;
        // A busy client would dismiss the replacement. Clear just our
        // previous screen if no other sender used the form stack since.
        let clear = previous
            .filter(|open| open.viewer == super::viewer_id(player))
            .and_then(|open| open.form)
            .filter(|old| old.wrapping_add(1) == id)
            .and_then(|_| bedrock::clear(client, id));
        send(player, clear.into_iter().chain([packet]));
        Ok(Some(id))
    } else {
        let packet = dialogue(talk, |choice| {
            format!("{PREFIX}{}/{choice}", token.0.simple())
        })?;
        send(player, [packet]);
        Ok(None)
    }
}

pub(super) fn latest_form(player: &Player, id: u32) -> bool {
    player
        .client
        .bedrock()
        .is_some_and(|client| bedrock::latest(client, id))
}

pub(super) fn close(player: &Player, open: &Open) -> Option<Bytes> {
    if open.viewer != super::viewer_id(player) {
        return None;
    }
    match open.form {
        Some(id) => bedrock::clear(player.client.bedrock()?, id),
        None => clear(),
    }
}

/// All overlay layers of a skin.
const LAYERS: i8 = 0x7f;
/// Display.BillboardConstraints of the client.
const FIXED: i8 = 0;
const CENTER: i8 = 3;
/// Blocks per unit of a display's view range at the default entity distance.
const VIEW_UNIT: f32 = 64.;
/// Widths of a dialogue's text and buttons in pixels.
const TEXT_WIDTH: i32 = 300;
const BUTTON_WIDTH: i32 = 280;

fn component(text: &Json) -> Result<TextComponent, FigureError> {
    serde_json::from_value(text.clone()).map_err(|_| FigureError::Invalid("text component"))
}

/// A look from the pack, or the default look. It has neither a name nor an
/// ID, so the client never asks an account service for a profile. The
/// engine's own profile type cannot name slim arms.
struct Look<'a> {
    skin: Option<&'a str>,
    slim: bool,
}

impl MetadataSerializer for Look<'_> {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        // A partial profile without a name, an ID and properties.
        for _ in 0..3 {
            writer.write_bool(false)?;
        }
        writer.write_var_int(&VarInt(0))?;
        writer.write_bool(self.skin.is_some())?;
        if let Some(skin) = self.skin {
            writer.write_string(skin)?;
        }
        // No cape and no elytra.
        writer.write_bool(false)?;
        writer.write_bool(false)?;
        writer.write_bool(self.skin.is_some())?;
        if self.skin.is_some() {
            writer.write_bool(self.slim)?;
        }
        Ok(())
    }
}

/// Spawn plus the metadata that is the same for every viewer.
pub(super) fn spawn(entity: i32, uuid: Uuid, spec: &FigureSpec, pack: bool) -> Vec<Bytes> {
    try_spawn(entity, uuid, spec, pack).map_or_else(Vec::new, Vec::from)
}

fn try_spawn(entity: i32, uuid: Uuid, spec: &FigureSpec, pack: bool) -> Option<[Bytes; 2]> {
    let [x, y, z] = spec.position;
    let mut entries = Entries::new();
    let kind = match &spec.body {
        Body::Character { skin, slim, .. } => {
            let skin = skin.as_deref().filter(|_| pack);
            entries.put(mannequin::DATA_PLAYER_MODE_CUSTOMISATION, LAYERS)?;
            entries.put(mannequin::DATA_PROFILE, Look { skin, slim: *slim })?;
            entries.put(mannequin::DATA_IMMOVABLE, true)?;
            // The client writes "NPC" below the name otherwise.
            entries.put(mannequin::DATA_DESCRIPTION, None::<TextComponent>)?;
            &EntityType::MANNEQUIN
        }
        Body::Text {
            line_width,
            follow_viewer,
            ..
        } => {
            let turn = if *follow_viewer { CENTER } else { FIXED };
            entries.put(text_display::DATA_BILLBOARD_RENDER_CONSTRAINTS_ID, turn)?;
            entries.put(
                text_display::DATA_VIEW_RANGE_ID,
                spec.view_range as f32 / VIEW_UNIT,
            )?;
            entries.put(
                text_display::DATA_LINE_WIDTH_ID,
                VarInt(i32::from(*line_width)),
            )?;
            &EntityType::TEXT_DISPLAY
        }
    };
    let spawn = encode(&CSpawnEntity::new(
        VarInt(entity),
        uuid,
        VarInt(i32::from(kind.id)),
        Vector3::new(x, y, z),
        0.,
        spec.yaw,
        spec.yaw,
        VarInt(0),
        Vector3::new(0., 0., 0.),
    ))?;
    Some([spawn, entries.finish(entity)?])
}

pub(super) fn head(entity: i32, yaw: u8) -> Option<Bytes> {
    encode(&CHeadRot::new(VarInt(entity), yaw))
}

/// Change the look of an NPC.
pub(super) fn skin(player: &Player, entity: i32, skin: Option<&str>, slim: bool) -> Option<Bytes> {
    // Bedrock receives its skin in the temporary spawn profile.
    player.client.java()?;
    let mut entries = Entries::new();
    entries.put(mannequin::DATA_PROFILE, Look { skin, slim })?;
    entries.finish(entity)
}

/// Set the nameplate or the text for one viewer.
pub(super) fn text(entity: i32, body: &Body, text: &Json) -> Result<Bytes, FigureError> {
    let text = component(text)?;
    let mut entries = Entries::new();
    let done = match body {
        Body::Character { .. } => entries
            .put(mannequin::DATA_CUSTOM_NAME, Some(text))
            .and_then(|()| entries.put(mannequin::DATA_CUSTOM_NAME_VISIBLE, true)),
        Body::Text { .. } => entries.put(text_display::DATA_TEXT_ID, text),
    };
    done.and_then(|()| entries.finish(entity))
        .ok_or(FigureError::Invalid("text component"))
}

/// A dialog screen whose buttons send custom clicks with these IDs.
pub(super) fn dialogue(
    dialogue: &Dialogue,
    id: impl Fn(usize) -> String,
) -> Result<Bytes, FigureError> {
    let text = |json: &Json| -> Result<NbtTag, FigureError> {
        Ok(component(json)?.to_nbt_tag_for_version(&CURRENT_MC_VERSION))
    };
    let mut body = NbtCompound::new();
    body.put_string("type", "minecraft:plain_message".into());
    body.put("contents", text(&dialogue.text)?);
    body.put_int("width", TEXT_WIDTH);
    let mut dialog = NbtCompound::new();
    dialog.put("title", text(&dialogue.title)?);
    dialog.put_list("body", vec![NbtTag::Compound(body)]);
    dialog.put_bool("can_close_with_escape", true);
    dialog.put_bool("pause", false);
    dialog.put_string("after_action", "close".into());
    if dialogue.choices.is_empty() {
        // Has one button that closes the screen and sends nothing.
        dialog.put_string("type", "minecraft:notice".into());
    } else {
        let mut buttons = Vec::with_capacity(dialogue.choices.len());
        for (choice, label) in dialogue.choices.iter().enumerate() {
            let mut action = NbtCompound::new();
            action.put_string("type", "minecraft:custom".into());
            action.put_string("id", id(choice));
            let mut button = NbtCompound::new();
            button.put("label", text(label)?);
            button.put_int("width", BUTTON_WIDTH);
            button.put_compound("action", action);
            buttons.push(NbtTag::Compound(button));
        }
        dialog.put_string("type", "minecraft:multi_action".into());
        dialog.put_int("columns", 1);
        dialog.put_list("actions", buttons);
    }
    let packet = CPlayShowDialog::new(IdOr::Value(DialogNBT::from_nbt(&dialog)));
    encode(&packet).ok_or(FigureError::Invalid("dialogue"))
}

/// Close whatever dialog the client shows.
pub(super) fn clear() -> Option<Bytes> {
    encode(&CPlayClearDialog::new())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use atoll_wire::figures::{DialogScreen, FigureData, FigurePacket, decode};
    use serde_json::json;

    use super::*;

    fn spec(body: Body) -> FigureSpec {
        FigureSpec {
            body,
            place: atoll_content::SoundPlacement::Map { map: "duel".into() },
            world: None,
            position: [1.5, 64., -2.5],
            yaw: 90.,
            view_range: 48.,
            hidden: false,
        }
    }

    fn data(packet: &[u8]) -> FigureData {
        match decode(packet).unwrap() {
            Some(FigurePacket::Data { entity: 7, data }) => data,
            other => panic!("expected data, got {other:?}"),
        }
    }

    #[test]
    fn a_character_shows_its_skin_only_with_the_pack() {
        let body = Body::Character {
            skin: Some("atoll:npc/ab".into()),
            slim: true,
            follow_viewer: false,
        };
        for (pack, skin) in [(true, Some("atoll:npc/ab".to_owned())), (false, None)] {
            let packets = spawn(7, Uuid::from_u128(1), &spec(body.clone()), pack);
            assert_eq!(
                decode(&packets[0]).unwrap(),
                Some(FigurePacket::Spawned {
                    entity: 7,
                    kind: "mannequin",
                    position: [1.5, 64., -2.5],
                    yaw: 90.,
                })
            );
            assert_eq!(data(&packets[1]).skin, Some(skin));
        }
        let name = text(7, &body, &json!({"text": "Guide"})).unwrap();
        assert_eq!(data(&name).name.as_deref(), Some("Guide"));
        assert_eq!(data(&head(7, 192).unwrap()).head_yaw, Some(-90.));
    }

    #[test]
    fn texts_and_dialogs_round_trip_through_the_client_decoder() {
        let body = Body::Text {
            line_width: 200,
            follow_viewer: true,
            clickable: None,
        };
        assert_eq!(spawn(7, Uuid::nil(), &spec(body.clone()), true).len(), 2);
        let lines =
            json!({"text": "", "extra": [{"text": "One"}, {"text": "\n"}, {"text": "Two"}]});
        let packet = text(7, &body, &lines).unwrap();
        assert_eq!(data(&packet).text.as_deref(), Some("One\nTwo"));
        assert!(text(7, &body, &json!(5)).is_err());

        let mut screen = Dialogue {
            title: json!({"text": "Guide"}),
            text: json!({"text": "Hello"}),
            choices: vec![
                json!({"text": "Yes"}),
                json!({"text": "No", "color": "red"}),
            ],
        };
        let packet = dialogue(&screen, |i| format!("atoll:dialogue/x/{i}")).unwrap();
        assert_eq!(
            decode(&packet).unwrap(),
            Some(FigurePacket::Dialog(DialogScreen {
                title: "Guide".into(),
                text: "Hello".into(),
                buttons: vec![
                    ("Yes".into(), "atoll:dialogue/x/0".into()),
                    ("No".into(), "atoll:dialogue/x/1".into()),
                ],
            }))
        );
        screen.choices.clear();
        let packet = dialogue(&screen, |_| String::new()).unwrap();
        assert!(matches!(
            decode(&packet).unwrap(),
            Some(FigurePacket::Dialog(screen)) if screen.buttons.is_empty()
        ));
        assert_eq!(
            decode(&clear().unwrap()).unwrap(),
            Some(FigurePacket::DialogClosed)
        );
    }
}
