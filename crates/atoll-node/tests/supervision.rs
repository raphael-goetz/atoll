//! A harness-free integration binary doubles as the test-only monitor host and
//! server executable. No engine dependency or second Cargo invocation is needed.

mod fixture;

use std::{
    env, fs,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use atoll_api::{Api, Limits};
use atoll_auth::Authenticator;
use atoll_client::Client;
use atoll_control::{HealthSample, Instance, Phase};
use atoll_node::{Agent, Error};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::{ErrorCode, NetworkId, OperationId, ReleaseId, Scope, Timestamp};
use atoll_world::MapId;
use serde_json::{Value, json};
use tokio::time::sleep;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

// Allow an ordinary child to complete all three shutdown exchanges under
// concurrent build load. The stalled child must survive this entire interval.
const STOP_DEADLINE_MS: u64 = 2_000;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result {
    let args: Vec<_> = env::args_os().collect();
    if args.get(1).is_some_and(|s| s == "--config") {
        fixture::server().await?;
        return Ok(());
    }
    if args.get(1).is_some_and(|s| s == "node") {
        let path = Path::new(&args[4]);
        if args[2] == "supervise" {
            atoll_node::supervise(path)?
        } else {
            atoll_node::exec_server(path)?
        }
        return Ok(());
    }
    // Keep recovery and transfer failures separate. Each uses its own
    // enrolled node, store and process inventory.
    acceptance(Scenario::LocalSecrets).await?;
    println!("service secret startup, rotation, recovery and deletion passed");
    acceptance(Scenario::LocalWorld).await?;
    println!("local inventory, lobby priority and world recovery passed");
    acceptance(Scenario::Dedicated).await?;
    println!("node supervision acceptance passed");
    Ok(())
}

async fn change(client: &Client, name: &str, input: Value) -> Result<Value> {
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
    owner_origin: String,
    group: Value,
    root: PathBuf,
}

impl Host {
    async fn instances(&self) -> Result<Vec<Instance>> {
        Ok(self.owner.read("instance.list", &self.group).await?.output)
    }

    async fn expect_secrets(&self) -> Result {
        let initial = self.instances().await?;
        let writer = initial.first().ok_or("missing initial assignment")?;
        let data = self.dir(writer).with_file_name("data");
        fs::create_dir_all(&data)?;
        fs::write(data.join("expect-secrets"), [])?;
        Ok(())
    }

    async fn until(
        &self,
        agent: &mut Agent,
        done: impl Fn(&[Instance]) -> bool,
    ) -> Result<Vec<Instance>> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            agent.tick().await?;
            let instances = self.instances().await?;
            if done(&instances) {
                return Ok(instances);
            }
            if Instant::now() > deadline {
                for instance in &instances {
                    let dir = self.dir(instance);
                    let record = status(&dir).unwrap_or_default();
                    eprintln!(
                        "group {:?}, generation {}, phase {:?}, intent {:?}, last reason {:?}, ready {}, exit {}, runtime {}",
                        instance.group_kind,
                        instance.assignment.generation,
                        instance.phase,
                        instance.assignment.intent,
                        instance.transitions.last().map(|t| &t.reason),
                        record["ready"],
                        record["exit"],
                        record["runtime"]["phase"]
                    );
                }
                return Err("supervision transition timed out".into());
            }
            sleep(Duration::from_millis(35)).await;
        }
    }

    fn dir(&self, instance: &Instance) -> PathBuf {
        self.root
            .join("dev/instances")
            .join(instance.assignment.id.to_string())
            .join(instance.assignment.generation.to_string())
    }

    async fn scale(&self, replicas: u32) -> Result {
        let mut input = self.group.clone();
        input["replicas"] = json!(replicas);
        change(&self.owner, "group.scale", input).await?;
        Ok(())
    }
}

fn status(dir: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(dir.join("status.json"))?)?)
}

/// Everything the fixture server said about its end, for a failed assertion.
fn server_errors(dir: &Path) -> String {
    match fs::read(dir.join("stderr.log")) {
        Ok(log) => format!("stderr.log:\n{}", String::from_utf8_lossy(&log)),
        Err(error) => format!("stderr.log cannot be read: {error}"),
    }
}

fn assert_exit(dir: &Path, expected: &str) -> Result {
    let state = status(dir)?;
    assert_eq!(state["exit"], expected, "{state}\n{}", server_errors(dir));
    Ok(())
}

/// Repeat a fixture launch with an assigned map. The development run also
/// checks the access of a real child launched without a delegated cgroup.
/// `announce` selects whether the server warns its monitor of a slow save.
async fn launch_with_a_map(running: &Path, development: bool, announce: bool) -> Result {
    let root = tempfile::tempdir()?;
    let mut launch: Value = serde_json::from_slice(&fs::read(running.join("launch.json"))?)?;
    let node = root.path().canonicalize()?;
    let dir = node
        .join("dev/instances")
        .join(launch["instance"].as_str().ok_or("instance missing")?)
        .join("1");
    fs::create_dir_all(&dir)?;
    let port = (23290..=23299)
        .find(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok())
        .ok_or("no available probe port")?;
    assert!(launch["template"].is_string() && launch.get("map").is_none());
    launch["map"] = json!(MapId::generate());
    launch["requirements"]["writable"] = json!(true);
    launch["port"] = json!(port);
    if development {
        launch["requirements"]["development"] = json!(true);
        launch["executable"] = json!(env::current_exe()?);
        fs::write(node.join("forwarding.secret"), b"fixture")?;
        let other = node.join("production/instances/other/data");
        fs::create_dir_all(&other)?;
        fs::write(other.join("private"), b"private")?;
        fs::create_dir(dir.join("../data"))?;
        #[cfg(target_os = "linux")]
        std::os::unix::fs::symlink(&other, dir.join("../data/alias"))?;
    }
    fs::write(dir.join("launch.json"), serde_json::to_vec(&launch)?)?;
    let mut config: toml::Table = toml::from_str(&fs::read_to_string(running.join("atoll.toml"))?)?;
    config["server"]["port"] = i64::from(port).into();
    if development {
        config["server"]["distro"] = "dev".into();
    }
    config["server"]
        .as_table_mut()
        .ok_or("missing server configuration")?
        .insert("fixture_schema".to_owned(), 1_i64.into());
    fs::write(dir.join("atoll.toml"), toml::to_string(&config)?)?;
    let attempt = dir.clone();
    let monitor = tokio::task::spawn_blocking(move || atoll_node::supervise(&attempt));
    let deadline = Instant::now() + Duration::from_secs(10);
    let state = loop {
        if let Ok(state) = status(&dir)
            && (state["ready"] == true || state["exit"].is_string())
        {
            break state;
        }
        if Instant::now() > deadline {
            return Err("launch with a map never became ready".into());
        }
        sleep(Duration::from_millis(35)).await;
    };
    assert_eq!(state["ready"], true, "{state}\n{}", server_errors(&dir));
    if !announce {
        // The same stalled ticks without a checkpoint announcement are the
        // old wire behavior. A real hang must still cost the process.
        fs::write(dir.join("legacy-report"), [])?;
        fs::write(dir.join("checkpoint"), [])?;
        tokio::time::timeout(Duration::from_secs(30), monitor).await???;
        return assert_exit(&dir, "health_timeout");
    }
    slow_checkpoint(&dir).await?;
    fs::File::create_new(dir.join("stop"))?;
    monitor.await??;
    assert_exit(&dir, "graceful_stop")?;
    if development {
        assert_eq!(fs::read(dir.join("../data/probe"))?, b"local");
        assert_eq!(
            fs::read(node.join("production/instances/other/data/private"))?,
            b"private"
        );
    }
    Ok(())
}

