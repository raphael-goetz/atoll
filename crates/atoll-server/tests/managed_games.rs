// Own test program: the node agent re-runs this executable as its detached monitor.
//! The reference games on a real managed arena: the control plane pins the
//! game component and its manifest, the enrolled node stages both, the server
//! process loads the build, test bots play, and the sealed round results reach
//! durable storage and are read back through operations.
//!
//! Scenarios: `capture` (hold the hill), `ring` (team elimination, best of
//! three), `parkour` (timed runs, best time across a server restart) and
//! `queue` (players join through the proxy and its queue; no console line and
//! no arena command is sent by hand).
//! `sounds` plays no game: a release with sounds placed on two lobby templates
//! and on a published map reaches one server of each through the same path.
//! `dev` runs a private overlay, a tick profile and live game replacements.
//! `secrets` starts a component that refuses to play without its credential.
//! Pass a scenario name to run only that one; all run by default.
//!
//! Every wait is bounded by an event the game produces. The bounds are far
//! below the game's own time limits, so a slow machine can fail a wait but
//! never lets a round end by its clock instead of the rule under test.

#[cfg(feature = "dev")]
#[path = "support/managed_dev.rs"]
mod dev;
#[path = "support/native_map.rs"]
mod native_map;
#[path = "support/managed_sounds.rs"]
mod sounds;

use std::{
    env, fs,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use atoll_api::{Api, Limits};
use atoll_auth::Authenticator;
use atoll_client::Client;
use atoll_control::{
    Assignment, GameBest, Instance, Phase, StoredResult, admission::Authority, queues::MatchView,
};
use atoll_game_host::{Capability, GameManifest, testing};
use atoll_node::Agent;
use atoll_proxy::{
    Backend, DirectoryPublisher, MojangVerifier, Proxy, ProxyConfig, Snapshot,
    packs::PackConfig,
    sanctions::{EdgeConfig, local_authority},
};
use atoll_store::{BlobId, Storage, Store};
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions, PROTOCOL_VERSION};
use atoll_types::{InstanceId, NetworkId, OperationId, Scope, Timestamp};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

// The agent uses its own executable as the detached monitor.
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().collect();
    if args.get(1).is_some_and(|s| s == "node") {
        ensure!(args.len() == 5 && args[3] == "--directory");
        if args[2] == "exec-server" {
            atoll_node::exec_server(Path::new(&args[4]))?;
        } else {
            ensure!(args[2] == "supervise");
            atoll_node::supervise(Path::new(&args[4]))?;
        }
        return Ok(());
    }
    let only: Vec<String> = args
        .iter()
        .skip(1)
        .filter_map(|a| a.to_str())
        .filter(|a| !a.starts_with('-'))
        .map(str::to_owned)
        .collect();
    let wanted = |name: &str| only.is_empty() || only.iter().any(|o| name.contains(o.as_str()));
    if wanted("drain") {
        timeout(Duration::from_secs(150), drain_round()).await??;
        println!("drain: the match ran until departure and sealed one abort");
    }
    if wanted("missing_manifest") {
        timeout(Duration::from_secs(90), missing_manifest()).await??;
        println!("missing_manifest: the template was refused");
    }
    if wanted("capture") {
        timeout(Duration::from_secs(240), capture_round()).await??;
        println!("capture: managed game acceptance passed");
    }
    if wanted("ring") {
        timeout(Duration::from_secs(300), ring_match()).await??;
        println!("ring: managed elimination match passed");
    }
    if wanted("parkour") {
        timeout(Duration::from_secs(300), parkour_runs()).await??;
        println!("parkour: best time survived a restart");
    }
    if wanted("queue") {
        timeout(Duration::from_secs(300), queued_ring()).await??;
        println!("queue: a queued match ran its game through the proxy");
    }
    if wanted("sounds") {
        timeout(Duration::from_secs(300), sounds::placed_sounds()).await??;
        println!("sounds: each server played only the sounds of its place");
    }
    #[cfg(feature = "dev")]
    if wanted("dev") {
        timeout(Duration::from_secs(300), dev::session()).await??;
        println!("dev: private diagnostics and game reload passed");
    }
    if wanted("secrets") {
        timeout(Duration::from_secs(180), service_credential()).await??;
        println!("secrets: the managed arena supplied its game with a named credential");
    }
    Ok(())
}

async fn apply(client: &Client, name: &str, input: Value) -> Result<Value> {
    let plan = client.plan(name, &input).await?;
    Ok(client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(name, &input, plan.plan_id, None)
        .await?
        .output)
}

