//! Only load the bounded rows participating in a command. Keep new values
//! separate until preview has succeeded, including secondary-index changes.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use atoll_store::{EventStream, ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::{
    ApiError, NetworkId, Timestamp,
    players::PlayerRef,
    social::{PartyId, Preferences, SocialEvent, SocialEventKind},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{conflict, internal, party::Party, sessions::Online};

type PlayerKey = (NetworkId, PlayerRef);
type PartyKey = (NetworkId, PartyId);
pub(super) const PEOPLE: Table<PlayerKey, Person> = Table::new("social.players", 1);
pub(super) const PARTIES: Table<PartyKey, Party> = Table::new("social.parties", 1);
pub(super) const DEADLINES: Table<PartyKey, Timestamp> = Table::new("social.deadlines", 1);
// No subject identifiers or payloads are retained in the network counter.
const HEAD: Table<NetworkId, u64> = Table::new("social.head", 1);

/// One redacted invalidation per committed change. Deduplicate by outbox sequence.
pub const TOPIC: &str = "social.changed";

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Person {
    pub preferences: Preferences,
    pub hidden: bool,
    pub online: Option<Online>,
    pub friends: BTreeSet<PlayerRef>,
    pub incoming: BTreeSet<PlayerRef>,
    pub outgoing: BTreeSet<PlayerRef>,
    pub blocked: BTreeSet<PlayerRef>,
    pub block_revision: u64,
    pub party: Option<PartyId>,
    pub invites: BTreeSet<PartyId>,
}

impl Person {
    pub(super) fn set_block(&mut self, peer: PlayerRef, blocked: bool) -> Result<bool, ApiError> {
        let changed = if blocked {
            self.blocked.insert(peer)
        } else {
            self.blocked.remove(&peer)
        };
        if changed {
            self.block_revision = self.block_revision.checked_add(1).ok_or_else(internal)?;
        }
        Ok(changed)
    }
}

pub(super) fn person(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<Person, ApiError> {
    Ok(tx
        .get(PEOPLE, &(network, player))?
        .map(|row| row.value)
        .unwrap_or_default())
}

pub(super) fn current(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: PartyId,
    now: Timestamp,
) -> Result<Option<Party>, ApiError> {
    let Some(row) = tx.get(PARTIES, &(network, id))? else {
        return Ok(None);
    };
    let mut party = row.value;
    party.expire(now)?;
    Ok((!party.members().is_empty()).then_some(party))
}

struct Pending<T> {
    version: u64,
    before: T,
    after: T,
}

impl<T: Clone> Pending<T> {
    fn new(version: u64, before: T) -> Self {
        Self {
            version,
            after: before.clone(),
            before,
        }
    }
}

pub(super) struct Draft {
    network: NetworkId,
    people: BTreeMap<PlayerRef, Pending<Person>>,
    parties: BTreeMap<PartyId, Pending<Option<Party>>>,
    erased: Option<PlayerRef>,
}

impl Draft {
    pub(super) fn new(network: NetworkId) -> Self {
        Self {
            network,
            people: BTreeMap::new(),
            parties: BTreeMap::new(),
            erased: None,
        }
    }

    pub(super) fn player(
        &mut self,
        tx: &impl ReadTransaction,
        id: PlayerRef,
    ) -> Result<&mut Person, ApiError> {
        let row = match self.people.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let (version, value) = tx
                    .get(PEOPLE, &(self.network, id))?
                    .map(|r| (r.version, r.value))
                    .unwrap_or_default();
                entry.insert(Pending::new(version, value))
            }
        };
        Ok(&mut row.after)
    }

    pub(super) fn create(
        &mut self,
        tx: &impl ReadTransaction,
        leader: PlayerRef,
    ) -> Result<(), ApiError> {
        let id = PartyId::generate();
        self.parties.insert(
            id,
            Pending {
                version: 0,
                before: None,
                after: Some(Party::new(id, leader)),
            },
        );
        self.player(tx, leader)?.party = Some(id);
        Ok(())
    }

    pub(super) fn forget(&mut self, player: PlayerRef) {
        self.erased = Some(player);
    }

    // Every party edit goes through the same reverse-index maintenance.
    // Membership and incoming offers are mutually exclusive within one party.
    pub(super) fn edit(
        &mut self,
        tx: &impl ReadTransaction,
        id: PartyId,
        change: impl FnOnce(&mut Party) -> Result<(), ApiError>,
    ) -> Result<(), ApiError> {
        let row = match self.parties.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let row = tx.get(PARTIES, &(self.network, id))?.ok_or_else(conflict)?;
                entry.insert(Pending::new(row.version, Some(row.value)))
            }
        };
        let party = row.after.as_mut().ok_or_else(conflict)?;
        let before = party.clone();
        change(party)?;
        let after = party.clone();
        if after.members().is_empty() {
            row.after = None;
        }
        for &member in before.members() {
            if !after.members().contains(&member) {
                self.player(tx, member)?.party = None;
            }
        }
        for &member in after.members() {
            if !before.members().contains(&member)
                && self.player(tx, member)?.party.replace(id).is_some()
            {
                return Err(conflict());
            }
        }
        for offer in before.invites() {
            if !after.invites().contains(offer) {
                self.player(tx, offer.recipient)?.invites.remove(&id);
            }
        }
        for offer in after.invites() {
            if !before.invites().contains(offer) {
                self.player(tx, offer.recipient)?.invites.insert(id);
            }
        }
        Ok(())
    }

    pub(super) fn expire(
        &mut self,
        tx: &impl ReadTransaction,
        id: PartyId,
        now: Timestamp,
    ) -> Result<(), ApiError> {
        self.edit(tx, id, |p| p.expire(now).map(|_| ()))
    }

    // Generated IDs, absolute deadlines and unrelated network activity must
    // never make a plan nondeterministic. The registry also binds the input.
    pub(super) fn observed(&self) -> Value {
        let people: Vec<_> = self
            .people
            .iter()
            .map(|(key, row)| (key, row.version))
            .collect();
        let parties: Vec<_> = self
            .parties
            .iter()
            .filter(|(_, row)| row.version != 0)
            .map(|(key, row)| (key, row.version))
            .collect();
        json!([people, parties])
    }

    pub(super) fn save(
        self,
        tx: &mut impl WriteTransaction,
        kind: SocialEventKind,
    ) -> Result<u64, ApiError> {
        let network = self.network;
        let mut changed = false;
        for (id, row) in self.people {
            if self.erased == Some(id) {
                changed |= tx.delete(PEOPLE, &(network, id), Some(row.version))?;
            } else if row.before != row.after {
                tx.put(PEOPLE, &(network, id), &row.after, Some(row.version))?;
                changed = true;
            }
        }
        for (id, row) in self.parties {
            if row.before == row.after {
                continue;
            }
            changed = true;
            let key = (network, id);
            let deadline = row.after.as_ref().and_then(Party::next_deadline);
            if let Some(party) = row.after {
                tx.put(PARTIES, &key, &party, Some(row.version))?;
            } else {
                tx.delete(PARTIES, &key, Some(row.version))?;
            }
            if let Some(at) = deadline {
                tx.put(DEADLINES, &key, &at, None)?;
            } else {
                tx.delete(DEADLINES, &key, None)?;
            }
        }
        let head = tx.get(HEAD, &network)?.map_or(0, |row| row.value);
        if !changed {
            return Ok(head);
        }
        let revision = head.checked_add(1).ok_or_else(internal)?;
        tx.put(HEAD, &network, &revision, None)?;
        tx.append(
            TOPIC,
            SocialEvent {
                network,
                revision,
                kind,
            },
        )?;
        Ok(revision)
    }
}