// A stalled tick during a periodic save must stop new admissions without
// costing this generation its live process. Wait for the save and recovery.
async fn slow_checkpoint(dir: &Path) -> Result {
    let before = status(dir)?;
    fs::write(dir.join("checkpoint"), [])?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let stalled = loop {
        let state = status(dir)?;
        assert!(state["exit"].is_null(), "{state}");
        if dir.join("saved").exists() {
            assert_eq!(state["ready"], false);
            assert_eq!(
                state["runtime"]["capabilities"],
                before["runtime"]["capabilities"]
            );
            // The first post-save probe must fail even though ticks resume.
            fs::write(dir.join("defer-probe"), [])?;
            fs::remove_file(dir.join("checkpoint"))?;
            break state["runtime"]["metrics"]["tick_count"]
                .as_u64()
                .ok_or("missing tick count")?;
        }
        assert!(Instant::now() < deadline, "save never finished");
        sleep(Duration::from_millis(35)).await;
    };
    loop {
        let state = status(dir)?;
        assert!(state["exit"].is_null(), "{state}");
        if state["runtime"]["metrics"]["tick_count"]
            .as_u64()
            .is_some_and(|n| n > stalled)
        {
            assert_eq!(state["ready"], false);
            fs::remove_file(dir.join("defer-probe"))?;
            break;
        }
        assert!(Instant::now() < deadline, "no tick after the slow save");
        sleep(Duration::from_millis(35)).await;
    }
    loop {
        let state = status(dir)?;
        assert!(state["exit"].is_null(), "{state}");
        if state["ready"] == true {
            assert_eq!(state["pid"], before["pid"]);
            return Ok(());
        }
        assert!(Instant::now() < deadline, "ticks did not resume");
        sleep(Duration::from_millis(35)).await;
    }
}

enum Scenario {
    LocalSecrets,
    LocalWorld,
    Dedicated,
}

