//! Limbo owns no world. A connection attaches to a durable queue ticket only
//! after policy and configuration, and proves readiness with its first echo.

use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard, atomic::Ordering::Relaxed},
    time::Duration,
};

use atoll_control::queues::{Attachment, Position};
use atoll_routing::{
    Purpose, RouteRequest,
    seats::{Member, SeatError},
};
use atoll_types::moderation::Check;
use atoll_wire::{WireError, limbo};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{
    Proxy, ProxyError,
    sanctions::{BATCH, Operation},
    transport::Peer,
};

const HEARTBEAT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Entry {
    ready: bool,
    position: Option<Result<Position, SeatError>>,
}

/// Only the authority orders tickets. This listener batches lease renewals
/// and caches the most recent reply for each connection between pulses.
#[derive(Default)]
pub(super) struct Waiters(Mutex<BTreeMap<Attachment, Entry>>);

impl Waiters {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<Attachment, Entry>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) async fn refresh(&self, proxy: &Proxy) {
        let keys: Vec<_> = self
            .lock()
            .iter()
            .map(|(key, entry)| (*key, entry.ready))
            .collect();
        if keys.is_empty() {
            proxy.metrics.queue_length.set(0.0);
            proxy.metrics.queue_connecting.set(0.0);
            proxy.metrics.queue_age.set(0.0);
            return;
        }
        for batch in keys.chunks(BATCH) {
            let keys = batch.to_vec();
            let result = proxy
                .seats
                .request(
                    || Operation::Positions(batch.to_vec()),
                    move |authority| authority.queue_positions(&keys),
                )
                .await;
            let mut entries = self.lock();
            match result {
                Ok(pulse) => {
                    proxy.metrics.queue_length.set(f64::from(pulse.queued));
                    proxy
                        .metrics
                        .queue_connecting
                        .set(f64::from(pulse.connecting));
                    proxy.metrics.queue_age.set(pulse.oldest_seconds as f64);
                    for ((key, _), reply) in batch.iter().copied().zip(pulse.positions) {
                        if let Some(entry) = entries.get_mut(&key) {
                            entry.position = Some(reply);
                        }
                    }
                }
                Err(_) => {
                    for (key, _) in batch {
                        if let Some(entry) = entries.get_mut(key) {
                            entry.position = None;
                        }
                    }
                }
            }
        }
    }
}

/// Ask the authority for a place in the queue of this host, or in the one for
/// a lobby.
pub(super) async fn enqueue(
    proxy: &Proxy,
    id: Uuid,
    member: Member,
    host: &str,
    lobby: bool,
) -> Result<(Attachment, Position), SeatError> {
    let route = proxy.route_request(id, host, Purpose::Join);
    // No room has an empty host.
    let host = if lobby { "" } else { host };
    let owned_host = host.to_owned();
    let permissions = route.permissions.clone();
    let facts = proxy
        .match_context
        .as_ref()
        .map(|read| read(id))
        .unwrap_or_default();
    proxy
        .seats
        .request(
            || Operation::Enqueue {
                member,
                host: host.to_owned(),
                permissions,
                facts,
            },
            move |authority| {
                authority.enqueue_for_match(member, &owned_host, &route.permissions, facts)
            },
        )
        .await
}

/// What the last reply about a ticket asks for.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Pulse {
    Wait,
    /// It is this player's turn to look for a server.
    Try,
    /// The ticket has expired, or the authority has lost it.
    Lost,
}

pub(super) struct Waiting<'a> {
    proxy: &'a Proxy,
    ticket: Option<Attachment>,
    position: Option<Position>,
    last_message: Option<String>,
    challenge: Option<i64>,
    // The client has echoed a keep-alive, perhaps before it had a ticket.
    answered: bool,
    pub(super) pulse: Instant,
    pub(super) retry: Option<Instant>,
    next_attempt: Instant,
    delay: Duration,
    retain: bool,
}