/// Monotonic invalidation token for a network's social projections.
/// No audience, grant or ownership decision can be derived from this value.
pub fn revision(tx: &impl ReadTransaction, network: NetworkId) -> Result<u64, ApiError> {
    Ok(tx.get(HEAD, &network)?.map_or(0, |row| row.value))
}

/// Subscribe after the cursor read with the initial snapshot. Bind the network
/// to the authorized edge before calling. The cursor is the global outbox
/// sequence, not the per-network revision. Recheck visibility on every refresh.
pub fn subscribe(store: &Store, network: NetworkId, after: u64) -> impl EventStream {
    struct Filter<S>(S, NetworkId);
    impl<S: EventStream> EventStream for Filter<S> {
        async fn recv(&mut self) -> atoll_store::Result<Option<atoll_store::Event>> {
            while let Some(event) = self.0.recv().await? {
                if event.topic == TOPIC
                    && serde_json::from_value::<SocialEvent>(event.payload.clone())?.network
                        == self.1
                {
                    return Ok(Some(event));
                }
            }
            Ok(None)
        }
    }
    Filter(store.subscribe_from(after), network)
}

pub(super) fn due(tx: &impl ReadTransaction, now: Timestamp) -> Result<Vec<PartyKey>, ApiError> {
    let mut due = Vec::new();
    tx.visit(DEADLINES, |key, row| {
        if row.value <= now {
            due.push(key);
        }
        Ok(())
    })?;
    Ok(due)
}

pub(super) fn expire_due(
    tx: &mut impl WriteTransaction,
    key: PartyKey,
    now: Timestamp,
) -> Result<(), ApiError> {
    if tx.get(DEADLINES, &key)?.is_some_and(|r| r.value <= now) {
        let mut draft = Draft::new(key.0);
        draft.expire(tx, key.1, now)?;
        draft.save(tx, SocialEventKind::Expiry)?;
    }
    Ok(())
}

/// Maintenance timer for invitations and disconnected members. Deadlines are
/// durable and checked on access too. A racing reconnect is rechecked under
/// the write lock, one party per transaction.
pub fn maintain(store: &Store, now: Timestamp) -> Result<(), ApiError> {
    for key in store.read(|tx| Ok(due(tx, now)?))? {
        store.write(|tx| Ok(expire_due(tx, key, now)?))?;
    }
    Ok(())
}