async fn acceptance(scenario: Scenario) -> Result {
    let store_dir = tempfile::tempdir()?;
    let store = Store::open(store_dir.path())?;
    let auth = Authenticator::new(store.clone());
    let credential = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &credential)?;
    let session = auth.login("owner", &credential, "fixture")?;
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let downloads = Arc::new(AtomicUsize::new(0));
    let count = downloads.clone();
    // The first transfer meets a short control failure.
    let fail = Arc::new(AtomicBool::new(matches!(scenario, Scenario::Dedicated)));
    let hold = Arc::new(Hold::default());
    let held = hold.clone();
    let requests = Arc::new(AtomicUsize::new(0));
    let asked = requests.clone();
    let router = Api::new(atoll_auth::registry()?, store.clone())
        .with_origin(origin.clone())
        .with_limits(Limits {
            requests_per_minute: 10_000,
            ..Limits::default()
        })
        .router()
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let (count, fail, held) = (count.clone(), fail.clone(), held.clone());
                let asked = asked.clone();
                async move {
                    let artifact = request.uri().path() == "/v1/operations/node.artifact";
                    let secret = request.uri().path() == "/v1/operations/node.secrets";
                    if artifact {
                        asked.fetch_add(1, Ordering::Relaxed);
                    }
                    if artifact && fail.swap(false, Ordering::Relaxed) {
                        return axum::response::IntoResponse::into_response(
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        );
                    }
                    while artifact
                        && !held.secret.load(Ordering::Relaxed)
                        && held.active.load(Ordering::Relaxed)
                    {
                        held.waiting.store(true, Ordering::Relaxed);
                        sleep(Duration::from_millis(50)).await;
                    }
                    let response = next.run(request).await;
                    // Delay an already-authorized response so withdrawing the
                    // assignment tests the agent's fence after delivery.
                    if secret && response.status().is_success() {
                        while held.active.load(Ordering::Relaxed) {
                            held.waiting.store(true, Ordering::Relaxed);
                            sleep(Duration::from_millis(50)).await;
                        }
                    }
                    if artifact && response.status().is_success() {
                        count.fetch_add(1, Ordering::Relaxed);
                    }
                    response
                }
            },
        ));
    let service = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    let owner = Client::new(&origin)?.cookie(session.token);
    let budget = json!({"cpu_millis":1000,"memory_mib":1024});
    let network = change(
        &owner,
        "network.create",
        json!({"name":"test","budget":budget}),
    )
    .await?;
    let network: NetworkId = serde_json::from_value(network["id"].clone())?;
    change(
        &owner,
        "environment.create",
        json!({"network_id":network,"name":"dev"}),
    )
    .await?;
    let issue = |grants: Value| {
        change(
            &owner,
            "token.create",
            json!({
                "kind":"node", "scope":Scope::Network(network), "label":"test node", "capabilities":grants,
                "expires_at":Timestamp::now().checked_add(Duration::from_secs(600))
            }),
        )
    };
    let bootstrap = issue(json!(["node.report"])).await?;
    let identity = issue(json!(["node.assignments", "node.report"])).await?;
    let sockets = [
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?,
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?,
    ];
    let ports = [
        sockets[0].local_addr()?.port(),
        sockets[1].local_addr()?.port(),
    ];
    let node = change(
        &owner,
        "node.register",
        json!({
            "network_id":network, "environment":"dev", "name":"local", "capacity":budget,
            "ports":ports.map(|p|json!({"first":p,"last":p})),
            "credential_id":identity["id"], "enrollment_id":bootstrap["id"],
        }),
    )
    .await?;
    let reference = json!({"network_id":network,"node_id":node["id"]});
    let root = tempfile::tempdir()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
    }
    fs::write(
        root.path().join("node.toml"),
        format!(
            r#"
        network_id = "{network}"
        node_id = {}
        environment = "dev"
        labels = ["fixture"]
        [supervision]
        grace_ms = {STOP_DEADLINE_MS}
        startup_ms = 5000
        backoff_ms = 200
        restart_limit = 2
        log_bytes = 1024
    "#,
            node["id"]
        ),
    )?;
    let token = identity["token"].as_str().ok_or("identity missing")?;
    let enrollment = bootstrap["token"].as_str().ok_or("enrollment missing")?;
    let open = |bootstrap| Agent::open(&origin, root.path(), token.into(), bootstrap);
    let client = |token: &str| -> Result<Client> {
        Ok(Client::new(&origin)?
            .with_scope(Scope::Network(network))
            .bearer(token))
    };
    assert!(
        matches!(Client::new("http://control.example.invalid"), Err(e) if e.code == ErrorCode::InvalidInput)
    );
    assert!(
        matches!(Client::new(&origin)?.read::<Value>("node.assignments", &reference).await,
        Err(e) if e.code == ErrorCode::Unauthorized)
    );
    assert!(
        matches!(open(None)?.tick().await, Err(Error::Control(e)) if e.code == ErrorCode::Forbidden)
    );
    let mut agent = open(Some(enrollment.into()))?;
    agent.tick().await?;
    assert!(matches!(open(None), Err(Error::Busy)));
    assert!(
        matches!(client(enrollment)?.plan("node.enroll", &reference).await, Err(e) if e.code == ErrorCode::Forbidden)
    );
    if !matches!(scenario, Scenario::Dedicated) {
        drop(agent);
        drop(sockets);
        let result = local_recovery(
            root.path(),
            &owner,
            &store,
            &origin,
            token,
            network,
            scenario,
        )
        .await;
        service.abort();
        return result;
    }
    let template = change(
        &owner,
        "template.create",
        json!({"network_id":network,"name":"fixture"}),
    )
    .await?;
    let runtime = store
        .blobs()
        .put_reader(fs::File::open(env::current_exe()?)?)?;
    let configuration = store
        .blobs()
        .put(b"[server]\n[server.workers]\ncompute = 16\n")?;
    change(&owner, "template.publish", json!({
        "network_id":network, "template_id":template["id"],
        "manifest":{"runtime_digest":runtime, "configuration":configuration, "protocol":779,
            "distro":"lobby","capacity":{"players":10},
            "resources":{"steady":{"cpu_millis":250,"memory_mib":128},"startup":{"cpu_millis":500,"memory_mib":512}}}
    })).await?;
    let group = change(
        &owner,
        "group.create",
        json!({
            "network_id":network,"name":"lobbies","environment":"dev","kind":"lobby",
            "template_id":template["id"],"revision":1,"policy":{"fixed":{"replicas":2}}
        }),
    )
    .await?;
    let host = Host {
        owner_origin: origin.clone(),
        owner,
        group: json!({"network_id":network, "group_id":group["id"]}),
        root: root.path().to_owned(),
    };
    let both_ready =
        |items: &[Instance]| items.len() == 2 && items.iter().all(|i| i.phase == Phase::Ready);
    let assignments = host.instances().await?;
    let unready = host.dir(&assignments[0]);
    let unreachable = host.dir(&assignments[1]);
    for (dir, flag) in [(&unready, "defer-ready"), (&unreachable, "defer-bind")] {
        fs::create_dir_all(dir)?;
        fs::write(dir.join(flag), [])?;
    }
    drop(sockets);
    host.until(&mut agent, |items| {
        items.iter().all(|i| i.phase == Phase::Starting)
            && unready.join("listening").exists()
            && status(&unreachable).is_ok_and(|s| s["runtime"]["phase"] == "ready")
    })
    .await?;
    for dir in [&unready, &unreachable] {
        assert_eq!(status(dir)?["ready"], false);
    }
    assert_eq!(status(&unready)?["runtime"]["phase"], "preparing");
    fs::remove_file(unready.join("defer-ready"))?;
    fs::remove_file(unreachable.join("defer-bind"))?;
    let ready = host.until(&mut agent, both_ready).await?;
    assert_eq!(downloads.load(Ordering::Relaxed), 2);
    // Two replicas need the runtime and the configuration. They share one
    // download of each, although the first attempt failed and was repeated.
    assert_eq!(requests.load(Ordering::Relaxed), 3);
    // The failed transfer was repeated without giving up a lifetime.
    for instance in &ready {
        assert_eq!(instance.assignment.generation, 1);
        assert!(
            instance
                .transitions
                .iter()
                .all(|t| t.phase != Phase::Failed)
        );
    }
    let a = &ready[0];
    let b = &ready[1];
    let dir = host.dir(a);
    let sibling = host.dir(b);
    let old = status(&dir)?;
    let other = status(&sibling)?;
    assert!(old["pid"].is_u64() && other["pid"].is_u64());
    assert_ne!(old["pid"], other["pid"]);
    assert_ne!(a.assignment.port, b.assignment.port);
    for instance in &ready {
        assert!(ports.contains(&instance.assignment.port));
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, instance.assignment.port)).is_err());
    }
    launch_with_a_map(&dir, false, false).await?;
    launch_with_a_map(&dir, false, true).await?;
    #[cfg(target_os = "linux")]
    if fixture::landlock_supported()? {
        launch_with_a_map(&dir, true, true).await?;
    } else {
        println!("Landlock unavailable, skipping kernel isolation probe");
    }
    let foreign = json!({"network_id":network, "node_id":node["id"], "instance_id":a.assignment.id,
        "generation":a.assignment.generation, "digest":BlobId::digest(b"unassigned")});
    assert!(
        matches!(client(token)?.read::<String>("node.artifact",&foreign).await, Err(e) if e.code == ErrorCode::Forbidden)
    );

    let reader = owner_token(&host, network).await?;
    instance_access(&host, &mut agent, a, &reader).await?;

    // The monitors retain their original process handles and log pipes.
    drop(agent);
    fs::write(dir.join("flood"), [])?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while status(&dir)?["log_rotations"].as_u64().unwrap_or_default() < 30 {
        if Instant::now() > deadline {
            return Err("log rotation timed out".into());
        }
        sleep(Duration::from_millis(30)).await;
    }
    for file in ["stdout.log", "stdout.log.1", "stderr.log", "stderr.log.1"] {
        assert!(fs::metadata(dir.join(file))?.len() <= 1024);
    }
    let mut agent = open(None)?;
    for _ in 0..3 {
        agent.tick().await?;
        assert_eq!(status(&dir)?["pid"], old["pid"]);
        assert_eq!(status(&sibling)?["pid"], other["pid"]);
    }
    agent.heartbeat().await?;
    let samples = host
        .owner
        .read::<Vec<HealthSample>>("node.health", &reference)
        .await?
        .output;
    let health = &samples.last().ok_or("health not found")?.heartbeat;
    assert_eq!(health.instances.len(), 2);
    assert!(
        health
            .instances
            .iter()
            .any(|s| s.log_rotations >= 30 && !s.log_error)
    );
    assert!(
        health
            .instances
            .iter()
            .all(|s| s.ready && s.live && s.rss_bytes > 0)
    );
    assert!(health.total_memory_bytes > 0 && health.logical_cpus > 0);
    assert_eq!(health.cached_digests.len(), 2);
    check_inventory_budget(health)?;
    // A partial inventory must never withdraw a sibling's health lease.
    let node_client = client(token)?;
    let batch = OperationId::generate();
    let mut updated = health.clone();
    updated.cpu_millis += 1;
    for offset in [0, 1] {
        let mut sample = updated.clone();
        sample.instances = vec![sample.instances[offset].clone()];
        let page = json!({"batch": batch, "offset": offset, "more": offset == 0, "sample": sample});
        if offset == 0 {
            let mut gap = page.clone();
            gap["offset"] = json!(1);
            assert!(node_client.plan("node.heartbeat", &gap).await.is_err());
        }
        let plan = node_client.plan("node.heartbeat", &page).await?;
        node_client
            .apply::<Value>("node.heartbeat", &page, plan.plan_id, None)
            .await?;
        let rows = host
            .owner
            .read::<Vec<HealthSample>>("node.health", &reference)
            .await?
            .output;
        let latest = rows.last().ok_or("missing assembled health")?;
        assert_eq!(
            &latest.heartbeat,
            if offset == 0 { health } else { &updated }
        );
    }
    fs::write(dir.join("crash"), [])?;
    let crashed = Instant::now();
    let restarted = host
        .until(&mut agent, |items| {
            both_ready(items) && items[0].assignment.generation == 2
        })
        .await?;
    assert!(crashed.elapsed() >= Duration::from_millis(200));
    assert_eq!(status(&dir)?["exit_code"], 42);
    assert_ne!(status(&host.dir(&restarted[0]))?["pid"], old["pid"]);
    assert_eq!(status(&sibling)?["pid"], other["pid"]);
    assert_eq!(restarted[0].assignment.port, a.assignment.port);
    assert!(
        restarted[0]
            .transitions
            .iter()
            .any(|t| t.phase == Phase::Failed && t.reason == "process_exit")
    );

    // One restart was already consumed. One more is permitted before quarantine.
    let crash_loop = dir
        .parent()
        .ok_or("instance root missing")?
        .join("data/crash-always");
    fs::write(&crash_loop, [])?;
    let failed = host
        .until(&mut agent, |items| items[0].phase == Phase::Failed)
        .await?;
    assert_eq!(failed[0].assignment.generation, 3);
    assert_eq!(failed[0].assignment.restarts, 2);
    assert_eq!(failed[1].phase, Phase::Ready);
    for _ in 0..2 {
        agent.tick().await?;
    }
    assert_eq!(host.instances().await?[0].assignment.generation, 3);
    fs::remove_file(crash_loop)?;
    change(&host.owner, "group.reconcile", host.group.clone()).await?;
    let recovered = host.until(&mut agent, both_ready).await?;
    assert!(!dir.exists(), "obsolete terminal generation retained");
    assert_eq!(recovered[0].assignment.generation, 4);
    assert_eq!(recovered[0].assignment.restarts, 0);
    let recovered_dir = host.dir(&recovered[0]);
    fs::write(sibling.join("ignore-term"), [])?;
    let mut target = host.group.clone();
    target["instance_id"] = json!(b.assignment.id);
    target["generation"] = json!(b.assignment.generation);
    change(&host.owner, "instance.stop", target).await?;
    let forced = Instant::now();
    let stopped = host
        .until(&mut agent, |items| items[1].phase == Phase::Stopped)
        .await?;
    assert!(forced.elapsed() >= Duration::from_millis(STOP_DEADLINE_MS));
    assert!(sibling.join("term").exists());
    assert_eq!(status(&sibling)?["runtime"]["connections"], 1);
    assert_eq!(
        stopped[1].transitions.last().map(|t| t.reason.as_str()),
        Some("forced_stop")
    );
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, b.assignment.port)).is_err());
    host.scale(0).await?;
    let stopped = host
        .until(&mut agent, |items| {
            items.iter().all(|i| i.phase == Phase::Stopped)
        })
        .await?;
    assert_eq!(
        stopped[0].transitions.last().map(|t| t.reason.as_str()),
        Some("graceful_stop")
    );
    assert!(recovered_dir.join("term").exists());
    assert_eq!(
        stopped[0]
            .transitions
            .last()
            .and_then(|t| t.outcome.as_ref()),
        Some(&atoll_control::RuntimeOutcome::Discarded)
    );
    for port in ports {
        let _released = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    }
    host.scale(1).await?;
    let reused = host
        .until(&mut agent, |items| {
            items.iter().any(|i| i.phase == Phase::Ready)
        })
        .await?;
    let next = reused
        .iter()
        .find(|i| i.phase == Phase::Ready)
        .ok_or("replacement missing")?;
    assert!(ports.contains(&next.assignment.port));
    assert_eq!(downloads.load(Ordering::Relaxed), 2);
    for secret in [false, true] {
        slow_transfer(
            &host,
            &store,
            &mut agent,
            &hold,
            (network, &reference),
            secret,
        )
        .await?;
    }
    dev_updates(&host, &store, &mut agent, network, runtime, configuration).await?;
    dev_faults(&host, &store, &mut agent, network, runtime, configuration).await?;
    #[cfg(unix)]
    lost_monitor(&host, &mut agent, next).await?;
    host.scale(0).await?;
    host.until(&mut agent, |items| {
        items.iter().all(|i| i.phase == Phase::Stopped)
    })
    .await?;
    fixture::world::irreversible(&host, &store, &mut agent, network).await?;
    agent.shutdown().await?;
    drop(agent);
    let mut agent = open(None)?;
    change(
        &host.owner,
        "token.revoke",
        json!({"token_id":identity["id"]}),
    )
    .await?;
    assert!(
        matches!(agent.tick().await, Err(Error::Control(e)) if e.code == ErrorCode::Unauthorized)
    );
    service.abort();
    Ok(())
}

