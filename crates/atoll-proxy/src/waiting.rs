//! Waiting-room bookkeeping is listener-local. The later network queue owns
//! authoritative tickets, priority and reservations across multiple proxies.

use std::time::Duration;

use atoll_wire::{WireError, limbo};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{Proxy, ProxyError, transport::Peer};

const HEARTBEAT: Duration = Duration::from_secs(10);

// Pack holds count towards limbo occupancy, but never take a queue position.
#[derive(Default)]
pub(super) struct Occupants {
    line: Vec<Uuid>,
    held: usize,
}

impl Occupants {
    fn len(&self) -> usize {
        self.line.len() + self.held
    }
}

pub(super) struct Waiting<'a> {
    proxy: &'a Proxy,
    player: Uuid,
    last_position: usize,
    challenge: Option<i64>,
    pub(super) pulse: Instant,
    pub(super) retry: Option<Instant>,
    delay: Duration,
}

impl<'a> Waiting<'a> {
    pub(super) fn new(proxy: &'a Proxy, player: Uuid, pack_hold: bool) -> Self {
        let mut occupants = proxy
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pack_hold {
            occupants.held += 1;
        } else {
            occupants.line.push(player);
        }
        proxy.metrics.limbo.set(occupants.len() as f64);
        tracing::debug!(waiting = occupants.len(), "Entered proxy limbo");
        Self {
            proxy,
            player,
            last_position: 0,
            challenge: None,
            pulse: Instant::now(),
            retry: (!pack_hold).then(|| Instant::now() + Duration::from_secs(1)),
            delay: Duration::from_secs(1),
        }
    }

    pub(super) fn later(&mut self) {
        self.delay = (self.delay * 2).min(Duration::from_secs(8));
        self.retry = Some(Instant::now() + self.delay);
    }

    pub(super) fn reply(&mut self, id: i64) -> Result<(), ProxyError> {
        if self.challenge.take() != Some(id) {
            return Err(WireError::Invalid("unexpected limbo keepalive").into());
        }
        Ok(())
    }

    pub(super) async fn tick(&mut self, client: &mut Peer, locale: &str) -> Result<(), ProxyError> {
        if self.challenge.is_some() {
            return Err(ProxyError::Timeout);
        }
        if self.retry.is_some() {
            self.position(client, locale).await?;
        }
        let token = rand::random();
        client.send(limbo::keep_alive(token)?).await?;
        client.idle();
        self.challenge = Some(token);
        self.pulse = Instant::now() + HEARTBEAT;
        Ok(())
    }

    async fn position(&mut self, client: &mut Peer, locale: &str) -> Result<(), ProxyError> {
        let position = self
            .proxy
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .line
            .iter()
            .position(|id| *id == self.player)
            .ok_or(ProxyError::Backend)?
            + 1;
        if position != self.last_position {
            let text = if locale.starts_with("de_") {
                format!("Warte auf eine Lobby. Platz {position}. Mit /cancel abbrechen.")
            } else {
                format!("Waiting for a lobby. Position {position}. Use /cancel to leave.")
            };
            client.send(limbo::status(&text)?).await?;
            self.last_position = position;
        }
        Ok(())
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut occupants = self
            .proxy
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.retry.is_none() {
            occupants.held -= 1;
        } else {
            occupants.line.retain(|id| *id != self.player);
        }
        self.proxy.metrics.limbo.set(occupants.len() as f64);
        tracing::debug!(waiting = occupants.len(), "Left proxy limbo");
    }
}