/// Walk to a point. A server teleport on the way, which the games send when a
/// player crosses a line, ends the walk early.
async fn walk(bot: &mut Bot, x: f64, y: f64, z: f64) -> Result<()> {
    match bot.move_to(x, y, z).await {
        Ok(()) | Err(BotError::MovementInterrupted) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

async fn bests(host: &Host, game: &str, stat: &str) -> Result<Vec<GameBest>> {
    Ok(host
        .reader()
        .read(
            "game.results.best",
            &json!({"network_id":host.network, "game":game, "stat":stat}),
        )
        .await?
        .output)
}

fn offline_uuid(name: &str) -> Uuid {
    uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{name}")).0).into_uuid()
}

/// Stop the detached monitor and its server if an assertion fails.
struct Attempt(PathBuf);

impl Drop for Attempt {
    fn drop(&mut self) {
        if self.0.join("launch.json").is_file() && fs::write(self.0.join("stop"), []).is_ok() {
            let deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < deadline {
                if fs::read(self.0.join("status.json"))
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .is_some_and(|s| s["exit"].is_string())
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// The public listener: a proxy with the network's admission authority and a
/// directory that follows the instances, wired as `atoll up` does.
struct Edge {
    publisher: DirectoryPublisher,
    revision: u64,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Edge {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

struct Host {
    store: Store,
    edge: Option<Edge>,
    owner: Client,
    agent: Agent,
    group: Value,
    network: NetworkId,
    data: tempfile::TempDir,
    game: Option<BlobId>,
    service: tokio::task::JoinHandle<std::io::Result<()>>,
    attempts: Vec<Attempt>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.attempts.clear();
        self.service.abort();
    }
}

impl Host {
    /// One round of the node agent. With a proxy, its directory follows the
    /// reported instances.
    async fn tick(&mut self) -> Result<()> {
        self.agent.tick().await?;
        if self.edge.is_some() {
            let now = Timestamp::now();
            let backends = self
                .instances()
                .await?
                .iter()
                .map(|instance| {
                    let a = &instance.assignment;
                    let mut backend = Backend::from_replica(
                        instance.routing_replica(now),
                        (Ipv4Addr::LOCALHOST, a.port).into(),
                    );
                    backend.group = Some(a.group_id);
                    backend.instance = Some(a.id);
                    backend
                })
                .collect();
            if let Some(edge) = &mut self.edge {
                edge.revision += 1;
                edge.publisher
                    .replace(Snapshot::new(edge.revision, backends)?)?;
            }
        }
        Ok(())
    }

    /// Open the public listener.
    async fn open_edge(&mut self, packs: Option<PackConfig>) -> Result<SocketAddr> {
        let (authority, token) =
            local_authority(self.store.clone(), self.network, InstanceId::generate());
        let control = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let endpoint = format!("http://{}", control.local_addr()?);
        let api = tokio::spawn(async move {
            let _ = axum::serve(control, authority).await;
        });
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let (publisher, directory) = DirectoryPublisher::new(Snapshot::new(0, vec![])?);
        let proxy = Proxy::new(
            ProxyConfig {
                listen: address,
                online_mode: false,
                ..ProxyConfig::default()
            },
            FORWARDING.into(),
            Arc::new(directory),
            Arc::new(MojangVerifier::new()?),
        )
        .await?
        .with_authority(Authority::managed(self.store.clone(), self.network))
        .with_sanctions(EdgeConfig {
            network: self.network,
            endpoint,
            token,
            data_dir: self.data.path().join("edge"),
            freshness: Duration::from_secs(10),
            address_key: [31; 32],
            channels: Default::default(),
        })
        .await?;
        let proxy = match packs {
            Some(packs) => proxy.with_packs(packs)?,
            None => proxy,
        };
        let java = tokio::spawn(async move {
            let _ = proxy.serve(listener).await;
        });
        self.edge = Some(Edge {
            publisher,
            revision: 0,
            tasks: vec![api, java],
        });
        self.tick().await?;
        Ok(address)
    }

    /// The owner in the network's own scope. Results name players, and player
    /// reads are granted only there.
    fn reader(&self) -> Client {
        self.owner.clone().with_scope(Scope::Network(self.network))
    }

    /// Read `queue.inspect`, as an operator does.
    async fn queue(&self) -> Result<Value> {
        Ok(self
            .owner
            .read("queue.inspect", &json!({"network_id":self.network}))
            .await?
            .output)
    }

    /// Wait until the proxy handed `bot` over to the arena.
    async fn handed_over(&mut self, bot: &mut Bot) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.tick().await?;
            match bot
                .wait_for(
                    |event| matches!(event, BotEvent::Reconfigured { .. }),
                    Duration::from_millis(100),
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(BotError::Timeout(_)) => {}
                Err(error) => return Err(error.into()),
            }
            if Instant::now() >= deadline {
                bail!("no handoff; queue: {}", self.queue().await?);
            }
        }
    }

    async fn instances(&self) -> Result<Vec<Instance>> {
        Ok(self
            .owner
            .read::<Vec<Instance>>("instance.list", &self.group)
            .await?
            .output)
    }

    async fn instance(&self) -> Result<Instance> {
        let mut instances = self.instances().await?;
        ensure!(instances.len() == 1);
        instances.pop().context("missing assignment")
    }

    fn instance_root(&self, assignment: &Assignment) -> PathBuf {
        self.data
            .path()
            .join("dev/instances")
            .join(assignment.id.to_string())
    }

    /// The operator of a remote node places the forwarding key once per
    /// instance. Returns the instance's private data directory.
    fn place_key(&self, assignment: &Assignment) -> Result<PathBuf> {
        let private = self.instance_root(assignment).join("data");
        fs::create_dir_all(&private)?;
        fs::write(private.join("forwarding.secret"), FORWARDING)?;
        Ok(private)
    }

    /// Guard the generation's process and wait until it is ready, with both
    /// pins of a game staged.
    async fn ready(&mut self, assignment: &Assignment) -> Result<()> {
        let root = self.instance_root(assignment);
        self.attempts
            .push(Attempt(root.join(assignment.generation.to_string())));
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.tick().await?;
            let ready = self.instances().await?.into_iter().find(|i| {
                i.assignment.id == assignment.id && i.assignment.generation == assignment.generation
            });
            match ready.map(|i| i.phase) {
                Some(Phase::Ready) => break,
                Some(Phase::Failed) => bail!("generation failed"),
                _ => ensure!(Instant::now() < deadline, "generation not ready"),
            }
            sleep(Duration::from_millis(75)).await;
        }
        if let Some(game) = self.game {
            let staged = root.join("data/games");
            ensure!(staged.join(format!("{game}.wasm")).is_file());
            ensure!(staged.join(format!("{game}.json")).is_file());
        }
        Ok(())
    }

    fn target(&self, assignment: &Assignment) -> Value {
        let mut target = self.group.clone();
        target["instance_id"] = json!(assignment.id);
        target["generation"] = json!(assignment.generation);
        target
    }

    /// Apply an arena command and wait for the server's acknowledgement.
    async fn arena(&mut self, name: &str, input: Value) -> Result<u32> {
        let receipt = apply(&self.owner, name, input).await?;
        let sequence = receipt["sequence"].as_u64().context("no sequence")?;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.tick().await?;
            if let Some(ack) = self
                .instance()
                .await?
                .runtime
                .and_then(|r| r.arena)
                .and_then(|a| a.last_command)
                && ack.sequence == sequence
            {
                return ack.match_id.with_context(|| format!("{name} failed"));
            }
            ensure!(Instant::now() < deadline, "timed out waiting for {name}");
            sleep(Duration::from_millis(80)).await;
        }
    }

    async fn console(&self, target: &Value, command: &str) -> Result<()> {
        let mut input = target.clone();
        input["command"] = json!(command);
        apply(&self.owner, "instance.console.send", input).await?;
        Ok(())
    }

    /// Keep the node agent working for a while.
    async fn settle(&mut self) -> Result<()> {
        for _ in 0..20 {
            self.tick().await?;
            sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }

    /// Keep the node agent working while `bot` waits for a system message
    /// that `accept` takes. Returns the message.
    async fn message_where(
        &mut self,
        bot: &mut Bot,
        what: &str,
        mut accept: impl FnMut(&str) -> bool,
    ) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut last = None;
        loop {
            self.tick().await?;
            let event = timeout(
                Duration::from_millis(250),
                bot.wait_for(
                    |event| match event {
                        BotEvent::SystemMessage(body) => {
                            last = Some(body.clone());
                            accept(body)
                        }
                        _ => false,
                    },
                    Duration::from_millis(250),
                ),
            )
            .await;
            match event {
                Ok(Ok(BotEvent::SystemMessage(body))) => return Ok(body),
                Ok(Err(error @ (BotError::Disconnected(_) | BotError::Closed))) => {
                    bail!(
                        "{} left before {what}: {error}; last message: {last:?}",
                        bot.uuid()
                    );
                }
                _ => {}
            }
            ensure!(
                Instant::now() < deadline,
                "{} did not see {what}; last message: {last:?}",
                bot.uuid()
            );
        }
    }

    async fn message(&mut self, bot: &mut Bot, text: &str) -> Result<String> {
        self.message_where(bot, &format!("{text:?}"), |body| body.contains(text))
            .await
    }

    /// Wait until the server moved `bot` to `at` (horizontal position and height).
    async fn moved_to(&mut self, bot: &mut Bot, at: [f64; 3]) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(30);
        while (0..3).any(|i| (bot.position()[i] - at[i]).abs() > 0.1) {
            self.tick().await?;
            let _ = timeout(Duration::from_millis(200), bot.events().recv()).await;
            ensure!(
                Instant::now() < deadline,
                "{} not moved to {at:?}, at {:?}",
                bot.uuid(),
                bot.position()
            );
        }
        Ok(())
    }

    /// Wait for the first stored result of `game` and check its provenance.
    async fn result(&mut self, game: &str, assignment: &Assignment) -> Result<StoredResult> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let outbox = self.instance_root(assignment).join("data/results");
        let stored = loop {
            self.tick().await?;
            let results: Vec<StoredResult> = self
                .reader()
                .read(
                    "game.results.list",
                    &json!({"network_id":self.network, "game":game}),
                )
                .await?
                .output;
            if let Some(stored) = results.into_iter().next() {
                break stored;
            }
            // Surface a refused submission instead of only logging it.
            self.agent.results().await?;
            ensure!(
                Instant::now() < deadline,
                "no durable result; outbox: {:?}",
                fs::read_dir(&outbox).map(|dir| dir
                    .filter_map(|e| Some(e.ok()?.file_name()))
                    .collect::<Vec<_>>())
            );
            sleep(Duration::from_millis(100)).await;
        };
        ensure!(stored.instance_id == assignment.id);
        ensure!(stored.generation == assignment.generation);
        ensure!(Some(&stored.record.digest) == self.game.map(|game| game.to_string()).as_ref());
        // The outbox is empty once control stored the record.
        ensure!(
            fs::read_dir(&outbox)?.next().is_none(),
            "submitted results stay in the outbox"
        );
        Ok(stored)
    }

    /// Open a match, run the game in it, place the named players, connect a
    /// bot for each and start the round.
    async fn play(&mut self, assignment: &Assignment, names: &[&str]) -> Result<Vec<Bot>> {
        let target = self.target(assignment);
        let id = self.arena("arena.match.create", target.clone()).await?;
        let mut in_match = target.clone();
        in_match["match_id"] = json!(id);
        in_match["build"] = json!(self.game);
        self.arena("arena.match.game", in_match).await?;
        let uuids: Vec<String> = names.iter().map(|n| offline_uuid(n).to_string()).collect();
        self.console(&target, &format!("game place {id} {}", uuids.join(" ")))
            .await?;
        // The placement reaches the server with a later report; give it a moment.
        self.settle().await?;
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, assignment.port));
        let mut bots = Vec::new();
        for name in names {
            bots.push(Bot::connect(address, BotOptions::named(*name)).await?);
        }
        self.settle().await?;
        self.console(&target, &format!("game start {id}")).await?;
        Ok(bots)
    }

    /// Disconnect the bots, drain the generation and wait until it stopped.
    async fn finish(mut self, bots: Vec<Bot>, assignment: &Assignment) -> Result<()> {
        for bot in bots {
            bot.disconnect().await?;
        }
        apply(&self.owner, "instance.drain", self.target(assignment)).await?;
        self.wait_stopped(assignment).await
    }

    async fn wait_stopped(&mut self, assignment: &Assignment) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.tick().await?;
            let phase = self
                .instances()
                .await?
                .into_iter()
                .find(|i| {
                    (i.assignment.id, i.assignment.generation)
                        == (assignment.id, assignment.generation)
                })
                .map(|i| i.phase);
            if phase.is_none_or(|phase| phase == Phase::Stopped) {
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "drain did not stop: {phase:?}");
            sleep(Duration::from_millis(75)).await;
        }
    }
}

