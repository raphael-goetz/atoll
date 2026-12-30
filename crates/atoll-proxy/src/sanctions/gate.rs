//! Verified connection facts stay with the socket. Each candidate gets a
//! separate gate so preparing a move cannot change the active route.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    sync::Arc,
};

use atoll_moderation::policy;
use atoll_types::{
    GroupId, InstanceId, OperationId, PlayerId, Timestamp,
    moderation::{Check, CheckContext, PolicyDecision, SanctionKind},
    players::{PlayerRef, SessionEpoch},
};
use atoll_wire::switch::ClientPacket;
use tokio::{
    sync::{mpsc, watch},
    task::spawn_blocking,
    time::{Instant, sleep},
};

use super::{
    Edge, Failure, Refusal, Request,
    authority::support::Shown,
    door::{self, Entry},
    muted,
    replica::Shared,
    support::{self, Answer, Desk},
};
use crate::{
    Backend, Profile, ProxyError,
    chat::UNAVAILABLE,
    commands,
    control::Registration,
    placement::{PAUSE, RECHECK},
};

pub(super) type Binding = (PlayerRef, SessionEpoch, InstanceId);

pub(crate) struct Identity {
    seats: Option<crate::seats::Seats>,
    live: watch::Sender<CheckContext>,
    shared: Arc<Shared>,
    player: PlayerId,
    holding: InstanceId,
    context: CheckContext,
    // The server and its fallback can both lose their answer for the same
    // epoch. Keep one candidate per destination, even when limbo retries.
    unanswered: BTreeMap<InstanceId, CheckContext>,
}

/// What a player reads when nobody can say whether they may go on.
pub(crate) const UNVERIFIED: &str = "Unable to verify access";

/// The reason in the player's language. The text of a sanction stays as it is.
pub(crate) fn worded(reason: &str, german: bool) -> &str {
    if german && reason == UNVERIFIED {
        "Dein Zugang kann gerade nicht geprüft werden"
    } else {
        reason
    }
}

fn unavailable() -> ProxyError {
    ProxyError::Restricted(UNVERIFIED.into())
}

/// Only silence is worth another question. A conflict means that this session
/// no longer owns the player.
fn failed(failure: Failure) -> ProxyError {
    match failure {
        Failure::Unavailable => ProxyError::Unverified,
        Failure::Gap => unavailable(),
    }
}

// Drop runs even if the outer Java login deadline interrupts the HTTP call.
// The authority serializes cancellation with consumption of this proposal.
struct Opening<'a> {
    edge: &'a Edge,
    seats: &'a crate::seats::Seats,
    player: PlayerId,
    pending: Option<SessionEpoch>,
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let Some(attempt) = self.pending.take() else {
            return;
        };
        let player = self.player;
        let remote = self.edge.shared.remote.clone();
        let network = self.seats.network.clone();
        tokio::spawn(async move {
            if let Some(network) = network {
                network.cancel_login(player, attempt).await;
            } else if remote
                .request::<()>(Request::CancelLogin { player, attempt })
                .await
                .is_err()
            {
                tracing::debug!("Could not cancel an incomplete proxy login");
            }
        });
    }
}

