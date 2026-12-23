//! Cross-proxy chat relay on the shared session authority. The sender's
//! proxy posts an approved message for a session it owns. The authority
//! selects, per other proxy, the players that proxy owns and that the social
//! rules allow, and queues one envelope in that proxy's bounded mailbox.
//! Each proxy polls only its own mailbox. Nothing here blocks on a proxy.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use atoll_ops::Principal;
use atoll_types::players::SessionEpoch;
use atoll_types::{
    InstanceId, PlayerId,
    chat::{Relayed, Route},
    players::PlayerRef,
    social::{AudienceAction, PartyId},
};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use super::UNAVAILABLE;

/// Envelopes kept per receiving proxy until it acknowledges them.
pub(crate) const MAILBOX: usize = 1024;
/// Envelopes returned by one poll.
pub(crate) const PAGE: usize = 64;
/// Messages accepted by one relay request.
pub(crate) const BATCH: usize = 32;
/// Largest relayed body and display name, in bytes.
pub(crate) const MAX_TEXT: usize = 4096;
const MAX_NAME: usize = 64;
/// Candidates evaluated per message across all receiving proxies.
pub(crate) const FAN_OUT: usize = 4096;

/// One relayed message as delivered to a receiving proxy.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Envelope {
    pub message: Relayed,
    /// Players of the receiving proxy that the social rules allow.
    pub allowed: BTreeSet<PlayerRef>,
    /// The sender's party for a party route.
    pub party: Option<PartyId>,
    /// A `/me` emote, shown as `* name body`.
    #[serde(default)]
    pub emote: bool,
}

/// One message posted by the sender's proxy.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Outgoing {
    pub player: PlayerId,
    pub epoch: SessionEpoch,
    pub message: Relayed,
    /// A `/me` emote, shown as `* name body`.
    #[serde(default)]
    pub emote: bool,
}

/// Per message: proxies that received an envelope and proxies whose
/// mailbox was full. `None` means the authority refused the message.
pub(crate) type Receipt = Vec<Option<(usize, usize)>>;

/// Poll answer. `peers` is the number of other configured proxies.
#[derive(Serialize, Deserialize)]
pub(crate) struct Page {
    pub cursor: u64,
    pub peers: usize,
    pub envelopes: Vec<(u64, Envelope)>,
}

#[derive(Default)]
struct Mailbox {
    entries: VecDeque<(u64, Envelope)>,
}

#[derive(Default)]
pub(crate) struct Relay {
    sequence: u64,
    mailboxes: BTreeMap<InstanceId, Mailbox>,
    /// Chat identity of each attached player, for routing and name lookup.
    directory: BTreeMap<PlayerId, (PlayerRef, String)>,
}

/// What the social authority must evaluate for a route.
pub(crate) fn action(route: &Route) -> Option<AudienceAction> {
    match route {
        Route::Public | Route::Custom(_) => Some(AudienceAction::Lookup),
        Route::Party(_) => Some(AudienceAction::PartyMessage),
        Route::Direct(_) => Some(AudienceAction::DirectMessage),
        Route::Reply | Route::Clan(_) => None,
    }
}

/// Reject oversized or malformed messages before any fan-out work.
pub(crate) fn valid(message: &Relayed) -> bool {
    message.display.text.len() <= MAX_TEXT
        && !message.name.is_empty()
        && message.name.len() <= MAX_NAME
        && action(&message.route).is_some()
}

impl Relay {
    pub(crate) fn attached(&mut self, player: PlayerId, reference: PlayerRef, name: &str) {
        self.directory.insert(player, (reference, name.to_owned()));
    }

    pub(crate) fn detached(&mut self, player: PlayerId) {
        self.directory.remove(&player);
    }

    pub(crate) fn identity(&self, player: PlayerId) -> Option<&(PlayerRef, String)> {
        self.directory.get(&player)
    }

    pub(crate) fn named(&self, name: &str) -> Option<(PlayerId, PlayerRef)> {
        self.directory
            .iter()
            .find(|(_, (_, known))| known.eq_ignore_ascii_case(name))
            .map(|(player, (reference, _))| (*player, *reference))
    }

    /// Queue one envelope. A full mailbox drops this envelope, never an
    /// older one, so a receiver that catches up sees no gap it cannot detect.
    pub(crate) fn push(&mut self, proxy: InstanceId, envelope: Envelope) -> bool {
        let mailbox = self.mailboxes.entry(proxy).or_default();
        if mailbox.entries.len() >= MAILBOX {
            return false;
        }
        self.sequence += 1;
        mailbox.entries.push_back((self.sequence, envelope));
        true
    }

