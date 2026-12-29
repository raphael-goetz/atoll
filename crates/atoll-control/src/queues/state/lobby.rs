//! Lobby and game groups have separate backends. Only a network limit
//! can put a game and the head of the lobby line in competition.

use atoll_routing::{
    CompiledPolicy, Purpose, Replica, RouteRequest,
    seats::{Ledger, Limits, Member},
};
use atoll_store::WriteTx;
use atoll_types::{GroupId, NetworkId, Timestamp, moderation::Check};

use super::Book;
use crate::admission;

pub(crate) struct LobbyHead {
    member: Member,
    group: Option<GroupId>,
    now: Timestamp,
}

impl Book {
    pub(crate) fn lobby_head(&self, group: Option<GroupId>, now: Timestamp) -> Option<LobbyHead> {
        let (&player, ticket) = self
            .entries
            .iter()
            .find(|(_, t)| t.room.is_none() && t.ready && t.rank(now) == Some(1))?;
        Some(LobbyHead {
            member: Member {
                player,
                epoch: ticket.epoch,
                reference: ticket.reference,
            },
            group,
            now,
        })
    }
}

impl LobbyHead {
    /// Keep a place only when the lobby can take this player now. Changes
    /// the limits of this allocation alone, under the same seat writer.
    pub(crate) fn protect<'a>(
        self,
        limits: &mut Limits,
        ledger: &Ledger,
        policy: &CompiledPolicy,
        directory: impl Iterator<Item = (&'a Replica, bool)>,
        managed: Option<(&WriteTx, NetworkId)>,
    ) {
        if ledger
            .claims(self.now)
            .any(|(c, _)| c.member.player == self.member.player)
        {
            // A reconnect grant already counts against the network limit.
            return;
        }
        let route = RouteRequest {
            purpose: Purpose::Fallback,
            group: self.group.map(|id| id.to_string()),
            ..Default::default()
        };
        let pressure = ledger.pressure(&[], self.now);
        let seconds = self.now.into_jiff().as_second().max(0) as u64;
        let available = directory.filter(|(r, _)| r.lobby).any(|(replica, local)| {
            let mut projected = replica.clone();
            pressure.apply(&mut projected, local);
            policy
                .evaluate(&route, &[projected], seconds)
                .selected
                .is_some()
                && managed.is_none_or(|(tx, network)| {
                    admission::verify_session(
                        tx,
                        network,
                        self.member,
                        replica,
                        Check::Fallback,
                        self.now,
                    )
                    .is_ok()
                })
        });
        if available {
            limits.connections = limits.connections.saturating_sub(1);
            limits.participants = limits.participants.saturating_sub(1);
        }
    }
}