impl Edge {
    pub(crate) async fn login(
        &self,
        profile: &Profile,
        ip: IpAddr,
        transfer: bool,
        cookie: Option<atoll_wire::migration::Cookie>,
        seats: &crate::seats::Seats,
        edition: atoll_types::players::Edition,
    ) -> Result<(Identity, Option<String>), ProxyError> {
        let shared = &self.shared;
        let addresses = policy::address_tokens(&shared.key, shared.network, ip);
        let player = PlayerId(profile.id);
        let previous = shared.known.lock().await.get(&profile.id).cloned();
        if cookie.is_some() && (!transfer || !self.shared_seats) {
            return Err(unavailable());
        }
        let mut opening = Opening {
            edge: self,
            seats,
            player,
            pending: None,
        };
        let proposal = shared
            .remote
            .request::<SessionEpoch>(Request::BeginLogin { player })
            .await;
        let result = if let Ok(attempt) = proposal {
            opening.pending = Some(attempt);
            if let Some(cookie) = cookie {
                shared
                    .remote
                    .request::<Entry<(Binding, String)>>(Request::Migrate {
                        attempt,
                        player,
                        name: profile.name.clone(),
                        addresses: addresses.clone(),
                        cookie: cookie.0,
                    })
                    .await
                    .map(|entry| entry.map(|(binding, host)| (binding, Some(host))))
            } else {
                let login = || Request::Login {
                    attempt,
                    edition,
                    shared: self.shared_seats,
                    player,
                    name: profile.name.clone(),
                    addresses: addresses.clone(),
                };
                let ask = || shared.remote.request::<Entry<Binding>>(login());
                let answer = match ask().await {
                    Err(Failure::Unavailable) => ask().await,
                    other => other,
                };
                answer.map(|entry| entry.map(|binding| (binding, None)))
            }
        } else {
            Err(Failure::Unavailable)
        };
        let ((subject, epoch, holding), host) = match result {
            Ok(Entry::Admitted(binding)) if opening.pending == Some(binding.0.1) => binding,
            Ok(Entry::Refused { known, door, proxy }) => {
                drop(opening);
                let locale = previous.map(|(_, _, locale)| locale).unwrap_or_default();
                let mut context =
                    CheckContext::new(known.unwrap_or_else(PlayerRef::generate), Check::Login);
                context.addresses = addresses;
                context.server = Some(proxy);
                context.group = Some(GroupId::from_ulid(proxy.into_ulid()));
                let german = door::is_german(&locale);
                context.locale = locale;
                // Whoever is banned reads that, invited or not.
                return Err(match verify_for(shared, &context, known).await {
                    Ok(()) | Err(ProxyError::Unverified) => {
                        ProxyError::Restricted(door::text(&door, german, Timestamp::now()).into())
                    }
                    Err(error) => error,
                });
            }
            _ => {
                drop(opening);
                if let Some((subject, holding, locale)) = previous {
                    let mut context = CheckContext::new(subject, Check::Reconnect);
                    context.addresses = addresses;
                    context.locale = locale;
                    context.server = Some(holding);
                    context.group = Some(GroupId::from_ulid(holding.into_ulid()));
                    // Keep the cached explanation even if registration is down.
                    // A previous reference is never proof of current ownership.
                    verify(shared, &context).await?;
                }
                return Err(unavailable());
            }
        };
        let mut context = CheckContext::new(
            subject,
            if transfer {
                Check::Transfer
            } else if previous.is_some() {
                Check::Reconnect
            } else {
                Check::Login
            },
        );
        if let Some((old, _, locale)) = previous
            && old == subject
        {
            context.locale = locale;
        }
        context.epoch = Some(epoch);
        context.addresses = addresses;
        let identity = Identity {
            // Install retryable epoch cleanup before the first await. A
            // failed checkpoint must not strand the receiving listener.
            seats: self.shared_seats.then(|| seats.clone()),
            live: watch::channel(context.clone()).0,
            shared: shared.clone(),
            player,
            holding,
            context,
            unanswered: BTreeMap::new(),
        };
        opening.pending = None;
        drop(opening);
        identity.remember().await;
        identity.checkpoint().await?;
        Ok((identity, host))
    }
}

impl Identity {
    pub(crate) fn member(&self) -> Result<atoll_routing::seats::Member, ProxyError> {
        Ok(atoll_routing::seats::Member {
            player: self.player,
            epoch: self.context.epoch.ok_or_else(unavailable)?,
            reference: Some(self.context.subject),
        })
    }

    pub(crate) async fn checkpoint(&self) -> Result<(), ProxyError> {
        let epoch = self.context.epoch.ok_or_else(unavailable)?;
        self.shared
            .checkpoint(self.player, epoch)
            .await
            .map_err(failed)
    }

