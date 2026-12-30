//! Control-host adapter for trusted edge replicas. The operation registry
//! remains the only writer of sanctions. The authenticated server credential
//! determines which proxy may report a connection or advance its epoch.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use atoll_auth::{
    Authenticator, Scope,
    players::{
        Arrival, PlayerSession, Refusal, Subject,
        game::{Command, Follow},
    },
};
use atoll_moderation::{
    decisions,
    feed::{Feed, Page, Projection},
};
use atoll_ops::{
    Applied, AuditSink, Principal, PrincipalKind, Risk,
    access::{self, Door},
    audit::{AuditMetadata, AuditRow, Outcome, resource_target},
};
use atoll_routing::seats::Claim;
use atoll_store::{EventStream, ReadTransaction, Storage, Store, WriteTransaction};
use atoll_types::{
    ApiError, ErrorCode, InstanceId, NetworkId, OperationId, PlayerId, Timestamp, TokenId,
    moderation::{AddressRange, SanctionId, SanctionKind},
    players::{Destination, PlayerRef, Profile, SessionEpoch},
    sanctions::Explain,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::{sync::Semaphore, task::spawn_blocking, time::timeout};

use super::{
    door::{Doorway, Entry},
    social::Query,
};
pub(crate) mod appeal;
pub(crate) mod cluster;
mod logins;
pub(crate) mod relay;
pub(crate) mod support;

const READ: &str = "moderation.read";
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
/// Lists of open games worked out at the same time. Any other request for one
/// is refused at once, so logins always find a free worker.
const LISTS: usize = 4;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Cluster(Box<cluster::Operation>),
    Read {
        after: u64,
        wait_ms: u64,
    },
    Snapshot,
    ChatConfig {
        revision: u64,
        wait: bool,
    },
    /// Erased players that no evidence buffer may hold.
    ChatErasures,
    BeginLogin {
        player: PlayerId,
    },
    CancelLogin {
        player: PlayerId,
        attempt: SessionEpoch,
    },
    Migrate {
        attempt: SessionEpoch,
        player: PlayerId,
        name: String,
        addresses: BTreeSet<AddressRange>,
        cookie: [u8; 32],
    },
    Login {
        attempt: SessionEpoch,
        #[serde(default)]
        edition: atoll_types::players::Edition,
        #[serde(default)]
        shared: bool,
        player: PlayerId,
        name: String,
        addresses: BTreeSet<AddressRange>,
    },
    Checkpoint {
        player: PlayerId,
        epoch: SessionEpoch,
        after: u64,
    },
    Command {
        player: PlayerId,
        epoch: SessionEpoch,
        command: Command,
    },
    Inbox {
        queries: Vec<Query>,
    },
    Follow {
        player: PlayerId,
        epoch: SessionEpoch,
        follow: Follow,
    },
    Transfer {
        #[serde(default)]
        follow: Option<atoll_types::social::FollowRequest>,
        player: PlayerId,
        epoch: SessionEpoch,
        server: InstanceId,
        addresses: BTreeSet<AddressRange>,
    },
    Disconnect {
        player: PlayerId,
        epoch: SessionEpoch,
    },
    ChatAudience {
        player: PlayerId,
        epoch: SessionEpoch,
        action: atoll_types::social::AudienceAction,
        candidates: BTreeSet<PlayerRef>,
    },
    ChatRelay {
        messages: Vec<relay::Outgoing>,
    },
    ChatInbox {
        after: Option<u64>,
        wait: bool,
    },
    ChatLookup {
        player: PlayerId,
        epoch: SessionEpoch,
        name: String,
    },
    Observe {
        wait: bool,
    },
    ObserveReport {
        staff: PlayerRef,
        started: Timestamp,
        report: atoll_moderation::observe::Signal,
    },
    Moves {
        wait: bool,
    },
    Moved {
        done: atoll_auth::players::menus::MenuMove,
        outcome: atoll_types::social::MoveOutcome,
    },
    Appeal {
        player: PlayerId,
        epoch: SessionEpoch,
        command: appeal::Appeal,
    },
    /// Send a message to staff, or without a body ask for the conversation.
    Support {
        player: PlayerId,
        epoch: SessionEpoch,
        key: OperationId,
        body: Option<String>,
    },
    /// Wait a moment for staff replies to the players of this proxy.
    SupportQueue,
    SupportShown(support::Shown),
    SupportUnread {
        player: PlayerId,
        epoch: SessionEpoch,
    },
    /// The games open to a player, for `/play`.
    Games {
        player: PlayerId,
        epoch: SessionEpoch,
        /// The player just arrived. Say whether to name the games unasked.
        arrived: bool,
    },
    /// Whether a round that has not ended still counts on a player.
    Round {
        player: PlayerId,
        epoch: SessionEpoch,
    },
    Report {
        player: PlayerId,
        epoch: SessionEpoch,
        subject: PlayerRef,
        reason: String,
        statement: atoll_types::CaseId,
        evidence: Vec<atoll_types::chat::CaseSnapshot>,
    },
}

#[derive(Serialize, Deserialize)]
pub(super) struct Delivery<T> {
    pub view: T,
    pub decisions: BTreeMap<SanctionId, Timestamp>,
    pub door: Option<Doorway>,
}

struct Host {
    cluster: Option<cluster::Cluster>,
    auth: Authenticator,
    feed: Feed,
    store: Store,
    network: NetworkId,
    proxies: BTreeMap<TokenId, InstanceId>,
    local: Option<(InstanceId, [u8; 32])>,
    // Login on any proxy supersedes the player's previous handle. Keep the
    // proof in-process and serialize its replacement with registry updates.
    sessions: Mutex<BTreeMap<PlayerId, PlayerSession>>,
    attempts: Mutex<logins::Attempts>,
    relay: Mutex<relay::Relay>,
    relay_wake: tokio::sync::Notify,
    closing: Mutex<Option<(Door, Instant)>>,
    lists: Arc<Semaphore>,
}

