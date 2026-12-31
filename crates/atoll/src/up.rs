//! Single-installation host. Only this process opens the control store.
//! Node and game lifetimes are independent of the public listener.

mod agent;
mod appeals;
mod build;
mod doors;
mod packs;
mod parts;
mod seed;
mod status;

use std::{
    collections::HashMap,
    io::IsTerminal,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use atoll_api::Api;
use atoll_auth::Authenticator;
use atoll_control::{
    Assignment, Group, GroupRef, Instance, Intent, Phase, PortRange, RoutingPublication, Shutdown,
    calendar,
};
use atoll_node::Orphan;
use atoll_observe::{LogFormat, ObserveConfig};
use atoll_ops::{Applied, Registry};
use atoll_proxy::{
    Backend, DirectoryPublisher, MojangVerifier, Proxy, ProxyConfig, Snapshot,
    sanctions::{EdgeConfig, local_authority_with},
};
use atoll_store::{EventStream, ReadTransaction, Storage, Subscription};
use atoll_types::{ApiError, ErrorCode, GroupId, InstanceId, Timestamp};
use clap::{ArgMatches, Command, arg, value_parser};
use serde_json::json;
use tokio::{
    net::TcpListener,
    time::{sleep, timeout},
};

use self::{agent::Node, doors::Doors, seed::Seed, status::Status};
pub(super) use self::{agent::local, status::status};
use crate::{bootstrap, invalid, studio};

pub(super) fn command() -> Command {
    Command::new("up")
        .about("Start your network: Studio, a lobby and the address players join")
        .arg(bootstrap::data_dir())
        .arg(
            arg!(--friends "Let other computers join. Studio stays on this computer only")
        )
        .arg(
            arg!(--"listen-public" <ADDR> "Address and port that players join (default 127.0.0.1:25565, or 0.0.0.0:25565 with --friends)")
                .value_parser(socket),
        )
        .arg(
            arg!(--"listen-appeals" <ADDR> "Enable ban appeals on a separate loopback port behind HTTPS")
                .value_parser(appeals::address)
                .requires("appeal-origin")
                .conflicts_with("offline-dev"),
        )
        .arg(
            arg!(--"appeal-origin" <URL> "Public HTTPS address for appeals, such as https://appeals.example.org")
                .value_parser(appeals::origin)
                .requires("listen-appeals"),
        )
        .arg(
            arg!(--"listen-packs" <ADDR> "Address and port where players on other computers load resource packs (default port 8081 with --friends)")
                .value_parser(socket),
        )
        .arg(
            arg!(--"pack-base-url" <URL> "Download resource packs from this address instead of from this computer")
                .value_parser(value_parser!(atoll_api::PublicBaseUrl)),
        )
        .arg(
            arg!(--"lobby-pack" <RELEASE> "Offer this published Java pack on the bundled lobby instead of the pack of its content")
                .value_parser(value_parser!(atoll_types::ReleaseId)),
        )
        .arg(
            arg!(--"game-ports" <RANGE> "Add loopback ports for more game servers on the local node, such as 25600-25631")
                .value_parser(port_range),
        )
        .arg(arg!(--"offline-dev" "Skip Mojang verification for loopback development only"))
        .arg(
            arg!(--"days-ahead" <DAYS> "Let quests and other content of parts live this many days ahead, to try out the next day or week")
                .value_parser(value_parser!(u16).range(..=366))
                .requires("offline-dev"),
        )
        .arg(
            arg!(--"listen-api" <ADDR> "Loopback Studio, API and MCP listener (default port 8080)")
                .value_parser(socket),
        )
        .arg(
            arg!(--"studio-dir" <PATH> "Use a specific Studio bundle")
                .value_parser(value_parser!(PathBuf)),
        )
}

fn socket(value: &str) -> Result<SocketAddr, &'static str> {
    let invalid = "Use an IP address or localhost followed by a port";
    if let Some(port) = value.strip_prefix("localhost:") {
        return Ok((
            Ipv4Addr::LOCALHOST,
            port.parse::<u16>().map_err(|_| invalid)?,
        )
            .into());
    }
    value.parse().map_err(|_| invalid)
}

fn port_range(value: &str) -> Result<PortRange, &'static str> {
    let invalid = "Use the first and last port, such as 25600-25631";
    let (first, last) = value.split_once('-').ok_or(invalid)?;
    let port = |text: &str| text.parse::<u16>().map_err(|_| invalid);
    let range = PortRange {
        first: port(first)?,
        last: port(last)?,
    };
    if range.first == 0 || range.last < range.first {
        return Err(invalid);
    }
    Ok(range)
}

pub(super) fn status_command() -> Command {
    Command::new("status")
        .about("Show the running local network and its listeners")
        .arg(bootstrap::data_dir())
}

fn unavailable(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::Unavailable, message)
}

async fn listen(
    address: SocketAddr,
    message: &'static str,
) -> Result<(TcpListener, SocketAddr), ApiError> {
    let listener = TcpListener::bind(address)
        .await
        .map_err(|_| unavailable(message))?;
    let bound = listener.local_addr().map_err(|_| unavailable(message))?;
    Ok((listener, bound))
}

