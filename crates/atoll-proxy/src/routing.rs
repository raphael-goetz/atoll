//! One admission path for login, switches, recovery and limbo retries.

use std::{
    net::SocketAddr,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use atoll_routing::{
    Decision, Purpose, Rejection, RouteRequest, Target,
    seats::{RequestId, SeatError},
};
use atoll_types::{InstanceId, moderation::Check};
use atoll_wire::PROTOCOL_VERSION;
use tokio::{sync::watch, time::timeout};
use uuid::Uuid;

use crate::{Backend, Proxy, ProxyError, control::Registration, sanctions::Gate, seats::Seat};

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |age| age.as_secs())
}

pub(super) struct Attempt<'a> {
    pub(super) id: RequestId,
    pub(super) registration: &'a Registration,
    pub(super) action: Check,
    pub(super) source: Option<SocketAddr>,
    pub(super) failed: &'a [(String, u64)],
    pub(super) grant: Option<&'a Target>,
    /// The server this player leaves is being replaced. Tell a refusal that
    /// stays from a destination worth waiting for.
    pub(super) evacuates: bool,
}

pub(super) struct Assignment<'a> {
    proxy: &'a Proxy,
    pub(super) gate: Gate,
    pub(super) admission: Option<watch::Receiver<bool>>,
    pub(super) backend: Backend,
    pub(super) seat: Seat,
    pub(super) request: RouteRequest,
}

/// How a held seat stands in the newest directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Standing {
    /// The destination takes this player.
    Current,
    /// The same process lifetime, momentarily not ready. A server changes its
    /// lifecycle phase when its first player connects, and until its next
    /// heartbeat the directory has no matching observation of it.
    Paused,
    /// Expired, replaced, closed or no longer allowed.
    Gone,
}