/// Publish one more message to the environment that the server follows.
fn publish_release(store: &Store, network: NetworkId, name: &str) -> Result<ReleaseId> {
    use atoll_kraken::{DraftEdit, Kraken, builtin};
    let cms = Kraken::new(store.clone(), network);
    let author = atoll_types::AccountId::generate();
    let text = json!({
        "locales":{"network_default":"en","required":[]}, "placeholders":{},
        "text":{"translations":{},"packaged":name}
    });
    let row = cms.create(format!("hub:{name}").parse()?, builtin::MESSAGE, 1, text)?;
    let draft = cms.create_draft("dev", name, author)?;
    let edits = [DraftEdit::Pin(row.reference())];
    let draft = cms.save_draft(draft.id, draft.edit_version, &edits)?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    Ok(cms.publish(draft.id, candidate.digest, author)?.release)
}

/// Advance a rollout until it is complete, as control's scheduler would. A
/// step can find that the server has switched but is not ready for players yet.
/// The agent does not poll after the step that completes the rollout.
async fn complete_rollout(host: &Host, agent: &mut Agent) -> Result {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let group = change(&host.owner, "group.rollout.advance", host.group.clone()).await?;
        if group["rollout"]["status"] == "completed" {
            return Ok(());
        }
        assert_eq!(group["rollout"]["status"], "running", "{group}");
        assert!(
            Instant::now() < deadline,
            "rollout never completed: {group}"
        );
        agent.tick().await?;
        sleep(Duration::from_millis(35)).await;
    }
}

// One server process gets a game build and a release: first one after the
// other, then both in the same poll. Each must arrive whole.
async fn dev_updates(
    lobby: &Host,
    store: &Store,
    agent: &mut Agent,
    network: NetworkId,
    runtime: BlobId,
    configuration: BlobId,
) -> Result {
    use atoll_control::{Boundary, Change, DevAction, DevRequest};
    let owner = &lobby.owner;
    atoll_kraken::Kraken::new(store.clone(), network)
        .register_builtins(&atoll_kraken::builtin::BindingCatalog::default())?;
    let template = change(
        owner,
        "template.create",
        json!({"network_id":network,"name":"trials"}),
    )
    .await?;
    let publish = async |release: ReleaseId, game: Option<(BlobId, BlobId)>| -> Result<Value> {
        let mut manifest = json!({
            "runtime_digest":runtime,"configuration":configuration,"protocol":779,
            "content_release":release,"distro":"dev","capacity":{"players":4},
            "resources":{"steady":{"cpu_millis":250,"memory_mib":128},"startup":{"cpu_millis":500,"memory_mib":512}}
        });
        if let Some((build, settings)) = game {
            manifest["game"] = json!(build);
            manifest["game_manifest"] = json!(settings);
            manifest["capacity"]["matches"] = json!(1);
        }
        let input = json!({"network_id":network,"template_id":template["id"],"manifest":manifest});
        Ok(change(owner, "template.publish", input).await?["revision"].clone())
    };
    let initial = publish_release(store, network, "first")?;
    let mut serving = publish(initial, None).await?;
    // The node may fetch a build that some revision of the template pins.
    let mut builds = Vec::new();
    for name in ["second build", "third build"] {
        let pins = (
            store.blobs().put(name.as_bytes())?,
            store
                .blobs()
                .put(format!("settings of the {name}").as_bytes())?,
        );
        publish(initial, Some(pins)).await?;
        builds.push(pins);
    }
    let group = change(
        owner,
        "group.create",
        json!({
            "network_id":network,"name":"trials","environment":"dev","kind":"dev",
            "template_id":template["id"],"revision":serving,"follow":"dev"
        }),
    )
    .await?;
    let dev = Host {
        owner: owner.clone(),
        owner_origin: String::new(),
        group: json!({"network_id":network,"group_id":group["id"]}),
        root: lobby.root.clone(),
    };
    let ready = dev
        .until(agent, |items| {
            items.iter().any(|i| {
                i.phase == Phase::Ready
                    && i.runtime
                        .as_ref()
                        .is_some_and(|r| r.release == Some(initial))
            })
        })
        .await?;
    let a = ready[0].assignment.clone();
    let pid = status(&dev.dir(&ready[0]))?["pid"].clone();
    let try_build = |(build, manifest): (BlobId, BlobId)| {
        let request = DevRequest {
            network_id: network,
            group_id: a.group_id,
            instance_id: a.id,
            generation: a.generation,
            action: DevAction::Reload {
                build,
                manifest,
                restart: None,
            },
        };
        store.write(|tx| {
            let prepared = request.preview(tx, store, Boundary::Installation, Timestamp::now())?;
            Ok(prepared.commit(tx)?)
        })
    };
    let roll = async |release: ReleaseId, serving: &mut Value| -> Result {
        let next = publish(release, None).await?;
        let mut input = dev.group.clone();
        input["expected_revision"] = serving.clone();
        input["revision"] = next.clone();
        input["following"] = json!("dev");
        input["settings"] = json!({
            "canary":1,"batch":1,
            "limits":{"max_startup_seconds":60,"max_tick_ns":10_000_000_000_u64,
                "max_rss_bytes":64_u64 << 30,"min_tps_milli":1}
        });
        let group = change(owner, "group.rollout.begin", input).await?;
        assert_eq!(group["rollout"]["strategy"], "live", "{group}");
        *serving = next;
        Ok(())
    };
    let settled = |release: ReleaseId, sequence: u64, build: BlobId| {
        move |items: &[Instance]| {
            items[0].runtime.as_ref().is_some_and(|r| {
                r.release == Some(release)
                    && r.dev.as_ref().is_some_and(|dev| {
                        dev.sequence == sequence
                            && dev.accepted
                            && dev.build.as_deref() == Some(&build.to_string())
                    })
            })
        }
    };

    try_build(builds[0])?;
    dev.until(agent, settled(initial, 1, builds[0].0)).await?;
    let second = publish_release(store, network, "second")?;
    roll(second, &mut serving).await?;
    dev.until(agent, settled(second, 1, builds[0].0)).await?;
    complete_rollout(&dev, agent).await?;

    // Nothing polls between these two changes.
    let third = publish_release(store, network, "third")?;
    roll(third, &mut serving).await?;
    try_build(builds[1])?;
    let items = dev.until(agent, settled(third, 2, builds[1].0)).await?;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].assignment.id, a.id);
    assert_eq!(items[0].assignment.generation, a.generation);
    assert_eq!(status(&dev.dir(&items[0]))?["pid"], pid);
    let mut target = dev.group.clone();
    target["instance_id"] = json!(a.id);
    target["generation"] = json!(a.generation);
    change(owner, "instance.drain", target).await?;
    dev.until(agent, |items| items[0].phase == Phase::Stopped)
        .await?;
    Ok(())
}

