//! Play packets for a single local player.

mod inventory;
mod movement;

pub use inventory::Slot;
pub(super) use movement::teleport_ack;

use super::{Bot, Error, Result, State, codec::WritePacket};

// The public API uses feet, including after a server move.
pub(super) const EYE_HEIGHT: f64 = 1.62_f32 as f64;

fn eyes([x, y, z]: [f64; 3]) -> [f32; 3] {
    [x as f32, (y + EYE_HEIGHT) as f32, z as f32]
}

fn player_action(entity: i32, action: i32, target: [i32; 3], face: i32) -> Vec<u8> {
    let mut packet = Vec::new();
    packet.long(entity as u64);
    packet.signed(action);
    for value in target {
        packet.signed(value);
    }
    packet.extend([0; 3]); // No predicted placement.
    packet.signed(face);
    packet
}

pub(super) fn respawn_ready(entity_id: i32) -> Vec<u8> {
    let mut packet = vec![0; 12];
    packet.push(2); // ClientReadyToSpawn
    packet.long(entity_id as u64);
    packet
}

pub(super) fn respawn_action(entity_id: i32) -> Vec<u8> {
    player_action(entity_id, 7, [0; 3], 0)
}

pub(super) fn dimension_ack(entity_id: i32) -> Vec<u8> {
    player_action(entity_id, 14, [0; 3], 0)
}

fn form_reply(id: u32, answer: Option<&serde_json::Value>) -> Result<Vec<u8>> {
    let mut packet = Vec::new();
    packet.var(id);
    if let Some(value) = answer {
        packet.push(1);
        packet.string(&serde_json::to_string(value)?);
        packet.push(0);
    } else {
        packet.extend([0, 1, 0]); // No answer, user closed the form.
    }
    Ok(packet)
}

impl Bot {
    /// Send a chat message as this player.
    pub async fn chat(&self, text: &str) -> Result<()> {
        let mut packet = vec![0, 1, 1]; // Literal text, player category, chat.
        packet.string(&self.name);
        packet.string(text);
        packet.extend([0; 3]); // Empty XUID and platform id, no filtered text.
        self.send(9, packet).await
    }

    /// Run a player command with or without the initial slash.
    pub async fn command(&self, text: &str) -> Result<()> {
        let mut packet = Vec::new();
        packet.string(&format!("/{}", text.strip_prefix('/').unwrap_or(text)));
        packet.string("player");
        packet.uuid(self.uuid());
        packet.string("");
        packet.extend(i64::from(self.entity_id()).to_le_bytes());
        packet.push(0); // External command.
        packet.string("latest");
        self.send(77, packet).await
    }

    /// Leave the death screen. The reader sends the final player action
    /// after the server reports a ready spawn.
    pub async fn respawn(&self) -> Result<()> {
        self.send(45, respawn_ready(self.entity_id())).await
    }

    /// Submit a form answer, or dismiss it with `None`. A simple form takes
    /// a zero-based button number and a custom form takes an array.
    pub async fn answer_form(&self, id: u32, answer: Option<&serde_json::Value>) -> Result<()> {
        self.send(101, form_reply(id, answer)?).await?;
        let mut state = self
            .shared
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.form.as_ref().is_some_and(|form| form.id == id) {
            state.form = None;
        }
        Ok(())
    }

    /// Press a button of a simple form by its form ID and button number.
    pub async fn press_button(&self, window: i32, button: i32) -> Result<()> {
        let id = u32::try_from(window).map_err(|_| Error::Invalid("invalid form ID"))?;
        let index = u32::try_from(button).map_err(|_| Error::Invalid("invalid form button"))?;
        self.answer_form(id, Some(&index.into())).await
    }

    /// Open the player's inventory, or the mount inventory when riding.
    pub async fn open_inventory(&self) -> Result<()> {
        let mut packet = vec![6];
        packet.long(self.entity_id() as u64);
        packet.push(0);
        self.send(33, packet).await
    }

    /// Ask to close the observed inventory window.
    pub async fn close_window(&self, window: i32) -> Result<()> {
        let packet = {
            let state = self.state();
            let open = state
                .window
                .as_ref()
                .filter(|open| i32::from(open.id) == window)
                .ok_or(Error::Invalid("window is not open"))?;
            vec![open.id, open.kind, 0]
        };
        self.send(47, packet).await
    }

    /// Swing the main hand without using an item.
    pub async fn swing(&self) -> Result<()> {
        let mut packet = vec![1];
        packet.long(self.entity_id() as u64);
        packet.extend([0; 6]); // No rowing angle, source or offhand.
        self.send(44, packet).await
    }

    /// Swing and attack another entity.
    pub async fn attack(&self, entity_id: i32) -> Result<()> {
        self.swing().await?;
        self.entity_use(entity_id, true).await
    }

    /// Use the selected item on an entity at its base.
    pub async fn interact(&self, entity_id: i32) -> Result<()> {
        self.entity_use(entity_id, false).await
    }

    async fn entity_use(&self, entity_id: i32, attack: bool) -> Result<()> {
        let mut packet = vec![0, 0, 3, 0]; // UseItemOnEntity without slot changes.
        packet.long(u64::try_from(entity_id).map_err(|_| Error::Invalid("invalid entity ID"))?);
        packet.signed(i32::from(attack));
        write_hand(&mut packet, &self.state(), false);
        packet.vec3([0.; 3]);
        self.send(30, packet).await
    }

    /// Start breaking the block's top face, sufficient in creative mode.
    /// Bedrock does not send Java's action sequence.
    pub async fn break_block(&self, position: [i32; 3], _sequence: i32) -> Result<()> {
        self.send(36, player_action(self.entity_id(), 0, position, 1))
            .await
    }