/// Key shared by the proxy and the arena in this test only.
const FORWARDING: &str = "test-only-forwarding-key-0123456789abcdef";
const TRUST_PROXY: &str = r#"
        [server.forwarding]
        secret_file = "forwarding.secret"
        trusted_proxies = ["localhost"]
"#;

/// How players reach the arena.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Access {
    /// Bots connect to the arena's own port.
    Direct,
    /// Only players a proxy forwards.
    Proxy,
}

fn budget(servers: u32) -> Value {
    json!({"cpu_millis":1000 * servers, "memory_mib":1024 * servers})
}

/// Control and an enrolled node with room for `servers` servers, but no group
/// yet. Returns the pin of the server executable.
async fn install(servers: u32) -> Result<(Host, BlobId)> {
    install_on(servers, 0).await
}

/// A nonzero control port reserves the following ports for the node.
#[allow(clippy::too_many_lines)]
async fn install_on(servers: u32, port: u16) -> Result<(Host, BlobId)> {
    let root = tempfile::tempdir()?;
    let data = root.path();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(data, fs::Permissions::from_mode(0o700))?;
    }
    let store = Store::open(data.join("control"))?;
    let auth = Authenticator::new(store.clone());
    let credential = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &credential)?;
    let session = auth.login("owner", &credential, "fixture")?;
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let router = Api::new(atoll_auth::registry()?, store.clone())
        .with_origin(origin.clone())
        .with_limits(Limits {
            requests_per_minute: 100_000,
            ..Limits::default()
        })
        .router();
    let service = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    let owner = Client::new(&origin)?.cookie(session.token);
    let network = apply(
        &owner,
        "network.create",
        json!({"name":"games", "budget":budget(servers)}),
    )
    .await?;
    let network: NetworkId = serde_json::from_value(network["id"].clone())?;
    apply(
        &owner,
        "environment.create",
        json!({"network_id":network, "name":"dev"}),
    )
    .await?;
    let identity = apply(
        &owner,
        "token.create",
        json!({
            "kind":"node", "scope":Scope::Network(network), "label":"test node",
            "capabilities":["node.assignments", "node.report"],
            "expires_at":Timestamp::now().checked_add(Duration::from_secs(600))
        }),
    )
    .await?;
    // A spare port: a restarted generation may bind while the old one drains.
    let sockets = (0..=servers)
        .map(|index| {
            let game_port = if port == 0 {
                0
            } else {
                port + 1 + u16::try_from(index)?
            };
            Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, game_port))?)
        })
        .collect::<Result<Vec<_>>>()?;
    let ports: Vec<Value> = sockets
        .iter()
        .map(|socket| {
            let port = socket.local_addr()?.port();
            Ok(json!({"first":port, "last":port}))
        })
        .collect::<Result<_>>()?;
    drop(sockets);
    let node = apply(
        &owner,
        "node.register",
        json!({
            "network_id":network, "environment":"dev", "name":"local", "capacity":budget(servers),
            "ports":ports, "credential_id":identity["id"]
        }),
    )
    .await?;
    fs::write(
        data.join("node.toml"),
        format!(
            "network_id = \"{network}\"\nnode_id = {}\nenvironment = \"dev\"\n\
             [supervision]\ngrace_ms = 15000\nstartup_ms = 30000\nrestart_limit = 0\n",
            node["id"]
        ),
    )?;
    let agent = Agent::open(
        &origin,
        data,
        identity["token"]
            .as_str()
            .context("missing identity")?
            .into(),
        None,
    )?;

    // Seed the node cache with the server executable instead of sending it.
    let runtime = store
        .blobs()
        .put_reader(fs::File::open(env!("CARGO_BIN_EXE_atoll-server"))?)?;
    let digest = runtime.to_string();
    let shard = Path::new("blobs").join(&digest[..2]);
    let cache = data.join("dev/cache").join(&shard);
    fs::create_dir_all(&cache)?;
    fs::hard_link(
        data.join("control").join(&shard).join(&digest[2..]),
        cache.join(&digest[2..]),
    )?;

    let host = Host {
        store,
        edge: None,
        owner,
        agent,
        group: Value::Null,
        network,
        data: root,
        game: None,
        service,
        attempts: Vec::new(),
    };
    Ok((host, runtime))
}

