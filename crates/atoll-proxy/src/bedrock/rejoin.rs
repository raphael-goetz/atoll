//! A table change needs one new public connection. Only this listener can
//! remember the route. No address, seat or permission comes from the client.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use atoll_routing::{
    Purpose, Target,
    seats::{Claim, RequestId, Role},
};
use atoll_types::{PlayerId, moderation::Check};
use tokio::{
    sync::oneshot,
    time::{Instant, sleep},
};

use super::Passport;
use crate::{
    Profile, Proxy, ProxyError, SwitchError,
    control::Registration,
    placement,
    routing::Attempt,
    sanctions::{Gate, Identity},
    transport::Peer,
};

const LIFETIME: Duration = Duration::from_secs(30);

type Reply = oneshot::Sender<Result<(), SwitchError>>;

pub(super) struct Receipt {
    target: Target,
    reply: Option<Reply>,
}

impl Receipt {
    fn finish(mut self, result: Result<(), SwitchError>) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(result);
        }
    }
}

impl Drop for Receipt {
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Err(SwitchError::Unavailable));
        }
    }
}

struct Ticket {
    due: Instant,
    host: String,
    purpose: Purpose,
    group: Option<String>,
    role: Role,
    action: Check,
    receipt: Receipt,
}

#[derive(Default)]
pub(super) struct Returns(Mutex<Routes>);

#[derive(Default)]
struct Routes {
    closed: bool,
    tickets: HashMap<PlayerId, Ticket>,
}

impl Returns {
    /// Old sessions can outlive their signaling endpoint. Do not send a
    /// player back to a closed port, or keep a reply waiting while off.
    pub(super) fn set_open(&self, open: bool) {
        let mut routes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        routes.closed = !open;
        if !open {
            routes.tickets = HashMap::new();
        }
    }

    fn insert(&self, player: PlayerId, ticket: Ticket, limit: usize) -> Option<Pending<'_>> {
        let mut routes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if routes.closed || routes.tickets.len() >= limit || routes.tickets.contains_key(&player) {
            return None;
        }
        routes.tickets.insert(player, ticket);
        Some(Pending {
            returns: self,
            player,
            sent: false,
        })
    }

    fn take(&self, player: PlayerId) -> Option<Ticket> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .tickets
            .remove(&player)
            .filter(|ticket| ticket.due > Instant::now())
    }

    // Expire the reply even when no further players ever sign in.
    pub(super) async fn expire(&self) {
        loop {
            sleep(Duration::from_secs(1)).await;
            let now = Instant::now();
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .tickets
                .retain(|_, ticket| ticket.due > now);
        }
    }
}

/// A cancelled or failed write cannot leave a route for a future login.
/// The old registration excludes another login until the write completes.
pub(crate) struct Pending<'a> {
    returns: &'a Returns,
    player: PlayerId,
    sent: bool,
}

impl Pending<'_> {
    pub(crate) fn sent(mut self) {
        self.sent = true;
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if !self.sent {
            let _ = self.returns.take(self.player);
        }
    }
}

impl placement::Target<'_> {
    pub(crate) fn needs_rejoin(&self) -> bool {
        self.server.as_ref().is_some_and(
            |server| matches!(&server.link, Peer::Managed(game) if game.needs_rejoin()),
        )
    }
}

impl Passport {
    pub(crate) fn returning(
        &self,
        target: &placement::Target<'_>,
        reply: Option<Reply>,
        limit: usize,
    ) -> Option<Pending<'_>> {
        let assignment = &target.server.as_ref()?.assignment;
        let request = &assignment.request;
        let ticket = Ticket {
            due: Instant::now() + LIFETIME,
            host: request.host.clone(),
            purpose: request.purpose,
            group: request.group.clone(),
            role: assignment.seat.claim.role,
            action: target.gate.action(),
            receipt: Receipt {
                target: assignment.seat.claim.target.clone(),
                reply,
            },
        };
        self.returns.insert(self.identity.player, ticket, limit)
    }

    pub(crate) fn arrived(&self, claim: Option<&Claim>) -> bool {
        let Some(receipt) = self
            .receipt
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return false;
        };
        if claim.is_some_and(|seat| seat.target == receipt.target) {
            receipt.finish(Ok(()));
            true
        } else {
            false
        }
    }
}