// The lobby keeps its process and lease while another assignment cannot
// receive a command, and while a malformed resolved template fails to start.
async fn dev_faults(
    lobby: &Host,
    store: &Store,
    agent: &mut Agent,
    network: NetworkId,
    runtime: BlobId,
    configuration: BlobId,
) -> Result {
    let owner = &lobby.owner;
    let sibling = lobby
        .instances()
        .await?
        .into_iter()
        .find(|i| i.phase == Phase::Ready)
        .ok_or("no serving lobby")?;
    let path = lobby.dir(&sibling);
    let pid = status(&path)?["pid"].clone();
    let template = change(
        owner,
        "template.create",
        json!({"network_id":network,"name":"workshop"}),
    )
    .await?;
    change(owner, "template.publish", json!({
        "network_id":network,"template_id":template["id"],
        "manifest":{"runtime_digest":runtime,"configuration":configuration,"protocol":779,
            "distro":"dev","capacity":{"players":4},
            "resources":{"steady":{"cpu_millis":250,"memory_mib":128},"startup":{"cpu_millis":500,"memory_mib":512}}}
    })).await?;
    let create = |name: &str| {
        change(
            owner,
            "group.create",
            json!({
                "network_id":network,"name":name,"environment":"dev","kind":"dev","template_id":template["id"],"revision":1
            }),
        )
    };
    let group = create("workshop").await?;
    let mut dev = Host {
        owner: owner.clone(),
        owner_origin: String::new(),
        group: json!({"network_id":network,"group_id":group["id"]}),
        root: lobby.root.clone(),
    };
    let ready = dev
        .until(agent, |items| {
            items
                .iter()
                .any(|i| i.phase == Phase::Ready && i.runtime.is_some())
        })
        .await?;
    let a = &ready[0].assignment;
    let command = dev.dir(&ready[0]).join("dev.json");
    fs::create_dir(&command)?;
    let mut target = dev.group.clone();
    target["instance_id"] = json!(a.id);
    target["generation"] = json!(a.generation);
    change(owner, "dev.profile.stop", target.clone()).await?;
    agent.tick().await?;
    agent.heartbeat().await?;
    assert_eq!(status(&path)?["pid"], pid);
    assert!(command.is_dir());
    fs::remove_dir(&command)?;
    dev.until(agent, |items| {
        items[0]
            .runtime
            .as_ref()
            .and_then(|r| r.dev.as_ref())
            .is_some_and(|r| r.sequence == 1)
    })
    .await?;
    change(owner, "instance.drain", target).await?;
    dev.until(agent, |items| items[0].phase == Phase::Stopped)
        .await?;

    let next = create("bad-map").await?;
    dev.group["group_id"] = next["id"].clone();
    // Simulate control written by a version which validated before binding
    // the map. A new publication with this combination is refused.
    const DESIRED: Table<NetworkId, Value> = Table::new("control.desired", 1);
    let id = template["id"].as_str().ok_or("missing template")?;
    store.write(|tx| {
        let mut state = tx
            .get(DESIRED, &network)?
            .ok_or_else(|| std::io::Error::other("missing network"))?
            .value;
        state["templates"][id]["revisions"]["1"]["map"] = json!(runtime);
        tx.put(DESIRED, &network, &state, None)?;
        Ok(())
    })?;
    let failed = dev
        .until(agent, |items| items[0].phase == Phase::Failed)
        .await?;
    assert_eq!(
        failed[0].transitions.last().map(|t| t.reason.as_str()),
        Some("invalid_manifest")
    );
    agent.tick().await?;
    agent.heartbeat().await?;
    assert_eq!(status(&path)?["pid"], pid);
    assert!(
        lobby
            .instances()
            .await?
            .iter()
            .any(|i| i.assignment.id == sibling.assignment.id
                && i.serving_runtime(Timestamp::now()).is_some())
    );
    Ok(())
}

// Send a signal to a live process. Without one, report whether it is alive.
// Exited processes awaiting reaping hold no locks and do not count.
#[cfg(unix)]
fn signal(pid: u32, signal: Option<sysinfo::Signal>) -> Result<bool> {
    use sysinfo::{Pid, ProcessStatus, ProcessesToUpdate, System};
    let pid = Pid::from_u32(pid);
    let mut system = System::new().map_err(std::io::Error::other)?;
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    let Some(process) = system
        .process(pid)
        .filter(|p| p.status() != ProcessStatus::Zombie)
    else {
        return Ok(false);
    };
    if let Some(signal) = signal
        && process.kill_with(signal) != Some(true)
    {
        return Err("signal not delivered".into());
    }
    Ok(true)
}

