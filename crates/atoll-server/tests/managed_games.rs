//! A reference minigame on a real managed arena: the control plane pins the
//! game component and its manifest, the enrolled node stages both, the server
//! process loads the build, test bots play a full round, and the sealed round
//! result reaches durable storage and is read back with `game.results.list`.

use std::{
    env, fs,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use atoll_api::{Api, Limits};
use atoll_auth::Authenticator;
use atoll_client::Client;
use atoll_control::{Instance, Phase, StoredResult};
use atoll_game_host::{Capability, GameManifest, testing};
use atoll_node::Agent;
use atoll_store::{Storage, Store};
use atoll_testkit::{Bot, BotEvent, BotOptions, PROTOCOL_VERSION};
use atoll_types::{NetworkId, OperationId, Scope, Timestamp};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

// The agent uses its own executable as the detached monitor.
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().collect();
    if args.get(1).is_some_and(|s| s == "node") {
        ensure!(args.len() == 5 && args[2] == "supervise" && args[3] == "--directory");
        atoll_node::supervise(Path::new(&args[4]))?;
        return Ok(());
    }
    timeout(Duration::from_secs(240), capture_round()).await??;
    println!("managed game acceptance passed");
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

struct Host {
    owner: Client,
    agent: Agent,
    group: Value,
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

    async fn until(&mut self, phase: Phase) -> Result<Instance> {
        let deadline = Instant::now() + Duration::from_secs(60);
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

    /// Apply an arena command and wait for the server's acknowledgement.
    async fn arena(&mut self, name: &str, input: Value) -> Result<u32> {
        let receipt = apply(&self.owner, name, input).await?;
        let sequence = receipt["sequence"].as_u64().context("no sequence")?;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.agent.tick().await?;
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

    /// Keep the node agent working while `bot` waits for a system message.
    async fn message(&mut self, bot: &mut Bot, text: &str) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.agent.tick().await?;
            if let Ok(Ok(_)) = timeout(
                Duration::from_millis(250),
                bot.wait_for(
                    |event| matches!(event, BotEvent::SystemMessage(body) if body.contains(text)),
                    Duration::from_millis(250),
                ),
            )
            .await
            {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "{} did not see {text:?}",
                bot.uuid()
            );
        }
    }
}

fn game_manifest() -> GameManifest {
    [
        Capability::Messages,
        Capability::Teleport,
        Capability::Scores,
        Capability::Kits,
        Capability::Stats,
        Capability::Results,
        Capability::Positions,
    ]
    .into_iter()
    .fold(
        GameManifest::new("capture", "1"),
        GameManifest::with_capability,
    )
    .with_setting("zone", "5 140 -3 8 160 4")
    .with_setting("base.red", "0.5 150 0.5")
    .with_setting("base.blue", "12.5 150 8.5")
    .with_setting("target", "3")
    .with_setting("interval", "10")
    .with_setting(
        "kit.red",
        "sword=minecraft:iron_sword@0, food=minecraft:bread*4@8",
    )
    .with_setting("kit.blue", "bow=minecraft:bow@0, arrows=minecraft:arrow*16")
    .with_setting("text.team", "You are on team {team}")
    .with_setting("text.point", "{team} holds the hill: {points}")
    .with_setting("text.win", "{team} captured the hill")
}

#[allow(clippy::too_many_lines)]
async fn capture_round() -> Result<()> {
    let component = fs::read(
        testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))
            .map_err(anyhow::Error::msg)?
            .capture,
    )?;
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
    let budget = json!({"cpu_millis":1000, "memory_mib":1024});
    let network = apply(
        &owner,
        "network.create",
        json!({"name":"games", "budget":budget}),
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
    let port = socket.local_addr()?.port();
    drop(socket);
    let node = apply(
        &owner,
        "node.register",
        json!({
            "network_id":network, "environment":"dev", "name":"local", "capacity":budget,
            "ports":[{"first":port, "last":port}], "credential_id":identity["id"]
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

    // The build and its manifest are ordinary content-addressed pins.
    let game = store.blobs().put(&component)?;
    let manifest = store.blobs().put(&serde_json::to_vec(&game_manifest())?)?;
    let config = store.blobs().put(
        br#"
        [server]
        distro = "arena"
        online_mode = false
        april_fools = false
        view_distance = 2
        simulation_distance = 2
        [server.arena]
        matches = 1
        pinned_radius = 1
    "#,
    )?;
    let template = apply(
        &owner,
        "template.create",
        json!({"network_id":network, "name":"capture"}),
    )
    .await?;
    apply(&owner, "template.publish", json!({
        "network_id":network, "template_id":template["id"],
        "manifest":{"runtime_digest":runtime, "configuration":config, "protocol":PROTOCOL_VERSION,
            "distro":"arena", "game":game, "game_manifest":manifest,
            "capacity":{"players":8,"matches":1},
            "resources":{"steady":budget, "startup":budget}}
    }))
    .await?;
    let group = apply(
        &owner,
        "group.create",
        json!({
            "network_id":network, "name":"capture", "environment":"dev", "kind":"arena",
            "template_id":template["id"], "revision":1, "policy":{"fixed":{"replicas":1}}
        }),
    )
    .await?;
    let mut host = Host {
        owner,
        agent,
        group: json!({"network_id":network, "group_id":group["id"]}),
    };
    let assignment = host.instance().await?.assignment;
    let instance_root = data.join("dev/instances").join(assignment.id.to_string());
    let _attempt = Attempt(instance_root.join(assignment.generation.to_string()));
    host.until(Phase::Ready).await?;
    let staged = instance_root.join("data/games");
    ensure!(staged.join(format!("{game}.wasm")).is_file());
    ensure!(staged.join(format!("{game}.json")).is_file());

    let mut target = host.group.clone();
    target["instance_id"] = json!(assignment.id);
    target["generation"] = json!(assignment.generation);
    let id = host.arena("arena.match.create", target.clone()).await?;
    let mut in_match = target.clone();
    in_match["match_id"] = json!(id);
    in_match["build"] = json!(game);
    host.arena("arena.match.game", in_match).await?;

    let names = ["Red1", "Red2", "Blue1", "Blue2"];
    let uuids: Vec<String> = names.iter().map(|n| offline_uuid(n).to_string()).collect();
    host.console(&target, &format!("game place {id} {}", uuids.join(" ")))
        .await?;
    // The placement reaches the server with a later report; give it a moment.
    for _ in 0..20 {
        host.agent.tick().await?;
        sleep(Duration::from_millis(100)).await;
    }
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, assignment.port));
    let mut bots = Vec::new();
    for name in names {
        bots.push(Bot::connect(address, BotOptions::named(name)).await?);
    }
    for _ in 0..20 {
        host.agent.tick().await?;
        sleep(Duration::from_millis(100)).await;
    }
    host.console(&target, &format!("game start {id}")).await?;

    // Teams are formed and announced; each bot learns its team.
    let mut red = Vec::new();
    for bot in &mut bots {
        let deadline = Instant::now() + Duration::from_secs(30);
        let team = loop {
            host.agent.tick().await?;
            let seen = timeout(
                Duration::from_millis(250),
                bot.wait_for(
                    |e| matches!(e, BotEvent::SystemMessage(b) if b.starts_with("You are on team")),
                    Duration::from_millis(250),
                ),
            )
            .await;
            if let Ok(Ok(BotEvent::SystemMessage(text))) = seen {
                break text;
            }
            ensure!(Instant::now() < deadline, "no team for {}", bot.uuid());
        };
        if team.ends_with("red") {
            red.push(bot.uuid());
        }
    }
    ensure!(red.len() == 2, "two players per team, red: {red:?}");

    // The red players walk from their base onto the hill and hold it.
    for bot in bots.iter_mut().filter(|bot| red.contains(&bot.uuid())) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while (bot.position()[0] - 0.5).abs() > 0.1 || (bot.position()[1] - 150.0).abs() > 0.1 {
            host.agent.tick().await?;
            let _ = timeout(Duration::from_millis(200), bot.events().recv()).await;
            ensure!(Instant::now() < deadline, "red base teleport not seen");
        }
        bot.move_to(6.5, 150.0, 0.5).await?;
    }
    let watcher = bots
        .iter_mut()
        .find(|bot| !red.contains(&bot.uuid()))
        .context("no blue bot")?;
    host.message(watcher, "red captured the hill").await?;

    // The sealed round reaches control through the node and is read back.
    let deadline = Instant::now() + Duration::from_secs(30);
    let stored = loop {
        host.agent.tick().await?;
        let results: Vec<StoredResult> = host
            .owner
            .read(
                "game.results.list",
                &json!({"network_id":network, "game":"capture"}),
            )
            .await?
            .output;
        if let Some(stored) = results.into_iter().next() {
            break stored;
        }
        // Surface a refused submission instead of only logging it.
        host.agent.results().await?;
        ensure!(
            Instant::now() < deadline,
            "no durable result; outbox: {:?}",
            fs::read_dir(instance_root.join("data/results")).map(|dir| dir
                .filter_map(|e| Some(e.ok()?.file_name()))
                .collect::<Vec<_>>())
        );
        sleep(Duration::from_millis(100)).await;
    };
    let record = &stored.record;
    ensure!(stored.instance_id == assignment.id);
    ensure!(record.winner.as_deref() == Some("red"), "{record:?}");
    ensure!(record.digest == game.to_string() && record.round == 1);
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
    // The outbox is empty once control stored the record.
    let outbox = instance_root.join("data/results");
    ensure!(
        fs::read_dir(&outbox)?.next().is_none(),
        "submitted results stay in the outbox"
    );

    for bot in bots {
        bot.disconnect().await?;
    }
    let mut stop = host.group.clone();
    stop["instance_id"] = json!(assignment.id);
    stop["generation"] = json!(assignment.generation);
    apply(&host.owner, "instance.drain", stop).await?;
    host.until(Phase::Stopped).await?;
    service.abort();
    Ok(())
}