impl<'a> Waiting<'a> {
    pub(super) fn attachment(&self) -> Option<Attachment> {
        self.ticket
    }

    /// Without a ticket yet: the player gets keep-alives while the authority
    /// takes its time.
    pub(super) fn new(proxy: &'a Proxy) -> Self {
        let count = proxy.waiting.fetch_add(1, Relaxed) + 1;
        proxy.metrics.limbo.set(f64::from(count));
        let now = Instant::now();
        Self {
            proxy,
            ticket: None,
            position: None,
            last_message: None,
            challenge: None,
            answered: false,
            pulse: now + HEARTBEAT,
            retry: None,
            next_attempt: now,
            delay: Duration::from_secs(1),
            retain: true,
        }
    }

    /// Attach the place that the authority gave.
    pub(super) fn attach(&mut self, (key, position): (Attachment, Position)) {
        self.proxy.waiters.lock().insert(
            key,
            Entry {
                position: Some(Ok(position)),
                ready: self.answered,
            },
        );
        self.ticket = Some(key);
        self.retry = Some(Instant::now() + Duration::from_secs(1));
    }

    /// Tell the player the place, and start the keep-alives unless one is
    /// already on its way.
    pub(super) async fn begin(
        &mut self,
        client: &mut Peer,
        locale: &str,
    ) -> Result<(), ProxyError> {
        if self.challenge.is_none() {
            return self.tick(client, locale).await;
        }
        self.update(client, locale).await.map(drop)
    }

    pub(super) fn later(&mut self) {
        self.delay = (self.delay * 2).min(Duration::from_secs(8));
        self.next_attempt = Instant::now() + self.delay;
    }

    pub(super) fn reply(&mut self, id: i64) -> Result<(), ProxyError> {
        if self.challenge.take() != Some(id) {
            return Err(WireError::Invalid("unexpected limbo keepalive").into());
        }
        self.answered = true;
        if let Some(key) = self.ticket
            && let Some(entry) = self.proxy.waiters.lock().get_mut(&key)
        {
            entry.ready = true;
        }
        Ok(())
    }

    pub(super) fn offer(&self) -> Option<atoll_routing::seats::RequestId> {
        self.position.as_ref()?.offer.as_ref().map(|(id, _)| *id)
    }

    pub(super) fn apply(&self, route: &mut RouteRequest) -> Check {
        *route = route.fallback();
        if let Some(position) = &self.position {
            route.group = position.group.map(|g| g.to_string());
            if let Some((_, target)) = &position.offer {
                route.purpose = Purpose::PartyMove;
                route.party_size = 1;
                route.instance = Some(target.replica.clone());
                return Check::PartyMove;
            }
            if position.room {
                route.purpose = Purpose::QuickJoin;
                return Check::QuickJoin;
            }
        }
        Check::Fallback
    }

    pub(super) async fn tick(&mut self, client: &mut Peer, locale: &str) -> Result<(), ProxyError> {
        if self.challenge.is_some() {
            return Err(ProxyError::Timeout);
        }
        if self.position.is_none() && self.ticket.is_some() {
            self.update(client, locale).await?;
        }
        let token = rand::random();
        client.send(limbo::keep_alive(token)?).await?;
        client.idle();
        self.challenge = Some(token);
        self.pulse = Instant::now() + HEARTBEAT;
        Ok(())
    }

    /// Check rank every second independently of the placement backoff.
    pub(super) async fn update(
        &mut self,
        client: &mut Peer,
        locale: &str,
    ) -> Result<Pulse, ProxyError> {
        let Some(key) = self.ticket else {
            return Ok(Pulse::Wait);
        };
        self.retry = Some(Instant::now() + Duration::from_secs(1));
        let result = self
            .proxy
            .waiters
            .lock()
            .get(&key)
            .and_then(|e| e.position.clone());
        let position = match result {
            Some(Ok(value)) => value,
            None => return Ok(Pulse::Wait),
            Some(Err(_)) => return Ok(Pulse::Lost),
        };
        let release = position.may_try && Instant::now() >= self.next_attempt;
        if let Some(rank) = position.rank {
            let text = message(rank, &position, locale.starts_with("de_"));
            if self.last_message.as_ref() != Some(&text) {
                client.send(limbo::status(&text)?).await?;
                self.last_message = Some(text);
            }
        }
        self.position = Some(position);
        Ok(if release { Pulse::Try } else { Pulse::Wait })
    }

