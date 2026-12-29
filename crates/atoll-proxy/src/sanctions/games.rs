//! Asks about open games that no player waits for. The session shows them.

use std::time::Duration;

use atoll_auth::players::play::OpenGames;
use atoll_types::{PlayerId, players::SessionEpoch};
use tokio::{task::JoinHandle, time::sleep};

use super::{Edge, Failure, Remote, Request};
use crate::SwitchHandle;

/// How often to look whether a round has ended, and for how long. A round
/// lasts half an hour at most.
const ROUND_PAUSE: Duration = Duration::from_secs(10);
const ROUND_CHECKS: usize = 190;
/// Failed looks in a row before the proxy gives up. The player has left, or
/// the control plane is away for longer.
const MISSES: usize = 3;

/// Ask once which games are open for a player who just reached a lobby. A
/// control plane with too much to do refuses, and the player has `/play`.
pub(crate) fn arrived(edge: &Edge, switches: SwitchHandle, player: PlayerId, epoch: SessionEpoch) {
    let remote = edge.shared.remote.clone();
    tokio::spawn(async move {
        if let Ok(open) = list(&remote, player, epoch, true).await
            && open.announce
        {
            switches.games(player, epoch, open);
        }
    });
}

/// Wait until the round that a player left has ended, and then name the open
/// games to them.
pub(crate) fn after_round(
    edge: &Edge,
    switches: SwitchHandle,
    player: PlayerId,
    epoch: SessionEpoch,
) -> JoinHandle<()> {
    let remote = edge.shared.remote.clone();
    tokio::spawn(async move {
        let mut misses = 0;
        for _ in 0..ROUND_CHECKS {
            sleep(ROUND_PAUSE).await;
            let ask = remote.request::<bool>(Request::Round { player, epoch });
            match ask.await {
                Ok(true) => misses = 0,
                Ok(false) => {
                    if let Ok(open) = list(&remote, player, epoch, false).await {
                        switches.games(player, epoch, open);
                    }
                    return;
                }
                Err(_) if misses < MISSES => misses += 1,
                Err(_) => return,
            }
        }
    })
}

async fn list(
    remote: &Remote,
    player: PlayerId,
    epoch: SessionEpoch,
    arrived: bool,
) -> Result<OpenGames, Failure> {
    let request = Request::Games {
        player,
        epoch,
        arrived,
    };
    remote.request(request).await
}