    /// Acknowledge everything up to `after` and return the next page. A
    /// fresh listener (`after` is none) starts at the head: envelopes queued
    /// for a previous process belong to sessions that no longer exist.
    pub(crate) fn poll(&mut self, proxy: InstanceId, after: Option<u64>, peers: usize) -> Page {
        let mailbox = self.mailboxes.entry(proxy).or_default();
        match after {
            None => mailbox.entries.clear(),
            Some(after) => {
                while mailbox
                    .entries
                    .front()
                    .is_some_and(|(seq, _)| *seq <= after)
                {
                    mailbox.entries.pop_front();
                }
            }
        }
        let envelopes: Vec<_> = mailbox.entries.iter().take(PAGE).cloned().collect();
        let cursor = envelopes
            .last()
            .map_or_else(|| after.unwrap_or(self.sequence), |(seq, _)| *seq);
        Page {
            cursor,
            peers,
            envelopes,
        }
    }

    /// Drop what erased players wrote or would receive. A mailbox of a proxy
    /// that is away keeps its messages until the proxy returns.
    pub(crate) fn forget(&mut self, erased: &BTreeSet<PlayerRef>) {
        if erased.is_empty() {
            return;
        }
        for mailbox in self.mailboxes.values_mut() {
            mailbox.entries.retain_mut(|(_, envelope)| {
                envelope.allowed.retain(|player| !erased.contains(player));
                !erased.contains(&envelope.message.sender)
                    && !matches!(envelope.message.route, Route::Direct(to) if erased.contains(&to))
            });
        }
    }

    pub(crate) fn pending(&self, proxy: InstanceId, after: Option<u64>) -> bool {
        after.is_none()
            || self
                .mailboxes
                .get(&proxy)
                .is_some_and(|m| m.entries.back().is_some_and(|(seq, _)| Some(*seq) > after))
    }
}

impl super::Host {
    fn peers(&self, proxy: InstanceId) -> usize {
        self.proxies.values().filter(|id| **id != proxy).count()
    }

    pub(super) fn attached(&self, player: PlayerId, reference: PlayerRef, name: &str) {
        if let Ok(mut relay) = self.relay.lock() {
            relay.attached(player, reference, name);
        }
    }

    pub(super) fn detached(&self, player: PlayerId) {
        if let Ok(mut relay) = self.relay.lock() {
            relay.detached(player);
        }
    }

    pub(super) async fn wait_for_relay(&self, proxy: InstanceId, after: u64) {
        let wake = self.relay_wake.notified();
        tokio::pin!(wake);
        wake.as_mut().enable();
        let pending = self
            .relay
            .lock()
            .is_ok_and(|relay| relay.pending(proxy, Some(after)));
        if !pending {
            // The proxy's HTTP client gives up after three seconds.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), wake).await;
        }
    }

    pub(super) fn chat_inbox(
        &self,
        proxy: InstanceId,
        after: Option<u64>,
    ) -> Result<Page, StatusCode> {
        let peers = self.peers(proxy);
        Ok(self
            .relay
            .lock()
            .map_err(|_| UNAVAILABLE)?
            .poll(proxy, after, peers))
    }

    /// Resolve a visible player on any proxy by name, for direct messages
    /// and reports. A hidden or unknown name gives the same empty answer.
    pub(super) fn chat_lookup(
        &self,
        principal: &Principal,
        proxy: InstanceId,
        player: PlayerId,
        epoch: SessionEpoch,
        name: &str,
    ) -> Result<Option<PlayerRef>, StatusCode> {
        let session = self.session(principal, proxy, player, epoch)?;
        let me = self.reference(&session)?;
        let found = {
            let sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
            let relay = self.relay.lock().map_err(|_| UNAVAILABLE)?;
            relay
                .named(name)
                .filter(|(id, _)| sessions.contains_key(id))
                .map(|(_, reference)| reference)
        };
        let Some(other) = found.filter(|other| *other != me) else {
            return Ok(None);
        };
        let access = self.chat_audience(me, AudienceAction::Lookup, BTreeSet::from([other]))?;
        Ok(access.allowed.contains(&other).then_some(other))
    }

    pub(super) fn relay_chat(
        &self,
        principal: &Principal,
        proxy: InstanceId,
        messages: Vec<Outgoing>,
    ) -> Result<Receipt, StatusCode> {
        if messages.len() > BATCH {
            return Err(StatusCode::BAD_REQUEST);
        }
        let receipt = messages
            .into_iter()
            .map(|out| self.relay_one(principal, proxy, out).ok())
            .collect();
        self.relay_wake.notify_waiters();
        Ok(receipt)
    }