    /// Finish mining the same block after the necessary time has elapsed.
    pub async fn finish_break(&self, position: [i32; 3]) -> Result<()> {
        self.send(36, player_action(self.entity_id(), 2, position, 1))
            .await
    }

    /// Use an item in the air with the main hand (0) or offhand (1).
    pub async fn use_item(&self, hand: i32, _sequence: i32) -> Result<()> {
        if !(0..=1).contains(&hand) {
            return Err(Error::Invalid("invalid hand"));
        }
        let packet = item_use(&self.state(), None, hand == 1);
        self.send(30, packet).await
    }

    /// Replay a previously observed main hand after an inventory change.
    /// The server should correct the hand without using or replacing it.
    pub async fn use_previous_hand(&self, previous: &super::Item) -> Result<()> {
        let packet = {
            let mut snapshot = self.state().clone();
            let slot = usize::from(snapshot.selected);
            *snapshot
                .containers
                .get_mut(&0)
                .and_then(|items| items.get_mut(slot))
                .ok_or(Error::Invalid("no selected slot"))? = previous.clone();
            item_use(&snapshot, None, false)
        };
        self.send(30, packet).await
    }

    /// Release the selected item, for example after drawing a bow.
    pub async fn release_item(&self) -> Result<()> {
        let mut packet = vec![0, 0, 4, 0, 0];
        {
            let state = self.state();
            packet.signed(i32::from(state.selected));
            packet.extend(state.held(state.selected));
            packet.vec3(eyes(state.position));
            packet.push(0);
        }
        self.send(30, packet).await
    }

    /// Use the main hand on the centre of the top face.
    pub async fn use_item_on(&self, position: [i32; 3], sequence: i32) -> Result<()> {
        self.use_item_on_with_hand(position, sequence, false).await
    }

    /// Click a block with the given hand.
    pub async fn use_item_on_with_hand(
        &self,
        position: [i32; 3],
        _sequence: i32,
        offhand: bool,
    ) -> Result<()> {
        self.click_block(position, 1, [0.5, 1., 0.5], offhand).await
    }

    /// Click a face (down, up, north, south, west or east) at the given
    /// block-local coordinates.
    pub async fn click_block(
        &self,
        position: [i32; 3],
        face: u8,
        hit: [f32; 3],
        offhand: bool,
    ) -> Result<()> {
        if face > 5
            || hit
                .iter()
                .any(|coordinate| !(0.0..=1.0).contains(coordinate))
        {
            return Err(Error::Invalid("invalid block hit"));
        }
        let packet = item_use(&self.state(), Some((position, face, hit)), offhand);
        self.send(30, packet).await
    }
}

fn write_hand(packet: &mut Vec<u8>, state: &State, offhand: bool) {
    packet.signed(i32::from(state.selected));
    packet.push(u8::from(offhand));
    if offhand {
        if let Some(stack) = state
            .containers
            .get(&119)
            .and_then(|items| items.first())
            .filter(|item| !item.raw.is_empty())
        {
            packet.extend_from_slice(&stack.raw);
        } else {
            packet.extend([0; 8]);
        }
    } else {
        packet.extend(state.held(state.selected));
    }
    packet.vec3(eyes(state.position));
}

fn item_use(state: &State, target: Option<([i32; 3], u8, [f32; 3])>, offhand: bool) -> Vec<u8> {
    let mut packet = vec![0, 0, 2, 0]; // UseItem without slot changes.
    packet.signed(i32::from(target.is_none()));
    packet.push(1); // Player input.
    let (position, face, hit) = target.unwrap_or(([0; 3], 0, [0.; 3]));
    for coordinate in position {
        packet.signed(coordinate);
    }
    packet.push(face);
    write_hand(&mut packet, state, offhand);
    packet.vec3(hit);
    packet.var(
        target
            .and_then(|_| state.terrain.block(position))
            .unwrap_or_default(),
    );
    packet.extend([0, 0]); // No prediction or client cooldown.
    packet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_dismissal_is_distinct_from_button_zero() -> Result<()> {
        assert_eq!(form_reply(130, None)?, [130, 1, 0, 1, 0]);
        assert_eq!(form_reply(130, Some(&0.into()))?, [130, 1, 1, 1, b'0', 0]);
        Ok(())
    }

    #[test]
    fn block_hit_carries_the_selected_slot_and_eye_position() {
        let state = State {
            selected: 4,
            position: [-2., 64., 0.5],
            ..Default::default()
        };
        let packet = item_use(&state, Some(([-2, 63, 0], 1, [0.5, 1., 0.5])), false);
        assert_eq!(&packet[..12], &[0, 0, 2, 0, 0, 1, 3, 126, 0, 1, 8, 0]);
        assert_eq!(&packet[12..20], &[0; 8]);
        assert_eq!(&packet[24..28], &65.62_f32.to_le_bytes());
        assert_eq!(&packet[36..40], &1_f32.to_le_bytes());
        assert_eq!(&packet[44..], &[0; 3]);
    }

    #[test]
    fn a_dimension_change_acknowledges_the_current_actor() {
        assert_eq!(dimension_ack(128), [128, 1, 28, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn respawn_is_a_two_stage_exchange() {
        let mut wanted = vec![0; 12];
        wanted.extend([2, 128, 1]);
        assert_eq!(respawn_ready(128), wanted);
        assert_eq!(respawn_action(128), [128, 1, 14, 0, 0, 0, 0, 0, 0, 0]);
    }
}
