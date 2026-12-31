//! Limbo owns no world. A connection attaches to a durable queue ticket only
//! after policy and configuration, and proves readiness with its first echo.

use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use atoll_control::queues::{Attachment, Entrance, Position};
use atoll_routing::{
    Purpose, RouteRequest,
    seats::{Member, SeatError},
};
use atoll_types::moderation::Check;
use atoll_wire::{WireError, limbo};
use tokio::{sync::OwnedSemaphorePermit, time::Instant};
use uuid::Uuid;

use crate::{
    Proxy, ProxyError, SwitchError,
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

// A worker can commit after the player's relay has gone away. A fresh
// attachment owns its cleanup until Waiting takes it. A renewal borrows
// the same attachment, whose only cleanup owner is already Waiting.
pub(super) struct Place(Attachment, Position, Unclaimed);

struct Unclaimed(Option<(crate::seats::Seats, Attachment, OwnedSemaphorePermit)>);

impl Drop for Unclaimed {
    fn drop(&mut self) {
        if let Some((seats, key, slot)) = self.0.take() {
            seats.detach(key, false, slot);
        }
    }
}

impl Place {
    fn new(
        seats: crate::seats::Seats,
        (key, position): (Attachment, Position),
        slot: Option<OwnedSemaphorePermit>,
    ) -> Self {
        Self(
            key,
            position,
            Unclaimed(slot.map(|slot| (seats, key, slot))),
        )
    }
}

/// A menu changes only the requested line. Use the same trusted routing
/// permissions and match facts as a player joining through the room address.
pub(super) async fn enqueue(
    proxy: &Proxy,
    id: Uuid,
    member: Member,
    entrance: &Entrance,
) -> Result<Place, SeatError> {
    let host = match entrance {
        Entrance::Address(host) | Entrance::Fallback { host } => host.as_str(),
        Entrance::Menu { .. } | Entrance::Resume { .. } => "",
    };
    let route = proxy.route_request(id, host, Purpose::Join);
    let local = entrance.clone();
    let facts = proxy
        .match_context
        .as_ref()
        .map(|read| read(id))
        .unwrap_or_default();
    let seats = proxy.seats.clone();
    let slot = match entrance {
        Entrance::Resume { .. } => None,
        _ => Some(seats.release_slot()?),
    };
    if let Some(network) = seats.network.clone() {
        // Finish a sent request even on cancellation so a late reply can
        // release its ticket. Bound the outstanding requests before spawning.
        static REQUESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(32);
        let permit = REQUESTS
            .acquire()
            .await
            .map_err(|_| SeatError::Unavailable)?;
        return tokio::spawn(async move {
            let _permit = permit;
            let receipt = slot.is_some() && network.receipts();
            let place = network
                .call(Operation::Enqueue {
                    member,
                    receipt,
                    entrance: local,
                    permissions: route.permissions,
                    facts,
                })
                .await?;
            let place = Place::new(seats, place, slot);
            // Until this receipt the authority can reclaim a lost reply on
            // disconnect. A renewal already has a confirmed owner.
            if receipt {
                let accepted = network
                    .call::<()>(Operation::AcceptQueue {
                        member,
                        key: place.0,
                    })
                    .await;
                match accepted {
                    // Without the receipt only the reconnect grace is missing.
                    // Giving up the place would send its owner to the end.
                    Ok(()) | Err(SeatError::Unavailable) => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(place)
        })
        .await
        .map_err(|_| SeatError::Unavailable)?;
    }
    proxy
        .seats
        .run(move |authority| {
            let place = authority.enqueue_at(member, &local, &route.permissions, facts)?;
            Ok(Place::new(seats, place, slot))
        })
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
    /// Cancel or end a game queue selected from a server.
    Return(QueueEnd),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum QueueEnd {
    Cancelled,
    Expired,
    Full,
    Refused,
    Unavailable,
}

impl QueueEnd {
    pub(super) fn message(self, german: bool) -> &'static str {
        match (self, german) {
            (Self::Cancelled, false) => "Queue cancelled. Returning to a lobby.",
            (Self::Cancelled, true) => "Warteschlange verlassen. Du kehrst in eine Lobby zurück.",
            (Self::Expired, false) => "Your place in the game queue expired. Returning to a lobby.",
            (Self::Expired, true) => "Dein Platz ist abgelaufen. Du kehrst in eine Lobby zurück.",
            (Self::Full, false) => "The game queue is full or locked. Returning to a lobby.",
            (Self::Full, true) => {
                "Die Warteschlange ist voll oder geschlossen. Du kehrst in eine Lobby zurück."
            }
            (Self::Refused, false) => "The arena could not start this round. Returning to a lobby.",
            (Self::Refused, true) => {
                "Die Arena konnte diese Runde nicht starten. Du kehrst in eine Lobby zurück."
            }
            (Self::Unavailable, false) => {
                "You cannot join this game right now. Returning to a lobby."
            }
            (Self::Unavailable, true) => {
                "Du kannst diesem Spiel gerade nicht beitreten. Du kehrst in eine Lobby zurück."
            }
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Line {
    Address,
    Admission,
    Menu,
    Cancelled,
    CancelledAddress,
    Lobby(QueueEnd),
}

pub(super) struct Waiting<'a> {
    proxy: &'a Proxy,
    line: Line,
    ticket: Option<(Attachment, OwnedSemaphorePermit)>,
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

// Publish under the same lock so an older value cannot replace a newer one.
fn update_count(proxy: &Proxy, change: impl FnOnce(&mut u32)) {
    let mut count = proxy
        .waiting
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    change(&mut count);
    proxy.metrics.limbo.set(f64::from(*count));
}

impl<'a> Waiting<'a> {
    pub(super) fn attachment(&self) -> Option<Attachment> {
        self.ticket.as_ref().map(|(key, _)| *key)
    }

    /// Without a ticket yet: the player gets keep-alives while the authority
    /// takes its time.
    pub(super) fn new(proxy: &'a Proxy, menu: bool) -> Self {
        update_count(proxy, |n| *n += 1);
        let now = Instant::now();
        Self {
            proxy,
            line: if menu { Line::Menu } else { Line::Address },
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
    pub(super) fn attach(
        &mut self,
        Place(key, position, mut unclaimed): Place,
    ) -> Result<(), ProxyError> {
        if let Some((_, key, slot)) = unclaimed.0.take() {
            self.ticket = Some((key, slot));
        } else if self.attachment() != Some(key) {
            return Err(ProxyError::Backend);
        }
        // A reconnect through a lobby address can recover a menu ticket.
        if self.line == Line::Address && position.menu_host.is_some() {
            self.line = Line::Menu;
        } else if self.line == Line::Address && !position.room {
            // A late renewal must keep this player in lobby admission,
            // even when the original handshake named a game.
            self.line = Line::Admission;
        }
        self.proxy.waiters.lock().insert(
            key,
            Entry {
                position: Some(Ok(position)),
                ready: self.answered,
            },
        );
        self.retry = Some(Instant::now() + Duration::from_secs(1));
        Ok(())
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

    /// Only our outstanding token proves readiness. Other client probes
    /// need an echo without consuming the challenge.
    pub(super) fn echo_probe(
        &mut self,
        timestamp: u64,
        from_server: bool,
    ) -> Result<bool, ProxyError> {
        let token = timestamp as i64;
        if self.challenge == Some(token) {
            self.reply(token)?;
            return Ok(false);
        }
        Ok(!from_server)
    }

    pub(super) fn reply(&mut self, id: i64) -> Result<(), ProxyError> {
        if self.challenge.take() != Some(id) {
            return Err(WireError::Invalid("unexpected limbo keepalive").into());
        }
        self.answered = true;
        if let Some(key) = self.attachment()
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
            if let Some(host) = &position.menu_host {
                route.host.clone_from(host);
            }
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
        match client {
            Peer::Bedrock(client) => {
                client
                    .send(&atoll_wire::bedrock::world::keep_alive(token as u64)?)
                    .await?
            }
            _ => client.send(limbo::keep_alive(token)?).await?,
        }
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
        if self.cancelled() {
            return Ok(Pulse::Return(QueueEnd::Cancelled));
        }
        let Some(key) = self.attachment() else {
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
            Some(Ok(value)) if value.game_refused && self.menu() => {
                return Ok(Pulse::Return(QueueEnd::Refused));
            }
            Some(Ok(value)) => value,
            None => return Ok(Pulse::Wait),
            Some(Err(error)) if self.menu() && error != SeatError::Expired => {
                return Ok(Pulse::Return(QueueEnd::Expired));
            }
            Some(Err(_)) => return Ok(Pulse::Lost),
        };
        let release = position.may_try && Instant::now() >= self.next_attempt;
        if let Some(text) = message(
            &position,
            client.locale(locale).starts_with("de_"),
            !self.returning(),
        ) && self.last_message.as_ref() != Some(&text)
        {
            client.status(&text).await?;
            self.last_message = Some(text);
        }
        self.position = Some(position);
        Ok(if release { Pulse::Try } else { Pulse::Wait })
    }

    /// The authority no longer knows the ticket. Leave its entry behind and
    /// wait for the next one.
    pub(super) fn lost(&mut self) {
        if let Some((key, _)) = self.ticket.take() {
            self.proxy.waiters.lock().remove(&key);
        }
        self.position = None;
        self.last_message = None;
        self.retry = None;
    }

    pub(super) fn denied(&mut self) {
        self.retain = false;
    }

    pub(super) fn menu(&self) -> bool {
        matches!(self.line, Line::Menu | Line::Cancelled)
    }

    pub(super) fn returning(&self) -> bool {
        matches!(self.line, Line::Lobby(_))
    }

    pub(super) fn admission(&self) -> bool {
        self.returning() || self.line == Line::Admission
    }

    /// The player joined at a game's own address and waits for its round.
    pub(super) fn addressed(&self) -> bool {
        self.line == Line::Address && self.position.as_ref().is_some_and(|p| p.room)
    }

    pub(super) fn cancelled(&self) -> bool {
        matches!(self.line, Line::Cancelled | Line::CancelledAddress)
    }

    /// Once the change of packet tables starts we must finish the exchange,
    /// even if the player just asked to leave the queue.
    pub(super) fn cancel_during_move(&mut self) -> bool {
        if self.returning() {
            return false;
        }
        if !self.request_return() {
            self.line = Line::CancelledAddress;
            self.retain = false;
        }
        true
    }

    /// The client acknowledged the end of the old world's play stream.
    /// A limbo echo from that stream can no longer arrive.
    pub(super) fn reentered(&mut self) {
        self.challenge = None;
        self.answered = false;
        self.pulse = Instant::now() + HEARTBEAT;
    }

    /// Let the socket owner abandon any in-flight offer before it changes
    /// lines. Repeated commands must not cancel the return journey itself.
    pub(super) fn request_return(&mut self) -> bool {
        if matches!(self.line, Line::Address | Line::Admission) {
            return false;
        }
        if self.line == Line::Menu {
            self.line = Line::Cancelled;
            self.retain = false;
            self.retry = Some(Instant::now());
        }
        true
    }

    /// Reuse limbo and its outstanding keepalive. Only the line changes.
    pub(super) async fn leave_game(&mut self, reason: QueueEnd) -> Result<(), SeatError> {
        self.cancel().await?;
        self.lost();
        self.line = Line::Lobby(reason);
        self.retain = true;
        self.delay = Duration::from_secs(1);
        self.next_attempt = Instant::now();
        Ok(())
    }

    pub(super) fn enrollment(&self) -> Result<(), SwitchError> {
        match self.line {
            Line::Lobby(QueueEnd::Full) => Err(SwitchError::Full),
            Line::Lobby(_) => Err(SwitchError::Unavailable),
            _ => Ok(()),
        }
    }

    pub(super) async fn cancel(&mut self) -> Result<(), SeatError> {
        self.retain = false;
        if let Some(key) = self.attachment() {
            self.proxy
                .seats
                .request(
                    || Operation::Leave { key, retain: false },
                    move |a| a.leave_queue(key, false),
                )
                .await?;
            self.proxy.waiters.lock().remove(&key);
            self.ticket = None;
        }
        Ok(())
    }

    pub(super) fn confirmed(&mut self) {
        // The admission transaction already removed the ticket.
        if let Some((key, _)) = self.ticket.take() {
            self.proxy.waiters.lock().remove(&key);
            self.proxy.metrics.queue_releases.increment(1);
        }
    }
}

fn message(position: &Position, german: bool, cancellable: bool) -> Option<String> {
    use atoll_routing::matchmaking::Deferred;
    let hint = match (cancellable, german) {
        (false, _) => "",
        (true, false) => " Use /cancel to leave.",
        (true, true) => " Mit /cancel abbrechen.",
    };
    let title = match (position.deferred, position.remaining, german) {
        (Some(Deferred::Party), _, false) => "Waiting for your party.",
        (Some(Deferred::Party), _, true) => "Warte auf deine Gruppe.",
        (Some(Deferred::Team), _, false) => "Waiting for compatible teams.",
        (Some(Deferred::Team), _, true) => "Warte auf passende Teams.",
        (Some(Deferred::Rating), _, false) => "Waiting for a similar rating.",
        (Some(Deferred::Rating), _, true) => "Warte auf eine ähnliche Wertung.",
        (Some(Deferred::Latency), _, false) => "Waiting for a suitable connection.",
        (Some(Deferred::Latency), _, true) => "Warte auf eine passende Verbindung.",
        (Some(Deferred::Preparation), _, false) => "Game unavailable. Retrying.",
        (Some(Deferred::Preparation), _, true) => "Spiel nicht verfügbar. Neuer Versuch.",
        (_, Some(0), false) => return Some(format!("Getting your game ready.{hint}")),
        (_, Some(0), true) => return Some(format!("Dein Spiel wird vorbereitet.{hint}")),
        (_, Some(n), false) => return Some(format!("Your game starts in {n} s.{hint}")),
        (_, Some(n), true) => return Some(format!("Dein Spiel startet in {n} s.{hint}")),
        (Some(Deferred::Capacity), _, false) => "Waiting for a free game.",
        (Some(Deferred::Capacity), _, true) => "Warte auf ein freies Spiel.",
        (_, _, false) if position.room => "Waiting for players.",
        (_, _, true) if position.room => "Warte auf Spieler.",
        (_, _, false) => "Waiting for a lobby.",
        (_, _, true) => "Warte auf eine Lobby.",
    };
    // The room clock can start before the next shared ranking pass.
    let rank = position.rank?;
    Some(if german {
        format!("{title} Platz {rank}.{hint}")
    } else {
        format!("{title} Position {rank}.{hint}")
    })
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        update_count(self.proxy, |n| *n -= 1);
        if let Some((key, slot)) = self.ticket.take() {
            self.proxy.waiters.lock().remove(&key);
            self.proxy.seats.detach(key, self.retain, slot);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use atoll_control::{
        admission::Authority,
        queues::{QueuePolicy, RoomPolicy},
    };
    use atoll_routing::matchmaking::Deferred;
    use atoll_types::GroupId;

    use super::*;
    use crate::{MojangVerifier, Profile, ProxyConfig, StaticDirectory};

    fn room_position(rank: u32, remaining: Option<u64>, deferred: Option<Deferred>) -> Position {
        Position {
            menu_host: None,
            game_refused: false,
            deferred,
            offer: None,
            rank: Some(rank),
            group: Some(GroupId::generate()),
            room: true,
            remaining,
            may_try: false,
        }
    }

    #[test]
    fn room_messages_follow_the_game_clock_in_both_languages() {
        for (rank, remaining, deferred, english, german) in [
            (
                2,
                None,
                None,
                "Waiting for players. Position 2.",
                "Warte auf Spieler. Platz 2.",
            ),
            (
                1,
                Some(3),
                None,
                "Your game starts in 3 s.",
                "Dein Spiel startet in 3 s.",
            ),
            (
                1,
                None,
                Some(Deferred::Capacity),
                "Waiting for a free game. Position 1.",
                "Warte auf ein freies Spiel. Platz 1.",
            ),
            (
                2,
                Some(0),
                None,
                "Getting your game ready.",
                "Dein Spiel wird vorbereitet.",
            ),
        ] {
            for (locale, expected, hint) in [
                (false, english, " Use /cancel to leave."),
                (true, german, " Mit /cancel abbrechen."),
            ] {
                let mut position = room_position(rank, remaining, deferred);
                assert_eq!(message(&position, locale, false).as_deref(), Some(expected));
                assert_eq!(
                    message(&position, locale, true),
                    Some(format!("{expected}{hint}"))
                );
                position.rank = None;
                assert_eq!(
                    message(&position, locale, false).as_deref(),
                    remaining.map(|_| expected)
                );
            }
        }
    }

    #[test]
    fn specific_waiting_reasons_take_priority_over_the_room_clock() {
        for (reason, english, german) in [
            (
                Deferred::Party,
                "Waiting for your party.",
                "Warte auf deine Gruppe.",
            ),
            (
                Deferred::Team,
                "Waiting for compatible teams.",
                "Warte auf passende Teams.",
            ),
            (
                Deferred::Rating,
                "Waiting for a similar rating.",
                "Warte auf eine ähnliche Wertung.",
            ),
            (
                Deferred::Latency,
                "Waiting for a suitable connection.",
                "Warte auf eine passende Verbindung.",
            ),
            (
                Deferred::Preparation,
                "Game unavailable. Retrying.",
                "Spiel nicht verfügbar. Neuer Versuch.",
            ),
        ] {
            for remaining in [Some(3), Some(0)] {
                let position = room_position(2, remaining, Some(reason));
                assert_eq!(
                    message(&position, false, false),
                    Some(format!("{english} Position 2."))
                );
                assert_eq!(
                    message(&position, true, false),
                    Some(format!("{german} Platz 2."))
                );
            }
        }
    }

    #[tokio::test]
    async fn concurrent_waiters_publish_the_final_count() -> anyhow::Result<()> {
        let proxy = Proxy::new(
            ProxyConfig {
                online_mode: false,
                ..Default::default()
            },
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(StaticDirectory::new(Vec::new())?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?;
        let one = Waiting::new(&proxy, false);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..1024 {
                        drop(Waiting::new(&proxy, false));
                    }
                });
            }
        });
        let metric = || proxy.metrics().render_prometheus();
        assert!(metric().contains("atoll_proxy_limbo_players 1\n"));
        drop(one);
        assert!(metric().contains("atoll_proxy_limbo_players 0\n"));
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_enqueue_releases_a_late_ticket_without_grace() -> anyhow::Result<()> {
        let authority = Authority::standalone();
        let proxy = Proxy::new(
            ProxyConfig::default(),
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(StaticDirectory::new(Vec::new())?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?
        .with_authority(authority.clone());
        let profile = Profile::offline("Visitor");
        let session = proxy.switches().register(&profile)?;
        let entrance = Entrance::Address(String::new());
        let (reply, cancelled) = tokio::sync::oneshot::channel();
        drop(cancelled);
        let place = enqueue(&proxy, profile.id, session.member()?, &entrance).await?;
        assert_eq!(authority.inspect_queues()?.queued, 1);
        // The worker completed, but its caller has already left the relay.
        drop(reply.send(place));
        assert!(authority.inspect_queues()?.tickets.is_empty());

        let mut waiting = Waiting::new(&proxy, false);
        waiting.attach(enqueue(&proxy, profile.id, session.member()?, &entrance).await?)?;
        assert_eq!(authority.inspect_queues()?.queued, 1);
        waiting.cancel().await?;
        assert!(authority.inspect_queues()?.tickets.is_empty());
        Ok(())
    }

    async fn menu_proxy() -> anyhow::Result<(Authority, Proxy, GroupId, GroupId)> {
        let game = GroupId::generate();
        let lobby = GroupId::generate();
        let authority = Authority::standalone();
        authority.configure_queues(QueuePolicy {
            lobby: Some(lobby),
            rooms: vec![RoomPolicy {
                host: "game.example".into(),
                group: game,
                minimum: 1,
                shorten_at: 1,
                capacity: 1,
                countdown_seconds: 10,
                short_seconds: 10,
                matchmaking: None,
            }],
            ..Default::default()
        })?;
        let proxy = Proxy::new(
            ProxyConfig::default(),
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(StaticDirectory::new(Vec::new())?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?
        .with_authority(authority.clone());
        Ok((authority, proxy, game, lobby))
    }

    #[tokio::test]
    async fn a_late_menu_renewal_cannot_take_away_reconnect_grace() -> anyhow::Result<()> {
        let (authority, proxy, group, _) = menu_proxy().await?;
        let profile = Profile::offline("Visitor");
        let session = proxy.switches().register(&profile)?;
        let member = session.member()?;
        let mut waiting = Waiting::new(&proxy, true);
        waiting.attach(enqueue(&proxy, profile.id, member, &Entrance::Menu { group }).await?)?;
        let original = authority.inspect_queues()?.tickets.remove(0);
        let ticket = waiting.attachment().unwrap();
        let renew = Entrance::Resume { ticket };
        waiting.attach(enqueue(&proxy, profile.id, member, &renew).await?)?;
        assert_eq!(waiting.attachment(), Some(ticket));
        let late = enqueue(&proxy, profile.id, member, &renew).await?;
        drop(waiting);
        assert_eq!(authority.inspect_queues()?.retained, 1);
        drop(late);
        assert_eq!(authority.inspect_queues()?.retained, 1);
        assert!(authority.transferable_ticket(ticket, member)?);
        // The inverse ordering must not turn a detached ticket live.
        assert!(matches!(
            enqueue(&proxy, profile.id, member, &renew).await,
            Err(SeatError::Expired)
        ));
        assert_eq!(authority.inspect_queues()?.retained, 1);
        let next = Member {
            epoch: atoll_types::players::SessionEpoch::generate(),
            ..member
        };
        let restored = authority.enqueue_with_position(next, "hub.example", &[])?;
        assert_eq!(restored.1.menu_host.as_deref(), Some("game.example"));
        let current = authority.inspect_queues()?.tickets.remove(0);
        assert_eq!(
            (original.ticket, original.sequence),
            (current.ticket, current.sequence)
        );
        authority.leave_queue(restored.0, false)?;
        assert!(authority.inspect_queues()?.tickets.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_menu_selects_the_room_host_and_cancel_preserves_limbo_readiness()
    -> anyhow::Result<()> {
        let (authority, proxy, game, lobby) = menu_proxy().await?;
        let profile = Profile::offline("Visitor");
        let session = proxy.switches().register(&profile)?;
        let member = session.member()?;
        let clicked = enqueue(&proxy, profile.id, member, &Entrance::Menu { group: game }).await?;
        authority.leave_queue(clicked.0, true)?;
        let place = enqueue(
            &proxy,
            profile.id,
            member,
            &Entrance::Address("hub.example".into()),
        )
        .await?;
        let mut waiting = Waiting::new(&proxy, false);
        assert!(!waiting.request_return());
        waiting.position = Some(place.1.clone());
        waiting.attach(place)?;
        assert!(waiting.menu());
        let route = || proxy.route_request(profile.id, "hub.example", Purpose::Join);
        let mut game_route = route();
        assert_eq!(waiting.apply(&mut game_route), Check::QuickJoin);
        assert_eq!(game_route.host, "game.example");
        assert_eq!(game_route.group, Some(game.to_string()));
        // The outstanding keepalive is still owed by this client. Moving to
        // the lobby line must not issue a second challenge or forget the first.
        waiting.challenge = Some(42);
        assert!(waiting.request_return());
        assert!(waiting.request_return());
        assert!(waiting.cancelled());
        waiting.leave_game(QueueEnd::Cancelled).await?;
        assert!(waiting.request_return());
        assert!(!waiting.cancelled());
        assert!(authority.inspect_queues()?.tickets.is_empty());
        let lobby_place = enqueue(
            &proxy,
            profile.id,
            member,
            &Entrance::Address(String::new()),
        )
        .await?;
        let key = lobby_place.0;
        waiting.position = Some(lobby_place.1.clone());
        waiting.attach(lobby_place)?;
        assert!(waiting.echo_probe(43, false)?);
        assert!(!waiting.echo_probe(44, true)?);
        assert_eq!(waiting.challenge, Some(42));
        assert!(!waiting.echo_probe(42, true)?);
        assert!(proxy.waiters.lock()[&key].ready);
        assert_eq!(proxy.waiters.lock().len(), 1);
        let mut lobby_route = route();
        assert_eq!(waiting.apply(&mut lobby_route), Check::Fallback);
        assert_eq!(lobby_route.host, "hub.example");
        assert_eq!(lobby_route.group, Some(lobby.to_string()));
        waiting.cancel().await?;
        assert!(proxy.waiters.lock().is_empty());
        Ok(())
    }
}
