// Own test program: a `harness = false` [[test]] target with `required-features`.
//! Exercise the real child process, detached monitor and enrolled node over the control API.

#[cfg(feature = "arena")]
#[path = "support/native_map.rs"]
mod native_map;
mod support;

use std::{
    env, fs,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use atoll_api::{Api, Limits};
use atoll_auth::Authenticator;
use atoll_client::Client;
use atoll_control::{
    Assignment, HealthSample, Instance, Phase, RuntimeOutcome, RuntimePhase, RuntimeReport,
};
use atoll_node::Agent;
use atoll_store::{Storage, Store};
use atoll_testkit::{Bot, BotError, BotOptions, PROTOCOL_VERSION};
use atoll_types::{NetworkId, OperationId, Scope, Timestamp};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

// The agent uses its own executable as the detached monitor. Keep the same
// dispatch here while the managed executable is Cargo's actual atoll-server.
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
    timeout(Duration::from_secs(90), acceptance()).await??;
    println!("managed server link acceptance passed");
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

struct Host {
    owner: Client,
    agent: Agent,
    group: Value,
    node: Value,
}

impl Host {
    async fn instance(&self) -> Result<Instance> {
        let mut instances = self
            .owner
            .read::<Vec<Instance>>("instance.list", &self.group)
            .await?
            .output;
        ensure!(instances.len() == 1);
        instances.pop().context("missing assignment")
    }

    async fn reconcile(&self, previous: &Assignment) -> Result<Assignment> {
        apply(&self.owner, "group.reconcile", self.group.clone()).await?;
        let next = self.instance().await?.assignment;
        ensure!(next.id == previous.id && next.generation == previous.generation + 1);
        Ok(next)
    }

    async fn shutdown(&self, assignment: &Assignment, command: &str) -> Result<()> {
        let mut target = self.group.clone();
        target["instance_id"] = json!(assignment.id);
        target["generation"] = json!(assignment.generation);
        apply(&self.owner, command, target).await?;
        Ok(())
    }

    async fn until(&mut self, phase: Phase) -> Result<Instance> {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            self.agent.tick().await?;
            let instance = self.instance().await?;
            if instance.phase == phase {
                return Ok(instance);
            }
            if matches!(instance.phase, Phase::Failed | Phase::Stopped) || Instant::now() > deadline
            {
                bail!(
                    "waiting for {phase:?}, saw {:?} ({:?})",
                    instance.phase,
                    instance.transitions.last().map(|t| &t.reason)
                );
            }
            sleep(Duration::from_millis(75)).await;
        }
    }

    async fn samples(&mut self) -> Result<Vec<HealthSample>> {
        self.agent.heartbeat().await?;
        Ok(self
            .owner
            .read::<Vec<HealthSample>>("node.health", &self.node)
            .await?
            .output)
    }

    async fn health(&mut self, instance: &Instance, phase: RuntimePhase) -> Result<RuntimeReport> {
        let samples = self.samples().await?;
        ensure!(
            instance
                .routable_runtime(&samples, Timestamp::now())
                .is_some()
                == phase.accepting()
        );
        let sample = samples
            .last()
            .context("missing heartbeat")?
            .heartbeat
            .instances
            .first()
            .context("missing instance sample")?;
        ensure!(
            sample.instance_id == instance.assignment.id
                && sample.generation == instance.assignment.generation
        );
        ensure!(sample.live && sample.ready == phase.accepting());
        let report = sample
            .runtime
            .as_ref()
            .context("missing runtime registration")?;
        ensure!(
            report.phase == phase,
            "reported {:?} instead of {phase:?}",
            report.phase
        );
        Ok(report.clone())
    }
}

// A failing assertion must not leave the detached monitor or its game running
// after the temporary directory disappears. Only the monitor owns the child.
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