    /// The checkpoint for a player whose last transfer had no answer. If the
    /// authority knows a newer epoch, ask for that answer once more.
    pub(crate) async fn settle(&mut self) -> Result<(), ProxyError> {
        let epoch = self.context.epoch.ok_or_else(unavailable)?;
        match self.shared.checkpoint(self.player, epoch).await {
            Err(Failure::Gap) => {}
            result => return result.map_err(failed),
        }
        // Only the destination that won this epoch can replay its binding.
        for (&server, context) in &self.unanswered {
            let answer = self
                .shared
                .remote
                .request::<Binding>(Request::Transfer {
                    follow: None,
                    player: self.player,
                    epoch,
                    server,
                    addresses: context.addresses.clone(),
                })
                .await;
            let (subject, epoch, proxy) = match answer {
                Err(Failure::Gap) => continue,
                result => result.map_err(failed)?,
            };
            if subject != context.subject || proxy != self.holding {
                return Err(unavailable());
            }
            self.context = context.clone();
            self.context.epoch = Some(epoch);
            self.live.send_replace(self.context.clone());
            self.unanswered.clear();
            return self.checkpoint().await;
        }
        Err(unavailable())
    }

    async fn remember(&self) {
        let mut known = self.shared.known.lock().await;
        if known.len() >= 4096
            && let Some(id) = known.keys().next().copied()
        {
            known.remove(&id);
        }
        known.insert(
            self.player.0,
            (
                self.context.subject,
                self.holding,
                self.context.locale.clone(),
            ),
        );
    }

    pub(crate) fn initial(&self) -> Check {
        self.context.check.clone()
    }

    /// Run beside the whole session, including configuration, fallback and
    /// blocked writes. Only this loop claims one-shot effects on this socket.
    pub(crate) fn monitor(
        &self,
        warnings: mpsc::Sender<String>,
    ) -> impl Future<Output = Result<(Refusal, Option<Timestamp>), ProxyError>> + use<> {
        let mut current = self.live.subscribe();
        let mut changes = self.shared.events.subscribe();
        let cache = self.shared.local.clone();
        async move {
            let mut announced = BTreeSet::new();
            loop {
                let mut context = current.borrow_and_update().clone();
                let epoch = context.epoch;
                let subject = context.subject;
                // Without a server yet, a rule about some server or group is
                // not a reason. The destination's own check decides on that.
                let placed = context.server.is_some();
                context.check = Check::Live;
                let german = door::is_german(&context.locale);
                let local = cache.clone();
                let (decision, issued, home, mutes) = spawn_blocking(move || {
                    let mut local = local.blocking_lock();
                    let now = Timestamp::now();
                    let decision = local
                        .cache
                        .check(&context, now)
                        .map_err(|_| ProxyError::Cache)?;
                    let mutes: Vec<_> = local
                        .cache
                        .mutes(&context, now)
                        .into_iter()
                        .map(|mute| (mute.id, muted::started(&mute, now, german)))
                        .collect();
                    let issued = decision
                        .policy
                        .effects
                        .iter()
                        .filter(|e| e.blocks)
                        .filter_map(|e| local.decisions.get(&e.id).copied())
                        .max();
                    let home = epoch
                        .filter(|epoch| local.home.contains(epoch))
                        .and(local.door.clone());
                    Ok::<_, ProxyError>((decision, issued, home, mutes))
                })
                .await
                .map_err(|_| ProxyError::Cache)??;
                // A transfer can complete while the durable claim is pending.
                // Never let an old epoch's kick evict the replacement.
                let ended = if placed {
                    !decision.policy.allowed
                } else {
                    decision.policy.effects.iter().any(|effect| {
                        effect.blocks && !matches!(effect.kind, SanctionKind::Confine { .. })
                    })
                };
                if current.borrow().epoch == epoch && ended {
                    return Ok((Refusal::policy(&decision, Some(subject)), issued));
                }
                if current.borrow().epoch == epoch
                    && let Some(door) = home
                {
                    return Ok((door::text(&door, german, Timestamp::now()).into(), None));
                }
                for effect in decision.policy.effects {
                    if effect.kind == SanctionKind::Warn {
                        warnings
                            .try_send(effect.message)
                            .map_err(|_| ProxyError::Limit)?;
                    }
                }
                // The language is known once a server has the player. A full
                // queue is no reason to end the session, the answer to the
                // next attempt says the same.
                for (id, line) in mutes {
                    if placed && announced.insert(id) && warnings.try_send(line).is_err() {
                        tracing::debug!("Mute notice dropped");
                    }
                }
                tokio::select! {
                    result = changes.changed() => result.map_err(|_| ProxyError::Cache)?,
                    result = current.changed() => result.map_err(|_| ProxyError::Denied)?,
                }
            }
        }
    }
}