/// Control, a node and one arena replica running `component` with `manifest`.
async fn launch(
    component: &[u8],
    manifest: &GameManifest,
    access: Access,
) -> Result<(Host, Assignment)> {
    launch_with_grants(component, manifest, access, &[]).await
}

async fn launch_with_grants(
    component: &[u8],
    manifest: &GameManifest,
    access: Access,
    grants: &[&str],
) -> Result<(Host, Assignment)> {
    let (mut host, assignment) = assign_game(component, Some(manifest), access, grants).await?;
    host.ready(&assignment).await?;
    Ok((host, assignment))
}

async fn assign_game(
    component: &[u8],
    manifest: Option<&GameManifest>,
    access: Access,
    grants: &[&str],
) -> Result<(Host, Assignment)> {
    let (mut host, runtime) = install(1).await?;
    if !grants.is_empty() {
        host.tick().await?;
    }
    let (store, owner, network) = (&host.store, &host.owner, host.network);
    for name in grants {
        apply(
            owner,
            "secret.set",
            json!({
                "network_id":network, "environment":"dev", "service":"games", "name":name,
                "value":OperationId::generate().to_string()
            }),
        )
        .await?;
    }
    // The build and its manifest are ordinary content-addressed pins.
    let game = store.blobs().put(component)?;
    let pinned = match manifest {
        Some(manifest) => Some(store.blobs().put(&serde_json::to_vec(manifest)?)?),
        None => None,
    };
    let config = r#"
        [server]
        distro = "arena"
        online_mode = false
        april_fools = false
        view_distance = 2
        simulation_distance = 2
        [server.arena]
        matches = 1
        pinned_radius = 1
    "#;
    let config = store.blobs().put(
        match access {
            Access::Direct => config.to_owned(),
            Access::Proxy => format!("{config}\n{TRUST_PROXY}"),
        }
        .as_bytes(),
    )?;
    let template = apply(
        owner,
        "template.create",
        json!({"network_id":network, "name":"games"}),
    )
    .await?;
    apply(owner, "template.publish", json!({
        "network_id":network, "template_id":template["id"],
        "manifest":{"runtime_digest":runtime, "configuration":config, "protocol":PROTOCOL_VERSION,
            "distro":"arena", "game":game, "game_manifest":pinned,
            "secrets":grants,
            "capacity":{"players":8,"matches":1},
            "resources":{"steady":budget(1), "startup":budget(1)}}
    }))
    .await?;
    let group = apply(
        owner,
        "group.create",
        json!({
            "network_id":network, "name":"games", "environment":"dev", "kind":"arena",
            "template_id":template["id"], "revision":1, "policy":{"fixed":{"replicas":1}}
        }),
    )
    .await?;
    host.group = json!({"network_id":network, "group_id":group["id"]});
    host.game = Some(game);
    let assignment = host.instance().await?.assignment;
    if access == Access::Proxy {
        host.place_key(&assignment)?;
    }
    Ok((host, assignment))
}