async fn check_failures(host: &mut Host, instance_root: &Path) -> Result<Assignment> {
    let control = instance_root.join("data/world/.atoll");
    let fence = control.join("generation");
    let first = host.instance().await?.assignment;
    let _first = Attempt(instance_root.join(first.generation.to_string()));
    host.until(Phase::Ready).await?;

    // Revoke this world's writer before shutdown. Neither a failed save nor
    // the following failed start may publish a checkpoint or claim success.
    let valid = fs::read(&fence)?;
    fs::write(&fence, b"invalid")?;
    host.shutdown(&first, "instance.stop").await?;
    let failed = host.until(Phase::Failed).await?;
    let receipt = failed.transitions.last().context("missing save failure")?;
    ensure!(
        receipt.reason == "save_failed" && receipt.outcome == Some(RuntimeOutcome::SaveFailed),
        "expected save failure, observed {}",
        receipt.reason
    );

    let second = host.reconcile(&first).await?;
    let _second = Attempt(instance_root.join(second.generation.to_string()));
    let failed = host.until(Phase::Failed).await?;
    let receipt = failed
        .transitions
        .last()
        .context("missing startup failure")?;
    ensure!(
        receipt.reason == "startup_failed"
            && receipt.outcome == Some(RuntimeOutcome::StartupFailed),
        "expected startup failure, observed {}",
        receipt.reason
    );
    ensure!(
        !failed
            .transitions
            .iter()
            .any(|t| t.generation == second.generation
                && matches!(t.phase, Phase::Ready | Phase::Allocated))
    );
    ensure!(!control.join("CURRENT").try_exists()?);

    fs::write(fence, valid)?;
    host.reconcile(&second).await
}