/// Mount the enforcement feed and proxy session reports at POST /sanctions
/// beside a control plane using the same store and network. Serve only over
/// loopback or TLS. Bind each trusted proxy's server token ID explicitly.
/// The token must have the network's `moderation.read` grant. Each request's
/// `x-atoll-network` must match this host's network. A host restart requires
/// a new authenticated login before a proxy can report a transfer.
pub fn authority(
    store: Store,
    network: NetworkId,
    proxies: BTreeMap<TokenId, InstanceId>,
) -> Router {
    router(Host::new(store, network, proxies))
}

/// Mount the same authority for one bundled proxy on a loopback listener.
/// The returned bearer is private to this router's lifetime, including
/// first startup before any staff account exists.
pub fn local_authority(store: Store, network: NetworkId, proxy: InstanceId) -> (Router, String) {
    let auth = Authenticator::new(store.clone());
    local_authority_with(auth, store, network, proxy)
}

/// [`local_authority`] with the authenticator of the management API in the
/// same process. Only then do clicks that servers hand to the API reach this
/// proxy, because the two share the clicks in progress.
pub fn local_authority_with(
    auth: Authenticator,
    store: Store,
    network: NetworkId,
    proxy: InstanceId,
) -> (Router, String) {
    let token = hex::encode(rand::random::<[u8; 32]>());
    let mut host = Host::with_auth(auth, store, network, BTreeMap::new());
    host.local = Some((proxy, Sha256::digest(token.as_bytes()).into()));
    (router(host), token)
}

fn router(host: Host) -> Router {
    shared_router(Arc::new(host))
}
fn shared_router(host: Arc<Host>) -> Router {
    Router::new()
        .route("/sanctions", post(handle))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .with_state(host)
}

fn status(error: ApiError) -> StatusCode {
    match error.code {
        ErrorCode::Conflict => StatusCode::CONFLICT,
        ErrorCode::InvalidInput => StatusCode::BAD_REQUEST,
        ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
        ErrorCode::Forbidden => StatusCode::FORBIDDEN,
        _ => UNAVAILABLE,
    }
}

fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

fn encode(value: impl Serialize) -> Result<Response, StatusCode> {
    let bytes = serde_json::to_vec(&value).map_err(|_| UNAVAILABLE)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}