// Kill a monitor while its server keeps running without it. The server holds
// the lease it inherited, so the node must neither adopt nor replace it until
// it exits. Suspending the server first would not work here: the monitor's
// exit would orphan the server's process group, and the kernel then sends
// SIGHUP and SIGCONT to its stopped members.
#[cfg(unix)]
async fn lost_monitor(host: &Host, agent: &mut Agent, running: &Instance) -> Result {
    let dir = host.dir(running);
    let record = status(&dir)?;
    let pid = |name: &str| -> Result<u32> {
        Ok(u32::try_from(record[name].as_u64().ok_or("missing PID")?)?)
    };
    let (monitor, server) = (pid("monitor_pid")?, pid("pid")?);
    fs::write(dir.join("survive"), [])?;
    if !signal(monitor, Some(sysinfo::Signal::Kill))? {
        return Err("monitor missing".into());
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while signal(monitor, None)? {
        if Instant::now() > deadline {
            return Err("monitor survived SIGKILL".into());
        }
        sleep(Duration::from_millis(20)).await;
    }
    for _ in 0..5 {
        agent.tick().await?;
        sleep(Duration::from_millis(100)).await;
    }
    let orphans = atoll_node::orphans(&host.root)?;
    assert_eq!(orphans.len(), 1);
    assert_eq!(orphans[0].instance, running.assignment.id);
    assert_eq!(orphans[0].generation, running.assignment.generation);
    assert_eq!(orphans[0].pid, Some(server));
    assert!(!orphans[0].suspended);
    assert!(signal(server, None)?);
    assert!(status(&dir)?["exit"].is_null());
    let current = host.instances().await?;
    assert!(
        current
            .iter()
            .all(|i| i.assignment.id != running.assignment.id
                || i.assignment.generation == running.assignment.generation)
    );

    if !signal(server, Some(sysinfo::Signal::Kill))? {
        return Err("orphaned server missing".into());
    }
    let replaced = host
        .until(agent, |items| {
            items.iter().any(|i| {
                i.assignment.id == running.assignment.id
                    && i.assignment.generation > running.assignment.generation
                    && i.phase == Phase::Ready
            })
        })
        .await?;
    assert_eq!(status(&dir)?["exit"], atoll_node::MONITOR_LOST);
    let replacement = replaced
        .iter()
        .find(|i| i.assignment.id == running.assignment.id)
        .ok_or("replacement missing")?;
    assert!(replacement.transitions.iter().any(|t| {
        t.generation == running.assignment.generation
            && t.phase == Phase::Failed
            && t.reason == atoll_node::MONITOR_LOST
    }));
    assert!(atoll_node::orphans(&host.root)?.is_empty());
    Ok(())
}

fn check_inventory_budget(health: &atoll_control::Heartbeat) -> Result {
    use atoll_control::{ArenaReport, DevReport, HeartbeatRequest, MatchReport, MobTally};
    use atoll_types::{CallRequest, ContentId, Mode, PlanId};
    let mut large = health.clone();
    let mut sample = large.instances.remove(0);
    let runtime = sample.runtime.as_mut().ok_or("missing runtime")?;
    runtime.dev = Some(DevReport::default());
    runtime.mobs = Some(
        (0..64)
            .map(|_| (ContentId::generate(), MobTally::default()))
            .collect(),
    );
    runtime.arena = Some(ArenaReport {
        capacity: 32,
        last_command: None,
        matches: (1..=32)
            .map(|id| MatchReport {
                id,
                map: "m".repeat(64),
                revision: u32::MAX.into(),
                state: "running".into(),
                resets: u32::MAX.into(),
                players: 100,
            })
            .collect(),
    });
    assert!(serde_json::to_vec(runtime)?.len() > 8192);
    large.instances = (0..96)
        .map(|_| {
            sample.instance_id = atoll_types::InstanceId::generate();
            sample.clone()
        })
        .collect();
    let expected = large.instances.clone();
    let mut received = 0;
    let pages = large.requests()?;
    assert!(pages.len() > 1);
    for page in pages {
        let call = CallRequest {
            input: serde_json::to_value(&page)?,
            mode: Mode::Apply,
            plan_id: Some(PlanId::generate()),
            idempotency_key: Some(OperationId::generate()),
            cursor: None,
        };
        assert!(serde_json::to_vec(&call)?.len() < 256 * 1024);
        let HeartbeatRequest::Page { offset, sample, .. } = page else {
            return Err("expected a paged inventory".into());
        };
        assert_eq!(offset, received);
        for entry in sample.instances {
            assert_eq!(entry.instance_id, expected[received].instance_id);
            assert!(
                entry.ready
                    && entry
                        .runtime
                        .is_some_and(|r| r.mobs.is_none() && r.arena.is_some())
            );
            received += 1;
        }
    }
    assert_eq!(received, expected.len());
    Ok(())
}

/// Keep an artifact or secret response back while active.
#[derive(Default)]
struct Hold {
    secret: AtomicBool,
    active: AtomicBool,
    waiting: AtomicBool,
}

// A download that outlasts the runtime lease must not cost the running
// server its heartbeats, and completes afterwards.
async fn slow_transfer(
    running: &Host,
    store: &Store,
    agent: &mut Agent,
    hold: &Hold,
    (network, node): (NetworkId, &Value),
    secret: bool,
) -> Result {
    let owner = &running.owner;
    hold.waiting.store(false, Ordering::Relaxed);
    hold.secret.store(secret, Ordering::Relaxed);
    let name = if secret { "slow-secret" } else { "slow" };
    let mut names = Vec::new();
    if secret {
        change(
            owner,
            "secret.set",
            json!({
                "network_id":network, "environment":"dev", "service":name,
                "name":"database", "value":OperationId::generate().to_string()
            }),
        )
        .await?;
        names.push("database");
    }
    let template = change(
        owner,
        "template.create",
        json!({"network_id":network,"name":name}),
    )
    .await?;
    let runtime = store
        .blobs()
        .put_reader(fs::File::open(env::current_exe()?)?)?;
    // Another configuration, which the node does not have yet.
    let configuration = store
        .blobs()
        .put(b"[server]\n[server.workers]\ncompute = 8\n")?;
    change(owner, "template.publish", json!({
        "network_id":network, "template_id":template["id"],
        "manifest":{"runtime_digest":runtime, "configuration":configuration, "protocol":779,
            "distro":"lobby","capacity":{"players":10},"secrets":names,
            "resources":{"steady":{"cpu_millis":250,"memory_mib":128},"startup":{"cpu_millis":500,"memory_mib":512}}}
    })).await?;
    hold.active.store(true, Ordering::Relaxed);
    let group = change(
        owner,
        "group.create",
        json!({
            "network_id":network,"name":name,"environment":"dev","kind":"lobby",
            "template_id":template["id"],"revision":1,"policy":{"fixed":{"replicas":1}}
        }),
    )
    .await?;
    let host = Host {
        owner: owner.clone(),
        owner_origin: String::new(),
        group: json!({"network_id":network,"group_id":group["id"]}),
        root: running.root.clone(),
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while !hold.waiting.load(Ordering::Relaxed) {
        if Instant::now() > deadline {
            return Err("transfer not started".into());
        }
        agent.tick().await?;
        sleep(Duration::from_millis(50)).await;
    }
    let held = Instant::now();
    let duration = if secret {
        Duration::from_secs(17)
    } else {
        atoll_control::RUNTIME_LEASE + Duration::from_secs(1)
    };
    while held.elapsed() < duration {
        agent.tick().await?;
        let samples = owner
            .read::<Vec<HealthSample>>("node.health", node)
            .await?
            .output;
        let last = samples.last().ok_or("health not found")?;
        let age = Timestamp::now().duration_since(last.at).unwrap_or_default();
        assert!(age < Duration::from_secs(15), "heartbeat is {age:?} old");
        if !last.heartbeat.instances.iter().any(|i| i.ready && i.live) {
            for sample in &last.heartbeat.instances {
                eprintln!(
                    "heartbeat generation {}, live {}, ready {}, runtime {:?}",
                    sample.generation,
                    sample.live,
                    sample.ready,
                    sample.runtime.as_ref().map(|r| r.phase)
                );
            }
            for instance in running.instances().await? {
                if matches!(instance.phase, Phase::Stopped | Phase::Failed) {
                    continue;
                }
                let dir = running.dir(&instance);
                let record = status(&dir)?;
                let modified = dir.join("status.json").metadata()?.modified()?.elapsed();
                eprintln!(
                    "generation {} ({:?}), ready {}, child {}, exit {}, runtime {}, sample age {modified:?}",
                    instance.assignment.generation,
                    instance.phase,
                    record["ready"],
                    record["pid"].is_number(),
                    record["exit"],
                    record["runtime"]["phase"]
                );
            }
            return Err(format!(
                "no live, ready server after {:?} on hold, heartbeat age {age:?}",
                held.elapsed()
            )
            .into());
        }
        assert_eq!(host.instances().await?[0].phase, Phase::Preparing);
        sleep(Duration::from_millis(500)).await;
    }
    if secret {
        let pending = host.instances().await?.remove(0);
        let staging = host.dir(&pending);
        assert!(staging.try_exists()?);
        host.scale(0).await?;
        hold.active.store(false, Ordering::Relaxed);
        let stopped = host
            .until(agent, |items| items[0].phase == Phase::Stopped)
            .await?;
        assert!(
            !stopped[0]
                .transitions
                .iter()
                .any(|t| t.phase == Phase::Starting)
        );
        assert!(
            !staging.try_exists()?,
            "a late reply must not launch a withdrawn server"
        );
        return Ok(());
    }
    hold.active.store(false, Ordering::Relaxed);
    let ready = host
        .until(agent, |items| items[0].phase == Phase::Ready)
        .await?;
    assert_eq!(ready[0].assignment.generation, 1);
    host.scale(0).await?;
    host.until(agent, |items| items[0].phase == Phase::Stopped)
        .await?;
    Ok(())
}

fn no_plaintext(directory: &Path, values: &[&str]) -> Result {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            no_plaintext(&entry.path(), values)?;
        } else if entry.file_type()?.is_file() {
            let bytes = fs::read(entry.path())?;
            let content = String::from_utf8_lossy(&bytes);
            assert!(values.iter().all(|&value| !content.contains(value)));
        }
    }
    Ok(())
}