async fn acceptance() -> Result<()> {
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
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let router = Api::new(atoll_auth::registry()?, store.clone())
        .with_origin(origin.clone())
        .with_limits(Limits {
            requests_per_minute: 10_000,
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
    let budget = json!({"cpu_millis":1000, "memory_mib":1024});
    let network = apply(
        &owner,
        "network.create",
        json!({"name":"test", "budget":budget}),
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
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let address = socket.local_addr()?;
    let node = apply(&owner, "node.register", json!({
        "network_id":network, "environment":"dev", "name":"local", "capacity":budget,
        "ports":[{"first":address.port(), "last":address.port()}], "credential_id":identity["id"]
    })).await?;
    fs::write(
        data.join("node.toml"),
        format!(
            r#"
        network_id = "{network}"
        node_id = {}
        environment = "dev"
        [supervision]
        grace_ms = 15000
        startup_ms = 30000
        restart_limit = 0
    "#,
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

    // Seed the node cache with the temporary control blob. Avoid transferring
    // the entire debug executable as a base64 response or storing a second copy.
    let runtime = store
        .blobs()
        .put_reader(fs::File::open(env!("CARGO_BIN_EXE_atoll-server"))?)?;
    let digest = runtime.to_string();
    let shard = Path::new("blobs").join(&digest[..2]);
    let cache = data.join("dev/cache").join(&shard);
    fs::create_dir_all(&cache)?;
    fs::hard_link(
        data.join("control").join(shard).join(&digest[2..]),
        cache.join(&digest[2..]),
    )?;
    let staging = data.join("staging");
    let pin = support::provision(
        store.clone(),
        network,
        &staging,
        &[
            "java",
            "inventories",
            "interactions",
            "displays",
            "saving",
            "generation",
            "daylight_cycle",
            "weather_cycle",
        ],
    )
    .await?;
    let settings = format!(
        r#"
        [server]
        online_mode = false
        view_distance = 3
        simulation_distance = 2
        april_fools = false
        [content]
        consumer = "hub"
        environment = "dev"
        projection = "{}"
        required_entry = "{}"
        schema = "{}"
    "#,
        pin.projection,
        pin.entry,
        atoll_kraken::builtin::MESSAGE
    );
    let config = store.blobs().put(settings.as_bytes())?;
    let template = apply(
        &owner,
        "template.create",
        json!({"network_id":network,"name":"fixture"}),
    )
    .await?;
    apply(&owner, "template.publish", json!({
        "network_id":network, "template_id":template["id"],
        "manifest":{"runtime_digest":runtime, "configuration":config, "protocol":PROTOCOL_VERSION,
            "content_release":pin.release, "required_capabilities":["saving"],
            "distro":"dev", "world":"writable", "capacity":{"players":8,"custom":{"participants":4}},
            "resources":{"steady":budget, "startup":budget}}
    })).await?;
    let group = apply(
        &owner,
        "group.create",
        json!({
            "network_id":network, "name":"servers", "environment":"dev", "kind":"dev",
            "template_id":template["id"], "revision":1, "policy":{"fixed":{"replicas":1}}
        }),
    )
    .await?;
    let mut host = Host {
        owner,
        agent,
        group: json!({"network_id":network,"group_id":group["id"]}),
        node: json!({"network_id":network,"node_id":node["id"]}),
    };
    let instance = host.instance().await?;
    let instance_root = data
        .join("dev/instances")
        .join(instance.assignment.id.to_string());
    drop(socket);

    // The node cannot provision the pinned content. Fail before starting a
    // process or acquiring a world writer, and recover on a fresh generation.
    // It replaces the hand-written content section with its own.
    let cold = &instance.assignment;
    let _cold = Attempt(instance_root.join(cold.generation.to_string()));
    let runtime_data = instance_root.join("data");
    // The node clears what a server left in place of its cache. It cannot
    // help itself in a directory that it may not write to.
    fs::create_dir_all(&runtime_data)?;
    fs::set_permissions(&runtime_data, fs::Permissions::from_mode(0o500))?;
    let failed = host.until(Phase::Failed).await?;
    let reason = failed.transitions.last().map(|t| t.reason.as_str());
    ensure!(reason == Some("content_staging_failed"), "{reason:?}");
    ensure!(!failed.transitions.iter().any(|t| t.phase == Phase::Ready));
    ensure!(!runtime_data.join("world").try_exists()?);
    fs::set_permissions(&runtime_data, fs::Permissions::from_mode(0o700))?;
    host.reconcile(cold).await?;
    let assignment = check_failures(&mut host, &instance_root).await?;
    let _attempt = Attempt(instance_root.join(assignment.generation.to_string()));
    ensure!(assignment.port == address.port());
    let starting = host.until(Phase::Starting).await?;
    ensure!(
        starting
            .routable_runtime(&host.samples().await?, Timestamp::now())
            .is_none()
    );
    let ready = host.until(Phase::Ready).await?;
    let report = host.health(&ready, RuntimePhase::Ready).await?;
    ensure!(report.metrics.tick_count >= 2 && report.metrics.players == 0);
    ensure!(report.connection_limit == 8 && report.participant_limit == 4);
    ensure!(report.connections == Some(0) && report.participants == Some(0));
    ensure!(report.release == Some(pin.release) && report.capabilities.contains("saving"));
    // Build the exact immutable release reported by the running server. No
    // environment head or freshly generated identity may replace this pin.
    let content = host.owner.clone().with_scope(Scope::Network(network));
    let selection = json!({"release":report.release});
    let staged = apply(&content, "pack.build", selection.clone()).await?;
    ensure!(staged["release"] == json!(pin.release));
    let published = apply(&content, "pack.publish", selection.clone()).await?;
    ensure!(published == staged);
    let delivery = content
        .read::<Value>("pack.delivery", &selection)
        .await?
        .output;
    ensure!(delivery["release"] == published["release"]);
    ensure!(delivery["manifest"] == published["manifest"]);
    ensure!(delivery["packs"][0]["digest"] == published["packs"][0]["pack"]["blake3"]);

    let mut resident = Bot::connect(address, BotOptions::named("Resident")).await?;
    let uuid = resident.uuid();
    let serving = host.until(Phase::Allocated).await?;
    let report = host.health(&serving, RuntimePhase::Serving).await?;
    ensure!(report.connections == Some(1) && report.participants == Some(1));
    ensure!(
        report.metrics.players == 1 && report.metrics.tps_milli > 0 && report.metrics.rss_bytes > 0
    );

    host.shutdown(&assignment, "instance.drain").await?;
    let draining = host.until(Phase::Draining).await?;
    let report = host.health(&draining, RuntimePhase::Draining).await?;
    ensure!(report.metrics.players == 1);
    ensure!(matches!(
        Bot::connect(address, BotOptions::named("LateJoin")).await,
        Err(BotError::Disconnected(reason)) if reason == "Server stopped"
    ));
    resident.look(90.0, 0.0).await?;
    resident.disconnect().await?;

    let stopped = host.until(Phase::Stopped).await?;
    ensure!(
        stopped
            .transitions
            .iter()
            .any(|t| t.generation == assignment.generation && t.phase == Phase::Saving)
    );
    let terminal = stopped.transitions.last().context("missing stop receipt")?;
    ensure!(terminal.reason == "graceful_stop");
    let Some(RuntimeOutcome::Saved { generation, digest }) = &terminal.outcome else {
        bail!("missing saved checkpoint receipt");
    };
    let control = instance_root.join("data/world/.atoll");
    let manifest: toml::Table = toml::from_str(&fs::read_to_string(control.join("CURRENT"))?)?;
    ensure!(manifest["generation"].as_integer() == Some(i64::try_from(*generation)?));
    ensure!(manifest["digest"].as_str() == Some(digest.as_str()));
    let checkpoint = control.join("checkpoints").join(digest);
    ensure!(checkpoint.join("level.dat").is_file());
    ensure!(
        checkpoint
            .join(format!("players/data/{uuid}.dat"))
            .is_file()
    );
    #[cfg(feature = "arena")]
    {
        managed_arena(
            &mut host,
            data,
            &store,
            network,
            runtime,
            budget.clone(),
            None,
        )
        .await?;
        let native = native_map::publish(&store, runtime, &checkpoint)?;
        managed_arena(
            &mut host,
            data,
            &store,
            network,
            runtime,
            budget,
            Some(native),
        )
        .await?;
    }
    service.abort();
    Ok(())
}

#[cfg(feature = "arena")]
async fn managed_arena(
    host: &mut Host,
    data: &Path,
    store: &Store,
    network: NetworkId,
    runtime: atoll_store::BlobId,
    budget: Value,
    map: Option<native_map::Published>,
) -> Result<()> {
    let name = if map.is_some() { "published" } else { "duels" };
    // Reuse the same enrolled node and port, but launch a fresh arena process.
    let config = store.blobs().put(
        br#"
        [server]
        distro = "arena"
        online_mode = false
        april_fools = false
        [server.arena]
        matches = 1
        pinned_radius = 1
    "#,
    )?;
    let template = apply(
        &host.owner,
        "template.create",
        json!({
            "network_id":network,"name":name
        }),
    )
    .await?;
    let template_input = json!({
        "network_id":network, "template_id":template["id"],
        "manifest":{"runtime_digest":runtime, "configuration":config, "protocol":PROTOCOL_VERSION,
            "distro":"arena", "capacity":{"players":8,"matches":1},
            "resources":{"steady":budget, "startup":budget}}
    });
    let pin = map.as_ref().map(|m| m.revision);
    if let Some(map) = map {
        apply(
            &host.owner,
            "map.template.publish",
            json!({
                "template": template_input,
                "sources":[{"map":map.id, "selector":{"release":map.release}}],
                "roster":{"players":4}
            }),
        )
        .await?;
    } else {
        apply(&host.owner, "template.publish", template_input).await?;
    }
    let group = apply(
        &host.owner,
        "group.create",
        json!({
            "network_id":network, "name":name, "environment":"dev", "kind":"arena",
            "template_id":template["id"], "revision":1, "policy":{"fixed":{"replicas":1}}
        }),
    )
    .await?;
    host.group = json!({"network_id":network,"group_id":group["id"]});
    let assignment = host.instance().await?.assignment;
    let _arena = Attempt(
        data.join("dev/instances")
            .join(assignment.id.to_string())
            .join(assignment.generation.to_string()),
    );
    let ready = host.until(Phase::Ready).await?;
    let initial = host.health(&ready, RuntimePhase::Ready).await?;
    ensure!(initial.map == pin);
    ensure!(initial.arena.is_some_and(|a| a.free_slots() == 1));
    let mut input = host.group.clone();
    input["instance_id"] = json!(assignment.id);
    input["generation"] = json!(assignment.generation);
    let mut stale = input.clone();
    stale["generation"] = json!(assignment.generation + 1);
    ensure!(host.owner.plan("arena.match.create", &stale).await.is_err());
    for (sequence, name) in [
        (1, "arena.match.create"),
        (2, "arena.match.reset"),
        (3, "arena.match.close"),
    ] {
        let receipt = apply(&host.owner, name, input.clone()).await?;
        ensure!(receipt["sequence"] == sequence);
        let deadline = Instant::now() + Duration::from_secs(10);
        let arena = loop {
            host.agent.tick().await?;
            let instance = host.instance().await?;
            if let Some(arena) = instance.runtime.and_then(|r| r.arena)
                && let Some(ack) = arena.last_command
                && ack.sequence == sequence
            {
                ensure!(ack.match_id == Some(1), "command {name} failed");
                break arena;
            }
            ensure!(Instant::now() < deadline, "timed out waiting for {name}");
            sleep(Duration::from_millis(80)).await;
        };
        if sequence < 3 {
            ensure!(arena.matches.len() == 1 && arena.free_slots() == 0);
            let m = &arena.matches[0];
            ensure!(
                m.id == 1
                    && m.map == pin.map_or_else(|| "empty".to_owned(), |digest| digest.to_string())
                    && m.state == "ready"
                    && m.resets == sequence - 1
            );
            if sequence == 1 {
                ensure!(host.owner.plan("arena.match.create", &input).await.is_err());
                input["match_id"] = json!(m.id);
            }
        } else {
            ensure!(arena.matches.is_empty() && arena.free_slots() == 1);
        }
    }
    host.shutdown(&assignment, "instance.drain").await?;
    host.until(Phase::Stopped).await?;
    Ok(())
}