async fn service_credential() -> Result<()> {
    let component = fs::read(fixtures()?.first)?;
    let manifest = GameManifest::new("fixture", "1")
        .with_secret("signing")
        .with_setting("required_secret", "signing");
    // Both the trial instantiation at startup and the real match below
    // reject an empty or denied credential.
    let (mut host, assignment) =
        launch_with_grants(&component, &manifest, Access::Direct, &["signing"]).await?;
    let mut target = host.target(&assignment);
    let id = host.arena("arena.match.create", target.clone()).await?;
    target["match_id"] = json!(id);
    let mut attach = target.clone();
    attach["build"] = json!(host.game);
    host.arena("arena.match.game", attach).await?;
    host.arena("arena.match.close", target).await?;
    host.finish(Vec::new(), &assignment).await
}

async fn missing_manifest() -> Result<()> {
    let bytes = fs::read(fixtures()?.first)?;
    let refused = assign_game(&bytes, None, Access::Direct, &[]).await.err();
    let error = refused.context("a template without the manifest of its game was published")?;
    ensure!(
        format!("{error:?}").contains("Pin a manifest for the game"),
        "{error:?}"
    );
    Ok(())
}

fn manifest(name: &str, capabilities: &[Capability], settings: &[(&str, &str)]) -> GameManifest {
    let manifest = capabilities
        .iter()
        .copied()
        .fold(GameManifest::new(name, "1"), GameManifest::with_capability);
    settings.iter().fold(manifest, |manifest, (key, value)| {
        manifest.with_setting(*key, *value)
    })
}

fn fixtures() -> Result<testing::Fixtures> {
    testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR"))).map_err(anyhow::Error::msg)
}

/// Each bot learns its team; returns the bots of the first team named.
async fn teams(host: &mut Host, bots: &mut [Bot], team: &str) -> Result<Vec<Uuid>> {
    let mut members = Vec::new();
    for bot in bots.iter_mut() {
        let text = host
            .message_where(bot, "a team", |body| body.starts_with("You are on team"))
            .await?;
        if text.ends_with(team) {
            members.push(bot.uuid());
        }
    }
    Ok(members)
}