async fn handle(
    State(host): State<Arc<Host>>,
    headers: HeaderMap,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<Response, StatusCode> {
    let Json(request) = body.map_err(|_| StatusCode::BAD_REQUEST)?;
    let verifier = host.clone();
    let (principal, proxy) = spawn_blocking(move || verifier.authenticate(headers))
        .await
        .map_err(|_| UNAVAILABLE)??;

    // Never hold a storage transaction or a worker while the journal is idle.
    // A timeout still requires a fresh authority read, including the head.
    if let Request::ChatConfig {
        revision,
        wait: true,
    } = request
    {
        wait_for_chat(&host, revision).await?;
    }
    if let Request::ChatInbox {
        after: Some(after),
        wait: true,
    } = request
    {
        host.wait_for_relay(proxy, after).await;
    }
    if let Request::Observe { wait: true } = request {
        wait_for_observation(&host).await?;
    }
    if let Request::SupportQueue = request {
        support::wait(&host).await?;
    }
    if let Request::Moves { wait: true } = request {
        host.auth.wait_for_clicks().await;
    }
    let mut page = None;
    if let Request::Read { after, wait_ms } = &request
        && *wait_ms != 0
    {
        let mut subscription = host.feed.subscribe(*after);
        let wait = Duration::from_millis((*wait_ms).min(10_000));
        if let Ok(result) = timeout(wait, subscription.recv()).await {
            page = Some(result.map_err(status)?);
        }
    }
    let place = match request {
        Request::Games { .. } => {
            let place = host.lists.clone().try_acquire_owned();
            Some(place.map_err(|_| StatusCode::TOO_MANY_REQUESTS)?)
        }
        _ => None,
    };
    spawn_blocking(move || {
        // The work goes on when the proxy hangs up, and so does its place.
        let _place = place;
        host.respond(principal, proxy, request, page)
    })
    .await
    .map_err(|_| UNAVAILABLE)?
}

// Read the cursor and the head together. A racing update either changes the
// head or wakes the subscription. Always reconcile from storage on timeout.
async fn wait_for_chat(host: &Host, revision: u64) -> Result<(), StatusCode> {
    let network = host.network;
    let store = host.store.clone();
    let (tail, current) = spawn_blocking(move || {
        store.read(|tx| {
            Ok((
                tx.outbox_tail()?,
                atoll_chat::config::load(tx, network)?.revision,
            ))
        })
    })
    .await
    .map_err(|_| UNAVAILABLE)?
    .map_err(|_| UNAVAILABLE)?;
    if current != revision {
        return Ok(());
    }
    let mut changes = host.store.subscribe_from(tail);
    let scope = format!("network:{network}");
    let changed = async {
        loop {
            let event = changes
                .recv()
                .await
                .map_err(|_| UNAVAILABLE)?
                .ok_or(UNAVAILABLE)?;
            if event.topic == Applied::TOPIC
                && event.payload["operation"] == "chat.config.update"
                && event.payload["scope"] == scope
            {
                return Ok(());
            }
        }
    };
    timeout(Duration::from_secs(1), changed)
        .await
        .unwrap_or(Ok(()))
}

// Wake when a staff member starts or stops an observation. Timeouts, moved
// targets and reconnects are found by the authority read that follows.
async fn wait_for_observation(host: &Host) -> Result<(), StatusCode> {
    let store = host.store.clone();
    let auth = host.auth.clone();
    let network = host.network;
    let (tail, running) = spawn_blocking(move || {
        let tail = store.read(|tx| tx.outbox_tail())?;
        Ok::<_, ApiError>((tail, auth.observations_running(network)?))
    })
    .await
    .map_err(|_| UNAVAILABLE)?
    .map_err(|_| UNAVAILABLE)?;
    let mut changes = host.store.subscribe_from(tail);
    let scope = format!("network:{network}");
    let changed = async {
        loop {
            let event = changes
                .recv()
                .await
                .map_err(|_| UNAVAILABLE)?
                .ok_or(UNAVAILABLE)?;
            if event.topic == Applied::TOPIC
                && event.payload["operation"]
                    .as_str()
                    .is_some_and(|name| matches!(name, "observe.start" | "observe.stop"))
                && event.payload["scope"] == scope
            {
                return Ok(());
            }
        }
    };
    let limit = Duration::from_millis(if running { 500 } else { 2_000 });
    timeout(limit, changed).await.unwrap_or(Ok(()))
}

impl Host {
    fn new(store: Store, network: NetworkId, proxies: BTreeMap<TokenId, InstanceId>) -> Self {
        Self::with_auth(Authenticator::new(store.clone()), store, network, proxies)
    }

    fn with_auth(
        auth: Authenticator,
        store: Store,
        network: NetworkId,
        proxies: BTreeMap<TokenId, InstanceId>,
    ) -> Self {
        Self {
            cluster: None,
            auth,
            feed: Feed::new(store.clone(), network),
            store,
            network,
            proxies,
            local: None,
            sessions: Mutex::default(),
            attempts: Mutex::default(),
            relay: Mutex::default(),
            relay_wake: tokio::sync::Notify::new(),
            closing: Mutex::default(),
            lists: Arc::new(Semaphore::new(LISTS)),
        }
    }

    fn authenticate(&self, headers: HeaderMap) -> Result<(Principal, InstanceId), StatusCode> {
        let (_, secret) = single_header(&headers, header::AUTHORIZATION.as_str())
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .ok_or(StatusCode::UNAUTHORIZED)?;
        // A misconfigured edge must never join a session from another
        // network against its own still-fresh cached policy.
        if single_header(&headers, "x-atoll-network")
            .and_then(|value| value.parse::<NetworkId>().ok())
            != Some(self.network)
        {
            return Err(StatusCode::FORBIDDEN);
        }
        if let Some((proxy, verifier)) = self.local {
            if !bool::from(verifier.ct_eq(Sha256::digest(secret.as_bytes()).as_slice())) {
                return Err(StatusCode::UNAUTHORIZED);
            }
            let mut principal = Principal::new("local-proxy", [READ]);
            principal.scope = format!("network:{}", self.network);
            return Ok((principal, proxy));
        }
        let principal = self
            .auth
            .authenticate_snapshot(
                secret,
                PrincipalKind::Server,
                Some(Scope::Network(self.network)),
            )
            .map_err(status)?;
        let proxy = principal
            .credential()
            .and_then(|id| self.proxies.get(&id).copied())
            .filter(|_| principal.allows(READ))
            .ok_or(StatusCode::FORBIDDEN)?;
        Ok((principal, proxy))
    }

    fn respond(
        &self,
        principal: Principal,
        proxy: InstanceId,
        request: Request,
        page: Option<Page>,
    ) -> Result<Response, StatusCode> {
        if !principal.allows(READ) {
            return Err(StatusCode::FORBIDDEN);
        }
        let response = match request {
            Request::ChatConfig { revision, .. } => {
                let config = self
                    .store
                    .read(|tx| Ok(atoll_chat::config::load(tx, self.network)?))
                    .map_err(|_| UNAVAILABLE)?;
                if config.revision < revision {
                    return Err(StatusCode::CONFLICT);
                }
                encode((config.revision > revision).then_some(config))?
            }
            Request::ChatErasures => {
                let erased = self
                    .store
                    .read(|tx| Ok(atoll_chat::privacy::erased(tx, self.network)?))
                    .map_err(|_| UNAVAILABLE)?;
                self.relay.lock().map_err(|_| UNAVAILABLE)?.forget(&erased);
                encode(erased)?
            }
            Request::Cluster(op) => self
                .cluster
                .as_ref()
                .ok_or(StatusCode::FORBIDDEN)?
                .dispatch(self, proxy, *op)?,
            Request::Read { after, .. } => {
                let view = match page {
                    Some(page) => page,
                    None => self.feed.deltas(after).map_err(status)?,
                };
                let decisions = self.times(view.changes.iter().map(|change| &change.projection))?;
                encode(Delivery {
                    view,
                    decisions,
                    door: Some(self.doorway(proxy)?),
                })?
            }
            Request::Snapshot => {
                let view = self.feed.snapshot().map_err(status)?;
                let decisions = self.times(view.policies.values())?;
                encode(Delivery {
                    view,
                    decisions,
                    door: Some(self.doorway(proxy)?),
                })?
            }
            Request::Checkpoint {
                player,
                epoch,
                after,
            } => {
                let session = {
                    let sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
                    owner(sessions.get(&player), proxy, epoch)?.clone()
                };
                if let Some(cluster) = &self.cluster {
                    cluster.check(proxy, player, epoch)?;
                }
                self.auth.player_context(&session).map_err(status)?;
                encode(self.feed.deltas(after).map_err(status)?.head)?
            }
            Request::BeginLogin { player } => encode(self.begin_login(proxy, player)?)?,
            Request::Login {
                attempt,
                edition,
                shared,
                player,
                name,
                addresses,
            } => {
                if shared != self.cluster.is_some() {
                    return Err(StatusCode::FORBIDDEN);
                }
                let subject = Subject {
                    network: self.network,
                    player,
                };
                // Ask first, so a stranger costs no write. The transaction
                // below decides again.
                let refusal = || self.auth.door_refusal(subject, &name).map_err(status);
                if let Some(refusal) = refusal()? {
                    return encode(refused(refusal, proxy));
                }
                let binding = self.attach(
                    &principal,
                    proxy,
                    player,
                    addresses,
                    Some(&name),
                    |current| {
                        // The first reply can be lost even across a restart.
                        // Only the same listener can ask for that initial epoch.
                        if let Some(session) = current.filter(|s| s.session().epoch == attempt) {
                            owner(Some(session), proxy, attempt)?;
                            if session.edition() != edition {
                                return Err(StatusCode::FORBIDDEN);
                            }
                            self.auth
                                .check_login_attempt(session, &name)
                                .map_err(status)?;
                            return Ok((session.clone(), None));
                        }
                        let attempt = self.take_login(proxy, player, attempt)?;
                        if let Some(cluster) = &self.cluster {
                            cluster.login(proxy, player, None)?;
                        }
                        self.auth
                            .player_login_attempt(
                                subject,
                                Profile {
                                    name: name.clone(),
                                    skin: None,
                                },
                                destination(proxy, proxy),
                                attempt.with_edition(edition),
                                Arrival::New,
                            )
                            .map(|session| (session, None))
                            .map_err(status)
                    },
                );
                if matches!(binding, Err(StatusCode::FORBIDDEN))
                    && let Some(refusal) = refusal()?
                {
                    return encode(refused(refusal, proxy));
                }
                return encode(binding?);
            }
            Request::Migrate {
                attempt,
                player,
                name,
                addresses,
                cookie,
            } => {
                let cluster = self.cluster.as_ref().ok_or(StatusCode::FORBIDDEN)?;
                let mut host = None;
                let subject = Subject {
                    network: self.network,
                    player,
                };
                // This visit has passed the door once. It ends here only if
                // the owner has sent this person home since.
                if let Some(refusal) = self.auth.sent_home(subject).map_err(status)? {
                    return encode(refused(refusal, proxy));
                }
                let binding =
                    self.attach(&principal, proxy, player, addresses, Some(&name), |_| {
                        // A pre-consumption TOO_EARLY leaves the proposal
                        // intact for the same listener to present again.
                        self.check_login(proxy, player, attempt)?;
                        let (original, grant) = cluster.consume(proxy, player, cookie)?;
                        let attempt = self.take_login(proxy, player, attempt)?;
                        host = Some(original);
                        self.auth
                            .player_login_attempt(
                                subject,
                                Profile {
                                    name: name.clone(),
                                    skin: None,
                                },
                                destination(proxy, proxy),
                                attempt,
                                Arrival::Continued,
                            )
                            .map(|session| (session, grant))
                            .map_err(status)
                    })?;
                return encode((binding, host.ok_or(UNAVAILABLE)?));
            }
            Request::Command {
                player,
                epoch,
                command,
            } => {
                let session = self.session(&principal, proxy, player, epoch)?;
                let message = self
                    .auth
                    .game_command(&session, command)
                    .map_err(|_| StatusCode::FORBIDDEN)?;
                encode(message)?
            }
            Request::ChatAudience {
                player,
                epoch,
                action,
                candidates,
            } => {
                let session = self.session(&principal, proxy, player, epoch)?;
                let me = self.reference(&session)?;
                encode(self.chat_audience(me, action, candidates)?)?
            }
            Request::ChatRelay { messages } => {
                encode(self.relay_chat(&principal, proxy, messages)?)?
            }
            Request::ChatInbox { after, .. } => encode(self.chat_inbox(proxy, after)?)?,
            Request::ChatLookup {
                player,
                epoch,
                name,
            } => encode(self.chat_lookup(&principal, proxy, player, epoch, &name)?)?,
            Request::Observe { .. } => encode(
                self.auth
                    .observation_work(self.network, proxy, Timestamp::now())
                    .map_err(status)?,
            )?,
            Request::ObserveReport {
                staff,
                started,
                report,
            } => encode(
                self.auth
                    .observation_reported(self.network, proxy, staff, started, report)
                    .map_err(status)?,
            )?,
            Request::Moves { .. } => {
                encode(self.auth.menu_moves(self.network, proxy).map_err(status)?)?
            }
            Request::Moved { done, outcome } => {
                self.auth.menu_moved(self.network, proxy, &done, outcome);
                encode(())?
            }
            Request::Appeal {
                player,
                epoch,
                command,
            } => encode(self.appeal(proxy, player, epoch, command)?)?,
            Request::Support {
                player,
                epoch,
                key,
                body,
            } => encode(self.support(proxy, player, epoch, key, body)?)?,
            Request::SupportQueue => encode(self.support_queue(proxy)?)?,
            Request::SupportShown(shown) => encode(self.support_shown(shown)?)?,
            Request::SupportUnread { player, epoch } => {
                encode(self.support_unread(proxy, player, epoch)?)?
            }
            Request::Games {
                player,
                epoch,
                arrived,
            } => {
                let session = self.session(&principal, proxy, player, epoch)?;
                encode(self.auth.open_games(&session, arrived).map_err(status)?)?
            }
            Request::Round { player, epoch } => {
                let session = self.session(&principal, proxy, player, epoch)?;
                encode(self.auth.in_round(&session).map_err(status)?)?
            }
            Request::Report {
                player,
                epoch,
                subject,
                reason,
                statement,
                evidence,
            } => {
                // Fence replacement logins until the evidence and its audit commit.
                let sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
                let session = owner(sessions.get(&player), proxy, epoch)?;
                if let Some(cluster) = &self.cluster {
                    cluster.check(proxy, player, epoch)?;
                }
                let reporter = self.reference(session)?;
                let filing = atoll_moderation::cases::Filing {
                    statement,
                    reporter: atoll_moderation::cases::Reporter::Player(reporter),
                    subject,
                    reason,
                    evidence,
                    at: Timestamp::now(),
                };
                let filed = self
                    .store
                    .write(|tx| {
                        let filed = atoll_moderation::cases::report(tx, self.network, filing)?;
                        let event = Applied {
                            id: OperationId::generate(),
                            operation: "moderation.case.report".into(),
                            scope: format!("network:{}", self.network),
                            subject: Some(reporter.to_string()),
                            request_id: OperationId::generate(),
                        };
                        atoll_auth::AuditLog.access(
                            tx,
                            AuditRow {
                                actor: proxy.to_string(),
                                kind: PrincipalKind::Server,
                                delegation: None,
                                operation: event.operation.clone(),
                                scope: event.scope.clone(),
                                target: atoll_moderation::cases::audit_reference(filed.case_id),
                                request_id: event.request_id,
                                timestamp: Timestamp::now(),
                                outcome: Outcome::Success,
                                metadata: AuditMetadata {
                                    risk: Some(Risk::Write),
                                    ..Default::default()
                                },
                            },
                        )?;
                        tx.append(Applied::TOPIC, event)?;
                        Ok(filed)
                    })
                    .map_err(|e| status(e.into()))?;
                encode(filed)?
            }
            Request::Follow {
                player,
                epoch,
                follow,
            } => {
                let session = self.session(&principal, proxy, player, epoch)?;
                self.auth
                    .game_follow(&session, follow)
                    .map_err(|_| StatusCode::FORBIDDEN)?;
                encode(())?
            }
            Request::Inbox { queries } => {
                if queries.len() > super::social::BATCH {
                    return Err(StatusCode::BAD_REQUEST);
                }
                let mut result = Vec::new();
                for Query {
                    player,
                    epoch,
                    activity,
                    after,
                } in queries
                {
                    let Ok(session) = self.session(&principal, proxy, player, epoch) else {
                        continue;
                    };
                    if let Some((sequence, activity, group)) = activity
                        && self
                            .auth
                            .player_activity(&session, sequence, activity, group)
                            .is_err()
                    {
                        continue;
                    }
                    if let Ok((revision, inbox)) = self.auth.game_inbox(&session, after) {
                        result.push((player, epoch, revision, inbox));
                    }
                }
                encode(result)?
            }
            Request::Transfer {
                follow,
                player,
                epoch,
                server,
                addresses,
            } => {
                return encode(self.attach(
                    &principal,
                    proxy,
                    player,
                    addresses,
                    None,
                    |session| {
                        // A restart fences admission until each surviving socket
                        // is accounted for. Replay only its committed destination.
                        if let Some(session) = session
                            && session.transferred_from() == Some(epoch)
                            && session.session().destination.proxy == proxy
                            && session.session().destination.backend == server
                        {
                            return Ok((session.clone(), None));
                        }
                        // A losing candidate must get a conflict even while the
                        // network is fenced, so the proxy can try the winner.
                        let session = owner(session, proxy, epoch)?;
                        if let Some(cluster) = &self.cluster {
                            cluster.login(proxy, player, Some((epoch, server)))?;
                        }
                        let route = destination(proxy, server);
                        match follow {
                            Some(request) => self.auth.player_follow(session, route, request),
                            None => self.auth.player_transfer(session, route),
                        }
                        .map(|session| (session, None))
                        .map_err(status)
                    },
                )?);
            }
            Request::Disconnect { player, epoch }
            | Request::CancelLogin {
                player,
                attempt: epoch,
            } => {
                let mut sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
                let cancel = matches!(request, Request::CancelLogin { .. });
                if cancel && self.take_login(proxy, player, epoch).is_ok() {
                    return encode(());
                }
                // A player can leave before the proxy has the answer to their
                // last transfer. It then knows the epoch before that.
                let current = sessions.get(&player);
                let epoch = current
                    .filter(|s| !cancel && s.transferred_from() == Some(epoch))
                    .map_or(epoch, |s| s.session().epoch);
                let session = owner(current, proxy, epoch)?;
                if cancel
                    && (session.transferred_from().is_some()
                        || session.session().destination.backend != proxy)
                {
                    return Err(StatusCode::CONFLICT);
                }
                if !principal.allows(READ) {
                    return Err(StatusCode::FORBIDDEN);
                }
                let close = || self.auth.retire_player_session(session).map_err(status);
                if let Some(cluster) = &self.cluster {
                    cluster.disconnect(player, proxy, epoch, close)?;
                } else {
                    close()?;
                }
                self.detach(&mut sessions, player);
                return encode(());
            }
        };
        // A revocation or role change during the long poll fences delivery.
        if !principal.allows(READ) {
            return Err(StatusCode::FORBIDDEN);
        }
        Ok(response)
    }

    // Return only an allow-list for this attempt. A disallowed pair reveals
    // neither the policy that blocked it nor the identity behind a disguise.
    fn chat_audience(
        &self,
        me: PlayerRef,
        action: atoll_types::social::AudienceAction,
        candidates: BTreeSet<PlayerRef>,
    ) -> Result<crate::chat::Access, StatusCode> {
        use atoll_types::social::AudienceAction::{DirectMessage, Lookup, PartyMessage};
        if candidates.len() > 4096 || !matches!(action, DirectMessage | Lookup | PartyMessage) {
            return Err(StatusCode::BAD_REQUEST);
        }
        let network = self.network;
        self.store
            .read(|tx| {
                let now = Timestamp::now();
                let mut view = crate::chat::Access::default();
                if action == PartyMessage {
                    let Some(party) = atoll_social::overview(tx, network, me, now)?.party else {
                        return Ok(view);
                    };
                    view.party = Some(party.party);
                    if party.muted.contains(&me) {
                        return Ok(view);
                    }
                }
                view.allowed.insert(me);
                for other in candidates {
                    if other != me
                        && atoll_social::audience(tx, network, me, other, action, now)?
                        && (action != Lookup
                            || atoll_social::audience(tx, network, other, me, Lookup, now)?)
                    {
                        view.allowed.insert(other);
                    }
                }
                Ok(view)
            })
            .map_err(|e| status(e.into()))
    }

    fn reference(&self, session: &PlayerSession) -> Result<PlayerRef, StatusCode> {
        let context = self.auth.player_context(session).map_err(status)?;
        context
            .principal
            .id
            .parse()
            .map_err(|_| StatusCode::FORBIDDEN)
    }

    fn session(
        &self,
        principal: &Principal,
        proxy: InstanceId,
        player: PlayerId,
        epoch: SessionEpoch,
    ) -> Result<PlayerSession, StatusCode> {
        let sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
        if !principal.allows(READ) {
            return Err(StatusCode::FORBIDDEN);
        }
        if let Some(cluster) = &self.cluster {
            cluster.check(proxy, player, epoch)?;
        }
        Ok(owner(sessions.get(&player), proxy, epoch)?.clone())
    }

    /// The door as it is now, after opening a network whose time has come.
    fn doorway(&self, proxy: InstanceId) -> Result<Doorway, StatusCode> {
        self.reopen(proxy).map_err(status)?;
        let (door, home) = self.auth.door(self.network).map_err(status)?;
        Ok(Doorway { door, home })
    }

    /// Store the opening of a closed network once. Every reader compares the
    /// clock itself, so nobody waits for this. It makes the opening last if
    /// the clock jumps back, and still opens in time if it did so before.
    fn reopen(&self, proxy: InstanceId) -> Result<(), ApiError> {
        let network = self.network;
        let now = Timestamp::now();
        let door = self
            .store
            .read(|tx| Ok(access::load(tx, network)?.closing().cloned()))?;
        let mut closing = self
            .closing
            .lock()
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Closing time unavailable"))?;
        let Some(door) = door else {
            *closing = None;
            return Ok(());
        };
        let left = door
            .reopens_at
            .and_then(|at| at.duration_since(now))
            .unwrap_or_default();
        let deadline = match &*closing {
            Some((seen, deadline)) if *seen == door => Some(*deadline),
            _ => Instant::now().checked_add(left),
        };
        if !door.due(now) && deadline.is_none_or(|at| Instant::now() < at) {
            *closing = deadline.map(|at| (door, at));
            return Ok(());
        }
        self.store.write(|tx| {
            if !access::reopen(tx, network, &door)? {
                return Ok(());
            }
            let event = Applied {
                id: OperationId::generate(),
                operation: "network.access.set".into(),
                scope: format!("network:{network}"),
                subject: None,
                request_id: OperationId::generate(),
            };
            atoll_auth::AuditLog.access(
                tx,
                AuditRow {
                    actor: proxy.to_string(),
                    kind: PrincipalKind::Server,
                    delegation: None,
                    operation: event.operation.clone(),
                    scope: event.scope.clone(),
                    target: resource_target(&[network.to_string()]),
                    request_id: event.request_id,
                    timestamp: now,
                    outcome: Outcome::Success,
                    metadata: AuditMetadata {
                        risk: Some(Risk::Write),
                        ..Default::default()
                    },
                },
            )?;
            tx.append(Applied::TOPIC, event)?;
            Ok(())
        })?;
        *closing = None;
        Ok(())
    }

    /// Fetch only issuance times, never issuer identity, rationale or case
    /// history. Compaction between the feed read and this lookup forces repair.
    fn times<'a>(
        &self,
        projections: impl Iterator<Item = &'a Projection>,
    ) -> Result<BTreeMap<SanctionId, Timestamp>, StatusCode> {
        let ids: BTreeSet<_> = projections
            .flat_map(|projection| &projection.restrictions)
            .filter(|term| {
                matches!(
                    term.kind,
                    SanctionKind::Ban | SanctionKind::Kick { .. } | SanctionKind::Confine { .. }
                )
            })
            .map(|term| term.id)
            .collect();
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        self.store
            .read(|tx| {
                let mut times = BTreeMap::new();
                for id in ids {
                    let details = decisions::explain(tx, self.network, Explain { id })?;
                    times.insert(id, details.sanction.issuance.decided_at);
                }
                Ok(times)
            })
            .map_err(|error| {
                let error = ApiError::from(error);
                if error.code == ErrorCode::NotFound {
                    StatusCode::CONFLICT
                } else {
                    status(error)
                }
            })
    }

    // Keep sessions locked until the last record belonging to this login is
    // gone. Transfers and chat lookups also take sessions before relay.
    fn detach(&self, sessions: &mut BTreeMap<PlayerId, PlayerSession>, player: PlayerId) {
        self.detached(player);
        sessions.remove(&player);
    }

    fn attach(
        &self,
        principal: &Principal,
        proxy: InstanceId,
        player: PlayerId,
        addresses: BTreeSet<AddressRange>,
        login_name: Option<&str>,
        start: impl FnOnce(
            Option<&PlayerSession>,
        ) -> Result<(PlayerSession, Option<Box<Claim>>), StatusCode>,
    ) -> Result<super::gate::Binding, StatusCode> {
        let mut sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
        if !principal.allows(READ) {
            return Err(StatusCode::FORBIDDEN);
        }
        // A lost disconnect report retains at most one handle per player,
        // bounded by the maximum simultaneous connections per trusted edge.
        let edges = self.proxies.len() + usize::from(self.local.is_some());
        if sessions.len() >= edges.saturating_mul(65_536) && !sessions.contains_key(&player) {
            return Err(UNAVAILABLE);
        }
        let (session, grant) = start(sessions.get(&player))?;
        let epoch = session.session().epoch;
        let binding = self
            .auth
            .bind_social_peer(&session, addresses)
            .and_then(|()| self.auth.player_context(&session))
            .map_err(status)
            .and_then(|ctx| {
                ctx.principal
                    .id
                    .parse::<PlayerRef>()
                    .map_err(|_| UNAVAILABLE)
            });
        match binding {
            Ok(reference) => {
                if let Some(cluster) = &self.cluster {
                    cluster.bind(&session, grant)?;
                }
                if let Some(name) = login_name {
                    self.attached(player, reference, name);
                }
                sessions.insert(player, session);
                Ok((reference, epoch, proxy))
            }
            Err(error) => {
                // The new epoch is already durable. Preserve it for settlement or
                // disconnect. A rejected replay cannot renew or evict its owner.
                if sessions
                    .get(&player)
                    .is_none_or(|old| old.session().epoch != epoch)
                {
                    if let Some(cluster) = &self.cluster {
                        cluster.bind(&session, grant)?;
                    }
                    sessions.insert(player, session);
                }
                Err(error)
            }
        }
    }
}