impl Proxy {
    /// Called only after login, sanctions, exclusive registration and retirement
    /// of old seats. Rebuild routing context and reserve a new seat for this
    /// epoch. A remembered destination is never a right to reclaim a seat.
    pub(crate) async fn bedrock_return<'a>(
        &'a self,
        profile: &Profile,
        ip: IpAddr,
        registration: &Registration,
        host: &mut String,
    ) -> Result<Option<(placement::Target<'a>, Vec<u8>)>, ProxyError> {
        let Some(passport) = &registration.bedrock else {
            return Ok(None);
        };
        let Some(ticket) = passport.returns.take(passport.identity.player) else {
            return Ok(None);
        };
        *host = ticket.host;
        let desired = &ticket.receipt.target;
        let mut route = self.route_request(profile.id, host, ticket.purpose);
        if route.role() != ticket.role
            || route
                .instance
                .as_ref()
                .is_some_and(|id| id != &desired.replica)
        {
            return Ok(None);
        }
        route.instance = Some(desired.replica.clone());
        if route.group.is_none() {
            route.group = ticket.group;
        }
        let attempt = Attempt {
            id: RequestId::generate(),
            registration,
            action: ticket.action,
            source: None,
            failed: &[],
            grant: None,
            evacuates: false,
        };
        let assignment = match self.assign(route, attempt).await {
            Ok(assignment) if &assignment.seat.claim.target == desired => assignment,
            Ok(_) | Err(ProxyError::Full | ProxyError::Backend) => return Ok(None),
            Err(error) => return Err(error),
        };
        let identity = registration.identity.as_ref();
        Gate::new(
            identity,
            Some(&assignment.backend),
            identity.map_or(Check::Login, Identity::initial),
        )
        .verify()
        .await?;
        match self.prepare(assignment, profile, ip, Some(passport)).await {
            Ok(target) => {
                *passport
                    .receipt
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(ticket.receipt);
                Ok(Some(target))
            }
            Err(ProxyError::Backend) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(due: Instant) -> (Ticket, oneshot::Receiver<Result<(), SwitchError>>) {
        let (reply, result) = oneshot::channel();
        (
            Ticket {
                due,
                host: "lobby.example".into(),
                purpose: Purpose::StaffMove,
                group: None,
                role: Role::Participant,
                action: Check::Transfer,
                receipt: Receipt {
                    target: Target {
                        replica: "game".into(),
                        generation: 7,
                    },
                    reply: Some(reply),
                },
            },
            result,
        )
    }

    #[tokio::test]
    async fn only_the_same_player_can_resume_once_and_only_after_a_successful_write() {
        let returns = Returns::default();
        let player = PlayerId(uuid::Uuid::new_v4());
        let other = PlayerId(uuid::Uuid::new_v4());
        let (cancelled, result) = ticket(Instant::now() + LIFETIME);
        drop(returns.insert(player, cancelled, 1));
        assert_eq!(result.await.unwrap(), Err(SwitchError::Unavailable));
        assert!(returns.take(player).is_none());
        let (sent, mut result) = ticket(Instant::now() + LIFETIME);
        returns.insert(player, sent, 1).unwrap().sent();
        assert!(returns.take(other).is_none());
        assert!(
            returns
                .insert(other, ticket(Instant::now() + LIFETIME).0, 1)
                .is_none()
        );
        let route = returns.take(player).unwrap();
        assert_eq!(route.receipt.target.generation, 7);
        assert!(returns.take(player).is_none());
        assert!(matches!(
            result.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        route.receipt.finish(Ok(()));
        assert_eq!(result.await.unwrap(), Ok(()));
    }

    #[tokio::test]
    async fn a_name_mark_change_does_not_retire_the_endpoint_or_its_transfer() {
        use atoll_types::{NetworkId, bedrock::BedrockSettings};
        use tokio::sync::watch;

        let host = atoll_ops::bedrock::Host::new(NetworkId::generate(), true, Vec::new);
        let bound = BedrockSettings {
            enabled: true,
            ..Default::default()
        };
        let (settings, mut changes) = watch::channel(bound.clone());
        let prefix = watch::Sender::new(bound.name_mark.clone());
        let returns = Returns::default();
        let player = PlayerId(uuid::Uuid::new_v4());
        let (sent, reply) = ticket(Instant::now() + LIFETIME);
        returns.insert(player, sent, 1).unwrap().sent();
        let change =
            super::super::serving::endpoint_changed(&mut changes, &bound, true, &host, &prefix);
        tokio::pin!(change);
        settings.send_modify(|s| s.name_mark = "!".into());
        tokio::select! {
            biased;
            () = &mut change => panic!("a new name mark retired a live listener"),
            () = std::future::ready(()) => {}
        }
        assert_eq!(&*prefix.borrow(), "!");
        returns.take(player).unwrap().receipt.finish(Ok(()));
        assert_eq!(reply.await.unwrap(), Ok(()));
        settings.send_modify(|s| s.port += 1);
        change.await;
    }

    #[tokio::test]
    async fn a_closed_listener_stops_reloads_until_the_address_is_back() {
        let returns = Returns::default();
        let player = PlayerId(uuid::Uuid::new_v4());
        let (sent, reply) = ticket(Instant::now() + LIFETIME);
        returns.insert(player, sent, 1).unwrap().sent();
        returns.set_open(false);
        assert_eq!(reply.await.unwrap(), Err(SwitchError::Unavailable));
        let (blocked, reply) = ticket(Instant::now() + LIFETIME);
        assert!(returns.insert(player, blocked, 1).is_none());
        assert_eq!(reply.await.unwrap(), Err(SwitchError::Unavailable));
        returns.set_open(true);
        assert!(returns.take(player).is_none());
        assert!(
            returns
                .insert(player, ticket(Instant::now() + LIFETIME).0, 1)
                .is_some()
        );
    }

    #[tokio::test]
    async fn an_expired_transfer_cannot_steer_a_later_login() {
        let returns = Returns::default();
        let player = PlayerId(uuid::Uuid::new_v4());
        let (expired, result) = ticket(Instant::now());
        returns.insert(player, expired, 1).unwrap().sent();
        assert!(returns.take(player).is_none());
        assert_eq!(result.await.unwrap(), Err(SwitchError::Unavailable));
    }
}