async fn capture_round() -> Result<()> {
    let component = fs::read(fixtures()?.capture)?;
    let manifest = manifest(
        "capture",
        &[
            Capability::Messages,
            Capability::Teleport,
            Capability::Scores,
            Capability::Kits,
            Capability::Stats,
            Capability::Results,
            Capability::Positions,
        ],
        &[
            ("zone", "5 140 -3 8 160 4"),
            ("base.red", "0.5 150 0.5"),
            ("base.blue", "12.5 150 8.5"),
            ("target", "3"),
            ("interval", "10"),
            (
                "kit.red",
                "sword=minecraft:iron_sword@0, food=minecraft:bread*4@8",
            ),
            ("kit.blue", "bow=minecraft:bow@0, arrows=minecraft:arrow*16"),
            ("text.team", "You are on team {team}"),
            ("text.point", "{team} holds the hill: {points}"),
            ("text.win", "{team} captured the hill"),
        ],
    );
    let (mut host, assignment) = launch(&component, &manifest, Access::Direct).await?;
    let mut bots = host
        .play(&assignment, &["Red1", "Red2", "Blue1", "Blue2"])
        .await?;
    let red = teams(&mut host, &mut bots, "red").await?;
    ensure!(red.len() == 2, "two players per team, red: {red:?}");

    // The red players walk from their base onto the hill and hold it.
    for bot in bots.iter_mut().filter(|bot| red.contains(&bot.uuid())) {
        host.moved_to(bot, [0.5, 150.0, 0.5]).await?;
        walk(bot, 6.5, 150.0, 0.5).await?;
    }
    let watcher = bots
        .iter_mut()
        .find(|bot| !red.contains(&bot.uuid()))
        .context("no blue bot")?;
    host.message(watcher, "red captured the hill").await?;
    // The map is void, and the engine kicks who floats for 80 ticks.
    for bot in bots {
        bot.disconnect().await?;
    }

    // The sealed round reaches control through the node and is read back.
    let stored = host.result("capture", &assignment).await?;
    let record = &stored.record;
    ensure!(record.winner.as_deref() == Some("red"), "{record:?}");
    ensure!(record.round == 1);
    let red: Vec<String> = red.iter().map(Uuid::to_string).collect();
    ensure!(
        !record.placements.is_empty() && record.placements.iter().all(|p| red.contains(&p.player)),
        "{record:?}"
    );
    let captures: i64 = record
        .stats
        .iter()
        .filter(|s| s.stat == "captures")
        .map(|s| s.delta)
        .sum();
    ensure!(
        captures == 3,
        "three captures reached the target: {record:?}"
    );
    host.finish(Vec::new(), &assignment).await
}

const RED_BASE: [f64; 3] = [0.5, 150.0, 0.5];
const BLUE_BASE: [f64; 3] = [8.5, 150.0, 8.5];

fn ring_manifest(rounds: &str) -> GameManifest {
    manifest(
        "ring",
        &[
            Capability::Messages,
            Capability::Teleport,
            Capability::Kits,
            Capability::Stats,
            Capability::Results,
            Capability::Positions,
        ],
        &[
            ("ring", "-4 145 -4 12 160 12"),
            ("floor", "147"),
            ("base.red", "0.5 150 0.5"),
            ("base.blue", "8.5 150 8.5"),
            ("spectate", "4.5 170 4.5"),
            ("rounds", rounds),
            ("countdown", "40"),
            ("time_limit", "6000"),
            ("kit.red", "sword=minecraft:stone_sword@0"),
            ("kit.blue", "sword=minecraft:stone_sword@0"),
            ("text.team", "You are on team {team}"),
            ("text.ready", "Round {round} starts soon"),
            ("text.go", "Round {round}: go"),
            ("text.out", "{player} is out"),
            ("text.round", "{team} wins round {round}"),
            ("text.win", "{team} wins the match"),
        ],
    )
}

/// Two rounds of the elimination match: in each, both blue players leave
/// the ring (round 1 sideways, round 2 below the floor) and red wins 2-0.
#[allow(clippy::too_many_lines)]
async fn ring_match() -> Result<()> {
    let component = fs::read(fixtures()?.ring)?;
    let manifest = ring_manifest("3");
    let (mut host, assignment) = launch(&component, &manifest, Access::Direct).await?;
    let names = ["Ring1", "Ring2", "Ring3", "Ring4"];
    let mut bots = host.play(&assignment, &names).await?;
    let red = teams(&mut host, &mut bots, "red").await?;
    ensure!(red.len() == 2, "two players per team, red: {red:?}");
    let (mut reds, mut blues): (Vec<Bot>, Vec<Bot>) =
        bots.into_iter().partition(|bot| red.contains(&bot.uuid()));

    for round in 1..=2 {
        // The rule goes live after the countdown; everyone is at their base.
        for bot in &mut blues {
            host.message(bot, &format!("Round {round}: go")).await?;
            host.moved_to(bot, BLUE_BASE).await?;
        }
        for bot in &mut reds {
            host.moved_to(bot, RED_BASE).await?;
        }
        for bot in &mut blues {
            let name = names
                .iter()
                .find(|name| offline_uuid(name) == bot.uuid())
                .context("unknown bot")?;
            if round == 1 {
                walk(bot, 8.5, 150.0, 14.5).await?;
            } else {
                walk(bot, 8.5, 145.5, 8.5).await?;
            }
            host.message(bot, &format!("{name} is out")).await?;
        }
        let watcher = reds.first_mut().context("no red bot")?;
        host.message(watcher, &format!("red wins round {round}"))
            .await?;
    }
    let watcher = blues.first_mut().context("no blue bot")?;
    host.message(watcher, "red wins the match").await?;

    let stored = host.result("ring", &assignment).await?;
    let record = &stored.record;
    ensure!(record.winner.as_deref() == Some("red"), "{record:?}");
    ensure!(record.summary == "red won 2-0", "{record:?}");
    let red: Vec<String> = red.iter().map(Uuid::to_string).collect();
    for placement in &record.placements {
        let expected = if red.contains(&placement.player) {
            (1, 2)
        } else {
            (2, 0)
        };
        ensure!((placement.rank, placement.score) == expected, "{record:?}");
    }
    ensure!(record.placements.len() == 4, "{record:?}");
    let total = |stat: &str, team: bool| -> i64 {
        record
            .stats
            .iter()
            .filter(|s| s.stat == stat && red.contains(&s.player) == team)
            .map(|s| s.delta)
            .sum()
    };
    ensure!(
        total("outs", false) == 4 && total("outs", true) == 0,
        "{record:?}"
    );
    ensure!(total("rounds_won", true) == 4, "{record:?}");
    host.finish(reds.into_iter().chain(blues).collect(), &assignment)
        .await
}

