//! Cross-proxy chat. The sender's listener approves a message once, then
//! hands it to a bounded local queue. One task posts the queue in order to
//! the shared session authority. Another polls this listener's mailbox there
//! and delivers each envelope to local players. See `docs/architecture/chat.md`.

use std::{
    collections::{BTreeSet, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use atoll_types::{
    PlayerId,
    chat::{MessageId, Outcome, Relayed, Route},
    players::{PlayerRef, SessionEpoch},
};
use tokio::sync::mpsc;

use super::{Access, GLOBAL, Hub, RECORDS, STAFF, View, label, render};
use crate::{
    Proxy,
    sanctions::{Envelope, Outgoing},
};

/// Approved messages waiting for the relay task.
const QUEUE: usize = 256;
/// Relayed message IDs remembered to deliver a duplicate once.
const SEEN: usize = 1024;
/// Messages posted in one request, see the authority's batch limit.
const BATCH: usize = 32;

/// Relay state guarded by the hub lock.
pub(super) struct Links {
    /// Other configured proxies, as last reported by the authority.
    peers: usize,
    seen: VecDeque<MessageId>,
    known: BTreeSet<MessageId>,
}

/// Sending half of the relay queue, plus the receiver for the relay task.
pub(super) struct Outbound {
    queue: mpsc::Sender<Outgoing>,
    pending: Mutex<Option<mpsc::Receiver<Outgoing>>>,
}

impl Links {
    pub(super) fn peers(&self) -> usize {
        self.peers
    }
}

impl Outbound {
    pub(super) fn new() -> (Self, Links) {
        let (queue, receiver) = mpsc::channel(QUEUE);
        (
            Self {
                queue,
                pending: Mutex::new(Some(receiver)),
            },
            Links {
                peers: 0,
                seen: VecDeque::new(),
                known: BTreeSet::new(),
            },
        )
    }

    /// Offer one approved message. `None` means no other proxy can hold a
    /// recipient. `Some(false)` means the relay could not take it.
    pub(super) fn offer(
        &self,
        links: &Links,
        proof: Option<(PlayerId, SessionEpoch)>,
        remote: Option<PlayerRef>,
        name: &str,
        emote: bool,
        approved: &Relayed,
    ) -> Option<bool> {
        if links.peers == 0 {
            return None;
        }
        let relayable = match &approved.route {
            Route::Public | Route::Party(_) => true,
            Route::Custom(name) => name == GLOBAL || name == STAFF,
            Route::Direct(target) => remote == Some(*target),
            Route::Reply | Route::Clan(_) => false,
        };
        if !relayable {
            return None;
        }
        let Some((player, epoch)) = proof else {
            return Some(false);
        };
        let mut message = approved.clone();
        message.name = name.to_owned();
        Some(
            self.queue
                .try_send(Outgoing {
                    player,
                    epoch,
                    message,
                    emote,
                })
                .is_ok(),
        )
    }
}

impl Hub {
    // The authority refused or could not queue a message for every proxy.
    fn unavailable(&self, id: MessageId) {
        if let Ok(mut state) = self.state.lock()
            && let Some(record) = state.records.iter_mut().rev().find(|r| r.id == id)
            && !record.outcomes.contains(&Outcome::RelayUnavailable)
        {
            record.outcomes.push(Outcome::RelayUnavailable);
        }
    }

    fn peers(&self, peers: usize) {
        if let Ok(mut state) = self.state.lock() {
            state.relay.peers = peers;
        }
    }

    /// Deliver one envelope to this listener's players. The authority
    /// already limited `allowed` to players of this listener that the social
    /// rules permit. Local membership, staff and client settings apply here.
    pub(super) fn receive(&self, envelope: Envelope) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        let state = &mut *guard;
        let message = envelope.message;
        // Restrictions ran at the origin. A brief local policy refresh must
        // not lose an approved message, so delivery does not wait for it.
        if !state.relay.known.insert(message.id) {
            return;
        }
        state.relay.seen.push_back(message.id);
        if state.relay.seen.len() > SEEN
            && let Some(old) = state.relay.seen.pop_front()
        {
            state.relay.known.remove(&old);
        }
        let mut access = Access {
            party: envelope.party,
            allowed: envelope.allowed,
        };
        access.allowed.insert(message.sender);
        let mut view = View {
            members: &state.members,
            server: None,
            access: &access,
            candidates: vec![],
            remote: None,
            relayed: true,
        };
        view.candidates = state
            .members
            .keys()
            .copied()
            .filter(|player| access.allowed.contains(player))
            .filter(|player| view.eligible(*player, &message.route))
            .collect();
        let prefix = label(&message.route);
        let name = &message.name;
        let emote = envelope.emote;
        let members = &state.members;
        let dispatch =
            state
                .pipeline
                .receive(&message, &view, atoll_types::Timestamp::now(), |delivery| {
                    let text = render(prefix, name, emote, &delivery.display.text);
                    members.get(&delivery.recipient).is_some_and(|member| {
                        atoll_wire::chat::deliver(&text)
                            .is_ok_and(|packet| member.outbox.try_send(packet).is_ok())
                    })
                });
        if let Route::Direct(target) = message.route
            && dispatch.record.delivered > 0
            && let Some(member) = state.members.get_mut(&target)
        {
            member.reply = Some(message.sender);
        }
        if state.records.len() == RECORDS {
            state.records.pop_front();
        }
        state.records.push_back(dispatch.record);
    }
}

impl Proxy {
    /// Post approved messages and deliver relayed ones until cancelled.
    pub(crate) async fn watch_relay(&self) {
        let (Some(hub), Some(edge)) = (&self.chat, &self.sanctions) else {
            return std::future::pending().await;
        };
        let Some(mut queue) = hub.outbound.pending.lock().ok().and_then(|mut q| q.take()) else {
            return std::future::pending().await;
        };
        let hub: Arc<Hub> = hub.clone();
        let send = async {
            let mut batch = Vec::with_capacity(BATCH);
            loop {
                if queue.recv_many(&mut batch, BATCH).await == 0 {
                    return std::future::pending().await;
                }
                let ids: Vec<_> = batch.iter().map(|out| out.message.id).collect();
                let receipt = edge.relay(std::mem::take(&mut batch)).await;
                for (index, id) in ids.into_iter().enumerate() {
                    let result = receipt
                        .as_ref()
                        .and_then(|r| r.get(index).copied().flatten());
                    if result.is_none_or(|(_, dropped)| dropped > 0) {
                        hub.unavailable(id);
                    }
                }
            }
        };
        let receive = async {
            let mut cursor = None;
            loop {
                match edge.relay_inbox(cursor).await {
                    Some(page) => {
                        hub.peers(page.peers);
                        for (_, envelope) in page.envelopes {
                            hub.receive(envelope);
                        }
                        cursor = Some(page.cursor);
                    }
                    None => tokio::time::sleep(Duration::from_millis(250)).await,
                }
            }
        };
        tokio::join!(send, receive);
    }
}
