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
    packets: VecDeque<(Hold, Vec<u8>)>,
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
        let kind = ClientState::hold(&packet);
        let replaced = match kind {
            Hold::Pass => return Some(packet),
            Hold::Drop => return None,
            Hold::Latest(_) => self.packets.iter().rposition(|(k, _)| *k == kind),
            Hold::Move(..) => self.previous_step(kind),
            Hold::Keep => None,
        };
        if let Some((_, old)) = replaced.and_then(|at| self.packets.remove(at)) {
            self.bytes -= old.len();
        }
        self.bytes += packet.len();
        self.packets.push_back((kind, packet));
        None
    }

    /// The step that this one continues. An action in between was meant for the
    /// place where the player stood then. A change between ground and air ends a
    /// fall, which would otherwise go on for the whole way down. From half of the
    /// room on, actions no longer keep the steps between them: whoever clicks while
    /// walking would soon fill the queue, and emptying it would end in a kick.
    fn previous_step(&self, step: Hold) -> Option<usize> {
        let Hold::Move(_, ground) = step else {
            return None;
        };
        let crowded = self.packets.len() >= PACKETS / 2;
        for (at, (kind, _)) in self.packets.iter().enumerate().rev() {
            match kind {
                Hold::Latest(_) => {}
                Hold::Move(_, end) if *end == ground => {
                    if *kind == step {
                        return Some(at);
                    }
                }
                Hold::Keep if crowded => {}
                _ => return None,
            }
        }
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
        // The packet carries the time at which it was built.
        let chat = serverbound::chat("hello")?;
        let mut held = Held::default();
        for tick in 0..600_u16 {
            let x = f64::from(tick);
            assert!(held.hold(serverbound::client_tick_end()?).is_none());
            held.hold(serverbound::move_player([x, 0.0, 0.0], true)?);
            held.hold(serverbound::look(f32::from(tick), 0.0, true)?);
            held.hold(serverbound::swing()?);
            if tick == 300 {
                held.hold(chat.clone());
            }
        }
        let sent: Vec<_> = std::iter::from_fn(|| held.next()).collect();
        assert_eq!(
            sent,
            [
                serverbound::move_player([300.0, 0.0, 0.0], true)?,
                serverbound::look(300.0, 0.0, true)?,
                chat,
                serverbound::move_player([599.0, 0.0, 0.0], true)?,
                serverbound::look(599.0, 0.0, true)?,
                serverbound::swing()?,
            ]
        );
        assert_eq!(held.bytes, 0);
        Ok(())
    }

    #[test]
    fn a_descent_keeps_every_landing_and_a_hit_keeps_its_place() -> Result<(), WireError> {
        let step = |y: f64, ground| serverbound::move_player([0.0, y, 0.0], ground);
        let mut held = Held::default();
        for stair in 0..10_u8 {
            let y = 70.0 - f64::from(stair);
            held.hold(step(y, true)?);
            held.hold(step(y, true)?);
            held.hold(step(y - 0.3, false)?);
            held.hold(step(y - 0.8, false)?);
        }
        held.hold(step(60.0, true)?);
        held.hold(serverbound::attack(7)?);
        held.hold(step(60.0, true)?);
        let mut expected = Vec::new();
        for stair in 0..10_u8 {
            let y = 70.0 - f64::from(stair);
            expected.push(step(y, true)?);
            expected.push(step(y - 0.8, false)?);
        }
        expected.push(step(60.0, true)?);
        expected.push(serverbound::attack(7)?);
        expected.push(step(60.0, true)?);
        let sent: Vec<_> = std::iter::from_fn(|| held.next()).collect();
        assert_eq!(sent, expected);
        Ok(())
    }

    #[test]
    fn clicking_while_walking_does_not_fill_the_queue_with_steps() -> Result<(), WireError> {
        let step = |x: u8, ground| serverbound::move_player([f64::from(x), 64.0, 0.0], ground);
        let mut held = Held::default();
        for tick in 0..250 {
            assert!(held.has_room());
            held.hold(step(tick, true)?);
            held.hold(serverbound::attack(7)?);
        }
        // The way through the air and the landing stay.
        held.hold(step(251, false)?);
        held.hold(serverbound::attack(7)?);
        held.hold(step(252, true)?);
        let sent: Vec<_> = std::iter::from_fn(|| held.next()).collect();
        let attack = serverbound::attack(7)?;
        assert_eq!(sent.iter().filter(|p| **p == attack).count(), 251);
        assert_eq!(sent.len(), PACKETS / 4 + 251 + 2);
        assert_eq!(
            sent[sent.len() - 5..],
            [
                step(249, true)?,
                attack.clone(),
                step(251, false)?,
                attack,
                step(252, true)?,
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