fn proxy_error(error: atoll_proxy::ProxyError) -> ApiError {
    ApiError::new(ErrorCode::Unavailable, error.to_string())
}

// Only the bundled listener has proof that all of its previous sockets
// are gone. Run before serving either listener. Each epoch closes through
// the normal disconnect transaction, so an interrupted restart can resume.
// The players left when the old process stopped, not when this one started.
fn recover_local_edge(
    store: atoll_store::Store,
    network: atoll_types::NetworkId,
    proxy: InstanceId,
) -> Result<atoll_control::admission::Authority, ApiError> {
    let seats = atoll_control::admission::Authority::managed(store.clone(), network);
    seats
        .recover_local_edge()
        .map_err(|_| unavailable("Cannot reconcile previous seat commitments"))?;
    let last_seen = seats
        .last_seen()
        .map_err(|_| unavailable("Cannot reconcile previous seat commitments"))?;
    let auth = Authenticator::new(store.clone());
    for stale in atoll_auth::players::recover_edge_sessions(&store, network)? {
        if stale.session().destination.proxy == proxy {
            auth.close_lost_session(&stale, last_seen)?;
        }
    }
    Ok(seats)
}

fn browser_origin(api: SocketAddr) -> Result<String, ApiError> {
    crate::serve::origin(&format!("http://{api}"), false)
}