impl Assignment<'_> {
    pub(super) fn current(&self) -> bool {
        self.standing() == Standing::Current
    }

    /// Recheck eligibility against the latest policy and generation at every
    /// forwarding barrier. A check of an existing hold is not a new allocation.
    pub(super) fn standing(&self) -> Standing {
        if self.seat.expired() {
            return Standing::Gone;
        }
        let old = &self.backend;
        let view = self.proxy.directory.snapshot();
        let same = view.backends().iter().find(|b| {
            b.replica == old.replica
                && b.generation == old.generation
                && b.endpoint == old.endpoint
                && b.group == old.group
                && b.instance == old.instance
                && b.routing_group == old.routing_group
                && b.lobby == old.lobby
                && b.release == old.release
                && b.phase == old.phase
                && b.includes_local == old.includes_local
                && b.hosted == old.hosted
        });
        // A heartbeat can count this reservation's own connection during
        // world load. It cannot grant an extra seat or prove our arrival.
        match same {
            Some(b)
                if view
                    .policy
                    .allows_held(&self.request, &b.candidate(), now()) =>
            {
                Standing::Current
            }
            Some(b) if !b.ready && !b.draining && !b.failed && !b.blocked => Standing::Paused,
            _ => Standing::Gone,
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
        attempt: Attempt<'_>,
    ) -> Result<Assignment<'_>, ProxyError> {
        let Attempt {
            id,
            registration,
            action,
            source,
            failed,
            grant,
            evacuates,
        } = attempt;
        let identity = registration.identity.as_ref();
        let member = registration.member()?;
        self.seats.settled(member.player).await?;
        self.hosted.settled(member.player).await?;
        let view = self.directory.snapshot();
        // A shared arena has no process-wide game phase. Scope the lookup
        // before ranking, keeping any stricter target from routing context.
        // The authority still checks the exact generation and live grant.
        if request.purpose == Purpose::Reconnect
            && request.instance.is_none()
            && let Some(target) = grant
        {
            request.instance = Some(target.replica.clone());
        }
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
        // Consult the sanction cache before asking the authority for a seat.
        let mut admitted = Vec::with_capacity(view.backends().len());
        let mut denial = None;
        for b in view.backends() {
            // Only a managed listener accepts the signed Bedrock stream.
            // Do not spend a seat or a fallback attempt on a Java-only entry.
            if registration.bedrock.is_some() && !b.includes_local {
                continue;
            }
            // Another process may host it. A shared authority knows no seats.
            if b.hosted && self.seats.network.is_some() {
                continue;
            }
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
        let barred = denial.is_some();
        let mut denial = None;
        let pressure = self
            .seats
            .request(
                || crate::sanctions::Operation::Pressure(member),
                move |authority| authority.pressure(member.player),
            )
            .await
            .map_err(|_| ProxyError::Backend)?;
        let hosted = if admitted.iter().any(|b| b.hosted) {
            let pressure = self
                .hosted
                .run(move |authority| authority.pressure(member.player))
                .await
                .map_err(|_| ProxyError::Backend)?;
            Some(pressure)
        } else {
            None
        };
        let candidates: Vec<_> = admitted
            .iter()
            .map(|b| {
                let mut replica = b.candidate();
                match &hosted {
                    Some(hosted) if b.hosted => hosted.apply(&mut replica, b.includes_local),
                    _ => pressure.apply(&mut replica, b.includes_local),
                }
                replica
            })
            .collect();
        let decision = view
            .policy
            .route(&request, &candidates, now(), &self.metrics.routing);
        let mut full = decision
            .rejected
            .iter()
            .any(|entry| entry.reason == Rejection::Full);
        let ranked = decision.selected.iter().chain(
            decision
                .alternatives
                .iter()
                .map(|candidate| &candidate.target),
        );
        for (index, selected) in ranked.enumerate() {
            if grant.is_some_and(|expected| expected != selected) {
                continue;
            }
            let backend = admitted
                .iter()
                .find(|b| b.replica == selected.replica && b.generation == selected.generation)
                .ok_or(ProxyError::Backend)?;
            // Subscribe before reserving. Keep the receiver through forwarding,
            // configuration and play, so a revocation can't be lost at handoff.
            let admission = if let Some(policy) = &self.policy {
                let allowed = timeout(
                    self.deadline() / 4,
                    policy.subscribe(member.player.0, backend),
                )
                .await
                .map_err(|_| ProxyError::Denied)?;
                if !*allowed.borrow() || allowed.has_changed().is_err() {
                    denial = Some(ProxyError::Denied);
                    continue;
                }
                Some(allowed)
            } else {
                None
            };
            let gate = Gate::new(identity, Some(backend), action.clone());
            gate.verify().await?;
            // A newer directory or policy can have arrived during the access
            // lookup. Managed control also rechecks inside the transaction.
            let latest = self.directory.snapshot();
            if latest.revision() != view.revision()
                && (latest.policy_revision() != view.policy_revision()
                    || !latest.backends().contains(backend))
            {
                tracing::debug!(
                    revision = decision.revision,
                    candidate = index,
                    reason = "directory_changed",
                    "Skipping routing candidate"
                );
                continue;
            }
            match self
                .reserve(
                    id,
                    member,
                    &request,
                    backend,
                    view.policy.clone(),
                    grant.is_some(),
                )
                .await
            {
                Ok(seat) => {
                    return Ok(Assignment {
                        proxy: self,
                        gate,
                        backend: (*backend).clone(),
                        request,
                        seat,
                        admission,
                    });
                }
                Err(reason) => {
                    tracing::debug!(revision = decision.revision, purpose = ?request.purpose,
                        candidate = index, ?reason, "Routing reservation refused");
                    match reason {
                        SeatError::Full => full = true,
                        SeatError::GlobalFull => return Err(ProxyError::Full),
                        SeatError::Ineligible | SeatError::Stale | SeatError::Expired => {}
                        _ => return Err(ProxyError::Backend),
                    }
                }
            }
        }
        if evacuates && denial.is_none() && !full && lasting(&decision, barred) {
            denial = Some(ProxyError::Denied);
        }
        Err(denial.unwrap_or(if full {
            ProxyError::Full
        } else {
            ProxyError::Backend
        }))
    }
}