// Simulate the parent pipe closing while the desired assignment is still Run.
// The test executable doubles as the integrated runtime just as it does for
// the standalone test above, this time without a cached executable. Verify
// the credential given to each process, including the automatic replacement.
async fn local_recovery(
    enrolled: &Path,
    owner: &Client,
    store: &Store,
    origin: &str,
    token: &str,
    network: NetworkId,
    scenario: Scenario,
) -> Result {
    let root = tempfile::tempdir()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
    }
    fs::copy(enrolled.join("node.toml"), root.path().join("node.toml"))?;
    fs::File::create_new(root.path().join("forwarding.secret"))?;
    let open = || Agent::open_local(origin, root.path(), token.into());
    let mut agent = open()?;
    let template = change(
        owner,
        "template.create",
        json!({
            "network_id":network, "name":"integrated"
        }),
    )
    .await?;
    let runtime = store.blobs().put(atoll_node::LOCAL_RUNTIME)?;
    let template_id = serde_json::from_value(template["id"].clone())?;
    let first_value = fixture::synthetic(template_id, 1);
    let second_value = fixture::synthetic(template_id, 2);
    let input = |value: &str| json!({"environment":"dev", "service":"integrated", "name":"database", "value":value});
    let secrets = if matches!(scenario, Scenario::LocalSecrets) {
        change(owner, "secret.set", input(&first_value)).await?;
        vec!["database"]
    } else {
        Vec::new()
    };
    let configuration = store
        .blobs()
        .put(b"[server.forwarding]\ntrusted_proxies = ['localhost']")?;
    let budget = json!({"cpu_millis":500,"memory_mib":512});
    change(
        owner,
        "template.publish",
        json!({
            "network_id":network,"template_id":template["id"],
            "manifest":{"runtime_digest":runtime,"configuration":configuration,"protocol":779,
                "distro":"lobby","capacity":{"players":10},"secrets":secrets,
                "resources":{"steady":budget,"startup":budget}}
        }),
    )
    .await?;
    let group = change(
        owner,
        "group.create",
        json!({
            "network_id":network,"name":"integrated","environment":"dev","kind":"lobby",
            "placement":{"required_labels":["fixture"]},
            "template_id":template["id"],"revision":1,"policy":{"fixed":{"replicas":1}}
        }),
    )
    .await?;
    let host = Host {
        owner: owner.clone(),
        owner_origin: String::new(),
        group: json!({"network_id":network,"group_id":group["id"]}),
        root: root.path().to_owned(),
    };
    let ready = |items: &[Instance]| items.len() == 1 && items[0].phase == Phase::Ready;
    if matches!(scenario, Scenario::LocalSecrets) {
        host.expect_secrets().await?;
    }
    let first = host.until(&mut agent, ready).await?;
    let filter = json!({"environment":"dev","service":"integrated"});
    if matches!(scenario, Scenario::LocalSecrets) {
        change(owner, "secret.set", input(&second_value)).await?;
        let listed = owner.read::<Value>("secret.list", &filter).await?.output;
        assert_eq!(listed[0]["version"], 2);
        assert_eq!(
            listed[0]["stale_generations"],
            json!([{
                "network_id": network, "instance_id": first[0].assignment.id,
                "generation": 1, "version": 1
            }])
        );
    }
    agent.shutdown().await?;
    drop(agent);
    assert_eq!(status(&host.dir(&first[0]))?["exit"], "graceful_stop");

    let mut agent = open()?;
    let next = host
        .until(&mut agent, |items| {
            ready(items) && items[0].assignment.generation == 2
        })
        .await?;
    assert_eq!(next[0].assignment.restarts, 1);
    if matches!(scenario, Scenario::LocalWorld) {
        change(
            owner,
            "template.publish",
            json!({
                "network_id":network,"template_id":template["id"],
                "manifest":{"runtime_digest":runtime,"configuration":configuration,"protocol":779,
                    "distro":"dev","capacity":{"players":10},
                    "resources":{"steady":budget,"startup":budget}}
            }),
        )
        .await?;
        let group = change(
            owner,
            "group.create",
            json!({
                "network_id":network,"name":"other","environment":"dev","kind":"dev",
                "placement":{"required_labels":["fixture"]},
                "template_id":template["id"],"revision":2,"policy":{"fixed":{"replicas":1}}
            }),
        )
        .await?;
        let other = Host {
            owner: owner.clone(),
            owner_origin: String::new(),
            group: json!({"network_id":network,"group_id":group["id"]}),
            root: root.path().to_owned(),
        };
        other.until(&mut agent, ready).await?;
        agent.shutdown().await?;
        drop(agent);

        // A restore leaves the previous host's sample in control. Make that
        // sample ineligible without waiting for its lease to expire. Only the
        // restored node knows that its current labels permit the restart.
        let node = next[0].assignment.node_id;
        let reference = json!({"network_id":network,"node_id":node});
        let mut previous = owner
            .read::<Vec<HealthSample>>("node.health", &reference)
            .await?
            .output
            .pop()
            .ok_or("missing inventory")?
            .heartbeat;
        previous.labels.clear();
        previous.instances.clear();
        let client = Client::new(origin)?
            .with_scope(Scope::Network(network))
            .bearer(token);
        let plan = client.plan("node.heartbeat", &previous).await?;
        client
            .apply::<Timestamp>("node.heartbeat", &previous, plan.plan_id, None)
            .await?;
        let marker = root.path().join("dev/restored");
        fs::remove_file(root.path().join("dev/cursor.json"))?;
        fs::write(&marker, "backup")?;
        let mut agent = open()?;
        agent.tick().await?;
        // Interrupt recovery after inventory publication, before any exit reports.
        assert!(marker.exists());
        drop(agent);
        let mut agent = open()?;
        let restored = host
            .until(&mut agent, |items| {
                ready(items) && items[0].assignment.generation == 3
            })
            .await?;
        assert!(!marker.exists());
        assert_eq!(restored[0].assignment.id, next[0].assignment.id);
        assert_eq!(restored[0].assignment.restarts, 2);
        assert!(restored[0].transitions.iter().any(|t| {
            t.generation == 2 && t.phase == Phase::Failed && t.reason == atoll_node::MONITOR_LOST
        }));
        // Interrupt again after the marker is gone. The other server's durable
        // lost-monitor receipt still needs a fresh inventory to qualify for retry.
        drop(agent);
        let waiting = &other.instances().await?[0];
        assert_eq!(waiting.assignment.generation, 1);
        assert_eq!(
            status(&other.dir(waiting))?["exit"],
            atoll_node::MONITOR_LOST
        );
        previous.generation = client
            .read::<Value>("node.assignments", &reference)
            .await?
            .output["generation"]
            .as_u64()
            .ok_or("missing cursor")?;
        let plan = client.plan("node.heartbeat", &previous).await?;
        client
            .apply::<Timestamp>("node.heartbeat", &previous, plan.plan_id, None)
            .await?;
        let mut agent = open()?;
        other
            .until(&mut agent, |items| {
                ready(items) && items[0].assignment.generation == 2
            })
            .await?;
        other.scale(0).await?;
        other
            .until(&mut agent, |items| items[0].phase == Phase::Stopped)
            .await?;
        host.scale(0).await?;
        let stopped = host
            .until(&mut agent, |items| items[0].phase == Phase::Stopped)
            .await?;
        assert_eq!(stopped[0].assignment.restarts, 2);

        // Take another snapshot with a ready lobby and a preparation that
        // has not yet started a monitor. Recovery must reverse their priority.
        host.scale(1).await?;
        let before = host
            .until(&mut agent, |items| {
                items.iter().any(|i| i.phase == Phase::Ready)
            })
            .await?;
        let lobby = &before
            .iter()
            .find(|i| i.phase == Phase::Ready)
            .ok_or("missing lobby")?
            .assignment;
        other.scale(1).await?;
        let pending = other
            .until(&mut agent, |items| {
                items.iter().any(|i| i.phase == Phase::Preparing)
            })
            .await?;
        let preparing = pending
            .iter()
            .find(|i| i.phase == Phase::Preparing)
            .ok_or("missing preparation")?;
        let launch = other.dir(preparing).join("launch.json");
        agent.shutdown().await?;
        drop(agent);
        fs::write(&marker, "backup")?;
        let mut agent = open()?;
        host.until(&mut agent, |items| {
            items.iter().any(|i| {
                i.phase == Phase::Ready
                    && i.assignment.id == lobby.id
                    && i.assignment.generation > lobby.generation
            })
        })
        .await?;
        assert!(!launch.exists());
        other
            .until(&mut agent, |items| {
                items.iter().any(|i| i.phase == Phase::Ready)
            })
            .await?;
        assert!(launch.exists());
        host.scale(0).await?;
        other.scale(0).await?;
        for group in [&host, &other] {
            group
                .until(&mut agent, |items| {
                    items.iter().all(|i| i.phase == Phase::Stopped)
                })
                .await?;
        }
        fixture::world::local_restore(&host, store, &mut agent, network).await?;
        agent.shutdown().await?;
        return Ok(());
    }

    let listed = owner.read::<Value>("secret.list", &filter).await?.output;
    assert_eq!(listed[0]["stale_generations"], json!([]));
    host.scale(0).await?;
    let stopped = host
        .until(&mut agent, |items| items[0].phase == Phase::Stopped)
        .await?;
    assert_eq!(stopped[0].assignment.restarts, 1);
    for instance in [&first[0], &next[0]] {
        let log = fs::read_to_string(host.dir(instance).join("stdout.log"))?;
        assert!(log.contains("[redacted]"));
    }
    no_plaintext(&host.root, &[&first_value, &second_value])?;

    // Lose the agent after dispatch but before the detached monitor claims
    // the generation. The old monitor owns the lock and could still spawn.
    let mut launch: Value =
        serde_json::from_slice(&fs::read(host.dir(&next[0]).join("launch.json"))?)?;
    host.scale(1).await?;
    let preparing = host
        .until(&mut agent, |items| {
            items.iter().any(|i| i.phase == Phase::Preparing)
        })
        .await?;
    let pending = preparing
        .iter()
        .find(|i| i.phase == Phase::Preparing)
        .ok_or("missing handoff")?;
    let a = &pending.assignment;
    Client::new(origin)?
        .with_scope(Scope::Network(network))
        .bearer(token)
        .read::<atoll_control::ServiceSecrets>(
            "node.secrets",
            &atoll_control::SecretRequest {
                network_id: network,
                node_id: a.node_id,
                instance_id: a.id,
                generation: a.generation,
            },
        )
        .await?;
    let dir = host.dir(pending);
    fs::create_dir_all(&dir)?;
    launch["instance"] = json!(a.id);
    launch["generation"] = json!(a.generation);
    launch["port"] = json!(a.port);
    fs::write(dir.join("launch.json"), serde_json::to_vec(&launch)?)?;
    let claiming = fs::File::create_new(dir.join("monitor.lock"))?;
    claiming.try_lock()?;
    drop(agent);
    change(
        owner,
        "secret.delete",
        json!({"environment":"dev", "service":"integrated", "name":"database"}),
    )
    .await?;
    let mut agent = open()?;
    agent.tick().await?;
    assert!(!dir.join("status.json").try_exists()?);
    assert!(host.instances().await?.iter().any(|i| {
        i.assignment.id == a.id
            && i.assignment.generation == a.generation
            && i.phase == Phase::Preparing
    }));

    // The old monitor disappears without a claim. Even a late invocation
    // cannot spawn once recovery has recorded the interrupted handoff.
    drop(claiming);
    agent.tick().await?;
    assert_eq!(status(&dir)?["exit"], "secret_handoff_failed");
    atoll_node::supervise(&dir)?;
    assert_eq!(status(&dir)?["exit"], "secret_handoff_failed");

    // The replacement must fetch its own grant and fail before spawn.
    let failed = host
        .until(&mut agent, |items| {
            items.iter().any(|i| i.phase == Phase::Failed)
        })
        .await?;
    let failed = failed
        .iter()
        .find(|i| i.phase == Phase::Failed)
        .ok_or("missing failure")?;
    assert_eq!(failed.assignment.generation, a.generation + 1);
    let reason = &failed
        .transitions
        .last()
        .ok_or("missing transition")?
        .reason;
    assert!(reason.contains("database") && reason.contains("integrated"));
    assert!(
        !host.dir(failed).try_exists()?,
        "unclaimed staging must be reclaimed"
    );
    agent.shutdown().await?;
    no_plaintext(&host.root, &[&first_value, &second_value])?;
    let mut snapshot = Vec::new();
    store.export_snapshot(&mut snapshot)?;
    let dump = String::from_utf8(snapshot)?;
    assert!(!dump.contains(&first_value) && !dump.contains(&second_value));
    Ok(())
}

