//! Bedrock stack requests use logical containers and server-issued stack IDs.

use std::sync::PoisonError;

use super::{Bot, Error, Result, State, WritePacket};

/// An address in the player's current inventory screen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Slot {
    /// Hotbar 0–8 and main inventory 9–35.
    Inventory(u8),
    /// Storage in the current chest or other open block container.
    Container(u8),
    /// Zero-based row-major slot in the personal grid or open crafting table.
    Crafting(u8),
    /// Armor, from the helmet (0) down to the boots (3).
    Armor(u8),
    /// The player's second hand.
    Offhand,
    /// Stack carried by the pointer.
    Cursor,
}

impl Slot {
    fn write(self, state: &State, packet: &mut Vec<u8>) -> Result<()> {
        // Network window IDs identify snapshots. Stack requests instead name
        // a logical container and optionally a dynamic ID.
        let (name, slot, window, index) = match self {
            Self::Inventory(i @ 0..=35) => (29, i, 0, i),
            Self::Armor(i @ 0..=3) => (6, i, 120, i),
            Self::Offhand => (34, 1, 119, 0),
            Self::Cursor => (59, 0, 59, 0),
            Self::Container(i) => {
                let open = state
                    .window
                    .filter(|window| window.id != 0)
                    .ok_or(Error::Invalid("no block container is open"))?;
                (7, i, open.id, i)
            }
            Self::Crafting(i) => match state.window {
                Some(open) if open.kind == 1 && i < 9 => (13, 32 + i, open.id, 32 + i),
                open if open.is_none_or(|window| window.id == 0) && i < 4 => {
                    (13, 28 + i, 124, 28 + i)
                }
                _ => return Err(Error::Invalid("invalid crafting grid slot")),
            },
            _ => return Err(Error::Invalid("invalid inventory slot")),
        };
        let observed = state
            .containers
            .get(&u32::from(window))
            .and_then(|items| items.get(usize::from(index)))
            .filter(|item| !item.raw.is_empty())
            .map(|item| item.net_id.unwrap_or_default());
        let response = state.stack_ids.get(&(name, slot)).copied();
        let id = match self {
            Self::Crafting(_) | Self::Cursor => response.or(observed),
            _ => observed.or(response),
        }
        .unwrap_or_default();
        write_slot(packet, name, slot, id);
        Ok(())
    }
}

fn write_slot(packet: &mut Vec<u8>, name: u8, slot: u8, id: i32) {
    packet.extend([name, 0, slot]);
    // Unlike a stack descriptor, a request carries a fixed-width network ID.
    packet.extend(id.to_le_bytes());
}

#[derive(Clone, Copy)]
enum Change {
    Transfer(Slot, Slot, u8),
    Menu(u8, i32),
    Swap(Slot, Slot),
    Drop(Slot, u8),
    Craft(u32, u8, Slot),
}

fn request(state: &State, id: i32, change: Change) -> Result<Vec<u8>> {
    let mut packet = vec![1]; // A single correlated request.
    packet.signed(id);
    packet.push(if matches!(change, Change::Craft(..)) {
        2
    } else {
        1
    });
    // The pinned packet carries both the action variant and its legacy tag.
    match change {
        Change::Transfer(_, _, 0) | Change::Drop(_, 0) | Change::Craft(_, 0, _) => {
            return Err(Error::Invalid("item count must be positive"));
        }
        Change::Menu(slot, seen) => {
            packet.extend([0, 0, 1]);
            write_slot(&mut packet, 7, slot, seen);
            write_slot(&mut packet, 59, 0, 0);
        }
        Change::Transfer(source, destination, count) => {
            let action = u8::from(source == Slot::Cursor); // Take or place.
            packet.extend([action, action, count]);
            source.write(state, &mut packet)?;
            destination.write(state, &mut packet)?;
        }
        Change::Swap(left, right) => {
            packet.extend([2, 2]);
            left.write(state, &mut packet)?;
            right.write(state, &mut packet)?;
        }
        Change::Drop(source, count) => {
            packet.extend([3, 3, count]);
            source.write(state, &mut packet)?;
            packet.push(0); // Drop in the direction the player is looking.
        }
        Change::Craft(recipe, repetitions, destination) => {
            let (_, count) = state
                .recipes
                .get(&recipe)
                .and_then(|entry| entry.outputs.first())
                .ok_or(Error::Invalid("no output for this recipe"))?;
            let total = u8::try_from(*count)
                .ok()
                .and_then(|n| n.checked_mul(repetitions))
                .ok_or(Error::Invalid("crafting result is too large"))?;
            packet.extend([10, 10]); // CraftRecipe
            packet.var(recipe);
            packet.extend([repetitions, 0, 0, total]); // Take the created output.
            write_slot(&mut packet, 60, 0, id);
            destination.write(state, &mut packet)?;
        }
    }
    packet.push(0); // No filtered strings.
    packet.extend((-1_i32).to_le_bytes());
    Ok(packet)
}

