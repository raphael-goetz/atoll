//! Inventory windows as a stock client sees them, and the clicks it sends.
//! Test bots use this to read menu contents and to replay clicks.

use pumpkin_data::{
    data_component_impl::{CustomNameImpl, LoreImpl},
    packet::{CURRENT_MC_VERSION, PacketId, clientbound::play as id, serverbound},
};
use pumpkin_protocol::{
    VarInt,
    codec::item_stack_seralizer::{ItemStackSerializer, OptionalItemStackHash},
    java::server::play::{SClickSlot, SCloseContainer, SlotActionType},
    ser::NetworkReadExt,
};

use crate::{WireError, encode, play::component, read_varint, write_varint};

/// One stack as sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowStack {
    /// Vanilla item key without namespace, such as `paper`.
    pub item: String,
    /// Count.
    pub count: u8,
    /// Custom name as plain text, if any.
    pub name: Option<String>,
    /// The lines below the name as plain text.
    pub lines: Vec<String>,
}

/// One decoded window packet.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowPacket {
    /// A window opened.
    Open {
        /// Container ID echoed in clicks.
        window: i32,
        /// Window type registry index.
        kind: i32,
        /// Title as plain text.
        title: String,
    },
    /// Full contents, menu slots first, then the player's 36 slots.
    Content {
        /// Container ID.
        window: i32,
        /// State ID to echo in the next click.
        state: i32,
        /// One entry per slot.
        slots: Vec<Option<WindowStack>>,
        /// Stack on the cursor.
        carried: Option<WindowStack>,
    },
    /// One slot changed.
    Slot {
        /// Container ID.
        window: i32,
        /// State ID to echo in the next click.
        state: i32,
        /// Slot index.
        slot: i16,
        /// New stack.
        stack: Option<WindowStack>,
    },
    /// The server closed the window.
    Close(i32),
}

fn stack(input: &mut &[u8]) -> Result<Option<WindowStack>, WireError> {
    let stack = ItemStackSerializer::read_with_version(input, &CURRENT_MC_VERSION)
        .map_err(WireError::codec)?
        .0;
    if stack.is_empty() {
        return Ok(None);
    }
    Ok(Some(WindowStack {
        item: stack.item.registry_key.to_owned(),
        count: stack.item_count,
        name: stack
            .get_data_component::<CustomNameImpl>()
            .map(|name| name.name.clone().get_text()),
        lines: stack
            .get_data_component::<LoreImpl>()
            .map_or_else(Vec::new, |lore| {
                let lines = lore.lines.iter().cloned();
                lines.map(|line| line.get_text()).collect()
            }),
    }))
}

/// Decode a clientbound play packet, including its ID, if it is a window packet.
pub fn decode(mut input: &[u8]) -> Result<Option<WindowPacket>, WireError> {
    let packet_id = PacketId(read_varint(&mut input)?);
    let input = &mut input;
    Ok(Some(match packet_id {
        id::OPEN_SCREEN => WindowPacket::Open {
            window: read_varint(input)?,
            kind: read_varint(input)?,
            title: component(input)?,
        },
        id::CONTAINER_SET_CONTENT => {
            let window = read_varint(input)?;
            let state = read_varint(input)?;
            let count = read_varint(input)?;
            if !(0..=256).contains(&count) {
                return Err(WireError::Invalid("invalid window slot count"));
            }
            let slots = (0..count).map(|_| stack(input)).collect::<Result<_, _>>()?;
            WindowPacket::Content {
                window,
                state,
                slots,
                carried: stack(input)?,
            }
        }
        id::CONTAINER_SET_SLOT => WindowPacket::Slot {
            window: read_varint(input)?,
            state: read_varint(input)?,
            slot: input.get_i16_be().map_err(WireError::codec)?,
            stack: stack(input)?,
        },
        id::CONTAINER_CLOSE => WindowPacket::Close(read_varint(input)?),
        _ => return Ok(None),
    }))
}

/// Click modes of the container click packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickMode {
    /// Plain click, button 0 left or 1 right.
    Pickup,
    /// Shift-click.
    QuickMove,
    /// Number key: button is the hotbar slot, 40 for the off hand.
    Swap,
    /// Middle click.
    Clone,
    /// Drop key.
    Throw,
    /// Drag: button 0 start, 1 add slot, 2 end (left mouse).
    QuickCraft,
    /// Double click.
    PickupAll,
}

/// Tell the server that the client closed a window.
pub fn close(window: i32) -> Result<Vec<u8>, WireError> {
    encode(&SCloseContainer {
        window_id: VarInt(window),
    })
}

/// Press a button of an open window, such as an offer of an enchanting table.
pub fn press(window: i32, button: i32) -> Result<Vec<u8>, WireError> {
    let mut packet = Vec::new();
    write_varint(&mut packet, serverbound::play::CONTAINER_BUTTON_CLICK.0)?;
    write_varint(&mut packet, window)?;
    write_varint(&mut packet, button)?;
    Ok(packet)
}

/// Click a slot against the state ID last received. The client predicts
/// nothing: no changed slots and an empty cursor are reported.
pub fn click(
    window: i32,
    state: i32,
    slot: i16,
    button: i8,
    mode: ClickMode,
) -> Result<Vec<u8>, WireError> {
    encode(&SClickSlot {
        sync_id: VarInt(window),
        revision: VarInt(state),
        slot,
        button,
        mode: match mode {
            ClickMode::Pickup => SlotActionType::Pickup,
            ClickMode::QuickMove => SlotActionType::QuickMove,
            ClickMode::Swap => SlotActionType::Swap,
            ClickMode::Clone => SlotActionType::Clone,
            ClickMode::Throw => SlotActionType::Throw,
            ClickMode::QuickCraft => SlotActionType::QuickCraft,
            ClickMode::PickupAll => SlotActionType::PickupAll,
        },
        length_of_array: VarInt(0),
        array_of_changed_slots: Vec::new(),
        carried_item: OptionalItemStackHash(None),
    })
}
