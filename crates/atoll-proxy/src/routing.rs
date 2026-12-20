//! One local selection path for login, switches, recovery and limbo retries.

use std::{
    net::SocketAddr,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use atoll_routing::{Purpose, Rejection, Replica, RouteRequest};
use atoll_types::{InstanceId, moderation::Check};
use atoll_wire::PROTOCOL_VERSION;
use uuid::Uuid;

use crate::{
    Backend, Proxy, ProxyError,
    sanctions::{Gate, Identity},
};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |age| age.as_secs())
}

#[derive(Clone, Copy, Default)]
pub(super) struct LocalPressure {
    connected: u32,
    pending: u32,
}

impl LocalPressure {
    fn candidate(self, backend: &Backend) -> Replica {
        let mut replica = backend.candidate(self.connected);
        replica.pending = replica.pending.saturating_add(self.pending);
        replica
    }

    fn release(&mut self, confirmed: bool) {
        if confirmed {
            self.connected -= 1;
        } else {
            self.pending -= 1;
        }
    }
}

pub(super) struct Assignment<'a> {
    proxy: &'a Proxy,
    pub(super) gate: Gate,
    pub(super) backend: Backend,
    request: RouteRequest,
    confirmed: bool,
}

impl Assignment<'_> {
    pub(super) fn confirm(&mut self) {
        if self.confirmed {
            return;
        }
        let mut assigned = self
            .proxy
            .assigned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(local) =
            assigned.get_mut(&(self.backend.replica.clone(), self.backend.generation))
        {
            local.pending -= 1;
            local.connected += 1;
            self.confirmed = true;
        }
    }

    /// Recheck eligibility against the latest policy and generation at every
    /// forwarding barrier. A check of an existing choice is not a new decision.
    pub(super) fn current(&self) -> bool {
        let old = &self.backend;
        let Some(mut others) = self
            .proxy
            .assigned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(old.replica.clone(), old.generation))
            .copied()
        else {
            return false;
        };
        others.release(self.confirmed);
        let view = self.proxy.directory.snapshot();
        view.backends().iter().any(|b| {
            b.replica == old.replica
                && b.generation == old.generation
                && b.endpoint == old.endpoint
                && b.group == old.group
                && b.instance == old.instance
                && b.routing_group == old.routing_group
                && b.lobby == old.lobby
                && b.release == old.release
                && view
                    .policy
                    .evaluate(&self.request, &[others.candidate(b)], now())
                    .selected
                    .is_some()
        })
    }
}

impl Drop for Assignment<'_> {
    fn drop(&mut self) {
        let mut assigned = self
            .proxy
            .assigned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (self.backend.replica.clone(), self.backend.generation);
        if let Some(local) = assigned.get_mut(&key) {
            local.release(self.confirmed);
            if local.connected == 0 && local.pending == 0 {
                assigned.remove(&key);
            }
        }
    }
}

impl Proxy {
    /// Supply trusted routing facts from a non-blocking local snapshot. The
    /// proxy always sets the advertised host, protocol and operation purpose.
    /// No client-provided permission, player state or party data is accepted.
    #[must_use]
    pub fn with_routing_context(
        mut self,
        context: impl Fn(Uuid) -> RouteRequest + Send + Sync + 'static,
    ) -> Self {
        self.routing_context = Some(Arc::new(context));
        self
    }

    /// The compiled revision currently used for new placements.
    pub fn routing_revision(&self) -> u64 {
        self.directory.snapshot().policy_revision()
    }

    pub(super) fn route_request(&self, player: Uuid, host: &str, purpose: Purpose) -> RouteRequest {
        let mut request = self
            .routing_context
            .as_ref()
            .map(|get| get(player))
            .unwrap_or_default();
        if self.config.switch_staff.contains(&player)
            && !request
                .permissions
                .iter()
                .any(|grant| grant == "proxy.switch")
        {
            request.permissions.push("proxy.switch".into());
        }
        request.host = host.into();
        request.protocol = PROTOCOL_VERSION;
        request.purpose = purpose;
        if purpose == Purpose::Fallback {
            request = request.fallback();
        }
        request
    }

    pub(super) async fn assign(
        &self,
        mut request: RouteRequest,
        source: Option<SocketAddr>,
        failed: &[(String, u64)],
        identity: Option<&Identity>,
        action: Check,
    ) -> Result<Assignment<'_>, ProxyError> {
        let view = self.directory.snapshot();
        // Standalone directories can give a trusted instance a short replica
        // name. Managed directories already use the canonical instance ID.
        if let Some(name) = &request.instance
            && let Ok(id) = name.parse::<InstanceId>()
            && !view.backends().iter().any(|b| b.replica == *name)
            && let Some(backend) = view.backends().iter().find(|b| b.instance == Some(id))
        {
            request.instance = Some(backend.replica.clone());
        }