fn owner(
    session: Option<&PlayerSession>,
    proxy: InstanceId,
    epoch: SessionEpoch,
) -> Result<&PlayerSession, StatusCode> {
    session
        .filter(|s| s.session().destination.proxy == proxy && s.session().epoch == epoch)
        .ok_or(StatusCode::CONFLICT)
}

fn refused(Refusal { known, door }: Refusal, proxy: InstanceId) -> Entry<()> {
    Entry::Refused { known, door, proxy }
}

fn destination(proxy: InstanceId, backend: InstanceId) -> Destination {
    Destination {
        proxy,
        backend,
        // An edge confirms backend arrival, but cannot attest a world name.
        world: if proxy == backend {
            "atoll:holding"
        } else {
            "atoll:unknown"
        }
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use atoll_moderation::policy::address_tokens;
    use atoll_ops::{Call, Context, Mode, Plan, Registry};
    use atoll_types::OperationId;
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;

    async fn confirm(registry: &Registry, owner: &Context, operation: &str, input: Value) -> Value {
        let mut call = Call {
            mode: Mode::Plan,
            input,
            plan_id: None,
        };
        let preview = registry
            .dispatch(&owner.fresh(), operation, call.clone())
            .await
            .unwrap();
        let plan: Plan = serde_json::from_value(preview).unwrap();
        call.mode = Mode::Apply;
        call.plan_id = Some(plan.plan_id);
        let approved = owner.fresh().with_approval(&plan, &owner.principal);
        registry.dispatch(&approved, operation, call).await.unwrap()
    }

    #[tokio::test]
    async fn feed_requires_an_enrolled_server_and_rechecks_revocation_at_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let network = NetworkId::generate();
        let proxy = InstanceId::generate();
        let mut host = Host::new(Store::open(dir.path()).unwrap(), network, BTreeMap::new());
        let registry = atoll_auth::registry().unwrap();
        let password = OperationId::generate().to_string();
        host.auth.bootstrap("owner", "Owner", &password).unwrap();
        let session = host.auth.login("owner", &password, "fixture").unwrap();
        let owner = host.auth.context(
            host.auth
                .authenticate(&session.token, PrincipalKind::Staff, None)
                .unwrap(),
        );
        let input = json!({
            "kind": "server", "label": "edge", "capabilities": [READ],
            "scope": Scope::Network(network),
            "expires_at": Timestamp::now().checked_add(Duration::from_secs(600)),
        });
        let issued = confirm(&registry, &owner, "token.create", input).await;
        let token = serde_json::from_value(issued["id"].clone()).unwrap();
        let bearer = format!("Bearer {}", issued["token"].as_str().unwrap());
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, bearer.parse().unwrap());
        headers.insert("x-atoll-network", network.to_string().parse().unwrap());
        assert!(matches!(
            host.authenticate(headers.clone()),
            Err(StatusCode::FORBIDDEN)
        ));
        host.proxies.insert(token, proxy);
        let mut other = headers.clone();
        other.insert(
            "x-atoll-network",
            NetworkId::generate().to_string().parse().unwrap(),
        );
        assert!(matches!(
            host.authenticate(other),
            Err(StatusCode::FORBIDDEN)
        ));
        let (principal, assigned) = host.authenticate(headers.clone()).unwrap();
        assert_eq!(assigned, proxy);
        headers.append(header::AUTHORIZATION, bearer.parse().unwrap());
        assert!(matches!(
            host.authenticate(headers),
            Err(StatusCode::UNAUTHORIZED)
        ));

        // Simulate a revocation while an authenticated long poll is open.
        let page = host.feed.deltas(0).unwrap();
        confirm(&registry, &owner, "token.revoke", json!({"token_id":token})).await;
        let request = Request::Read {
            after: 0,
            wait_ms: 100,
        };
        assert!(matches!(
            host.respond(principal, proxy, request, Some(page)),
            Err(StatusCode::FORBIDDEN)
        ));
    }

    /// Close a network in the store, as `network.access.set` does.
    fn close(host: &Host, reopens_at: Option<Timestamp>) {
        let input = atoll_types::access::SetAccess {
            access: atoll_types::access::Access::Team,
            reopens_at,
            ..Default::default()
        };
        let store = &host.store;
        store
            .write(|tx| {
                let next = access::load(tx, host.network)?.change(&input, Timestamp::now())?;
                access::store(tx, host.network, &next)?;
                Ok(())
            })
            .unwrap();
    }

    fn stored(host: &Host) -> access::Setting {
        host.store
            .read(|tx| Ok(access::load(tx, host.network)?))
            .unwrap()
    }

    #[test]
    fn a_closed_network_opens_once_even_if_the_clock_jumps() {
        let dir = tempfile::tempdir().unwrap();
        let proxy = InstanceId::generate();
        let store = Store::open(dir.path()).unwrap();
        let host = Host::new(store, NetworkId::generate(), BTreeMap::new());
        let closed = || host.doorway(proxy).unwrap().door.access != Default::default();
        let hour = Timestamp::now().checked_add(Duration::from_secs(3600));
        close(&host, hour);
        assert!(closed());
        // An hour has passed, and the clock went back by as much meanwhile.
        host.closing.lock().unwrap().as_mut().unwrap().1 = Instant::now();
        assert!(!closed());
        assert!(stored(&host).closing().is_none());
        assert!(!closed());
        // The time itself is enough, also right after a restart.
        close(
            &host,
            Timestamp::now().checked_add(Duration::from_millis(1)),
        );
        while stored(&host)
            .closing()
            .is_some_and(|door| !door.due(Timestamp::now()))
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!closed());
        // From here on an earlier clock finds the network open.
        assert!(stored(&host).closing().is_none());
        // A network without a time waits for a person.
        close(&host, None);
        assert!(closed() && closed());
    }

    #[test]
    fn a_refused_stranger_costs_no_write_and_opens_no_session() {
        let dir = tempfile::tempdir().unwrap();
        let network = NetworkId::generate();
        let proxy = InstanceId::generate();
        let store = Store::open(dir.path()).unwrap();
        let host = Host::new(
            store.clone(),
            network,
            [(TokenId::generate(), proxy)].into(),
        );
        close(&host, None);
        let player = PlayerId(Uuid::from_u128(7));
        let tail = store.read(|tx| tx.outbox_tail()).unwrap();
        let login = Request::Login {
            edition: Default::default(),
            attempt: host.begin_login(proxy, player).unwrap(),
            shared: false,
            player,
            name: "Stranger".into(),
            addresses: address_tokens(&rand::random(), network, Ipv4Addr::LOCALHOST.into()),
        };
        let answer = host.respond(Principal::new("fixture", [READ]), proxy, login, None);
        assert_eq!(answer.unwrap().status(), StatusCode::OK);
        assert!(host.sessions.lock().unwrap().is_empty());
        assert_eq!(store.read(|tx| tx.outbox_tail()).unwrap(), tail);
    }

    #[tokio::test]
    async fn a_crowd_asking_for_games_leaves_room_for_everybody_else() {
        let dir = tempfile::tempdir().unwrap();
        let network = NetworkId::generate();
        let mut host = Host::new(Store::open(dir.path()).unwrap(), network, BTreeMap::new());
        let secret = OperationId::generate().to_string();
        host.local = Some((
            InstanceId::generate(),
            Sha256::digest(secret.as_bytes()).into(),
        ));
        let host = Arc::new(host);
        let mut headers = HeaderMap::new();
        let bearer = format!("Bearer {secret}");
        headers.insert(header::AUTHORIZATION, bearer.parse().unwrap());
        headers.insert("x-atoll-network", network.to_string().parse().unwrap());
        let ask = async |request| {
            let answer = handle(State(host.clone()), headers.clone(), Ok(Json(request))).await;
            answer.map_or_else(|code| code, |answer| answer.status())
        };
        let player = PlayerId(Uuid::from_u128(1));
        let games = || Request::Games {
            player,
            epoch: SessionEpoch::generate(),
            arrived: true,
        };
        // As many lists as the control plane works on at a time, all stuck.
        let stuck = host.lists.clone().acquire_many_owned(LISTS as u32).await;
        assert_eq!(ask(games()).await, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(ask(Request::BeginLogin { player }).await, StatusCode::OK);
        drop(stuck);
        // This player is not here, but the question reaches the registry.
        assert_ne!(ask(games()).await, StatusCode::TOO_MANY_REQUESTS);
    }

    #[test]
    fn only_the_owning_proxy_and_current_epoch_can_move_or_close_a_session() {
        let dir = tempfile::tempdir().unwrap();
        let network = NetworkId::generate();
        let proxy = InstanceId::generate();
        let host = Host::new(
            Store::open(dir.path()).unwrap(),
            network,
            [(TokenId::generate(), proxy)].into(),
        );
        let player = PlayerId(Uuid::from_u128(42));
        let addresses = address_tokens(&rand::random(), network, Ipv4Addr::LOCALHOST.into());
        let report =
            |edge, request| host.respond(Principal::new("fixture", [READ]), edge, request, None);
        let current = || host.sessions.lock().unwrap()[&player].session().epoch;
        let login = |name: &str| Request::Login {
            edition: Default::default(),
            attempt: host.begin_login(proxy, player).unwrap(),
            shared: false,
            player,
            name: name.into(),
            addresses: addresses.clone(),
        };
        report(proxy, login("Synthetic")).unwrap();
        let initial = current();
        let transfer = |epoch| Request::Transfer {
            follow: None,
            player,
            epoch,
            server: InstanceId::generate(),
            addresses: addresses.clone(),
        };
        report(proxy, transfer(initial)).unwrap();
        let before = current();
        report(proxy, transfer(before)).unwrap();
        let moved = current();
        assert_ne!(initial, before);
        assert_ne!(before, moved);
        for (edge, epoch) in [(InstanceId::generate(), moved), (proxy, initial)] {
            for request in [
                transfer(epoch),
                Request::Disconnect { player, epoch },
                Request::Command {
                    player,
                    epoch,
                    command: Command::Create,
                },
            ] {
                assert!(matches!(report(edge, request), Err(StatusCode::CONFLICT)));
                assert_eq!(current(), moved);
            }
        }
        // The answer to the last transfer may not have reached the proxy.
        let leave = |edge| {
            report(
                edge,
                Request::Disconnect {
                    player,
                    epoch: before,
                },
            )
        };
        assert!(matches!(
            leave(InstanceId::generate()),
            Err(StatusCode::CONFLICT)
        ));
        // Hold the last cleanup step until the same proxy tries to register
        // a replacement. Even after the transfer history is gone, the new
        // login must still wait for the old chat registration to be removed.
        let (attempt, attempted) = std::sync::mpsc::channel();
        let replacement = std::thread::scope(|scope| {
            let chat = host.relay.lock().unwrap();
            let closing = scope.spawn(|| {
                leave(proxy).unwrap();
            });
            let limit = Duration::from_secs(10);
            let start = std::time::Instant::now();
            while !atoll_auth::players::recover_edge_sessions(&host.store, network)
                .unwrap()
                .is_empty()
            {
                assert!(
                    start.elapsed() < limit,
                    "transfer history was never retired"
                );
                std::thread::yield_now();
            }
            let joining = scope.spawn(|| {
                let blocked = matches!(
                    host.sessions.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                );
                attempt.send(blocked).unwrap();
                report(proxy, login("Rejoined")).unwrap();
                let fresh = current();
                report(proxy, transfer(fresh)).unwrap();
                fresh
            });
            let blocked = attempted.recv_timeout(limit).unwrap();
            drop(chat);
            closing.join().unwrap();
            assert!(blocked, "a login could replace a session during cleanup");
            joining.join().unwrap()
        });
        assert!(matches!(leave(proxy), Err(StatusCode::CONFLICT)));
        assert_eq!(
            host.sessions.lock().unwrap()[&player].transferred_from(),
            Some(replacement)
        );
        assert_eq!(
            host.relay.lock().unwrap().identity(player).unwrap().1,
            "Rejoined"
        );
        report(
            proxy,
            Request::Disconnect {
                player,
                epoch: replacement,
            },
        )
        .unwrap();
        assert!(host.sessions.lock().unwrap().is_empty());
        assert!(
            atoll_auth::players::recover_edge_sessions(&host.store, network)
                .unwrap()
                .is_empty()
        );
        assert!(host.relay.lock().unwrap().identity(player).is_none());
    }
}