impl Drop for Identity {
    fn drop(&mut self) {
        if let Some(epoch) = self.context.epoch {
            let remote = self.shared.remote.clone();
            let player = self.player;
            let seats = self.seats.take();
            tokio::spawn(async move {
                if let Some(seats) = seats
                    && let Some(network) = &seats.network
                {
                    let _ = seats.settled(player).await;
                    network.close(player, epoch).await;
                    return;
                }
                if remote
                    .request::<()>(Request::Disconnect { player, epoch })
                    .await
                    .is_err()
                {
                    tracing::debug!("Could not retire proxy epoch at authority");
                }
            });
        }
    }
}

struct Route {
    player: PlayerId,
    follow: Option<atoll_types::social::FollowRequest>,
    shared: Arc<Shared>,
    context: CheckContext,
    live: watch::Sender<CheckContext>,
}

#[derive(Default)]
pub(crate) struct Gate(Option<Route>);

impl Gate {
    pub(crate) fn new(
        identity: Option<&Identity>,
        backend: Option<&Backend>,
        action: Check,
    ) -> Self {
        Self(identity.map(|identity| {
            let mut context = identity.live.borrow().clone();
            context.check = action;
            (context.group, context.server) = match backend {
                Some(b) => (b.group, b.instance),
                None => (
                    Some(GroupId::from_ulid(identity.holding.into_ulid())),
                    Some(identity.holding),
                ),
            };
            Route {
                player: identity.player,
                follow: None,
                shared: identity.shared.clone(),
                context,
                live: identity.live.clone(),
            }
        }))
    }

    pub(crate) fn action(&self) -> Check {
        self.0
            .as_ref()
            .map_or(Check::Reconnect, |route| route.context.check.clone())
    }

    pub(crate) async fn verify(&self) -> Result<(), ProxyError> {
        if let Some(route) = &self.0 {
            verify(&route.shared, &route.context).await?;
        }
        Ok(())
    }

    /// The same for a player who is on the way already. This proxy is behind
    /// for a moment after every new decision of the network, which is no
    /// reason to send anybody back.
    pub(crate) async fn settled(&self) -> Result<(), ProxyError> {
        let deadline = Instant::now() + PAUSE;
        loop {
            match self.verify().await {
                Err(ProxyError::Unverified) if Instant::now() < deadline => sleep(RECHECK).await,
                result => return result,
            }
        }
    }

