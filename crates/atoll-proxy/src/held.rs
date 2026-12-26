//! What a client says between the load of its world and the server's proof.
//! The server gets it at once when the seat is confirmed, so the queue has to
//! stay below what its packet limiter takes in one go.

use std::collections::VecDeque;

use atoll_wire::{
    WireError,
    packs::Status,
    switch::{ClientPacket, ClientState, Hold},
};
use uuid::Uuid;

/// Pumpkin kicks a client after a burst of 500 packets. The rest is for what
/// arrives while the queue is being emptied.
const PACKETS: usize = 400;
const BYTES: usize = 1 << 20;

/// A full queue leaves the rest in the socket.
#[derive(Default)]
pub(super) struct Held {
    packets: VecDeque<(Option<i32>, Vec<u8>)>,
    bytes: usize,
}

/// What a queue leaves behind when its server never takes the player.
#[derive(Default)]
pub(super) struct Unsent {
    /// The player said something that nobody will read.
    pub(super) message: bool,
    pub(super) packs: Vec<(Uuid, Status)>,
}

impl Held {
    pub(super) fn has_room(&self) -> bool {
        self.packets.len() < PACKETS && self.bytes < BYTES
    }

    /// Keep a packet for later. Gives back the one that cannot wait.
    pub(super) fn hold(&mut self, packet: Vec<u8>) -> Option<Vec<u8>> {
        let kind = match ClientState::hold(&packet) {
            Hold::Pass => return Some(packet),
            Hold::Drop => return None,
            Hold::Latest(kind) => {
                // Only the newest one says where the player is now.
                if let Some(at) = self.packets.iter().rposition(|(k, _)| *k == Some(kind))
                    && let Some((_, old)) = self.packets.remove(at)
                {
                    self.bytes -= old.len();
                }
                Some(kind)
            }
            Hold::Keep => None,
        };
        self.bytes += packet.len();
        self.packets.push_back((kind, packet));
        None
    }

    pub(super) fn next(&mut self) -> Option<Vec<u8>> {
        let (_, packet) = self.packets.pop_front()?;
        self.bytes -= packet.len();
        Some(packet)
    }

    /// Empty the queue without a server. Settings, plugin channels and the
    /// chat session belong to the client, and the next server needs them.
    pub(super) fn abandon(&mut self, state: &mut ClientState) -> Result<Unsent, WireError> {
        let mut unsent = Unsent::default();
        while let Some(packet) = self.next() {
            match state.observe(&packet, true)? {
                ClientPacket::Chat | ClientPacket::ChatCommand(_) | ClientPacket::Command(_) => {
                    unsent.message = true;
                }
                ClientPacket::PackResponse { uuid, status } => unsent.packs.push((uuid, status)),
                ClientPacket::Acknowledged => {
                    return Err(WireError::Invalid(
                        "unexpected configuration acknowledgement",
                    ));
                }
                _ => {}
            }
        }
        Ok(unsent)
    }
}

#[cfg(test)]
mod tests {
    use atoll_wire::{serverbound, switch::registration};

    use super::*;

    #[test]
    fn half_a_minute_of_walking_stays_below_the_packet_limiter() -> Result<(), WireError> {
        let mut held = Held::default();
        for tick in 0..600_u16 {
            let x = f64::from(tick);
            assert!(held.hold(serverbound::client_tick_end()?).is_none());
            held.hold(serverbound::move_player([x, 0.0, 0.0], true)?);
            held.hold(serverbound::look(f32::from(tick), 0.0, true)?);
            held.hold(serverbound::swing()?);
            if tick == 300 {
                held.hold(serverbound::chat("hello")?);
            }
        }
        let sent: Vec<_> = std::iter::from_fn(|| held.next()).collect();
        assert_eq!(
            sent,
            [
                serverbound::chat("hello")?,
                serverbound::move_player([599.0, 0.0, 0.0], true)?,
                serverbound::look(599.0, 0.0, true)?,
                serverbound::swing()?,
            ]
        );
        assert_eq!(held.bytes, 0);
        Ok(())
    }

    #[test]
    fn a_flood_fills_the_queue_and_no_more() -> Result<(), WireError> {
        let mut held = Held::default();
        while held.has_room() {
            held.hold(vec![0x7f; 32 * 1024]);
        }
        assert_eq!(held.bytes, BYTES);
        let mut held = Held::default();
        while held.has_room() {
            held.hold(serverbound::attack(1)?);
        }
        assert_eq!(held.packets.len(), PACKETS);
        let loaded = serverbound::player_loaded()?;
        assert_eq!(held.hold(loaded.clone()), Some(loaded));
        Ok(())
    }

    #[test]
    fn a_queue_without_a_server_keeps_the_clients_state() -> Result<(), WireError> {
        let mut state = ClientState::default();
        let mut held = Held::default();
        let channels = registration(&["test:late"], true, true)?;
        held.hold(channels.clone());
        assert!(!held.abandon(&mut state)?.message);
        assert_eq!(state.play_registration()?, Some(channels));
        held.hold(serverbound::chat("lost")?);
        assert!(held.abandon(&mut state)?.message);
        assert!(!held.abandon(&mut state)?.message);
        Ok(())
    }
}
