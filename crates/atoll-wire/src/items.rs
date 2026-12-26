//! Inventory slots, item cooldowns and item use for the pinned Java profile.
//!
//! [`describe`] gives the engine and test clients one comparable view of a
//! stack: its material, count and every component of its patch, keyed by the
//! namespaced component name. Values are the component's persistent NBT form.

use std::{collections::BTreeMap, fmt};

use pumpkin_data::{
    data_component_impl::DataComponentImpl,
    item_stack::ItemStack,
    packet::{CURRENT_MC_VERSION, clientbound, serverbound},
};
use pumpkin_nbt::tag::NbtTag;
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
    /// One slot of the player inventory was set, whatever window is open.
    Inventory {
        /// Inventory index: hotbar 0 to 8, storage from 9, off hand 40.
        slot: i32,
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

// Pumpkin stores compounds in hash maps. Compare them in key order even
// inside text runs or nested item templates, retaining list order and types.
struct Ordered<'a>(&'a NbtTag);

impl fmt::Debug for Ordered<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            NbtTag::Compound(compound) => {
                let entries: BTreeMap<_, _> = compound.child_tags.iter().collect();
                f.debug_map()
                    .entries(
                        entries
                            .into_iter()
                            .map(|(key, value)| (key, Ordered(value))),
                    )
                    .finish()
            }
            NbtTag::List(values) => f.debug_list().entries(values.iter().map(Ordered)).finish(),
            value => value.fmt(f),
        }
    }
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
                .map(|data: &dyn DataComponentImpl| format!("{:?}", Ordered(&data.write_data())));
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