    /// The backend has accepted this player. Rotate the registry epoch before
    /// exposing Join Game or an actionable destination to a staff caller.
    pub(crate) async fn arrive(
        &mut self,
        registration: &mut Registration,
        locale: &str,
    ) -> Result<(), ProxyError> {
        if let Some(route) = &mut self.0 {
            route.context.locale = locale.to_owned();
        }
        self.settled().await?;
        let Some(route) = &mut self.0 else {
            return Ok(());
        };
        let identity = registration.identity.as_mut().ok_or(ProxyError::Denied)?;
        let context = &mut route.context;
        let server = context.server.ok_or_else(unavailable)?;
        // Only a fresh login is already in limbo. A pending first transfer
        // can still run after the last checkpoint, so fence it with a new epoch.
        if server != identity.holding
            || identity.context.server.is_some()
            || !identity.unanswered.is_empty()
        {
            let (player, follow) = (identity.player, route.follow);
            let addresses = context.addresses.clone();
            let transfer = |epoch| Request::Transfer {
                follow,
                player,
                epoch,
                server,
                addresses: addresses.clone(),
            };
            let remote = &route.shared.remote;
            let earlier = !identity.unanswered.is_empty();
            identity.unanswered.insert(server, context.clone());
            let epoch = identity.context.epoch.ok_or_else(unavailable)?;
            let mut answer = remote.request::<Binding>(transfer(epoch)).await;
            // An earlier transfer without an answer can be carried out late,
            // after the checkpoint has still seen the old epoch.
            if matches!(answer, Err(Failure::Gap)) && earlier {
                identity.unanswered.remove(&server);
                identity.settle().await?;
                identity.unanswered.insert(server, context.clone());
                let epoch = identity.context.epoch.ok_or_else(unavailable)?;
                answer = remote.request::<Binding>(transfer(epoch)).await;
            }
            let (subject, epoch, proxy) = answer.map_err(failed)?;
            if subject != context.subject || proxy != identity.holding {
                return Err(unavailable());
            }
            context.epoch = Some(epoch);
        }
        identity.unanswered.clear();
        identity.context = context.clone();
        identity.live.send_replace(context.clone());
        identity.remember().await;
        self.settled().await?;
        let Some(Route { context, .. }) = &self.0 else {
            return Ok(());
        };
        registration.publish(context.subject, context.epoch.ok_or_else(unavailable)?);
        Ok(())
    }

    pub(crate) fn epoch(&self) -> Option<SessionEpoch> {
        self.0.as_ref()?.context.epoch
    }

    pub(crate) fn bind_follow(&mut self, follow: atoll_auth::players::game::Follow) -> bool {
        let Some(route) = &mut self.0 else {
            return false;
        };
        if route.context.epoch != Some(follow.request.follower_epoch)
            || route.context.server != Some(follow.server)
        {
            return false;
        }
        route.follow = Some(follow.request);
        true
    }

    pub(crate) async fn check_follow(&self, follow: atoll_auth::players::game::Follow) -> bool {
        let Some(route) = &self.0 else {
            return false;
        };
        let epoch = follow.request.follower_epoch;
        self.epoch() == Some(epoch)
            && route
                .shared
                .remote
                .request::<()>(Request::Follow {
                    player: route.player,
                    epoch,
                    follow,
                })
                .await
                .is_ok()
    }

    /// Only newly visible contacts need this extra round trip. A batch can
    /// wait in the relay while a block, expiry or revocation invalidates it.
    pub(crate) async fn current_inbox(&self) -> Option<atoll_auth::players::game::Inbox> {
        let route = self.0.as_ref()?;
        let epoch = self.epoch()?;
        let query = super::social::Query {
            player: route.player,
            epoch,
            activity: None,
            after: None,
        };
        let result = route
            .shared
            .remote
            .request::<super::social::Reports>(Request::Inbox {
                queries: vec![query],
            })
            .await
            .ok()?;
        result
            .into_iter()
            .find(|(player, current, _, _)| *player == route.player && *current == epoch)?
            .3
    }

    pub(crate) async fn social(
        &self,
        command: atoll_auth::players::game::Command,
    ) -> Option<String> {
        let route = self.0.as_ref()?;
        let epoch = self.epoch()?;
        route
            .shared
            .remote
            .request(Request::Command {
                player: route.player,
                epoch,
                command,
            })
            .await
            .ok()
    }

