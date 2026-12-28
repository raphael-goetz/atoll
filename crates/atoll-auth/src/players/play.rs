//! The open games that a player can enter with `/play` on the proxy. The
//! games come from `game.launch`, and whether one is open from its room.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use atoll_control::OpenRooms;
use atoll_kraken::{
    Kraken,
    builtin::{NETWORK_SETTINGS, NetworkSettings},
};
use atoll_store::{Storage, Store};
use atoll_types::{ApiError, GroupId, NetworkId, ReleaseId, Timestamp, players::PlayerRef};
use serde::{Deserialize, Serialize};

use super::{PlayerSession, menus::released_entry, missing};
use crate::Authenticator;

/// Releases whose routes are remembered.
const RELEASES: usize = 128;

/// A game that is open to one player.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OpenGame {
    /// Short name that nobody else in the network has.
    pub key: String,
    /// Display name as somebody typed it. Clean it before players see it.
    pub name: String,
    /// Group whose waiting room the player enters.
    pub group: GroupId,
    /// Name that players can also join at.
    pub host: String,
    /// Smallest round of a room that puts rounds together.
    pub round: Option<u32>,
    /// Players on the servers of the game at the moment.
    pub playing: u32,
}

/// The games of the environment around one player.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct OpenGames {
    /// Open to this player, the fullest first.
    pub games: Vec<OpenGame>,
    /// Keys and names of open games that a decision of staff keeps from this
    /// player. Name one only to a player who has seen it before.
    pub barred: Vec<(String, String)>,
    /// The player just arrived, and nothing keeps their lobby from naming the
    /// open games.
    pub announce: bool,
    /// A round that has not ended still counts on this player, so no game
    /// takes them. An earlier control plane does not say.
    #[serde(default)]
    pub busy: Option<bool>,
}

type Release = (NetworkId, ReleaseId);

/// Groups that the routes of a release name. A release never changes.
#[derive(Default)]
pub(crate) struct Routes(Mutex<BTreeMap<Release, Arc<BTreeSet<GroupId>>>>);

impl Routes {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<Release, Arc<BTreeSet<GroupId>>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A menu, an NPC and a gate all need a route.
    fn of(&self, store: &Store, release: Release) -> Result<Arc<BTreeSet<GroupId>>, ApiError> {
        if let Some(groups) = self.lock().get(&release) {
            return Ok(groups.clone());
        }
        let cms = Kraken::new(store.clone(), release.0);
        let manifest = cms.release(release.1)?;
        let mut groups = BTreeSet::new();
        for row in manifest.content.values() {
            if row.schema == NETWORK_SETTINGS
                && let Some(settings) = released_entry(&cms, &manifest, row.id, NETWORK_SETTINGS)?
                && let Ok(settings) = serde_json::from_value::<NetworkSettings>(settings)
            {
                groups.extend(settings.routes.into_values());
            }
        }
        let mut known = self.lock();
        if known.len() >= RELEASES {
            known.pop_first();
        }
        Ok(known
            .entry(release)
            .or_insert_with(|| Arc::new(groups))
            .clone())
    }
}

impl Authenticator {
    /// The open games around this player, with the checks of a menu transfer.
    /// For a player who just arrived, the answer is empty as soon as it is
    /// clear that their lobby stays silent.
    pub fn open_games(&self, player: &PlayerSession, arrived: bool) -> Result<OpenGames, ApiError> {
        let reference = self
            .player_context(player)?
            .principal
            .id
            .parse::<PlayerRef>()
            .map_err(|_| missing())?;
        let network = player.subject().network;
        let session = player.session();
        let now = Timestamp::now();
        let rooms = self.store.read(|tx| {
            if arrived && !atoll_control::lobby_help(tx, network)?.announce {
                return Ok(None);
            }
            let backend = session.destination.backend;
            Ok(Some(atoll_control::open_rooms(tx, network, backend)?))
        })?;
        let Some(rooms) = rooms.filter(|rooms| !arrived || self.announces(network, rooms)) else {
            return Ok(OpenGames::default());
        };
        let mut open = self.store.read(|tx| {
            let mut open = OpenGames {
                announce: arrived,
                busy: Some(atoll_control::in_round(
                    tx,
                    network,
                    player.subject().player,
                )?),
                ..OpenGames::default()
            };
            if rooms.rooms.is_empty() {
                return Ok(open);
            }
            let mut launched: BTreeMap<_, _> = atoll_ops::games::launched(tx, network)?
                .into_iter()
                .map(|game| (game.group, game))
                .collect();
            let allowed = atoll_social::waiting_groups(
                tx,
                network,
                reference,
                session.epoch,
                session.destination.proxy,
                rooms.rooms.iter().map(|room| room.group),
                now,
            )?;
            for room in &rooms.rooms {
                let Some(game) = launched.remove(&room.group) else {
                    continue;
                };
                if allowed.contains(&room.group) {
                    open.games.push(OpenGame {
                        key: game.key,
                        name: game.name,
                        group: room.group,
                        host: room.host.clone(),
                        round: room.matchmaking.as_ref().map(|_| room.minimum),
                        playing: 0,
                    });
                } else {
                    open.barred.push((game.key, game.name));
                }
            }
            Ok(open)
        })?;
        if open.games.is_empty() {
            return Ok(open);
        }
        let mut playing = BTreeMap::<GroupId, u32>::new();
        for (_, server) in &self.network_players(network, now)?.online {
            if let Some(&group) = rooms.servers.get(server) {
                *playing.entry(group).or_default() += 1;
            }
        }
        for game in &mut open.games {
            game.playing = playing.get(&game.group).copied().unwrap_or_default();
        }
        open.games
            .sort_by(|a, b| b.playing.cmp(&a.playing).then_with(|| a.key.cmp(&b.key)));
        Ok(open)
    }

    /// Whether a round that has not ended still counts on this player.
    pub fn in_round(&self, player: &PlayerSession) -> Result<bool, ApiError> {
        self.player_context(player)?;
        let subject = player.subject();
        Ok(self.store.read(|tx| {
            Ok(atoll_control::in_round(
                tx,
                subject.network,
                subject.player,
            )?)
        })?)
    }

    /// Whether the lobby has no way to an open game itself. Without open
    /// rooms that is not known yet, and the answer has no games to name.
    fn announces(&self, network: NetworkId, rooms: &OpenRooms) -> bool {
        if rooms.rooms.is_empty() {
            return true;
        }
        match rooms.lobby {
            Some(Some(release)) => match self.routes.of(&self.store, (network, release)) {
                Ok(routes) => !rooms.rooms.iter().any(|room| routes.contains(&room.group)),
                Err(error) => {
                    // Nobody asked for the hint, so rather say nothing.
                    tracing::warn!(code = ?error.code, %release, "lobby routes not read");
                    false
                }
            },
            Some(None) => true,
            None => false,
        }
    }
}
