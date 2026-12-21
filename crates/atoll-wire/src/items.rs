//! Inventory slots, item cooldowns and item use for the pinned Java profile.
//!
//! [`describe`] gives the engine and test clients one comparable view of a
//! stack: its material, count and every component of its patch, keyed by the
//! namespaced component name. Values are the component's persistent NBT form.

use std::collections::BTreeMap;

use pumpkin_data::{
    data_component_impl::DataComponentImpl,
    item_stack::ItemStack,
    packet::{CURRENT_MC_VERSION, clientbound, serverbound},
};
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;

use crate::{WireError, read_varint, write_varint};

/// A decoded, non-empty stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotStack {
    /// Namespaced vanilla material, such as `minecraft:paper`.
    pub material: String,
    /// Number of items.
    pub count: u8,
    /// Component name to its NBT text. Removed components map to `None`.
    pub components: BTreeMap<String, Option<String>>,
}

impl SlotStack {
    /// The NBT text of a present component, such as `minecraft:item_model`.
    pub fn component(&self, name: &str) -> Option<&str> {
        self.components.get(name)?.as_deref()
    }
}

/// An inventory or cooldown packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemPacket {
    /// One slot changed. Window 0 is the player inventory.
    Slot {
        /// Container window ID.
        window: i32,
        /// Slot index within the window.
        slot: i16,
        /// New contents, `None` when emptied.
        stack: Option<SlotStack>,
    },
    /// The whole window was replaced.
    Content {
        /// Container window ID.
        window: i32,
        /// Every slot in window order.
        slots: Vec<Option<SlotStack>>,
    },
    /// A cooldown started or ended for a group.
    Cooldown {
        /// Cooldown group, an item model or explicit group key.
        group: String,
        /// Remaining ticks, zero to clear.
        ticks: i32,
    },
}

/// Describe a stack in the same form the decoder produces.
pub fn describe(stack: &ItemStack) -> Option<SlotStack> {
    if stack.is_empty() {
        return None;
    }
    let components = stack
        .patch
        .iter()
        .map(|(id, data)| {
            let value = data
                .as_deref()
                .map(|data: &dyn DataComponentImpl| format!("{:?}", data.write_data()));
            (id.to_name().to_owned(), value)
        })
        .collect();
    Some(SlotStack {
        material: format!("minecraft:{}", stack.item.registry_key),
        count: stack.item_count,
        components,
    })
}

fn stack(input: &mut &[u8]) -> Result<Option<SlotStack>, WireError> {
    let decoded = ItemStackSerializer::read_with_version(input, &CURRENT_MC_VERSION)
        .map_err(WireError::codec)?
        .to_stack();
    Ok(describe(&decoded))
}

/// Decode a play packet (ID and payload) if it is a slot, window or cooldown
/// update. Other packets return `None`.
pub fn decode(packet: &[u8]) -> Result<Option<ItemPacket>, WireError> {
    let mut body = packet;
    let id = read_varint(&mut body)?;
    let decoded = if id == clientbound::play::CONTAINER_SET_SLOT.0 {
        let window = read_varint(&mut body)?;
        read_varint(&mut body)?;
        let slot = i16::from_be_bytes(take(&mut body)?);
        ItemPacket::Slot {
            window,
            slot,
            stack: stack(&mut body)?,
        }
    } else if id == clientbound::play::CONTAINER_SET_CONTENT.0 {
        let window = read_varint(&mut body)?;
        read_varint(&mut body)?;
        let count = usize::try_from(read_varint(&mut body)?)
            .ok()
            .filter(|count| *count <= 256)
            .ok_or(WireError::Invalid("window slot count"))?;
        let slots = (0..count)
            .map(|_| stack(&mut body))
            .collect::<Result<_, _>>()?;
        stack(&mut body)?;
        ItemPacket::Content { window, slots }
    } else if id == clientbound::play::COOLDOWN.0 {
        let length = usize::try_from(read_varint(&mut body)?)
            .ok()
            .filter(|length| *length <= body.len() && *length <= 32_767)
            .ok_or(WireError::Invalid("cooldown group length"))?;
        let (group, rest) = body.split_at(length);
        let group = String::from_utf8(group.to_vec())
            .map_err(|_| WireError::Invalid("cooldown group text"))?;
        body = rest;
        ItemPacket::Cooldown {
            group,
            ticks: read_varint(&mut body)?,
        }
    } else {
        return Ok(None);
    };
    if !body.is_empty() {
        return Err(WireError::Invalid("trailing item packet data"));
    }
    Ok(Some(decoded))
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N], WireError> {
    let (head, rest) = input
        .split_at_checked(N)
        .ok_or(WireError::Invalid("truncated item packet"))?;
    *input = rest;
    head.try_into()
        .map_err(|_| WireError::Invalid("truncated item packet"))
}

/// Use the item in the main hand (0) or off hand (1) with this view.
pub fn use_item(hand: i32, sequence: i32, yaw: f32, pitch: f32) -> Result<Vec<u8>, WireError> {
    let mut packet = Vec::new();
    write_varint(&mut packet, serverbound::play::USE_ITEM.0)?;
    write_varint(&mut packet, hand)?;
    write_varint(&mut packet, sequence)?;
    packet.extend(yaw.to_be_bytes());
    packet.extend(pitch.to_be_bytes());
    Ok(packet)
}

/// Select hotbar slot 0 to 8.
pub fn select_hotbar(slot: i16) -> Result<Vec<u8>, WireError> {
    if !(0..9).contains(&slot) {
        return Err(WireError::Invalid("hotbar slot out of range"));
    }
    let mut packet = Vec::new();
    write_varint(&mut packet, serverbound::play::SET_CARRIED_ITEM.0)?;
    packet.extend(slot.to_be_bytes());
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use pumpkin_data::item::Item;
    use pumpkin_protocol::{ClientPacket, java::client::play::CSetContainerSlot};

    use super::*;

    #[test]
    fn slot_updates_round_trip_through_the_pinned_codec() -> Result<(), WireError> {
        let mut stack = ItemStack::new(3, &Item::PAPER);
        stack.set_custom_data("atoll", "id", "01".into());
        let wire = ItemStackSerializer::from(stack.clone());
        let mut bytes = Vec::new();
        CSetContainerSlot::new(0, 1, 36, &wire)
            .write_packet(&CURRENT_MC_VERSION, &mut bytes)
            .map_err(WireError::codec)?;
        let Some(ItemPacket::Slot { window, slot, stack: Some(decoded) }) = decode(&bytes)? else {
            return Err(WireError::Invalid("missing slot"));
        };
        assert_eq!((window, slot), (0, 36));
        assert_eq!(Some(decoded.clone()), describe(&stack));
        assert_eq!(decoded.material, "minecraft:paper");
        assert!(
            decoded
                .component("minecraft:custom_data")
                .is_some_and(|data| data.contains("atoll:id"))
        );
        assert!(select_hotbar(9).is_err());
        assert!(use_item(0, 1, 0.0, 0.0)?.len() > 10);
        Ok(())
    }
}
