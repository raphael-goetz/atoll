//! Waiting-room bookkeeping is listener-local. The later network queue owns
//! authoritative tickets, priority and reservations across multiple proxies.

use std::time::Duration;

use atoll_wire::{WireError, limbo};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{Proxy, ProxyError, transport::Peer};

const HEARTBEAT: Duration = Duration::from_secs(10);

pub(super) struct Waiting<'a> {
    proxy: &'a Proxy,
    player: Uuid,
    last_position: usize,
    challenge: Option<i64>,
    pub(super) pulse: Instant,
    pub(super) retry: Instant,
    pub(super) cursor: usize,
    delay: Duration,
}

impl<'a> Waiting<'a> {
    pub(super) fn new(proxy: &'a Proxy, player: Uuid) -> Self {
        let mut line = proxy
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        line.push(player);
        proxy.metrics.limbo.set(line.len() as f64);
        tracing::debug!(waiting = line.len(), "Entered proxy limbo");
        Self {
            proxy,
            player,
            last_position: 0,
            challenge: None,
            pulse: Instant::now(),
            retry: Instant::now() + Duration::from_secs(1),
            cursor: 0,
            delay: Duration::from_secs(1),
        }
    }

    pub(super) fn later(&mut self) {
        self.delay = (self.delay * 2).min(Duration::from_secs(8));
        self.retry = Instant::now() + self.delay;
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
        let position = self
            .proxy
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
        let token = rand::random();
        client.send(limbo::keep_alive(token)?).await?;
        client.idle();
        self.challenge = Some(token);
        self.pulse = Instant::now() + HEARTBEAT;
        Ok(())
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut line = self
            .proxy
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        line.retain(|id| *id != self.player);
        self.proxy.metrics.limbo.set(line.len() as f64);
        tracing::debug!(waiting = line.len(), "Left proxy limbo");
    }
}