pub(super) async fn run(registry: Registry, args: &ArgMatches) -> Result<(), ApiError> {
    let doors = Doors::from_args(args)?;
    let api = args
        .get_one::<SocketAddr>("listen-api")
        .copied()
        .unwrap_or_else(|| SocketAddr::from((Ipv4Addr::LOCALHOST, 8080)));
    let offline = args.get_flag("offline-dev");
    if !api.ip().is_loopback() {
        return Err(invalid("--listen-api requires a loopback address"));
    }
    // A person who reads along in a terminal only needs to know of problems.
    // A service, a container and a pipe keep the whole log.
    let calm = !args.get_flag("json")
        && std::env::var_os("RUST_LOG").is_none()
        && std::io::stderr().is_terminal();
    let _logs = atoll_observe::try_init(if calm {
        ObserveConfig {
            // Even the short terminal log shows the outcome of a phone join.
            filter: Some("warn,atoll_proxy::bedrock::join=info".into()),
            ..ObserveConfig::calm()
        }
    } else {
        ObserveConfig {
            // MCP libraries log client-supplied metadata at info level.
            filter: Some(std::env::var("RUST_LOG").unwrap_or_else(|_| "warn,atoll=info".into())),
            format: if args.get_flag("json") {
                LogFormat::Json
            } else {
                LogFormat::Pretty
            },
            ..Default::default()
        }
    })
    .map_err(|_| unavailable("Cannot initialize logging"))?;
    let store = bootstrap::open_store(args)?;
    let auth = Authenticator::new(store.clone());
    // Nothing answers yet, so nobody else can meet an installation without
    // an owner while the person at the terminal chooses the password.
    bootstrap::first_owner(&auth, args.get_flag("json"))?;
    let (http, api) = listen(api, "Cannot bind Studio and API. Check --listen-api").await?;
    let (java, public) =
        listen(doors.java, "Cannot bind Java proxy. Check --listen-public").await?;
    let (pack_door, doors) = match doors.packs {
        Some(address) => {
            let (door, bound) = listen(address, "").await.map_err(|_| {
                ApiError::new(
                    ErrorCode::Unavailable,
                    format!(
                        "Cannot open port {} for resource packs. Another program may use it. Choose a free port, for example --listen-packs {}",
                        address.port(),
                        SocketAddr::new(address.ip(), address.port().checked_add(1).unwrap_or(8082)),
                    ),
                )
            })?;
            (
                Some(door),
                Doors {
                    java: public,
                    packs: Some(bound),
                },
            )
        }
        None => (
            None,
            Doors {
                java: public,
                ..doors
            },
        ),
    };
    let (open, close) = Doors::commands(args, public)?;
    let friends = Arc::new(atoll_ops::control::Friends {
        home: doors::home,
        pack_port: doors.pack_port(args),
        open,
        close,
    });
    let mut status = Status::new(args, api, doors, friends.clone())?;
    status.owner = bootstrap::owner_name(&auth)?;
    let registry = Arc::new(registry);
    let origin = format!("http://{api}");
    let browser = browser_origin(api)?;
    let service = Api::new(registry.clone(), store.clone())
        .with_origin(browser.clone())
        .with_mcp(api, false)?;
    let mut dir = args.get_one::<PathBuf>("studio-dir").map(PathBuf::as_path);
    // API-only mode allows no bundle. All-in-one mode promises a usable Studio.
    if !cfg!(feature = "embed-studio") && dir.is_none() {
        dir = Some(Path::new("target/studio"));
    }
    let studio = studio::load(browser, dir)?;
    let seed = seed::provision(&bootstrap::directory(args)?, &store, &auth, &registry).await?;
    let days = args.get_one::<u16>("days-ahead").copied();
    store.write(|tx| {
        calendar::adopt_time_zone(tx, seed.network_id)?;
        let ahead = Duration::from_secs(u64::from(days.unwrap_or_default()) * 86_400);
        calendar::look_ahead(tx, seed.network_id, ahead)
    })?;
    let appeals = appeals::open(args, &store, &seed).await?;
    // A new network can hold every kind of content at once. Later runs add the
    // types that this build brings and leave installed ones alone.
    atoll_ops::environments::install_types(&seed.context, seed.network_id).await?;
    let proxy_id = InstanceId::from_ulid(seed.node_id.into_ulid());
    // The proxy runs the same content environment as the bundled lobby.
    let (consumer, content) = atoll_proxy::content::follow(atoll_proxy::content::FollowConfig {
        store: store.clone(),
        network: seed.network_id,
        environment: seed::ENVIRONMENT.into(),
        consumer: format!("proxy.{proxy_id}"),
        cache: seed.proxy_dir.join("content"),
    });
    let (service, packs) = packs::configure(args, service, &store, &seed, doors, &origin).await?;
    if let Some(&range) = args.get_one::<PortRange>("game-ports") {
        seed::add_ports(&registry, &auth, &seed, range).await?;
    }
    // The listener checks the committed head over HTTP before accepting Java.
    let chat =
        atoll_proxy::ChatHandle::new(seed.network_id, Default::default()).map_err(proxy_error)?;
    let players = Arc::new(build::Guests::new(auth.clone(), seed.network_id));
    let builds = build::host(&bootstrap::directory(args)?, &store, &seed, players.clone())?;
    let games = crate::games::lab(&store)?;
    let bedrock = atoll_ops::bedrock::Host::new(seed.network_id, !offline, doors::home);
    let identity_key = seed.proxy_dir.join("bedrock.key");
    let service = service
        .with_bedrock_listener(bedrock.clone())
        .with_java_listener(atoll_ops::control::JavaListener {
            network: seed.network_id,
            address: public,
            accounts_checked: !offline,
            friends: Some(friends),
        })
        .with_builds(atoll_ops::build::Builds(builds.clone()))
        .with_games(games.clone())
        .with_chat_history(chat.history());
    let (authority, token) =
        local_authority_with(auth.clone(), store.clone(), seed.network_id, proxy_id);
    let sanctions = EdgeConfig {
        network: seed.network_id,
        endpoint: origin,
        token,
        data_dir: seed.proxy_dir.clone(),
        freshness: Duration::from_secs(10),
        address_key: seed.address_key,
        channels: Default::default(),
    };
    let (publisher, directory) =
        DirectoryPublisher::new(Snapshot::new(0, vec![]).map_err(proxy_error)?);
    let recovery_store = store.clone();
    let network = seed.network_id;
    let seats =
        tokio::task::spawn_blocking(move || recover_local_edge(recovery_store, network, proxy_id))
            .await
            .map_err(|_| unavailable("Seat recovery worker stopped"))??;
    let proxy = Proxy::new(
        ProxyConfig {
            listen: public,
            online_mode: !offline,
            max_players: seed.capacity,
            ..ProxyConfig::default()
        },
        seed.forwarding.clone(),
        Arc::new(directory),
        Arc::new(
            MojangVerifier::new()
                .map_err(|_| unavailable("Cannot initialize Java authentication"))?,
        ),
    )
    .await
    .map_err(proxy_error)?
    .with_authority(seats)
    .with_content(content)
    .with_local_commands(Arc::new(build::Commands(builds.clone())));
    let proxy = match &appeals {
        Some(door) => proxy.with_web_appeals(door.issuer()),
        None => proxy,
    };
    players.attach(proxy.switches());
    let part_host = Arc::new(parts::Host::new(
        store.clone(),
        network,
        seed.context.clone(),
        auth.clone(),
        proxy.switches(),
    ));
    let auth = auth.with_part_service(part_host.clone());
    let router = studio(service.with_authenticator(auth.clone()).router())
        .merge(authority)
        .into_make_service_with_connect_info::<SocketAddr>();
    let proxy = match packs {
        Some(config) => proxy.with_packs(config).map_err(proxy_error)?,
        None => proxy,
    };
    proxy.export_stats();

    #[cfg(unix)]
    let signal = {
        use tokio::signal::unix::{SignalKind, signal};
        let register =
            |kind| signal(kind).map_err(|_| unavailable("Cannot register shutdown signals"));
        let mut interrupt = register(SignalKind::interrupt())?;
        let mut terminate = register(SignalKind::terminate())?;
        async move {
            tokio::select! { _ = interrupt.recv() => (), _ = terminate.recv() => () }
            Ok(())
        }
    };
    #[cfg(not(unix))]
    let signal = async {
        tokio::signal::ctrl_c()
            .await
            .map_err(|_| unavailable("Cannot watch for shutdown"))
    };

    // Subscribe before the first snapshot so no concurrent heartbeat is missed.
    let changes = DirectoryChanges::new(&store, Some(bedrock.clone()))?;
    let mut node = Node::start(&seed, api, calm).await?;
    let mut server = tokio::spawn(async move { axum::serve(http, router).await });
    let catalog = atoll_pack::host::PackHost::new(store.clone());
    let pack_door = async {
        match pack_door {
            Some(door) => atoll_api::packs::serve_public(door, catalog, Default::default()).await,
            None => std::future::pending().await,
        }
    };
    let outcome = tokio::select! {
        result = signal => result,
        _ = &mut server => Err(unavailable("Management listener stopped")),
        _ = pack_door => Err(unavailable("Resource pack listener stopped")),
        _ = appeals::serve(appeals) => Err(unavailable("Appeal listener stopped")),
        // The proxy reconciles over the management listener before serving Java.
        result = async { proxy.with_sanctions(sanctions).await?.with_chat_handle(chat)?.serve_managed_bedrock(java, bedrock, identity_key).await } => result.map_err(proxy_error),
        () = consumer.run() => Err(unavailable("Proxy content worker stopped")),
        () = crate::serve::autoscale(store.clone()) => Err(unavailable("Scaling worker stopped")),
        () = crate::serve::rollouts(&registry, auth.clone()) => Err(unavailable("Rollout worker stopped")),
        () = part_host.clone().run() => Err(unavailable("Part worker stopped")),
        () = part_host.clone().follow_days() => Err(unavailable("Calendar of the parts stopped")),
        () = atoll_auth::players::menus::run_clicks_with_parts(&registry, auth.clone(), part_host) => Err(unavailable("Menu click worker stopped")),
        result = registry.clone().run_jobs(store, move |owner| Ok(auth.job_context(owner)?.with_service(games.clone()))) => result,
        result = supervise(&registry, &seed, &mut node, &mut status, publisher, changes, &players, builds.servers()) => result,
        result = builds.clone().serve() => result.map_err(|error| {
            tracing::error!(%error, "the build worlds stopped");
            unavailable("Build worlds stopped")
        }),
    };

    // Dropping the proxy closes admissions and existing Java connections.
    // Keep the API available while the agent acknowledges drain, save and exit.
    drop(status);
    let drained = timeout(Duration::from_secs(30), drain(&registry, &seed, &mut node))
        .await
        .unwrap_or_else(|_| Err(unavailable("Timed out waiting for instance exit reports")));
    let saved = builds
        .close()
        .await
        .map_err(|projects| build::unsaved(&projects));
    if let Err(error) = &saved {
        // Another failure may win below, and this one must not get lost.
        tracing::error!("{}", error.message);
    }
    let stopped = node.stop().await;
    if stopped.is_err() {
        // Nothing here can stop a server that outlived its monitor.
        let orphans = orphans(&seed);
        if !orphans.is_empty() {
            server.abort();
            let list = instances(&registry, &seed, None).await.unwrap_or_default();
            return Err(status::unconfirmed(&orphans, &list));
        }
        // A signal can race the restart of a crashed agent. Reclaim its
        // private inventory under the normal node lease before exiting.
        let mut recovery = atoll_node::Agent::open_local(
            &format!("http://{api}"),
            &seed.node_dir,
            seed.node_token,
        )
        .map_err(|_| unavailable("Cannot reclaim local monitors during shutdown"))?;
        recovery
            .shutdown()
            .await
            .map_err(|_| unavailable("Cannot confirm local monitor exits"))?;
    }
    server.abort();
    outcome.and(drained).and(saved).and(stopped)
}

