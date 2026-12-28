//! The open games that a player can enter with `/play` on the proxy. The
//! games come from `game.launch`, and whether one is open from its room.

use std::collections::{BTreeMap, BTreeSet};

use atoll_control::OpenRooms;
use atoll_kraken::{
    Kraken,
    builtin::{NETWORK_SETTINGS, NetworkSettings},
};
use atoll_store::Storage;
use atoll_types::{ApiError, GroupId, NetworkId, ReleaseId, Timestamp, players::PlayerRef};
use serde::{Deserialize, Serialize};

use super::{PlayerSession, menus::released_entry, missing};
use crate::Authenticator;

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
    /// The player stands in a lobby that leads to no game itself, and the
    /// network wants such a lobby to name the open ones.
    pub announce: bool,
}

impl Authenticator {
    /// The open games around this player, with the checks of a menu transfer.
    /// Only a call for a player who just arrived works out `announce`.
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
        let (rooms, mut open) = self.store.read(|tx| {
            let rooms = atoll_control::open_rooms(tx, network, session.destination.backend)?;
            let mut open = OpenGames::default();
            if rooms.rooms.is_empty() {
                return Ok((rooms, open));
            }
            let mut launched: BTreeMap<_, _> = atoll_ops::games::launched(tx, network)?
                .into_iter()
                .map(|game| (game.group, game))
                .collect();
            for room in &rooms.rooms {
                let Some(game) = launched.remove(&room.group) else {
                    continue;
                };
                let group = Some(room.group);
                if atoll_social::waiting_allowed(tx, network, reference, session.epoch, group, now)?
                {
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
            Ok((rooms, open))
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
        open.announce = arrived && self.announces(network, &rooms);
        Ok(open)
    }

    /// Whether a lobby is silent about the games that are open.
    fn announces(&self, network: NetworkId, rooms: &OpenRooms) -> bool {
        match rooms.lobby {
            Some(Some(release)) if rooms.announce => !self
                .leads_to(network, release, &rooms.games)
                .unwrap_or_else(|error| {
                    // Nobody asked for the hint, so rather say nothing.
                    tracing::warn!(code = ?error.code, %release, "lobby routes not read");
                    true
                }),
            Some(None) => rooms.announce,
            _ => false,
        }
    }

    /// Whether the content names a route to one of these groups. A menu, an
    /// NPC and a gate all need one.
    fn leads_to(
        &self,
        network: NetworkId,
        release: ReleaseId,
        games: &BTreeSet<GroupId>,
    ) -> Result<bool, ApiError> {
        let cms = Kraken::new(self.store.clone(), network);
        let manifest = cms.release(release)?;
        for row in manifest.content.values() {
            if row.schema == NETWORK_SETTINGS
                && let Some(settings) = released_entry(&cms, &manifest, row.id, NETWORK_SETTINGS)?
                && let Ok(settings) = serde_json::from_value::<NetworkSettings>(settings)
                && settings.routes.values().any(|group| games.contains(group))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