/// Players join the public address, wait in the proxy's queue and are handed
/// over once the queue created a match and assigned the template's game to it.
/// The start begins the round: one player per team, blue walks out, red wins.
async fn queued_ring() -> Result<()> {
    let component = fs::read(fixtures()?.ring)?;
    let manifest = ring_manifest("1");
    let (mut host, assignment) = launch(&component, &manifest, Access::Proxy).await?;
    // The room binds the public host to the arena group. The group's template
    // names the game.
    apply(
        &host.owner,
        "queue.settings.set",
        json!({
            "network_id":host.network, "expected_revision":0, "policy":{"rooms":[{
                "host":"127.0.0.1", "group":assignment.group_id, "minimum":2, "shorten_at":2,
                "capacity":2, "countdown_seconds":0, "short_seconds":0,
                "matchmaking":{"revision":1, "teams":2, "team_size":1, "prepare_seconds":60,
                    "round_seconds":600}
            }]}
        }),
    )
    .await?;
    let address = host.open_edge(None).await?;
    let names = ["Queued1", "Queued2"];
    let mut bots = Vec::new();
    for name in names {
        bots.push(Bot::connect(address, BotOptions::named(name)).await?);
    }
    for bot in &mut bots {
        host.handed_over(bot).await?;
    }
    let red = teams(&mut host, &mut bots, "red").await?;
    ensure!(red.len() == 1, "one player per team, red: {red:?}");
    let blue = bots
        .iter_mut()
        .find(|bot| !red.contains(&bot.uuid()))
        .context("no blue bot")?;
    host.message(blue, "Round 1: go").await?;
    host.moved_to(blue, BLUE_BASE).await?;
    walk(blue, 8.5, 150.0, 14.5).await?;
    host.message(blue, "is out").await?;
    host.message(blue, "red wins the match").await?;

    let stored = host.result("ring", &assignment).await?;
    let record = &stored.record;
    ensure!(record.winner.as_deref() == Some("red"), "{record:?}");
    ensure!(
        record.round == 1 && record.placements.len() == 2,
        "{record:?}"
    );
    let won: Vec<GameBest> = bests(&host, "ring", "rounds_won").await?;
    ensure!(
        won.iter()
            .any(|best| best.value == 1 && best.player == red[0].to_string()),
        "{won:?}"
    );
    // Both clients stay online and return to the mode's waiting room.
    // A replacement may already be preparing by the next observation.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        host.tick().await?;
        let queue = host.queue().await?;
        let leases: Vec<MatchView> = serde_json::from_value(queue["matches"].clone())?;
        ensure!(queue["failures"] == json!({}), "{queue}");
        if !leases
            .iter()
            .any(|lease| lease.instance == assignment.id && lease.slot == Some(record.match_id))
        {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "finished match still owns its slot: {queue}"
        );
        sleep(Duration::from_millis(100)).await;
    }
    for bot in &mut bots {
        host.handed_over(bot).await?;
    }
    // This network has no lobby, so both wait for the mode again. The next
    // match of the group needs both of them.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        host.tick().await?;
        let queue = host.queue().await?;
        let waiting = queue["tickets"]
            .as_array()
            .context("no tickets")?
            .iter()
            .filter(|ticket| ticket["room"] == json!(assignment.group_id))
            .count();
        let again = queue["matches"].as_array().is_some_and(|m| !m.is_empty());
        if waiting == bots.len() || again {
            break;
        }
        ensure!(Instant::now() < deadline, "nobody waits: {queue}");
        sleep(Duration::from_millis(100)).await;
    }
    host.finish(bots, &assignment).await
}

const SPAWN: [f64; 3] = [0.5, 150.0, 0.5];
/// Ticks the first run spends falling, read from the game's timer.
const SLOW_RUN: u64 = 200;

fn ticks_in(text: &str) -> Result<u64> {
    text.split_whitespace()
        .find_map(|word| word.parse().ok())
        .with_context(|| format!("no tick count in {text:?}"))
}

async fn drain_round() -> Result<()> {
    let component = fs::read(fixtures()?.parkour)?;
    let manifest = manifest(
        "parkour",
        &[
            Capability::Messages,
            Capability::Teleport,
            Capability::Stats,
            Capability::Results,
            Capability::Positions,
        ],
        &[
            ("spawn", "0.5 150 0.5"),
            ("start", "-1 148 -1 2 160 2"),
            ("finish", "9 148 -1 11 160 2"),
            ("fall_y", "147"),
        ],
    );
    let (mut host, assignment) = launch(&component, &manifest, Access::Direct).await?;
    let mut bot = host
        .play(&assignment, &["Runner"])
        .await?
        .pop()
        .context("no bot")?;
    host.message(&mut bot, "go when ready").await?;
    host.moved_to(&mut bot, SPAWN).await?;
    apply(&host.owner, "instance.drain", host.target(&assignment)).await?;
    loop {
        host.tick().await?;
        let instance = host.instance().await?;
        if instance
            .runtime
            .is_some_and(|r| r.phase == atoll_control::RuntimePhase::Draining)
        {
            break;
        }
        ensure!(
            !matches!(instance.phase, Phase::Failed | Phase::Stopped),
            "stopped before drain"
        );
        sleep(Duration::from_millis(75)).await;
    }
    // The guest can only see this movement after the gate has closed.
    walk(&mut bot, 4.0, 150.0, 0.5).await?;
    host.message(&mut bot, "run started").await?;
    bot.disconnect().await?;
    host.wait_stopped(&assignment).await?;
    let record = host.result("parkour", &assignment).await?.record;
    ensure!(record.round == 1 && record.outcome == atoll_control::RoundEnd::Aborted);
    Ok(())
}