/// Server processes that outlived their monitors. The node holds back each
/// replacement until they have exited, so the operator must see them.
fn orphans(seed: &Seed) -> Vec<Orphan> {
    atoll_node::orphans(&seed.node_dir).unwrap_or_else(|error| {
        tracing::warn!(%error, "cannot check for game servers without a monitor");
        Vec::new()
    })
}

async fn reconcile(registry: &Registry, seed: &Seed) -> Result<(), ApiError> {
    seed::apply::<Group>(
        registry,
        &seed.context,
        "group.reconcile",
        GroupRef {
            network_id: seed.network_id,
            group_id: seed.group_id,
        },
    )
    .await
    .map(drop)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LobbyStartup {
    Pending,
    WaitingForRoom,
    Requested,
}

async fn lobby_plan(
    registry: &Registry,
    seed: &Seed,
) -> Result<atoll_control::Reconciliation, ApiError> {
    #[derive(serde::Deserialize)]
    struct Projection {
        plan: atoll_control::Reconciliation,
    }
    let view: Projection = seed::read(
        registry,
        &seed.context,
        "group.scaling.plan",
        json!({"network_id": seed.network_id, "group_id": seed.group_id}),
    )
    .await?;
    Ok(view.plan)
}

/// Request the lobby once the local inventory is current. The controller
/// can start a large group in stages, even when a full reconcile cannot.
async fn reconcile_startup(
    registry: &Registry,
    seed: &Seed,
    startup: Instant,
    previous: LobbyStartup,
) -> Result<LobbyStartup, ApiError> {
    let target = json!({"network_id": seed.network_id, "group_id": seed.group_id});
    if previous == LobbyStartup::WaitingForRoom {
        // Only a prior failure needs the explicit startup retry. Automatic
        // scaling quarantines it. Wait for a feasible reconcile without
        // writing a succession of plans while the host is full.
        let plan = lobby_plan(registry, seed).await?;
        if plan.after.replicas < plan.target {
            return Ok(previous);
        }
    }
    let Err(error) = reconcile(registry, seed).await else {
        return Ok(LobbyStartup::Requested);
    };
    if atoll_ops::is_stale_plan(&error) && startup.elapsed() <= Duration::from_secs(90) {
        // The controller can place a batch between plan and apply. The
        // next supervision pass checks the assignments before planning again.
        return Ok(previous);
    }
    if atoll_control::is_placement_shortage(&error) {
        if previous != LobbyStartup::WaitingForRoom {
            tracing::warn!(reason = %error.message, "Waiting for room to start the lobby. The controller will retry.");
        }
        return Ok(LobbyStartup::WaitingForRoom);
    }
    let group: Group = seed::read(registry, &seed.context, "group.get", target).await?;
    // Between the two calls the controller may also have finished it.
    if error.code == ErrorCode::Conflict
        && startup.elapsed() <= Duration::from_secs(90)
        && group.rollout.is_some()
    {
        tracing::info!("Waiting for the interrupted rollout to restore the lobby");
        return Ok(LobbyStartup::Pending);
    }
    Err(error)
}

async fn instances(
    registry: &Registry,
    seed: &Seed,
    group_id: Option<GroupId>,
) -> Result<Vec<Instance>, ApiError> {
    let input = json!({"network_id": seed.network_id, "group_id": group_id});
    let list: Vec<Instance> = seed::read(registry, &seed.context, "instance.list", input).await?;
    Ok(list
        .into_iter()
        .filter(|i| i.assignment.node_id == seed.node_id)
        .collect())
}

fn backend(instance: &Instance, started: Timestamp, now: Timestamp) -> Backend {
    let a = &instance.assignment;
    let mut replica = instance.routing_replica(now);
    // Keep the generation visible, but require a heartbeat since this start.
    replica.ready &= instance.runtime_at.is_some_and(|at| at >= started);
    let mut backend = Backend::from_replica(replica, (Ipv4Addr::LOCALHOST, a.port).into());
    // Bind sanctions to trusted assignment IDs, independent of routing labels.
    backend.group = Some(a.group_id);
    backend.instance = Some(a.id);
    backend
}

fn lobby_ready(group: GroupId, backend: &Backend) -> bool {
    backend.group == Some(group)
        && backend.lobby
        && backend.online
        && backend.ready
        && !backend.blocked
        && !backend.draining
        && !backend.failed
}

fn failed_lobby(list: &[Instance]) -> Option<&Instance> {
    // Reconciliation can reuse a different slot (e.g. a later canary exit).
    // An older failed assignment must not abort that replacement's startup.
    let serving = list
        .iter()
        .filter(|i| !i.canary && i.assignment.intent == Intent::Run);
    if serving
        .clone()
        .any(|i| !matches!(i.phase, Phase::Failed | Phase::Stopped))
    {
        return None;
    }
    serving
        .filter(|i| i.phase == Phase::Failed)
        .max_by_key(|i| i.transitions.last().map(|t| t.at))
}

async fn publication(registry: &Registry, seed: &Seed) -> Result<RoutingPublication, ApiError> {
    seed::read(
        registry,
        &seed.context,
        "routing.policy.get",
        json!({"network_id": seed.network_id}),
    )
    .await
}

async fn local_inventory(
    registry: &Registry,
    seed: &Seed,
    started: Timestamp,
) -> Result<bool, ApiError> {
    let history: Vec<atoll_control::HealthSample> = seed::read(
        registry,
        &seed.context,
        "node.health",
        json!({"network_id": seed.network_id, "node_id": seed.node_id}),
    )
    .await?;
    Ok(history.last().is_some_and(|sample| {
        sample.at >= started
            && Timestamp::now()
                .duration_since(sample.at)
                .is_some_and(|age| age < atoll_control::RUNTIME_LEASE)
    }))
}

struct DirectoryChanges {
    store: atoll_store::Store,
    events: Subscription,
    bedrock: Option<atoll_ops::bedrock::Host>,
}

impl DirectoryChanges {
    fn new(
        store: &atoll_store::Store,
        bedrock: Option<atoll_ops::bedrock::Host>,
    ) -> Result<Self, ApiError> {
        let events = store.subscribe_from(store.read(|tx| tx.outbox_tail())?);
        if let Some(host) = &bedrock {
            host.refresh(store)?;
        }
        Ok(Self {
            store: store.clone(),
            events,
            bedrock,
        })
    }

    /// Wait for a change and report whether the cached policy needs a refresh.
    async fn policy_dirty(&mut self) -> Result<bool, ApiError> {
        let event = self
            .events
            .recv()
            .await?
            .ok_or_else(|| unavailable("Control event stream stopped"))?;
        let tail = self.store.read(|tx| tx.outbox_tail())?;
        if event.seq < tail {
            // Both snapshots read current state. Subscribe again first so
            // concurrent commits remain visible, then refresh both since
            // any skipped notification could be a policy publication.
            self.events = self.store.subscribe_from(tail);
            if let Some(host) = &self.bedrock {
                host.refresh(&self.store)?;
            }
            return Ok(true);
        }
        if event.topic == Applied::TOPIC
            && event.payload["operation"] == "network.bedrock.set"
            && let Some(host) = &self.bedrock
        {
            host.refresh(&self.store)?;
        }
        Ok(event.topic == Applied::TOPIC && event.payload["operation"] == "routing.policy.publish")
    }
}

#[expect(clippy::too_many_arguments, reason = "the one loop that joins them")]
async fn supervise(
    registry: &Registry,
    seed: &Seed,
    node: &mut Node,
    status: &mut Status,
    mut publisher: DirectoryPublisher,
    mut changes: DirectoryChanges,
    guests: &build::Guests,
    mut worlds: tokio::sync::watch::Receiver<Vec<atoll_build::HostedServer>>,
) -> Result<(), ApiError> {
    let started = Timestamp::now();
    let mut launched = Instant::now();
    let mut startup = launched;
    let mut waiting = Vec::new();
    let mut failures = 0;
    let mut announced = false;
    let mut lobby = LobbyStartup::Pending;
    let mut revision = 0;
    let mut policy = Arc::new(publication(registry, seed).await?.compile()?);
    loop {
        if node.exited()? {
            if launched.elapsed() > Duration::from_secs(60) {
                failures = 0;
            }
            if failures >= 3 {
                return Err(unavailable("Local node repeatedly exited. Check node.toml"));
            }
            tracing::warn!("Restarting local node and adopting its existing monitors");
            sleep(Duration::from_millis(250 << failures)).await;
            *node = Node::start(seed, status.api, node.calm).await?;
            launched = Instant::now();
            failures += 1;
        }
        let mut list = instances(registry, seed, None).await?;
        let orphans = orphans(seed);
        if orphans != waiting {
            status.waiting(&orphans, &list)?;
            waiting = orphans;
        }
        if !waiting.is_empty() {
            // Only the operator can end a process without a monitor. Wait
            // for it instead of failing startup.
            startup = Instant::now();
        }
        let now = Timestamp::now();
        let mut backends: Vec<_> = list.iter().map(|i| backend(i, started, now)).collect();
        // Startup and local status still describe the provisioned lobby only.
        let ready = backends.iter().any(|b| lobby_ready(seed.group_id, b));
        guests.lobbies(&backends);
        backends.extend(worlds.borrow_and_update().iter().map(build::backend));
        list.retain(|i| i.assignment.group_id == seed.group_id);
        revision += 1;
        publisher
            .replace(
                Snapshot::new(revision, backends)
                    .map_err(proxy_error)?
                    .with_policy(policy.clone()),
            )
            .map_err(proxy_error)?;
        status.update(seed, node.pid(), &list, ready, policy.revision())?;
        if !announced {
            let stopped = list
                .iter()
                .all(|i| matches!(i.phase, Phase::Stopped | Phase::Failed));
            if lobby == LobbyStartup::WaitingForRoom {
                // There is no startup deadline until the controller finds
                // room. Once it places a server, normal failure checks apply.
                startup = Instant::now();
                if !stopped {
                    lobby = LobbyStartup::Requested;
                }
            }
            if ready || lobby_plan(registry, seed).await?.target == 0 {
                status.announce()?;
                announced = true;
            } else if list.iter().any(|i| {
                i.assignment.intent != Intent::Run
                    && !matches!(i.phase, Phase::Failed | Phase::Stopped)
            }) {
                // A failed serving generation can have a trial process
                // still closing. Keep the retry until its reservation clears.
                if startup.elapsed() > Duration::from_secs(90) {
                    return Err(unavailable("Lobby exit confirmation timed out"));
                }
            } else if let Some(failed) = failed_lobby(&list) {
                // A new invocation retries an earlier failure once, after
                // enrollment. In this run only a lost monitor can trigger a
                // fresh attempt after the agent exhausts its retry budget.
                if lobby == LobbyStartup::Requested
                    || failed
                        .transitions
                        .last()
                        .is_none_or(|t| t.at >= started && t.reason != atoll_node::MONITOR_LOST)
                {
                    return Err(unavailable(
                        "Lobby startup failed. Inspect instance history and node logs",
                    ));
                }
                if local_inventory(registry, seed, started).await? {
                    lobby = reconcile_startup(registry, seed, startup, lobby).await?;
                } else if startup.elapsed() > Duration::from_secs(90) {
                    return Err(unavailable("No local node heartbeat after restart"));
                }
            } else if startup.elapsed() > Duration::from_secs(90) {
                return Err(unavailable(
                    "No ready lobby. Check node status and instance logs",
                ));
            } else if (lobby == LobbyStartup::Pending
                || (lobby == LobbyStartup::WaitingForRoom
                    && list.iter().any(|i| i.phase == Phase::Failed)))
                && stopped
                && local_inventory(registry, seed, started).await?
            {
                // A previous host may have stopped mid-drain. Wait for the
                // acknowledgement before asking for the next generation.
                lobby = reconcile_startup(registry, seed, startup, lobby).await?;
            }
        }
        // A quiet network still needs to expire stale leases. Otherwise wait
        // for committed changes instead of continuously auditing idle reads.
        tokio::select! {
            result = node.wait() => result?,
            dirty = changes.policy_dirty() => {
                if dirty? {
                    // Always reload the latest head. Replayed notifications can
                    // skip revisions but cannot roll back a newer directory.
                    let active = publication(registry, seed).await?;
                    if active.revision > policy.revision() {
                        policy = Arc::new(active.compile()?);
                    }
                }
            }
            changed = worlds.changed() => {
                changed.map_err(|_| unavailable("Build worlds stopped"))?;
            }
            () = sleep(Duration::from_secs(10)) => {}
        }
    }
}

// Ignore failures from before this shutdown. An automatic restart can race
// the drain request, so check the generation we actually saw running.
fn unclean_exit(pending: &mut HashMap<InstanceId, u64>, instance: &Instance) -> bool {
    let a = &instance.assignment;
    let previous = if matches!(instance.phase, Phase::Stopped | Phase::Failed) {
        pending.remove(&a.id)
    } else {
        pending
            .insert(a.id, a.generation)
            .filter(|&g| g != a.generation)
    };
    let Some(generation) = previous else {
        return false;
    };
    let failed = generation == a.generation && instance.phase == Phase::Failed
        || instance
            .transitions
            .iter()
            .rev()
            .find(|t| t.generation == generation)
            .is_some_and(|t| t.phase == Phase::Failed || t.reason == "forced_stop");
    if failed {
        tracing::error!(instance = %a.id, generation, "Unclean server exit during shutdown");
    }
    failed
}

async fn drain(registry: &Registry, seed: &Seed, node: &mut Node) -> Result<(), ApiError> {
    let mut pending = HashMap::new();
    let mut failed = false;
    loop {
        if node.exited()? {
            return Err(unavailable("Local node unavailable during shutdown"));
        }
        let list = instances(registry, seed, None).await?;
        let orphans = orphans(seed);
        let mut waiting = false;
        let mut stuck = true;
        for instance in &list {
            failed |= unclean_exit(&mut pending, instance);
            if matches!(instance.phase, Phase::Stopped | Phase::Failed) {
                continue;
            }
            waiting = true;
            let a = &instance.assignment;
            // No drain request can reach a server without its monitor.
            stuck &= orphans
                .iter()
                .any(|o| o.instance == a.id && o.generation == a.generation);
            if a.intent == Intent::Run {
                let request = Shutdown::<false> {
                    network_id: seed.network_id,
                    group_id: a.group_id,
                    instance_id: a.id,
                    generation: a.generation,
                };
                if let Err(error) =
                    seed::apply::<Assignment>(registry, &seed.context, "instance.drain", request)
                        .await
                    && error.code != ErrorCode::Conflict
                {
                    return Err(error);
                }
            }
        }
        if !waiting {
            if failed {
                return Err(unavailable(
                    "A server did not stop cleanly. Check instance history and its last save",
                ));
            }
            return Ok(());
        }
        if stuck {
            return Err(status::unconfirmed(&orphans, &list));
        }
        sleep(Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_directory_refresh_covers_a_burst_and_keeps_policy_updates() -> anyhow::Result<()> {
        use atoll_store::{Store, WriteTransaction};

        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let mut changes = DirectoryChanges::new(&store, None)?;
        let publish = json!({"operation":"routing.policy.publish"});
        store.write(|tx| {
            tx.append("other", ())?;
            tx.append(Applied::TOPIC, &publish)?;
            tx.append("other", ())
        })?;
        let wait = Duration::from_secs(5);
        assert!(timeout(wait, changes.policy_dirty()).await??);
        store.write(|tx| tx.append("other", ()))?;
        assert!(!timeout(wait, changes.policy_dirty()).await??);
        store.write(|tx| tx.append(Applied::TOPIC, publish))?;
        assert!(timeout(wait, changes.policy_dirty()).await??);
        Ok(())
    }

    #[test]
    fn up_uses_the_browser_port_convention() {
        let origin = |addr: &str| browser_origin(addr.parse().unwrap()).unwrap();
        assert_eq!(origin("127.0.0.1:80"), "http://127.0.0.1");
        assert_eq!(origin("[::1]:80"), "http://[::1]");
        assert_eq!(origin("127.0.0.1:8080"), "http://127.0.0.1:8080");
    }

    #[test]
    fn insights_close_disconnected_local_players_after_a_bundled_restart() -> anyhow::Result<()> {
        use atoll_auth::players::{Subject, recover_edge_sessions};
        use atoll_store::{Store, insights};
        use atoll_types::{
            NetworkId,
            insights::Range,
            players::{Destination, Profile},
        };

        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let proxy = InstanceId::generate();
        {
            let store = Store::open(dir.path())?;
            store.write(|tx| insights::start(tx, network, Timestamp::now()))?;
            let auth = Authenticator::new(store.clone());
            auth.player_login(
                Subject {
                    network,
                    player: "00000000-0000-4000-8000-000000000033".parse()?,
                },
                Profile {
                    name: "Guest33".into(),
                    skin: None,
                },
                Destination {
                    proxy,
                    backend: InstanceId::generate(),
                    world: "hub".into(),
                },
            )?;
            let view = store
                .read(|tx| insights::activity(tx, network, None, Range::Days7, Timestamp::now()))?;
            assert_eq!(view.online, 1);
            // Drop the host and its durable store without a disconnect.
        }
        let store = Store::open(dir.path())?;
        assert_eq!(recover_edge_sessions(&store, network)?.len(), 1);
        recover_local_edge(store.clone(), network, proxy)?;
        recover_local_edge(store.clone(), network, proxy)?;
        assert!(recover_edge_sessions(&store, network)?.is_empty());
        let now = Timestamp::now();
        let tomorrow = now.checked_add(Duration::from_secs(86_400)).unwrap();
        store.read(|tx| {
            assert_eq!(
                insights::activity(tx, network, None, Range::Days7, now)?.online,
                0
            );
            let view = insights::activity(tx, network, None, Range::Days7, tomorrow)?;
            assert_eq!(view.online, 0);
            assert_eq!(view.players.last().unwrap().peak, 0);
            assert_eq!(view.unique.last().unwrap().estimated, 0);
            Ok(())
        })?;
        Ok(())
    }

    fn lobby(group: GroupId, phase: Phase, generation: u64, port: u16) -> Instance {
        Instance {
            assignment: Assignment {
                id: InstanceId::generate(),
                group_id: group,
                node_id: atoll_types::NodeId::generate(),
                generation,
                restarts: 0,
                port_tries: 0,
                port,
                intent: Intent::Run,
                template_id: atoll_types::TemplateId::generate(),
                revision: 1,
            },
            group_kind: Some(atoll_control::GroupKind::Lobby),
            canary: false,
            retiring: false,
            exclusive: false,
            spectator_limit: None,
            content_release: None,
            phase,
            live_at: None,
            runtime: None,
            runtime_at: None,
            transitions: vec![],
        }
    }

    #[test]
    fn shutdown_reports_only_unclean_exits_seen_during_this_drain() {
        let mut pending = HashMap::new();
        for (phase, reason, failed) in [
            (Phase::Stopped, "graceful_stop", false),
            (Phase::Stopped, "forced_stop", true),
            (Phase::Failed, "save_failed", true),
        ] {
            let mut server = lobby(GroupId::generate(), Phase::Saving, 2, 25566);
            assert!(!unclean_exit(&mut pending, &server));
            server.phase = phase;
            server.transitions.push(atoll_control::Transition {
                generation: 2,
                node_id: server.assignment.node_id,
                phase,
                reason: reason.into(),
                at: Timestamp::now(),
                outcome: None,
            });
            assert_eq!(unclean_exit(&mut pending, &server), failed);
            assert!(!unclean_exit(&mut pending, &server));

            // The next poll might already show a replacement.
            server.assignment.generation = 3;
            server.phase = Phase::Assigned;
            pending.insert(server.assignment.id, 2);
            assert_eq!(unclean_exit(&mut pending, &server), failed);
            assert_eq!(pending[&server.assignment.id], 3);
        }
    }

    #[test]
    fn failed_slot_does_not_abort_a_replacement_starting_in_another_slot() {
        let group = GroupId::generate();
        let mut list = [
            lobby(group, Phase::Failed, 1, 25566),
            lobby(group, Phase::Assigned, 2, 25567),
        ];
        assert!(failed_lobby(&list).is_none());
        list.swap(0, 1);
        list[0].phase = Phase::Starting;
        assert!(failed_lobby(&list).is_none());
        let now = Timestamp::now();
        assert!(!lobby_ready(group, &backend(&list[0], now, now)));

        // A trial alone cannot replace or mask a failed serving lobby.
        list[0].canary = true;
        list[0].phase = Phase::Ready;
        assert_eq!(
            failed_lobby(&list).map(|i| i.assignment.id),
            Some(list[1].assignment.id)
        );
        assert!(!lobby_ready(group, &backend(&list[0], now, now)));
    }

    #[test]
    fn isolated_or_draining_lobby_cannot_announce_startup() {
        let group = GroupId::generate();
        let mut b = Backend::ready("trial", 1, (Ipv4Addr::LOCALHOST, 25566).into(), 20);
        b.group = Some(group);
        b.blocked = true;
        assert!(!lobby_ready(group, &b));
        b.blocked = false;
        b.draining = true;
        assert!(!lobby_ready(group, &b));
        b.draining = false;
        assert!(lobby_ready(group, &b));
    }

    #[tokio::test]
    async fn insecure_listeners_are_rejected_before_provisioning() -> anyhow::Result<()> {
        let any = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)).to_string();
        for flag in ["--listen-public", "--listen-api"] {
            let args = command().try_get_matches_from(["up", "--offline-dev", flag, &any])?;
            let result = run(atoll_auth::registry()?, &args).await;
            assert!(matches!(
                result,
                Err(ApiError {
                    code: ErrorCode::InvalidInput,
                    ..
                })
            ));
        }
        assert_eq!(socket("localhost:0"), Ok((Ipv4Addr::LOCALHOST, 0).into()));
        assert!(socket("example.invalid:25565").is_err());
        Ok(())
    }
}