    fn relay_one(
        &self,
        principal: &Principal,
        proxy: InstanceId,
        out: Outgoing,
    ) -> Result<(usize, usize), StatusCode> {
        if !valid(&out.message) {
            return Err(StatusCode::BAD_REQUEST);
        }
        // Only the owner of the sender's current session may relay for it.
        let session = self.session(principal, proxy, out.player, out.epoch)?;
        let me = self.reference(&session)?;
        if me != out.message.sender {
            return Err(StatusCode::FORBIDDEN);
        }
        let action = action(&out.message.route).ok_or(StatusCode::BAD_REQUEST)?;
        let backend = session.session().destination.backend;
        let mut targets: BTreeMap<InstanceId, BTreeSet<PlayerRef>> = BTreeMap::new();
        {
            let sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
            let relay = self.relay.lock().map_err(|_| UNAVAILABLE)?;
            let mut budget = FAN_OUT;
            for (id, other) in sessions.iter() {
                let destination = &other.session().destination;
                let Some((reference, _)) = relay.identity(*id) else {
                    continue;
                };
                if destination.proxy == proxy
                    || *reference == me
                    || match &out.message.route {
                        Route::Public => destination.backend != backend,
                        Route::Direct(target) => reference != target,
                        _ => false,
                    }
                {
                    continue;
                }
                if budget == 0 {
                    break;
                }
                budget -= 1;
                targets
                    .entry(destination.proxy)
                    .or_default()
                    .insert(*reference);
            }
        }
        let (mut accepted, mut dropped) = (0, 0);
        for (target, candidates) in targets {
            let access = self.chat_audience(me, action, candidates)?;
            if let Route::Party(group) = &out.message.route
                && access.party.map(|p| p.into_ulid()) != Some(group.into_ulid())
            {
                continue;
            }
            let mut allowed = access.allowed;
            allowed.remove(&me);
            if allowed.is_empty() {
                continue;
            }
            let envelope = Envelope {
                message: out.message.clone(),
                allowed,
                party: access.party,
                emote: out.emote,
            };
            if self
                .relay
                .lock()
                .map_err(|_| UNAVAILABLE)?
                .push(target, envelope)
            {
                accepted += 1;
            } else {
                dropped += 1;
            }
        }
        Ok((accepted, dropped))
    }
}

#[cfg(test)]
mod tests {
    use atoll_types::chat::{MessageId, Presentation, Representation};

    use super::*;

    fn envelope() -> Envelope {
        Envelope {
            message: Relayed {
                id: MessageId::generate(),
                sender: PlayerRef::generate(),
                name: "Sender".into(),
                route: Route::Public,
                display: Representation {
                    text: "hello".into(),
                    presentation: Presentation::Unsigned,
                },
            },
            allowed: BTreeSet::new(),
            party: None,
            emote: false,
        }
    }

    #[test]
    fn an_erased_player_leaves_the_mailbox_of_an_absent_proxy() {
        let mut relay = Relay::default();
        let proxy = InstanceId::generate();
        let start = relay.poll(proxy, None, 1).cursor;
        let erased = PlayerRef::generate();
        let mut theirs = envelope();
        theirs.message.sender = erased;
        let mut to_them = envelope();
        to_them.message.route = Route::Direct(erased);
        let mut kept = envelope();
        kept.allowed = BTreeSet::from([erased, PlayerRef::generate()]);
        let id = kept.message.id;
        for envelope in [theirs, to_them, kept] {
            assert!(relay.push(proxy, envelope));
        }
        relay.forget(&BTreeSet::from([erased]));
        let page = relay.poll(proxy, Some(start), 1);
        assert_eq!(page.envelopes.len(), 1);
        assert_eq!(page.envelopes[0].1.message.id, id);
        assert_eq!(page.envelopes[0].1.allowed.len(), 1);
    }

    #[test]
    fn a_silent_proxy_fills_only_its_own_mailbox_and_resumes_without_duplicates() {
        let mut relay = Relay::default();
        let (live, silent) = (InstanceId::generate(), InstanceId::generate());
        let start = relay.poll(live, None, 1).cursor;
        let resume = relay.poll(silent, None, 1).cursor;
        for _ in 0..MAILBOX {
            assert!(relay.push(silent, envelope()));
        }
        // The silent proxy's mailbox is full. Its new envelopes are dropped
        // and reported, while the live proxy keeps receiving at once.
        assert!(!relay.push(silent, envelope()));
        let first = envelope();
        let id = first.message.id;
        assert!(relay.push(live, first));
        let page = relay.poll(live, Some(start), 1);
        assert_eq!(page.envelopes.len(), 1);
        assert_eq!(page.envelopes[0].1.message.id, id);
        // Repeating the same cursor (a lost answer) returns the same page.
        // Acknowledging it returns nothing new.
        assert_eq!(relay.poll(live, Some(start), 1).envelopes.len(), 1);
        assert!(relay.poll(live, Some(page.cursor), 1).envelopes.is_empty());

        // The silent proxy comes back and drains its backlog once, in order.
        let mut cursor = Some(resume);
        let mut seen = BTreeSet::new();
        let mut last = 0;
        loop {
            let page = relay.poll(silent, cursor, 1);
            if page.envelopes.is_empty() {
                break;
            }
            for (seq, envelope) in &page.envelopes {
                assert!(*seq > last);
                last = *seq;
                assert!(seen.insert(envelope.message.id));
            }
            cursor = Some(page.cursor);
        }
        assert_eq!(seen.len(), MAILBOX);
        assert!(relay.push(silent, envelope()));
        // A replacement process starts at the head and gets no old envelope.
        let fresh = relay.poll(silent, None, 1);
        assert!(fresh.envelopes.is_empty());
        assert!(!relay.pending(silent, Some(fresh.cursor)));
    }
}