    /// The authority no longer knows the ticket. Leave its entry behind and
    /// wait for the next one.
    pub(super) fn lost(&mut self) {
        if let Some(key) = self.ticket.take() {
            self.proxy.waiters.lock().remove(&key);
        }
        self.position = None;
        self.last_message = None;
        self.retry = None;
    }

    pub(super) fn denied(&mut self) {
        self.retain = false;
    }

    pub(super) async fn cancel(&mut self) -> Result<(), ProxyError> {
        self.retain = false;
        if let Some(key) = self.ticket {
            self.proxy
                .seats
                .request(
                    || Operation::Leave { key, retain: false },
                    move |a| a.leave_queue(key, false),
                )
                .await
                .map_err(|_| ProxyError::Denied)?;
            self.proxy.waiters.lock().remove(&key);
            self.ticket = None;
        }
        Ok(())
    }

    pub(super) fn confirmed(&mut self) {
        // The admission transaction already removed the ticket.
        if let Some(key) = self.ticket.take() {
            self.proxy.waiters.lock().remove(&key);
            self.proxy.metrics.queue_releases.increment(1);
        }
    }
}

fn message(rank: u32, position: &Position, german: bool) -> String {
    use atoll_routing::matchmaking::Deferred;
    let title = match (position.deferred, german) {
        (Some(Deferred::Party), false) => "Waiting for your party.",
        (Some(Deferred::Party), true) => "Warte auf deine Gruppe.",
        (Some(Deferred::Team), false) => "Waiting for compatible teams.",
        (Some(Deferred::Team), true) => "Warte auf passende Teams.",
        (Some(Deferred::Rating), false) => "Waiting for a similar rating.",
        (Some(Deferred::Rating), true) => "Warte auf eine ähnliche Wertung.",
        (Some(Deferred::Latency), false) => "Waiting for a suitable connection.",
        (Some(Deferred::Latency), true) => "Warte auf eine passende Verbindung.",
        (Some(Deferred::Capacity), false) => "Waiting for a free game.",
        (Some(Deferred::Capacity), true) => "Warte auf ein freies Spiel.",
        (Some(Deferred::Preparation), false) => "Game unavailable. Retrying.",
        (Some(Deferred::Preparation), true) => "Spiel nicht verfügbar. Neuer Versuch.",
        _ => match (position.room, german) {
            (false, false) => "Waiting for a lobby.",
            (false, true) => "Warte auf eine Lobby.",
            (true, false) => "Waiting for players.",
            (true, true) => "Warte auf Spieler.",
        },
    };
    let clock = match (position.remaining, german) {
        (Some(0), false) => " Roster locked.".to_string(),
        (Some(0), true) => " Gruppe geschlossen.".to_string(),
        (Some(n), false) => format!(" Starts in {n} s."),
        (Some(n), true) => format!(" Start in {n} s."),
        _ => String::new(),
    };
    if german {
        format!("{title} Platz {rank}.{clock} Mit /cancel abbrechen.")
    } else {
        format!("{title} Position {rank}.{clock} Use /cancel to leave.")
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let count = self.proxy.waiting.fetch_sub(1, Relaxed) - 1;
        self.proxy.metrics.limbo.set(f64::from(count));
        if let Some(key) = self.ticket {
            self.proxy.waiters.lock().remove(&key);
            self.proxy.seats.detach(key, self.retain);
        }
    }
}