impl Bot {
    /// Select a main-hand hotbar slot from zero through eight.
    pub async fn select_hotbar(&self, slot: i16) -> Result<()> {
        if !(0..9).contains(&slot) {
            return Err(Error::Invalid("invalid hotbar slot"));
        }
        let selected = slot as u8;
        // The server only echoes a rejected selection. Predict before the
        // send so a correction cannot be lost if the reader wins the race.
        let old = {
            let mut state = self.shared.write().unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut state.selected, selected)
        };
        if let Err(error) = self.send(48, vec![selected, 0, 1]).await {
            let mut state = self.shared.write().unwrap_or_else(PoisonError::into_inner);
            if state.selected == selected {
                state.selected = old;
            }
            return Err(error);
        }
        Ok(())
    }

    async fn stack_request(&self, change: Change) -> Result<i32> {
        // Odd negative IDs belong to the client. A later action in this
        // request can refer to an output by the same ID.
        let id = -1 - ((self.next_tick() & 0x3fff_ffff) as i32 * 2);
        let packet = request(&self.state(), id, change)?;
        self.send(147, packet).await?;
        Ok(id)
    }

    /// Move items and return the request ID for the server's stack response.
    pub async fn move_stack(&self, source: Slot, destination: Slot, count: u8) -> Result<i32> {
        self.stack_request(Change::Transfer(source, destination, count))
            .await
    }

    /// Click a menu stack as seen before a possible page or value update.
    pub async fn click_seen(&self, slot: u8, seen: i32) -> Result<i32> {
        self.stack_request(Change::Menu(slot, seen)).await
    }

    /// Swap two stacks and return the request ID.
    pub async fn swap_slots(&self, left: Slot, right: Slot) -> Result<i32> {
        self.stack_request(Change::Swap(left, right)).await
    }

    /// Drop one item from the current hand.
    pub async fn drop_item(&self) -> Result<()> {
        self.drop_stack(1).await?;
        Ok(())
    }

    /// Drop a quantity from the current hand and return the request ID.
    pub async fn drop_stack(&self, count: u8) -> Result<i32> {
        let slot = Slot::Inventory(self.state().selected);
        self.stack_request(Change::Drop(slot, count)).await
    }

    /// Craft from an already filled grid and take the result in one request.
    /// Use the recipe ID announced in [`State::recipes`].
    pub async fn craft(&self, recipe: u32, repetitions: u8, destination: Slot) -> Result<i32> {
        self.stack_request(Change::Craft(recipe, repetitions, destination))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::observe::{Item, Recipe, Window};

    #[test]
    fn moving_to_the_cursor_names_both_existing_stacks() -> Result<()> {
        let mut state = State::default();
        state.containers.insert(
            0,
            vec![Item {
                net_id: Some(0x1020_3040),
                raw: vec![1; 8],
                ..Default::default()
            }],
        );
        state.stack_ids.insert((59, 0), 17);
        let packet = request(
            &state,
            -3,
            Change::Transfer(Slot::Inventory(0), Slot::Cursor, 1),
        )?;
        assert_eq!(&packet[..6], &[1, 5, 1, 0, 0, 1]);
        assert_eq!(&packet[6..13], &[29, 0, 0, 0x40, 0x30, 0x20, 0x10]);
        assert_eq!(&packet[13..20], &[59, 0, 0, 17, 0, 0, 0]);
        assert_eq!(&packet[20..], &[0, 255, 255, 255, 255]);
        Ok(())
    }

    #[test]
    fn crafting_addresses_the_active_grid_and_uses_the_advertised_yield() -> Result<()> {
        let mut state = State::default();
        let mut slot = Vec::new();
        Slot::Crafting(3).write(&state, &mut slot)?;
        assert_eq!(&slot[..3], &[13, 0, 31]);
        assert!(Slot::Crafting(4).write(&state, &mut slot).is_err());
        assert!(Slot::Container(0).write(&state, &mut slot).is_err());
        state.window = Some(Window {
            kind: 1,
            id: 5,
            position: [0; 3],
        });
        slot.clear();
        Slot::Crafting(8).write(&state, &mut slot)?;
        assert_eq!(&slot[..3], &[13, 0, 40]);
        std::sync::Arc::make_mut(&mut state.recipes).insert(
            230,
            Recipe {
                name: "test".into(),
                station: "crafting_table".into(),
                outputs: vec![(42, 4)],
            },
        );
        let packet = request(&state, -1, Change::Craft(230, 2, Slot::Inventory(7)))?;
        assert_eq!(&packet[..11], &[1, 1, 2, 10, 10, 230, 1, 2, 0, 0, 8]);
        assert_eq!(&packet[11..18], &[60, 0, 0, 255, 255, 255, 255]);
        assert_eq!(&packet[18..21], &[29, 0, 7]);
        Ok(())
    }
}
