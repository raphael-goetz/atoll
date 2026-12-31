//! Confirm a single member of a reservation against the running instance.

use std::sync::atomic::Ordering;

use atoll_types::{InstanceId, PlayerId, Timestamp, players::SessionEpoch};
use pumpkin_core::server::Server;

use crate::RunningEngine;

/// Both transports can leave play before the world drops the player.
pub(crate) fn connected(player: &pumpkin_core::entity::player::Player) -> bool {
    if let Some(client) = player.client.bedrock() {
        return !client.is_closed() && client.ever_loaded.load(Ordering::Relaxed);
    }
    crate::scenes::connected(player)
}

// Pumpkin's has_client_loaded() also accepts an elapsed timeout. Only
// the actual client acknowledgement can confirm this arrival. Both retain
// the first acknowledgement across respawns.
pub(super) fn loaded(server: &Server, player: PlayerId, connection: Option<u64>) -> bool {
    !server.stop_token.is_cancelled()
        && server.get_player_by_uuid(player.0).is_some_and(|p| {
            !p.client.closed()
                && (p.client.java().is_some_and(|java| {
                    connection.is_none_or(|id| id == java.id)
                        && java.ever_loaded.load(Ordering::Relaxed)
                }) || p.client.bedrock().is_some_and(|client| {
                    connection.is_none_or(|id| id == client.id)
                        && client.ever_loaded.load(Ordering::Relaxed)
                }))
        })
}

/// One named seat issued by the admission authority. The reservation identifier
/// is opaque to the engine and may be shared by the seats of a party.
pub struct ReservedSeat<Id> {
    /// Authority-owned reference for redemption and reconciliation.
    pub reservation: Id,
    /// Assigned backend.
    pub instance: InstanceId,
    /// Exact process lifetime of that backend.
    pub generation: u64,
    /// Profile entitled to arrive.
    pub player: PlayerId,
    /// Proxy session entitled to present this seat.
    pub epoch: SessionEpoch,
    /// Exclusive time limit for the authority to commit the arrival.
    pub expires_at: Timestamp,
}

/// Acknowledgement from the admission authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Redemption {
    /// The authority converted this player's held seat to occupancy.
    Occupied,
    /// The same arrival was already committed. Occupancy did not increase.
    AlreadyOccupied,
}

/// Failure to confirm an arrival. No player or reservation material is logged.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ArrivalError {
    /// The backend lifetime or authenticated player session does not match.
    #[error("reservation is for a different destination or session")]
    Mismatch,
    /// The local clock has reached the exclusive expiry.
    #[error("reservation has expired")]
    Expired,
    /// The named connection has not acknowledged world loading or has left.
    #[error("player is not online on this backend")]
    NotOnline,
    /// The authority declined the claim.
    #[error("admission authority refused redemption")]
    Rejected,
    /// Reconcile by reservation ID before attempting another move.
    #[error("admission outcome is unknown")]
    Unconfirmed,
}

impl RunningEngine {
    /// Check an arrival before asking the admission authority to redeem it.
    ///
    /// Supply the assignment from authenticated registration and the player and
    /// epoch from the verified session, independently of the offered seat. The
    /// authority must recheck the full claim, expiry and current generation at
    /// commit, atomically converting each named seat at most once. Replays go
    /// back to the same authority, including after a lost acknowledgement.
    pub async fn confirm_arrival<Id>(
        &self,
        assignment: (InstanceId, u64),
        player: PlayerId,
        epoch: SessionEpoch,
        seat: &ReservedSeat<Id>,
        redeem: impl AsyncFnOnce(&ReservedSeat<Id>) -> Result<Redemption, ArrivalError>,
    ) -> Result<Redemption, ArrivalError> {
        if seat.generation == 0
            || assignment != (seat.instance, seat.generation)
            || player != seat.player
            || epoch != seat.epoch
        {
            return Err(ArrivalError::Mismatch);
        }
        if Timestamp::now() >= seat.expires_at {
            return Err(ArrivalError::Expired);
        }
        if !loaded(&self.server, player, None) {
            return Err(ArrivalError::NotOnline);
        }
        redeem(seat).await
    }
}