        // Check the actual destination scope before routing. A restriction on
        // one group must neither spend a retry nor hide another allowed group.
        // Never hold the local seat lock while consulting the sanction cache.
        let mut admitted = Vec::with_capacity(view.backends().len());
        let mut denial = None;
        for b in view.backends() {
            if source == Some(b.endpoint)
                || failed
                    .iter()
                    .any(|(name, generation)| *name == b.replica && *generation == b.generation)
            {
                request.excluded.push(b.replica.clone());
            }
            if identity.is_some() {
                if request.instance.as_ref().is_some_and(|id| *id != b.replica)
                    || request
                        .group
                        .as_ref()
                        .is_some_and(|group| *group != b.effective_group())
                    || (request.purpose == Purpose::Fallback && !b.lobby)
                    || request.excluded.contains(&b.replica)
                {
                    continue;
                }
                let gate = Gate::new(identity, Some(b), action.clone());
                if let Err(error) = gate.verify().await {
                    denial = Some(error);
                    continue;
                }
            }
            admitted.push(b);
        }
        if admitted.is_empty()
            && let Some(error) = denial
        {
            return Err(error);
        }
        let mut assigned = self
            .assigned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let candidates: Vec<_> = admitted
            .iter()
            .map(|b| {
                let key = (b.replica.clone(), b.generation);
                assigned.get(&key).copied().unwrap_or_default().candidate(b)
            })
            .collect();
        let decision = view
            .policy
            .route(&request, &candidates, now(), &self.metrics.routing);
        let Some(selected) = decision.selected else {
            if decision
                .rejected
                .iter()
                .any(|entry| entry.reason == Rejection::Full)
            {
                return Err(ProxyError::Full);
            }
            return Err(ProxyError::Backend);
        };
        let backend = admitted
            .into_iter()
            .find(|b| b.replica == selected.replica && b.generation == selected.generation)
            .ok_or(ProxyError::Backend)?;
        // Exactly this socket owns one unit of local pressure. Party size is a
        // fit constraint. Only the admission authority can hold party seats.
        assigned
            .entry((selected.replica, selected.generation))
            .or_default()
            .pending += 1;
        Ok(Assignment {
            proxy: self,
            gate: Gate::new(identity, Some(backend), action),
            backend: backend.clone(),
            request,
            confirmed: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MojangVerifier, Profile, ProxyConfig, StaticDirectory};
    use std::net::Ipv4Addr;

    #[tokio::test]
    async fn pending_local_seats_are_additive_even_before_a_full_heartbeat() -> anyhow::Result<()> {
        let backend = Backend {
            includes_local: true,
            connections: Some(9),
            ..Backend::ready("lobby", 1, (Ipv4Addr::LOCALHOST, 25566).into(), 10)
        };
        let proxy = Proxy::new(
            ProxyConfig::default(),
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(StaticDirectory::new(vec![backend])?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?;
        let first = proxy
            .assign(RouteRequest::default(), None, &[], None, Check::Login)
            .await?;
        assert!(first.current());
        assert!(matches!(
            proxy
                .assign(RouteRequest::default(), None, &[], None, Check::Login)
                .await,
            Err(ProxyError::Full)
        ));
        drop(first);
        assert!(
            proxy
                .assign(RouteRequest::default(), None, &[], None, Check::Login)
                .await
                .is_ok()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_drained_group_goes_to_limbo_without_taking_a_seat() -> anyhow::Result<()> {
        let backends = ["lobby-a", "lobby-b"].map(|name| Backend {
            routing_group: "lobbies".into(),
            draining: true,
            ..Backend::ready(name, 1, (Ipv4Addr::LOCALHOST, 25566).into(), 20)
        });
        let proxy = Proxy::new(
            ProxyConfig::default(),
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(StaticDirectory::new(backends.into())?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?
        .with_routing_context(|_| RouteRequest {
            group: Some("lobbies".into()),
            ..Default::default()
        });
        let profile = Profile::offline("Waiting");
        let route = proxy.route_request(profile.id, "localhost", Purpose::Join);
        let (target, _) = proxy
            .initial(&profile, Ipv4Addr::LOCALHOST.into(), None, route)
            .await?;
        assert!(target.server.is_none());
        assert!(
            proxy
                .assigned
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );
        let counters = proxy.metrics().render_prometheus();
        assert!(counters.contains("atoll_routing_rejected_draining_total 2"));
        assert!(counters.contains("atoll_routing_no_destination_total 1"));
        Ok(())
    }
}
