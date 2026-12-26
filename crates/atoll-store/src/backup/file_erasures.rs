//! Shared selectors for local saves and game results. The login gate, result
//! submitter, offline cleanup and backup filter must agree on every match.

use std::collections::BTreeSet;

use atoll_types::{NetworkId, PlayerId, Timestamp};
use serde::{Deserialize, Serialize};

use super::{Erasure, ErasureKey, FILE_ERASURES};
use crate::{Error, ReadTransaction, Result, Store};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selector {
    version: u8,
    network: NetworkId,
    player: String,
    winners: Vec<String>,
    key_check: String,
}

fn player_digest(key: &ErasureKey, network: NetworkId, player: PlayerId) -> String {
    key.digest("player", &format!("{network}/{player}"))
}

fn winner_digest(key: &ErasureKey, network: NetworkId, name: &str) -> String {
    key.digest(
        "winner",
        &format!("{network}/{}", name.to_ascii_lowercase()),
    )
}

impl Selector {
    fn check(&self, key: &ErasureKey) -> Result<String> {
        let material =
            serde_json::to_string(&(self.version, self.network, &self.player, &self.winners))?;
        Ok(key.digest("file-selector", &material))
    }
}

impl Erasure {
    /// Minimize a live node's pending work to authenticated game and winner
    /// selectors. No link, account, profile, name or evidence is retained.
    pub fn local_files(
        key: &ErasureKey,
        network: NetworkId,
        player: PlayerId,
        names: &[String],
        erased_at: Timestamp,
        expire_at: Timestamp,
    ) -> Result<Self> {
        let mut selector = Selector {
            version: 1,
            network,
            player: player_digest(key, network, player),
            winners: names
                .iter()
                .map(|name| winner_digest(key, network, name))
                .collect(),
            key_check: String::new(),
        };
        // The current profile also appears in retained name history. Keep
        // only distinct matches, including across changes of letter case.
        selector.winners.sort_unstable();
        selector.winners.dedup();
        selector.key_check = selector.check(key)?;
        Ok(Self {
            erased_at,
            expire_at,
            repository: None,
            generations: None,
            replay: Some(serde_json::to_value(selector)?),
        })
    }
}

/// Verified matches for all erasures still awaiting local file cleanup.
#[derive(Default)]
pub struct FileErasures {
    key: Option<ErasureKey>,
    networks: BTreeSet<NetworkId>,
    players: BTreeSet<String>,
    winners: BTreeSet<String>,
}

impl FileErasures {
    /// Validate every selector before changing any files. A syntactically
    /// valid replacement key must never match nobody and retire the queue.
    pub fn verify<'a>(
        key: &ErasureKey,
        active: impl IntoIterator<Item = &'a Erasure>,
    ) -> Result<Self> {
        let mut verified = Self::default();
        for decision in active {
            let invalid = || Error::Corrupt("invalid local file erasure");
            let replay = decision.replay.as_ref().ok_or_else(invalid)?;
            let item = Selector::deserialize(replay).map_err(|_| invalid())?;
            if item.version != 1 || item.check(key)? != item.key_check {
                return Err(invalid());
            }
            verified.networks.insert(item.network);
            verified.players.insert(item.player);
            verified.winners.extend(item.winners);
        }
        if !verified.is_empty() {
            verified.key = Some(key.clone());
        }
        Ok(verified)
    }

    /// Whether there is any outstanding work.
    pub fn is_empty(&self) -> bool {
        self.players.is_empty()
    }

    /// Whether a local node belongs to a network with pending cleanup.
    pub fn includes(&self, network: NetworkId) -> bool {
        self.networks.contains(&network)
    }

    /// Match a game identity within its original network only.
    pub fn player(&self, network: NetworkId, player: PlayerId) -> bool {
        self.key
            .as_ref()
            .is_some_and(|key| self.players.contains(&player_digest(key, network, player)))
    }

    /// Match the winner field of a result which can contain only a name.
    pub fn winner(&self, network: NetworkId, name: &str) -> bool {
        self.key
            .as_ref()
            .is_some_and(|key| self.winners.contains(&winner_digest(key, network, name)))
    }
}

impl Store {
    /// Match pending cleanup in the same transaction that will admit a
    /// player or accept a result. An empty queue needs no key or file access.
    pub fn pending_file_erasures(&self, tx: &impl ReadTransaction) -> Result<FileErasures> {
        let pending = tx.scan(FILE_ERASURES)?;
        if pending.is_empty() {
            return Ok(FileErasures::default());
        }
        FileErasures::verify(
            &self.erasure_key()?,
            pending.iter().map(|(_, row)| &row.value),
        )
    }
}
