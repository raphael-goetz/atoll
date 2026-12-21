//! Planned listeners only. A 32-byte random capability is useless without
//! fresh login proof for the same player at the designated network listener.

use super::*;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const VALIDITY: Duration = Duration::from_secs(10);

/// Explicitly trusted Java Transfer destination. No handshake or backend
/// packet ever determines this address.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    /// Public hostname or numeric address, without an embedded port.
    pub host: String,
    /// Public Java port.
    pub port: u16,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Offer {
    pub endpoint: Endpoint,
    pub cookie: [u8; 32],
}

enum Pin {
    Occupied(Box<Claim>),
    Waiting(Attachment),
}

struct Pending {
    digest: [u8; 32],
    source: InstanceId,
    member: Member,
    destination: InstanceId,
    host: String,
    pin: Pin,
    expires: Timestamp,
}

#[derive(Default)]
pub(super) struct Handoffs {
    targets: BTreeMap<InstanceId, Endpoint>,
    sweep: Option<Timestamp>,
    pending: BTreeMap<PlayerId, Pending>,
}

impl ClusterHandle {
    /// Atomically replace the network's allowlist. Removing or changing an
    /// endpoint invalidates its outstanding cookies. Empty disables migration.
    pub fn set_destinations(
        &self,
        targets: BTreeMap<InstanceId, Endpoint>,
    ) -> Result<(), SeatError> {
        let cluster = self.0.cluster.as_ref().ok_or(SeatError::Unavailable)?;
        let mut state = cluster.lock()?;
        if targets.iter().any(|(id, endpoint)| {
            !self.0.proxies.values().any(|proxy| proxy == id)
                || state.revoked.contains(id)
                || endpoint.port == 0
                || !atoll_wire::migration::valid_host(&endpoint.host)
        }) {
            return Err(SeatError::Ineligible);
        }
        let handoffs = &mut state.handoffs;
        handoffs.pending.retain(|_, entry| {
            targets.get(&entry.destination) == handoffs.targets.get(&entry.destination)
        });
        handoffs.targets = targets;
        Ok(())
    }
}

impl Handoffs {
    #[cfg(test)]
    pub(super) fn expire(&mut self, player: PlayerId) {
        self.pending.get_mut(&player).unwrap().expires = Timestamp::now();
    }

    pub(super) fn invalidate(&mut self, player: PlayerId) {
        self.pending.remove(&player);
    }

    pub(super) fn revoke(&mut self, proxy: InstanceId) {
        self.targets.remove(&proxy);
        self.pending
            .retain(|_, entry| entry.source != proxy && entry.destination != proxy);
    }
}

impl Cluster {
    pub(super) fn issue(
        &self,
        state: &mut State,
        proxy: InstanceId,
        member: Member,
        destination: InstanceId,
        host: String,
        waiting: Option<Attachment>,
    ) -> Result<Offer, SeatError> {
        if destination == proxy
            || host.encode_utf16().nth(255).is_some()
            || host.chars().any(char::is_control)
        {
            return Err(SeatError::Ineligible);
        }
        let endpoint = state
            .handoffs
            .targets
            .get(&destination)
            .ok_or(SeatError::Ineligible)?
            .clone();
        let lease = state.current(proxy, member.player, member.epoch)?;
        if lease.pending.is_some() {
            return Err(SeatError::Conflict);
        }
        let pin = match (&lease.occupied, waiting) {
            (Some(claim), None) if self.seats.status(claim)? == Status::Occupied => {
                Pin::Occupied(Box::new(claim.clone()))
            }
            (None, Some(key)) if lease.queued && self.seats.transferable_ticket(key, member)? => {
                Pin::Waiting(key)
            }
            _ => return Err(SeatError::Stale),
        };
        let cookie: [u8; 32] = rand::random();
        let now = Timestamp::now();
        let pending = &mut state.handoffs.pending;
        // A bulk drain must not scan every pending reference per player.
        if state.handoffs.sweep.is_none_or(|next| next <= now) {
            pending.retain(|_, entry| entry.expires > now);
            state.handoffs.sweep = now.checked_add(Duration::from_secs(1));
        }
        if pending.len() >= 65_536 && !pending.contains_key(&member.player) {
            return Err(SeatError::Full);
        }
        pending.insert(
            member.player,
            Pending {
                digest: Sha256::digest(cookie).into(),
                source: proxy,
                member,
                destination,
                host,
                pin,
                expires: now.checked_add(VALIDITY).ok_or(SeatError::Unavailable)?,
            },
        );
        Ok(Offer { endpoint, cookie })
    }

    // Always called with Host.sessions held, through the same admission
    // transaction as a fresh login. A lost successful response cannot replay.
    pub(in crate::sanctions::authority) fn consume(
        &self,
        proxy: InstanceId,
        player: PlayerId,
        cookie: [u8; 32],
    ) -> Result<(String, Option<Box<Claim>>), StatusCode> {
        let mut state = self.lock().map_err(|_| UNAVAILABLE)?;
        self.available(&state, proxy).map_err(|_| UNAVAILABLE)?;
        let now = Timestamp::now();
        let entry = state
            .handoffs
            .pending
            .get(&player)
            .filter(|entry| {
                entry.destination == proxy
                    && entry.expires > now
                    && state.handoffs.targets.contains_key(&proxy)
                    && bool::from(entry.digest.ct_eq(Sha256::digest(cookie).as_slice()))
            })
            .ok_or(StatusCode::CONFLICT)?;
        if let Some(owner) = state.owners.get(&player) {
            // The client may beat the source's asynchronous close report.
            // Never take over on a timeout or transport failure.
            return Err(if owner.owns(entry.source, entry.member.epoch) {
                StatusCode::TOO_EARLY
            } else {
                StatusCode::CONFLICT
            });
        }
        // A release can race a transfer. With no remaining grant or ticket
        // there is no preference to restore. Admission takes the ordinary
        // route. A different live reservation is never interchangeable.
        match &entry.pin {
            Pin::Occupied(claim) => match self.seats.status(claim).map_err(|_| UNAVAILABLE)? {
                Status::Grant => {}
                Status::Released
                    if self.seats.grant(player).map_err(|_| UNAVAILABLE)?.is_none() => {}
                _ => return Err(StatusCode::CONFLICT),
            },
            Pin::Waiting(key) => {
                self.seats
                    .transferable_ticket(*key, entry.member)
                    .map_err(|error| {
                        if error == SeatError::Stale {
                            StatusCode::CONFLICT
                        } else {
                            UNAVAILABLE
                        }
                    })?;
            }
        }
        let consumed = state
            .handoffs
            .pending
            .remove(&player)
            .ok_or(StatusCode::CONFLICT)?;
        let grant = match consumed.pin {
            Pin::Occupied(claim) => Some(claim),
            Pin::Waiting(_) => None,
        };
        Ok((consumed.host, grant))
    }
}