/// Decode a play packet (ID and payload) if it is a slot, inventory, window or
/// cooldown update. Other packets return `None`.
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
    } else if id == clientbound::play::SET_PLAYER_INVENTORY.0 {
        ItemPacket::Inventory {
            slot: read_varint(&mut body)?,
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

/// Shift-click a player inventory slot. Omit predictions and request a full
/// resync so a bot can compare the server's own post-click contents.
pub fn quick_move(slot: i16) -> Result<Vec<u8>, WireError> {
    use pumpkin_protocol::{
        VarInt,
        codec::item_stack_seralizer::OptionalItemStackHash,
        java::server::play::{SClickSlot, SlotActionType},
    };
    if !(0..=45).contains(&slot) {
        return Err(WireError::Invalid("player inventory slot out of range"));
    }
    crate::encode(&SClickSlot {
        sync_id: VarInt(0),
        revision: VarInt(-1),
        slot,
        button: SClickSlot::BUTTON_LEFT,
        mode: SlotActionType::QuickMove,
        length_of_array: VarInt(0),
        array_of_changed_slots: Vec::new(),
        carried_item: OptionalItemStackHash(None),
    })
}

/// A container click mode, as the Java client names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    /// Pick up or place with the cursor.
    Pickup,
    /// Shift-click between inventory sections.
    QuickMove,
    /// Number key: swap with this hotbar slot (0 to 8) or 40 for the off hand.
    Swap,
    /// Middle click: copy a stack in creative mode.
    Clone,
    /// Drop the slot's stack (button 1) or one item (button 0).
    Throw,
    /// Drag: buttons 0, 1 and 2 start, extend and end a left drag; 8, 9 and
    /// 10 a creative middle drag.
    QuickCraft,
    /// Double click: collect matching stacks onto the cursor.
    PickupAll,
}

/// Click a player inventory window slot (`-999` is outside the window).
/// Omit predictions and request a full resync, so a bot compares the server's
/// own post-click contents.
pub fn click(slot: i16, button: i8, mode: Click) -> Result<Vec<u8>, WireError> {
    use pumpkin_protocol::{
        VarInt,
        codec::item_stack_seralizer::OptionalItemStackHash,
        java::server::play::{SClickSlot, SlotActionType},
    };
    if !(0..=45).contains(&slot) && slot != -999 {
        return Err(WireError::Invalid("player inventory slot out of range"));
    }
    let mode = match mode {
        Click::Pickup => SlotActionType::Pickup,
        Click::QuickMove => SlotActionType::QuickMove,
        Click::Swap => SlotActionType::Swap,
        Click::Clone => SlotActionType::Clone,
        Click::Throw => SlotActionType::Throw,
        Click::QuickCraft => SlotActionType::QuickCraft,
        Click::PickupAll => SlotActionType::PickupAll,
    };
    crate::encode(&SClickSlot {
        sync_id: VarInt(0),
        revision: VarInt(-1),
        slot,
        button,
        mode,
        length_of_array: VarInt(0),
        array_of_changed_slots: Vec::new(),
        carried_item: OptionalItemStackHash(None),
    })
}

/// The recipe book display ID of the first plain crafting recipe that
/// produces `result`, in the order the pinned engine numbers them.
pub fn crafting_display(result: &str) -> Option<i32> {
    use pumpkin_data::recipes::{CraftingRecipeTypes as R, RECIPES_CRAFTING};
    RECIPES_CRAFTING
        .iter()
        .filter(|recipe| {
            !matches!(
                recipe,
                R::CraftingSpecial(_) | R::CraftingDecoratedPot { .. }
            )
        })
        .position(|recipe| match recipe {
            R::CraftingShaped { result: out, .. }
            | R::CraftingShapeless { result: out, .. }
            | R::CraftingTransmute { result: out, .. } => out.id == result,
            _ => false,
        })
        .and_then(|index| i32::try_from(index).ok())
}

/// Ask the server to auto-fill the player's crafting grid from the recipe book.
pub fn place_recipe(display: i32, use_max: bool) -> Result<Vec<u8>, WireError> {
    use pumpkin_protocol::{VarInt, java::server::play::SPlaceRecipe};
    crate::encode(&SPlaceRecipe {
        container_id: 0,
        recipe_display_id: VarInt(display),
        use_max_items: use_max,
    })
}

/// Encode a creative paper stack with optional claimed identity or model.
/// The server must decide whether the client can write it.
pub fn creative_paper(
    slot: i16,
    identity: Option<&str>,
    model: Option<&str>,
) -> Result<Vec<u8>, WireError> {
    creative_stack(slot, 1, identity, model)
}

/// Encode a plain creative stack of `count` stone blocks.
pub fn creative_block(slot: i16, count: u8) -> Result<Vec<u8>, WireError> {
    use pumpkin_data::item::Item;
    use pumpkin_protocol::java::server::play::SSetCreativeSlot;

    let stack = ItemStack::new(count, &Item::STONE);
    crate::encode(&SSetCreativeSlot::new(slot, stack.into()))
}

/// Encode a creative paper stack of `count` items. Slot `-1` drops it.
/// The count, identity and model are whatever the client claims.
pub fn creative_stack(
    slot: i16,
    count: u8,
    identity: Option<&str>,
    model: Option<&str>,
) -> Result<Vec<u8>, WireError> {
    use pumpkin_data::{
        data_component_impl::{CustomDataImpl, ItemModelImpl},
        item::Item,
    };
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_protocol::java::server::play::SSetCreativeSlot;

    let mut stack = ItemStack::new(count, &Item::PAPER);
    if let Some(identity) = identity {
        let mut data = NbtCompound::new();
        data.put_string("atoll:id", identity.to_owned());
        data.put_int("atoll:schema_version", 1);
        stack.set_data_component(CustomDataImpl::new(data));
    }
    if let Some(model) = model {
        stack.set_data_component(ItemModelImpl {
            id: model.to_owned().into(),
        });
    }
    crate::encode(&SSetCreativeSlot::new(slot, stack.into()))
}

#[cfg(test)]
mod tests {
    use pumpkin_data::{data_component_impl::CustomDataImpl, item::Item};
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_protocol::{
        ClientPacket,
        java::client::play::{CSetContainerSlot, CSetPlayerInventory},
    };

    use super::*;

    #[test]
    fn slot_updates_round_trip_through_the_pinned_codec() -> Result<(), WireError> {
        let mut stack = ItemStack::new(3, &Item::PAPER);
        // The runtime uses flat, namespaced keys. Pumpkin's set_custom_data
        // helper would nest the ID inside a separate namespace compound.
        let mut data = NbtCompound::new();
        data.put_string("atoll:id", "cnt_00000000000000000000000001".into());
        data.put_int("atoll:schema_version", 1);
        stack.set_data_component(CustomDataImpl::new(data));
        let wire = ItemStackSerializer::from(stack.clone());
        let mut bytes = Vec::new();
        CSetContainerSlot::new(0, 1, 36, &wire)
            .write_packet(&CURRENT_MC_VERSION, &mut bytes)
            .map_err(WireError::codec)?;
        let Some(ItemPacket::Slot {
            window,
            slot,
            stack: Some(decoded),
        }) = decode(&bytes)?
        else {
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
        let mut bytes = Vec::new();
        CSetPlayerInventory::new(40.into(), &wire)
            .write_packet(&CURRENT_MC_VERSION, &mut bytes)
            .map_err(WireError::codec)?;
        assert_eq!(
            decode(&bytes)?,
            Some(ItemPacket::Inventory {
                slot: 40,
                stack: describe(&stack),
            })
        );
        assert!(select_hotbar(9).is_err());
        assert!(use_item(0, 1, 0.0, 0.0)?.len() > 10);
        Ok(())
    }
}