/// Two runs on the course: the first falls back to checkpoint 1 until the
/// game's own run timer passed [`SLOW_RUN`] ticks; the second runs straight.
/// The best time is the second run's and is still readable after the arena
/// restarts.
#[allow(clippy::too_many_lines)]
async fn parkour_runs() -> Result<()> {
    let component = fs::read(fixtures()?.parkour)?;
    let manifest = manifest(
        "parkour",
        &[
            Capability::Messages,
            Capability::Teleport,
            Capability::Stats,
            Capability::Results,
            Capability::Positions,
        ],
        &[
            ("spawn", "0.5 150 0.5"),
            ("start", "-1 148 -1 2 160 2"),
            ("checkpoint.1", "4 148 -1 6 160 2"),
            ("finish", "9 148 -1 11 160 2"),
            ("fall_y", "147"),
            ("runs", "2"),
            ("progress", "20"),
            ("time_limit", "12000"),
            ("text.ready", "Go when ready"),
            ("text.checkpoint", "Checkpoint {n} at {ticks} ticks"),
            ("text.fall", "Back to checkpoint {n}"),
            ("text.timer", "Run time {ticks} ticks"),
            ("text.finish", "{player} finished in {ticks} ticks"),
            ("text.best", "New best: {ticks} ticks"),
        ],
    );
    let (mut host, assignment) = launch(&component, &manifest, Access::Direct).await?;
    let mut bots = host.play(&assignment, &["Runner"]).await?;
    let bot = bots.first_mut().context("no bot")?;
    host.message(bot, "Go when ready").await?;
    host.moved_to(bot, SPAWN).await?;

    // Run 1: checkpoint, falls back to it, then the finish. Falling passes the
    // time, because the map is void: the engine kicks who floats for 80 ticks,
    // and only the teleport after a fall starts that count again.
    walk(bot, 5.0, 150.0, 0.5).await?;
    host.message(bot, "Checkpoint 1 at").await?;
    let mut ticks = 0;
    while ticks < SLOW_RUN {
        walk(bot, 5.0, 146.5, 0.5).await?;
        host.message_where(bot, "the way back", |body| {
            if body.starts_with("Run time ") {
                ticks = ticks_in(body).unwrap_or(ticks);
            }
            body.contains("Back to checkpoint 1")
        })
        .await?;
        host.moved_to(bot, [5.0, 154.0, 0.5]).await?;
    }
    walk(bot, 10.0, 154.0, 0.5).await?;
    let first = ticks_in(&host.message(bot, "Runner finished in").await?)?;
    ensure!(first > SLOW_RUN, "first run took {first} ticks");

    // Run 2: back on the spawn, straight through.
    host.moved_to(bot, SPAWN).await?;
    walk(bot, 5.0, 150.0, 0.5).await?;
    host.message(bot, "Checkpoint 1 at").await?;
    walk(bot, 10.0, 150.0, 0.5).await?;
    let second = ticks_in(&host.message(bot, "Runner finished in").await?)?;
    host.message(bot, &format!("New best: {second} ticks"))
        .await?;
    ensure!(
        second < first,
        "second run {second} not faster than {first}"
    );
    for bot in bots {
        bot.disconnect().await?;
    }

    let stored = host.result("parkour", &assignment).await?;
    ensure!(
        stored.record.winner.as_deref() == Some("Runner"),
        "{:?}",
        stored.record
    );
    let runner = offline_uuid("Runner").to_string();
    let before = bests(&host, "parkour", "best_ticks").await?;
    ensure!(
        before.len() == 1
            && before[0].player == runner
            && before[0].value == i64::try_from(second)?,
        "{before:?}"
    );
    // Restart the arena: once the stopped generation exited, reconciling the
    // group (one fixed replica) starts a new generation, which stages the
    // game again.
    apply(&host.owner, "instance.stop", host.target(&assignment)).await?;
    let deadline = Instant::now() + Duration::from_secs(90);
    let next = loop {
        host.tick().await?;
        let instances = host.instances().await?;
        if let Some(next) = instances.iter().find(|i| {
            (i.assignment.id, i.assignment.generation) != (assignment.id, assignment.generation)
        }) {
            break next.assignment.clone();
        }
        let stopped = instances
            .iter()
            .all(|i| matches!(i.phase, Phase::Stopped | Phase::Failed));
        if stopped {
            apply(&host.owner, "group.reconcile", host.group.clone()).await?;
        }
        ensure!(Instant::now() < deadline, "no replacement generation");
        sleep(Duration::from_millis(100)).await;
    };
    host.ready(&next).await?;
    let after = bests(&host, "parkour", "best_ticks").await?;
    ensure!(after == before, "best time changed by a restart: {after:?}");
    host.finish(Vec::new(), &next).await
}
