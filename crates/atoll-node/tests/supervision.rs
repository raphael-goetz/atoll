//! A harness-free integration binary doubles as the test-only monitor host and
//! server executable. No engine dependency or second Cargo invocation is needed.

mod fixture;

use std::{
    env, fs,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use atoll_api::{Api, Limits};
use atoll_auth::Authenticator;
use atoll_client::Client;
use atoll_control::{HealthSample, Instance, Phase};
use atoll_node::{Agent, Error};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::{ErrorCode, NetworkId, OperationId, Scope, Timestamp};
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
    acceptance().await?;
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
    group: Value,
    root: PathBuf,
}

impl Host {
    async fn instances(&self) -> Result<Vec<Instance>> {
        Ok(self.owner.read("instance.list", &self.group).await?.output)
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
                    eprintln!(
                        "phase {:?}, last reason {:?}, status present {}",
                        instance.phase,
                        instance.transitions.last().map(|t| &t.reason),
                        dir.join("status.json").exists()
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

async fn acceptance() -> Result {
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
    let router = Api::new(atoll_auth::registry()?, store.clone())
        .with_origin(origin.clone())
        .with_limits(Limits {
            requests_per_minute: 10_000,
            ..Limits::default()
        })
        .router()
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let count = count.clone();
                async move {
                    let artifact = request.uri().path() == "/v1/operations/node.artifact";
                    let response = next.run(request).await;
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
    let foreign = json!({"network_id":network, "node_id":node["id"], "instance_id":a.assignment.id,
        "generation":a.assignment.generation, "digest":BlobId::digest(b"unassigned")});
    assert!(
        matches!(client(token)?.read::<String>("node.artifact",&foreign).await, Err(e) if e.code == ErrorCode::Forbidden)
    );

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
    host.scale(0).await?;
    host.until(&mut agent, |items| {
        items.iter().all(|i| i.phase == Phase::Stopped)
    })
    .await?;
    agent.shutdown().await?;
    drop(agent);
    local_recovery(&host, &store, &origin, token, network).await?;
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

// Simulate the parent pipe closing while the desired assignment is still Run.
// The test executable doubles as the integrated runtime just as it does for
// the standalone test above, this time without a cached executable.
async fn local_recovery(
    previous: &Host,
    store: &Store,
    origin: &str,
    token: &str,
    network: NetworkId,
) -> Result {
    let root = tempfile::tempdir()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
    }
    fs::copy(
        previous.root.join("node.toml"),
        root.path().join("node.toml"),
    )?;
    fs::File::create_new(root.path().join("forwarding.secret"))?;
    let open = || Agent::open_local(origin, root.path(), token.into());
    let mut agent = open()?;
    let owner = &previous.owner;
    let template = change(
        owner,
        "template.create",
        json!({
            "network_id":network, "name":"integrated"
        }),
    )
    .await?;
    let runtime = store.blobs().put(atoll_node::LOCAL_RUNTIME)?;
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
                "distro":"lobby","capacity":{"players":10},
                "resources":{"steady":budget,"startup":budget}}
        }),
    )
    .await?;
    let group = change(
        owner,
        "group.create",
        json!({
            "network_id":network,"name":"integrated","environment":"dev","kind":"lobby",
            "template_id":template["id"],"revision":1,"policy":{"fixed":{"replicas":1}}
        }),
    )
    .await?;
    let host = Host {
        owner: owner.clone(),
        group: json!({"network_id":network,"group_id":group["id"]}),
        root: root.path().to_owned(),
    };
    let ready = |items: &[Instance]| items.len() == 1 && items[0].phase == Phase::Ready;
    let first = host.until(&mut agent, ready).await?;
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
    host.scale(0).await?;
    let stopped = host
        .until(&mut agent, |items| items[0].phase == Phase::Stopped)
        .await?;
    assert_eq!(stopped[0].assignment.restarts, 1);
    agent.shutdown().await?;
    Ok(())
}