    /// Run final chat dispatch against the synchronized edge cache.
    pub(crate) async fn with_enforcement<T>(
        &self,
        dispatch: impl FnOnce(&CheckContext, atoll_chat::Enforcement<'_>) -> T,
    ) -> Option<T> {
        let route = self.0.as_ref()?;
        let mut local = route.shared.local.lock().await;
        Some(dispatch(
            &route.context,
            atoll_chat::Enforcement::Edge(&mut local.cache),
        ))
    }

    /// Why this player cannot write in a channel, if a mute of their own is
    /// the reason. Everything else keeps the neutral answer.
    pub(crate) async fn muted(&self, channel: &str) -> Option<String> {
        let context = &self.0.as_ref()?.context;
        let now = Timestamp::now();
        let local = self.0.as_ref()?.shared.local.lock().await;
        let german = context.locale.starts_with("de_");
        muted::refused(&local.cache.mutes(context, now), channel, now, german)
    }

    /// Ask for one authorized audience using the live sender epoch.
    pub(crate) async fn chat_audience(
        &self,
        action: atoll_types::social::AudienceAction,
        candidates: std::collections::BTreeSet<atoll_types::players::PlayerRef>,
    ) -> Option<crate::chat::Access> {
        let route = self.0.as_ref()?;
        let epoch = self.epoch()?;
        route
            .shared
            .remote
            .request(Request::ChatAudience {
                player: route.player,
                epoch,
                action,
                candidates,
            })
            .await
            .ok()
    }

    /// Session proof for a relayed message from this player.
    pub(crate) fn relay_identity(&self) -> Option<(PlayerId, SessionEpoch)> {
        Some((self.0.as_ref()?.player, self.epoch()?))
    }

    /// The games open to this player at this moment.
    pub(crate) async fn games(&self) -> Option<atoll_auth::players::play::OpenGames> {
        let route = self.0.as_ref()?;
        let epoch = self.epoch()?;
        route
            .shared
            .remote
            .request(Request::Games {
                player: route.player,
                epoch,
                arrived: false,
            })
            .await
            .ok()
    }

    /// Resolve a visible player on another proxy by name.
    pub(crate) async fn lookup(&self, name: &str) -> Option<PlayerRef> {
        let route = self.0.as_ref()?;
        let epoch = self.epoch()?;
        route
            .shared
            .remote
            .request::<Option<PlayerRef>>(Request::ChatLookup {
                player: route.player,
                epoch,
                name: name.into(),
            })
            .await
            .ok()
            .flatten()
    }

    /// Handle `/appeal` before any sanction check, so a muted or confined
    /// player can still appeal. Returns the reply for an appeal command.
    pub(crate) async fn appeal(&self, packet: ClientPacket<'_>) -> Option<String> {
        let (ClientPacket::Command(command) | ClientPacket::ChatCommand(command)) = packet else {
            return None;
        };
        let command = match super::authority::appeal::parse(command)? {
            Ok(command) => command,
            Err(usage) => return Some(usage.into()),
        };
        let Some(route) = self.0.as_ref() else {
            return Some("Appeals are unavailable on this server.".into());
        };
        let Some(epoch) = self.epoch() else {
            return Some("Appeals are unavailable right now. Try again later.".into());
        };
        let reply = route
            .shared
            .remote
            .request(Request::Appeal {
                player: route.player,
                epoch,
                command,
            })
            .await
            .ok();
        Some(reply.unwrap_or_else(|| "Appeal not accepted. Try again later.".into()))
    }

    /// Handle `/support` in the same place and for the same reason. Returns
    /// the reply, and what to pass to [Self::support_shown] once it is sent.
    pub(crate) async fn support(
        &self,
        packet: ClientPacket<'_>,
        german: bool,
        desk: &mut Desk,
    ) -> Option<(String, Option<Shown>)> {
        let (ClientPacket::Command(command) | ClientPacket::ChatCommand(command)) = packet else {
            return None;
        };
        let body = support::parse(command)?;
        if !desk.allow(std::time::Instant::now()) {
            let answer = Answer::Refused(atoll_types::ErrorCode::RateLimited);
            return Some((support::text(&answer, german), None));
        }
        let unavailable = Some((support::unavailable(german).into(), None));
        let (Some(route), Some(epoch)) = (self.0.as_ref(), self.epoch()) else {
            return unavailable;
        };
        // A lost answer is asked for again under the same key, which never
        // stores the message twice.
        let key = OperationId::generate();
        for _ in 0..2 {
            let request = Request::Support {
                player: route.player,
                epoch,
                key,
                body: body.clone(),
            };
            if let Ok(answer) = route.shared.remote.request::<Answer>(request).await {
                return Some((support::text(&answer, german), support::proof(&answer)));
            }
        }
        unavailable
    }

    /// Report a conversation that was shown on request, without making the
    /// session wait for it.
    pub(crate) fn support_shown(&self, shown: Shown) {
        if let Some(route) = &self.0 {
            let remote = route.shared.remote.clone();
            tokio::spawn(async move { support::acknowledge(&remote, shown).await });
        }
    }

    /// File a report for this exact session with frozen evidence.
    pub(crate) async fn report(
        &self,
        subject: atoll_types::players::PlayerRef,
        reason: &str,
        statement: atoll_types::CaseId,
        evidence: Vec<atoll_types::chat::CaseSnapshot>,
    ) -> Option<atoll_moderation::cases::Filed> {
        let route = self.0.as_ref()?;
        let epoch = self.epoch()?;
        route
            .shared
            .remote
            .request(Request::Report {
                player: route.player,
                epoch,
                subject,
                reason: reason.into(),
                statement,
                evidence,
            })
            .await
            .ok()
    }

    /// Keep the viewer language current even when settings change in play.
    pub(crate) fn set_locale(&mut self, locale: &str) {
        if let Some(route) = &mut self.0
            && route.context.locale != locale
        {
            route.context.locale = locale.to_owned();
            route
                .live
                .send_modify(|current| current.locale = locale.to_owned());
        }
    }

    /// A denied packet is consumed locally. Never re-sign, rewrite or send
    /// even a prefix of its original bytes to the backend.
    pub(crate) async fn blocked(
        &self,
        packet: ClientPacket<'_>,
        locale: &str,
    ) -> Result<Option<String>, ProxyError> {
        let Some(route) = &self.0 else {
            return Ok(None);
        };
        let action = match packet {
            ClientPacket::Chat => Check::Chat {
                channel: "public".into(),
            },
            ClientPacket::Command(command) | ClientPacket::ChatCommand(command) => {
                commands::check(command, &route.shared.channels)
            }
            _ => return Ok(None),
        };
        let mut context = route.context.clone();
        context.check = action;
        context.locale = locale.to_owned();
        let now = Timestamp::now();
        let mut local = route.shared.local.lock().await;
        let decision = local
            .cache
            .check(&context, now)
            .map_err(|_| ProxyError::Cache)?;
        if decision.policy.allowed {
            return Ok(None);
        }
        // Only mutes stand in the way, so say where and for how long.
        let blocking = || decision.policy.effects.iter().filter(|e| e.blocks);
        if let Check::Chat { channel }
        | Check::Command {
            channel: Some(channel),
        } = &context.check
            && blocking().all(|e| matches!(e.kind, SanctionKind::Mute { .. }))
        {
            let own = muted::refused(
                &local.cache.mutes(&context, now),
                channel,
                now,
                locale.starts_with("de_"),
            );
            // The mute of somebody else behind the same address is theirs.
            return Ok(Some(own.unwrap_or_else(|| UNAVAILABLE.into())));
        }
        Ok(Some(Refusal::policy(&decision, None).message))
    }
}

pub(super) async fn verify(shared: &Shared, context: &CheckContext) -> Result<(), ProxyError> {
    // A previous binding can explain a refusal during an outage. Only a
    // current registration or the authority's fresh door reply proves who
    // may see a code.
    verify_for(shared, context, context.epoch.map(|_| context.subject)).await
}

async fn verify_for(
    shared: &Shared,
    context: &CheckContext,
    verified: Option<PlayerRef>,
) -> Result<(), ProxyError> {
    if context.group.is_none() || context.server.is_none() {
        return Err(unavailable());
    }
    let mut local = shared.local.lock().await;
    let decision = local
        .cache
        .check(context, Timestamp::now())
        .map_err(|_| ProxyError::Cache)?;
    let PolicyDecision {
        allowed,
        incomplete,
        effects,
    } = &decision.policy;
    if !allowed {
        // An outdated cache refuses everybody. That is no decision about this
        // player, unless there is one besides.
        if decision.unverified && !incomplete && effects.iter().all(|effect| !effect.blocks) {
            return Err(ProxyError::Unverified);
        }
        return Err(ProxyError::Restricted(Refusal::policy(&decision, verified)));
    }
    if local.catching_up() {
        return Err(ProxyError::Unverified);
    }
    Ok(())
}
