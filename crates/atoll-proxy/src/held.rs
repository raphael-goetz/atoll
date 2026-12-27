//! What a client says between the load of its world and the server's proof.
//! Once the seat is confirmed, replay the queue and the backlog in the socket
//! at a rate the server accepts.

use std::{collections::VecDeque, time::Duration};

use atoll_wire::{
    WireError,
    packs::Status,
    switch::{ClientPacket, ClientState, Hold},
};
use tokio::time::{Instant, sleep_until};
use uuid::Uuid;

use crate::ProxyError;

const PACKETS: usize = 400;
const BYTES: usize = 1 << 20;

// Allow 64 packets at once, then 400/s. Pumpkin allows 500 at once and
// refills at 500/s. Leave room for load replies and uneven delivery.
const PACKET_TIME: Duration = Duration::from_micros(2500);
const BURST: Duration = Duration::from_millis(160);

/// A full queue leaves the rest in the socket.
#[derive(Default)]
pub(super) struct Held {
    packets: VecDeque<(Hold, Vec<u8>)>,
    bytes: usize,
    replay_until: Option<Instant>,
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
    /// fall, which would otherwise go on for the whole way down.
    fn previous_step(&self, step: Hold) -> Option<usize> {
        let Hold::Move(_, ground) = step else {
            return None;
        };
        for (at, (kind, _)) in self.packets.iter().enumerate().rev() {
            match kind {
                Hold::Latest(_) => {}
                Hold::Move(_, end) if *end == ground => {
                    if *kind == step {
                        return Some(at);
                    }
                }
                _ => return None,
            }
        }
        None
    }

    /// Pace both sources until the client goes quiet. Wait before taking
    /// anything so another branch of the relay can win without losing a step.
    pub(super) async fn receive(
        &mut self,
        socket: impl Future<Output = Result<Vec<u8>, ProxyError>>,
    ) -> Result<Vec<u8>, ProxyError> {
        if let Some(end) = self.replay_until
            && end + PACKET_TIME > Instant::now() + BURST
        {
            sleep_until(end + PACKET_TIME - BURST).await;
        }
        let (packet, queued) = match self.next() {
            Some(packet) => (packet, true),
            None if self.replay_until.is_none() => return socket.await,
            None => {
                // A slow backend write can spend the entire delay while the
                // socket is still full. Only a read that waits can end replay.
                tokio::pin!(socket);
                tokio::select! {
                    biased;
                    packet = &mut socket => (packet?, true),
                    () = std::future::ready(()) => (socket.await?, false),
                }
            }
        };
        let now = Instant::now();
        self.replay_until = match self.replay_until {
            Some(end) if end > now => Some(end + PACKET_TIME),
            _ if queued => Some(now + PACKET_TIME),
            _ => None,
        };
        Ok(packet)
    }

    fn next(&mut self) -> Option<Vec<u8>> {
        let (_, packet) = self.packets.pop_front()?;
        self.bytes -= packet.len();
        Some(packet)
    }

    /// Empty the queue without a server. Settings, plugin channels and the
    /// chat session belong to the client, and the next server needs them.
    pub(super) fn abandon(&mut self, state: &mut ClientState) -> Result<Unsent, WireError> {
        self.replay_until = None;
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
    use atoll_wire::{items, serverbound, switch::registration};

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
    fn every_action_keeps_the_last_step_before_it_even_in_a_full_queue() -> Result<(), WireError> {
        let actions = [
            items::click(1, 0, items::Click::Pickup)?,
            serverbound::attack(7)?,
            items::use_item(0, 1, 0.0, 0.0)?,
            serverbound::confirm_teleport(1, [0.0; 3], 0.0, 0.0)?,
            serverbound::interact(7, [0.0; 3], false)?,
            serverbound::input(serverbound::SNEAK)?,
            serverbound::input(0)?,
        ];
        let mut held = Held::default();
        let mut expected = Vec::new();
        for (tick, action) in (0_u32..).zip(actions.iter().cycle()).take(PACKETS / 2) {
            assert!(held.has_room());
            let x = f64::from(tick);
            held.hold(serverbound::move_player([x - 0.5, 64.0, 0.0], true)?);
            let step = serverbound::move_player([x, 64.0, 0.0], true)?;
            held.hold(step.clone());
            held.hold(action.clone());
            expected.extend([step, action.clone()]);
        }
        assert!(!held.has_room());
        let sent: Vec<_> = std::iter::from_fn(|| held.next()).collect();
        assert_eq!(sent, expected);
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

    #[tokio::test]
    async fn replay_paces_the_packets_that_waited_in_the_socket_too() -> Result<(), ProxyError> {
        let mut held = Held::default();
        let mut socket = VecDeque::new();
        for id in 0..600 {
            let packet = serverbound::attack(id)?;
            if held.has_room() {
                held.hold(packet);
            } else {
                socket.push_back(packet);
            }
        }
        let start = Instant::now();
        for id in 0..600 {
            if id == 400 {
                // The backend stalled after the last held packet. All 200
                // packets in the socket are still immediately readable.
                held.replay_until = Some(Instant::now());
            }
            let packet = held
                .receive(async { socket.pop_front().ok_or(ProxyError::Backend) })
                .await?;
            assert_eq!(packet, serverbound::attack(id)?);
        }
        assert!(socket.is_empty());
        // Even a full queue fits into one second. Its tail in the socket
        // must keep spending the same allowance.
        assert!(start.elapsed() >= Duration::from_secs(1));
        held.replay_until = Some(Instant::now());
        held.receive(async {
            tokio::task::yield_now().await;
            Ok(serverbound::client_tick_end()?)
        })
        .await?;
        assert!(held.replay_until.is_none());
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