// A delegated token for staff automation without the console grant.
async fn owner_token(host: &Host, network: NetworkId) -> Result<String> {
    let token = change(
        &host.owner,
        "token.create",
        json!({
            "kind":"api", "label":"reader", "scope":Scope::Network(network),
            "capabilities":["network.read", "instance.logs", "instance.files"],
            "expires_at":Timestamp::now().checked_add(Duration::from_secs(600))
        }),
    )
    .await?;
    Ok(token["token"].as_str().ok_or("token missing")?.to_owned())
}

// Run one relayed call while the agent keeps exchanging with control.
async fn relayed<T>(
    agent: &mut Agent,
    call: impl std::future::Future<Output = std::result::Result<T, atoll_types::ApiError>>,
) -> Result<std::result::Result<T, atoll_types::ApiError>> {
    tokio::pin!(call);
    loop {
        tokio::select! {
            result = &mut call => return Ok(result),
            () = sleep(Duration::from_millis(40)) => agent.access().await?,
        }
    }
}

// Step 71: follow a generation's log, send a console command and browse its
// workspace through the control host, with redaction, limits and escapes.
async fn instance_access(
    host: &Host,
    agent: &mut Agent,
    instance: &Instance,
    reader: &str,
) -> Result {
    use atoll_types::instances::{FileContent, FileListing, LogPage};

    let mut target = host.group.clone();
    target["instance_id"] = json!(instance.assignment.id);
    let logs = |after: Option<Value>| {
        let mut input = target.clone();
        input["filter"] = json!({ "after": after });
        input
    };
    let tail: LogPage = relayed(agent, host.owner.read("instance.logs", &logs(None)))
        .await??
        .output;
    assert_eq!(tail.generation, instance.assignment.generation);
    let mut command = target.clone();
    command["generation"] = json!(instance.assignment.generation);
    command["command"] = json!("/say hello from 203.0.113.9");
    let receipt = change(&host.owner, "instance.console.send", command.clone()).await?;
    assert_eq!(receipt["sequence"], 1);
    // The command reaches the process through the node and shows in its log.
    let mut cursor = serde_json::to_value(tail.next)?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let echoed = loop {
        agent.tick().await?;
        let page: LogPage = relayed(
            agent,
            host.owner
                .read("instance.logs", &logs(Some(cursor.clone()))),
        )
        .await??
        .output;
        cursor = serde_json::to_value(page.next)?;
        if let Some(line) = page.lines.iter().find(|l| l.text.contains("console:")) {
            assert!(page.redacted);
            break line.clone();
        }
        assert!(Instant::now() < deadline, "console command never echoed");
    };
    assert_eq!(echoed.text, "INFO console: say hello from [ip]");
    // Five commands per ten seconds and instance.
    for _ in 0..4 {
        change(&host.owner, "instance.console.send", command.clone()).await?;
    }
    let limited = host.owner.plan("instance.console.send", &command).await;
    assert!(matches!(limited, Err(e) if e.code == ErrorCode::RateLimited));
    // A reader without the dedicated grant cannot send commands.
    let network: NetworkId = serde_json::from_value(target["network_id"].clone())?;
    let reader = Client::new(&host.owner_origin)?
        .with_scope(Scope::Network(network))
        .bearer(reader);
    let denied = reader.plan("instance.console.send", &command).await;
    assert!(
        matches!(&denied, Err(e) if matches!(e.code, ErrorCode::Forbidden | ErrorCode::NotFound)),
        "{:?}",
        denied.err()
    );
    // The workspace is the instance data directory, read-only and confined.
    let data = host.dir(instance).with_file_name("data");
    fs::write(
        data.join("server.properties"),
        "motd=hi\nrcon.password=hunter2\n",
    )?;
    fs::write(dir_outside(&host.root), "outside")?;
    let private = ["rollout-checkpoint", ".tmp-rollout-v1-0123456789abcdef"];
    for name in private {
        fs::create_dir_all(data.join(name).join("players"))?;
        fs::write(data.join(name).join("players/items"), "old save")?;
    }
    let mut file = target.clone();
    file["path"] = json!("");
    let listing: FileListing = relayed(agent, reader.read("instance.files.list", &file))
        .await??
        .output;
    assert!(
        listing
            .entries
            .iter()
            .any(|e| e.name == "server.properties")
    );
    for name in private {
        assert!(listing.entries.iter().all(|e| e.name != name));
        file["path"] = json!(format!("{name}/players"));
        let listed = relayed(
            agent,
            reader.read::<FileListing>("instance.files.list", &file),
        )
        .await?;
        assert!(matches!(listed, Err(e) if e.code == ErrorCode::Forbidden));
        file["path"] = json!(format!("{name}/players/items"));
        let read = relayed(
            agent,
            reader.read::<FileContent>("instance.files.read", &file),
        )
        .await?;
        assert!(matches!(read, Err(e) if e.code == ErrorCode::Forbidden));
    }
    file["path"] = json!("server.properties");
    let content: FileContent = relayed(agent, reader.read("instance.files.read", &file))
        .await??
        .output;
    assert_eq!(
        content.text.as_deref(),
        Some("motd=hi\nrcon.password=[redacted]\n")
    );
    assert!(content.redacted && !content.binary);
    for escape in ["../0/launch.json", "/etc/passwd"] {
        file["path"] = json!(escape);
        assert!(matches!(
            reader.read::<FileContent>("instance.files.read", &file).await,
            Err(e) if e.code == ErrorCode::InvalidInput
        ));
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir_outside(&host.root), data.join("escape"))?;
        file["path"] = json!("escape");
        let linked = relayed(
            agent,
            reader.read::<FileContent>("instance.files.read", &file),
        )
        .await?;
        assert!(matches!(linked, Err(e) if e.code == ErrorCode::Forbidden));
    }
    // Exchanges that carried pages, reads or console lines are audited.
    // Idle ticks after them add no audit rows. A row carries its write time,
    // so let the exchange that delivered the last answer finish first.
    let audit =
        |from: Option<Timestamp>| json!({"operation":"node.access", "limit":100, "from":from});
    let carried: Value = host.owner.read("audit.query", &audit(None)).await?.output;
    assert!(
        carried["items"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    );
    sleep(Duration::from_millis(500)).await;
    let quiet = Timestamp::now();
    for _ in 0..5 {
        agent.access().await?;
    }
    let idle: Value = host
        .owner
        .read("audit.query", &audit(Some(quiet)))
        .await?
        .output;
    assert_eq!(idle["items"].as_array().map(Vec::len), Some(0), "{idle}");
    Ok(())
}

fn dir_outside(root: &Path) -> PathBuf {
    root.join("outside.txt")
}