/// Whether waiting cannot help a player who has to leave: a rule refuses every
/// destination, or a restriction bars the player from one of them. The others
/// can still be starting then. An old server is better than no move at all.
fn lasting(decision: &Decision, barred: bool) -> bool {
    decision.selected.is_none()
        && (barred
            || !decision
                .rejected
                .iter()
                .any(|entry| matches!(entry.reason, Rejection::Unready | Rejection::Offline)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Admission, AdmissionPolicy, DirectoryPublisher, MojangVerifier, Profile, ProxyConfig,
        Snapshot, StaticDirectory,
    };
    use atoll_control::{
        admission::Authority,
        queues::{QueuePolicy, RoomPolicy},
    };
    use atoll_routing::{CompiledPolicy, Conditions, Rule, RuleSet};
    use atoll_types::GroupId;
    use std::net::Ipv4Addr;
    use tokio::sync::Notify;

    fn login(registration: &Registration) -> Attempt<'_> {
        Attempt {
            id: RequestId::generate(),
            registration,
            action: Check::Login,
            source: None,
            failed: &[],
            grant: None,
            evacuates: false,
        }
    }

    async fn listener(authority: Authority) -> anyhow::Result<Proxy> {
        let lobbies =
            ["a", "b"].map(|name| Backend::ready(name, 1, (Ipv4Addr::LOCALHOST, 25566).into(), 1));
        Ok(Proxy::new(
            ProxyConfig::default(),
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(StaticDirectory::new(lobbies.into())?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?
        .with_authority(authority))
    }

    struct PausedAdmission {
        started: Notify,
        resume: Notify,
        access: watch::Sender<bool>,
    }

    impl AdmissionPolicy for PausedAdmission {
        fn subscribe<'a>(&'a self, _: Uuid, backend: &'a Backend) -> Admission<'a> {
            Box::pin(async move {
                if backend.replica == "a" {
                    self.started.notify_one();
                    self.resume.notified().await;
                }
                self.access.subscribe()
            })
        }
    }

    #[tokio::test]
    async fn a_drain_tells_a_lasting_refusal_from_a_lobby_that_is_starting() -> anyhow::Result<()> {
        let lobby = |name: &str, release: &str| Backend {
            routing_group: "hub".into(),
            release: Some(release.into()),
            ..Backend::ready(name, 1, (Ipv4Addr::LOCALHOST, 25566).into(), 5)
        };
        // Only the old release is open to players.
        let policy = Arc::new(CompiledPolicy::compile(
            1,
            &RuleSet {
                rules: vec![Rule {
                    name: "old".into(),
                    release: Some("old".into()),
                    ..Default::default()
                }],
            },
        )?);
        let starting = Backend {
            ready: false,
            ..lobby("other", "old")
        };
        let draining = Backend {
            draining: true,
            ..lobby("other", "old")
        };
        let elsewhere = Backend {
            routing_group: "arena".into(),
            ..starting.clone()
        };
        let route = RouteRequest {
            group: Some("hub".into()),
            purpose: Purpose::StaffMove,
            protocol: PROTOCOL_VERSION,
            excluded: vec!["old".into()],
            ..Default::default()
        };
        for (other, evacuates, denied) in [
            (None, true, true),
            (None, false, false),
            (Some(starting.clone()), true, false),
            (Some(draining), true, true),
            (Some(elsewhere), true, true),
        ] {
            let mut lobbies = vec![lobby("old", "old"), lobby("new", "new")];
            lobbies.extend(other);
            let (_publisher, live) = crate::DirectoryPublisher::new(
                crate::Snapshot::new(1, lobbies)?.with_policy(policy.clone()),
            );
            let proxy = Proxy::new(
                ProxyConfig::default(),
                format!("{:032x}", rand::random::<u128>()),
                Arc::new(live),
                Arc::new(MojangVerifier::new()?),
            )
            .await?;
            let player = proxy.switches.register(&Profile::offline("Player"))?;
            let attempt = Attempt {
                evacuates,
                ..login(&player)
            };
            let error = proxy.assign(route.clone(), attempt).await.err();
            assert_eq!(
                matches!(error, Some(ProxyError::Denied)),
                denied,
                "{error:?}"
            );
            assert_eq!(
                matches!(error, Some(ProxyError::Backend)),
                !denied,
                "{error:?}"
            );
        }
        // A sanction on the open lobby stays, whatever else is starting.
        let decision = policy.evaluate(&route, &[starting.candidate()], now());
        assert!(!lasting(&decision, false));
        assert!(lasting(&decision, true));
        Ok(())
    }

    #[tokio::test]
    async fn a_raced_reservation_uses_the_next_ranked_candidate_once() -> anyhow::Result<()> {
        let authority = Authority::standalone();
        let gate = Arc::new(PausedAdmission {
            started: Notify::new(),
            resume: Notify::new(),
            access: watch::channel(true).0,
        });
        let fast = listener(authority.clone()).await?;
        let slow = listener(authority).await?.with_policy(gate.clone());
        let first = fast.switches.register(&Profile::offline("First"))?;
        let second = slow.switches.register(&Profile::offline("Second"))?;
        let attempt = login(&second);
        let id = attempt.id;
        // Ranking sees two empty replicas. While policy is pending the other
        // edge must still be able to reserve the first one.
        let (fast_seat, slow_seat) = tokio::join!(
            async {
                gate.started.notified().await;
                let seat = fast.assign(RouteRequest::default(), login(&first)).await;
                gate.resume.notify_one();
                seat
            },
            slow.assign(RouteRequest::default(), attempt)
        );
        let fast_seat = fast_seat?;
        let slow_seat = slow_seat?;
        assert_eq!(fast_seat.backend.replica, "a");
        assert_eq!(slow_seat.backend.replica, "b");
        let report = slow.metrics().render_prometheus();
        assert!(report.contains("atoll_reservation_failures_full_total 1\n"));
        drop(slow_seat);
        assert!(
            slow.assign(
                RouteRequest::default(),
                Attempt {
                    id,
                    ..login(&second)
                }
            )
            .await
            .is_err()
        );
        assert!(
            slow.metrics()
                .render_prometheus()
                .contains("atoll_reservation_failures_replay_total 1\n")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_reconnect_grant_targets_a_shared_arena_before_ranking() -> anyhow::Result<()> {
        let authority = Authority::standalone();
        let arena = Backend {
            lobby: false,
            release: Some("pinned".into()),
            ..Backend::ready("arena", 3, (Ipv4Addr::LOCALHOST, 23960).into(), 1)
        };
        let proxy = Proxy::new(
            ProxyConfig::default(),
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(StaticDirectory::new(vec![arena.clone()])?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?
        .with_authority(authority.clone());
        let profile = Profile::offline("Traveler");
        let original = proxy.switches.register(&profile)?;
        let member = original.member()?;
        let claim = authority.reserve(
            RequestId::generate(),
            member,
            &RouteRequest {
                instance: Some(arena.replica.clone()),
                ..Default::default()
            },
            &arena.candidate(),
            false,
        )?;
        authority.redeem(&claim)?;
        authority.confirm(&claim, member.epoch)?;
        authority.edge_lost(&claim)?;
        drop(original);

        let returning = proxy.switches.register(&profile)?;
        let grant = authority.grant(member.player)?.unwrap();
        let attempt = || Attempt {
            grant: Some(&grant),
            action: Check::Reconnect,
            ..login(&returning)
        };
        let route = proxy.route_request(profile.id, "play.example", Purpose::Reconnect);
        assert!(
            proxy
                .assign(route.clone(), login(&returning))
                .await
                .is_err()
        );
        let mut restricted = route.clone();
        restricted.instance = Some("other".into());
        assert!(proxy.assign(restricted, attempt()).await.is_err());
        let restored = proxy.assign(route, attempt()).await?;
        assert!(restored.current());
        assert_eq!(restored.backend, arena);
        assert_eq!(restored.seat.claim.target, claim.target);
        assert!(authority.grant(member.player)?.is_none());
        Ok(())
    }

    /// A player who left `place` and is back within the reconnect window.
    async fn back_from(
        place: &Backend,
        others: &[Backend],
        policy: RuleSet,
    ) -> anyhow::Result<(DirectoryPublisher, Proxy, Authority, Profile, Registration)> {
        let authority = Authority::standalone();
        authority.configure_queues(QueuePolicy {
            rooms: vec![RoomPolicy {
                matchmaking: None,
                host: "game.example".into(),
                group: GroupId::generate(),
                minimum: 1,
                shorten_at: 1,
                capacity: 1,
                countdown_seconds: 1,
                short_seconds: 0,
            }],
            ..Default::default()
        })?;
        let backends = [std::slice::from_ref(place), others].concat();
        let view =
            Snapshot::new(1, backends)?.with_policy(Arc::new(CompiledPolicy::compile(1, &policy)?));
        let (publisher, directory) = DirectoryPublisher::new(view);
        let proxy = Proxy::new(
            ProxyConfig::default(),
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(directory),
            Arc::new(MojangVerifier::new()?),
        )
        .await?
        .with_authority(authority.clone());
        let profile = Profile::offline("Traveler");
        let old = proxy.switches.register(&profile)?;
        let member = old.member()?;
        let claim = authority.reserve(
            RequestId::generate(),
            member,
            &RouteRequest {
                instance: Some(place.replica.clone()),
                ..Default::default()
            },
            &place.candidate(),
            false,
        )?;
        authority.redeem(&claim)?;
        authority.confirm(&claim, member.epoch)?;
        authority.edge_lost(&claim)?;
        drop(old);
        let returning = proxy.switches.register(&profile)?;
        Ok((publisher, proxy, authority, profile, returning))
    }

    /// The first server that `initial` dials, or none if the player waits.
    async fn dialed<'a>(
        proxy: &Proxy,
        authority: &Authority,
        profile: &Profile,
        returning: &Registration,
        host: &str,
        servers: [(&'a str, &tokio::net::TcpListener); 2],
    ) -> anyhow::Result<Option<&'a str>> {
        let grant = authority.grant(returning.member()?.player)?;
        assert!(grant.is_some());
        let route = proxy.route_request(profile.id, host, Purpose::Reconnect);
        let [(first, a), (second, b)] = servers;
        Ok(tokio::select! {
            biased;
            _ = a.accept() => Some(first),
            _ = b.accept() => Some(second),
            entered = proxy.initial(
                profile,
                Ipv4Addr::LOCALHOST.into(),
                returning,
                route,
                grant,
            ) => {
                assert!(entered?.0.server.is_none());
                None
            }
        })
    }

    #[tokio::test]
    async fn a_place_kept_in_a_lobby_gives_way_to_an_address_that_leads_elsewhere()
    -> anyhow::Result<()> {
        let lobby_port = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let game_port = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let lobby = Backend::ready("lobby", 1, lobby_port.local_addr()?, 5);
        let game = Backend {
            lobby: false,
            routing_group: "build".into(),
            ..Backend::ready("build", 1, game_port.local_addr()?, 5)
        };
        let servers = || [("lobby", &lobby_port), ("build", &game_port)];
        let to_build = |purpose| RuleSet {
            rules: vec![
                Rule {
                    name: "build".into(),
                    when: Conditions {
                        host: Some("build.example".into()),
                        purpose,
                        ..Default::default()
                    },
                    group: Some("build".into()),
                    phase: Some("waiting".into()),
                    ..Default::default()
                },
                Rule {
                    name: "default".into(),
                    ..Default::default()
                },
            ],
        };
        let game = Backend {
            phase: Some("waiting".into()),
            ..game
        };
        for (host, purpose, expected) in [
            // The usual address and an unknown one lead back to the lobby.
            ("play.example", None, Some("lobby")),
            // A waiting room admits nobody here, so the player waits in limbo.
            ("game.example", None, None),
            ("build.example", None, Some("build")),
            ("build.example", Some(Purpose::Join), Some("build")),
        ] {
            let (_feed, proxy, authority, profile, returning) =
                back_from(&lobby, std::slice::from_ref(&game), to_build(purpose)).await?;
            let reached = dialed(&proxy, &authority, &profile, &returning, host, servers()).await?;
            assert_eq!(reached, expected, "{host} {purpose:?}");
            if expected.is_none() {
                // The kept seat runs out by itself and blocks no queue ticket.
                let member = returning.member()?;
                assert!(authority.grant(member.player)?.is_some());
                assert!(authority.enqueue_with_position(member, host, &[])?.1.room);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_place_kept_in_a_match_wins_over_the_address_of_a_game() -> anyhow::Result<()> {
        let lobby_port = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let match_port = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let lobby = Backend::ready("lobby", 1, lobby_port.local_addr()?, 5);
        let arena = Backend {
            lobby: false,
            ..Backend::ready("arena", 1, match_port.local_addr()?, 5)
        };
        for host in ["game.example", "play.example"] {
            let (_feed, proxy, authority, profile, returning) =
                back_from(&arena, std::slice::from_ref(&lobby), RuleSet::default()).await?;
            let servers = [("lobby", &lobby_port), ("arena", &match_port)];
            let reached = dialed(&proxy, &authority, &profile, &returning, host, servers).await?;
            assert_eq!(reached, Some("arena"), "{host}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn grants_across_listeners_recheck_access_and_reclaim_only_the_named_seat()
    -> anyhow::Result<()> {
        let authority = Authority::standalone();
        let first = listener(authority.clone()).await?;
        let next = listener(authority.clone()).await?;
        let profile = Profile::offline("Traveler");
        let old = first.switches.register(&profile)?;
        let mut original = first
            .assign(
                RouteRequest {
                    instance: Some("b".into()),
                    ..Default::default()
                },
                login(&old),
            )
            .await?;
        original.seat.redeem().await?;
        original.seat.entering();
        original.seat.confirm(old.member()?.epoch).await?;
        original.seat.established();
        drop(original);
        drop(old);

        let registration = next.switches.register(&profile)?;
        let player = registration.member()?.player;
        let grant = authority
            .grant(player)?
            .ok_or_else(|| anyhow::anyhow!("no grant"))?;
        assert_eq!(grant.replica, "b");
        let attempt = || Attempt {
            grant: Some(&grant),
            ..login(&registration)
        };
        let mut request = RouteRequest {
            purpose: Purpose::Reconnect,
            excluded: vec!["b".into()],
            ..Default::default()
        };
        assert!(next.assign(request.clone(), attempt()).await.is_err());
        request.excluded.clear();
        let recovered = next.assign(request, attempt()).await?;
        assert_eq!(recovered.backend.replica, "b");
        assert!(authority.grant(player)?.is_none());
        Ok(())
    }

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
        let a = proxy.switches.register(&Profile::offline("First"))?;
        let b = proxy.switches.register(&Profile::offline("Second"))?;
        let first = proxy.assign(RouteRequest::default(), login(&a)).await?;
        assert!(first.current());
        assert!(matches!(
            proxy.assign(RouteRequest::default(), login(&b)).await,
            Err(ProxyError::Full)
        ));
        drop(first);
        assert!(
            proxy
                .assign(RouteRequest::default(), login(&b))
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
        let registration = proxy.switches.register(&profile)?;
        let route = proxy.route_request(profile.id, "localhost", Purpose::Join);
        let (target, _) = proxy
            .initial(
                &profile,
                Ipv4Addr::LOCALHOST.into(),
                &registration,
                route,
                None,
            )
            .await?;
        assert!(target.server.is_none());
        let counters = proxy.metrics().render_prometheus();
        assert!(counters.contains("atoll_reservation_held_seats 0"));
        assert!(counters.contains("atoll_routing_rejected_draining_total 2"));
        assert!(counters.contains("atoll_routing_no_destination_total 1"));
        Ok(())
    }
}
