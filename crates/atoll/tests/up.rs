//! Exercise the packaged process tree, Java edge, Studio session and both MCP transports.

#![cfg(test)]
#![cfg(unix)]

mod support;

use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use atoll_client::Client;
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions};
use atoll_types::{
    CaseId, ErrorCode, GroupId, NetworkId, OperationId, Scope, Timestamp, moderation::Explanation,
    players::PlayerRef,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(60);
/// Stated limit from a restart after a crash to a ready network.
const RECOVERY: Duration = Duration::from_secs(60);

fn atoll() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_atoll"));
    command.env_clear().kill_on_drop(true);
    command
}

fn processes() -> System {
    let mut system = System::new().unwrap();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks().with_memory(),
    );
    system
}

// Include detached monitors and their children, even in separate process groups.
fn tree(system: &System, root: Pid) -> Vec<Pid> {
    let mut pids = vec![root];
    let mut index = 0;
    while index < pids.len() {
        let parent = pids[index];
        pids.extend(
            system
                .processes()
                .iter()
                .filter_map(|(&pid, process)| (process.parent() == Some(parent)).then_some(pid)),
        );
        index += 1;
    }
    pids
}

async fn confirm_exit(pids: &[Pid]) -> Result<()> {
    timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = processes();
            if pids.iter().all(|pid| snapshot.process(*pid).is_none()) {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .context("process survived clean shutdown")
}

struct Network(Child);

impl Drop for Network {
    fn drop(&mut self) {
        // A failed assertion must also give the agent time to reap its monitors.
        if let Some(pid) = self.0.id()
            && let Some(process) = processes().process(Pid::from_u32(pid))
            && process.kill_with(Signal::Interrupt) == Some(true)
        {
            for _ in 0..300 {
                if self.0.try_wait().ok().flatten().is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

#[derive(Deserialize)]
struct Ready {
    api: SocketAddr,
    public: SocketAddr,
    node_pid: u32,
    network_id: NetworkId,
    group_id: GroupId,
    routing_revision: u64,
    owner_exists: bool,
    online_mode: bool,
    limbo: bool,
    ready: bool,
    lobby: Vec<Value>,
    #[serde(default)]
    orphans: Vec<Value>,
}

// Keep the returned directory for the lifetime of the process.
fn up(data: &Path, offline: bool, json: bool) -> Result<(Command, Option<tempfile::TempDir>)> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).to_string();
    let mut command = atoll();
    command
        .args(["up", "--listen-api", &address])
        .args(["--listen-public", &address, "--data-dir"])
        .arg(data)
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    if json {
        command.arg("--json");
    }
    if offline {
        command.arg("--offline-dev");
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut fixture = None;
    if cfg!(feature = "embed-studio") {
        // Exercise the standalone executable with no checkout or assets
        // in the working directory.
        command.current_dir(data);
        println!("Studio bundle embedded");
    } else if root.join("target/studio/index.html").exists() {
        command.current_dir(&root);
        println!("Studio bundle from target/studio");
    } else {
        // The native test job can run before the browser build.
        let bundle = tempfile::tempdir()?;
        support::studio_fixture(bundle.path());
        command.arg("--studio-dir").arg(bundle.path());
        println!("Studio bundle from native test fixture");
        fixture = Some(bundle);
    }
    Ok((command, fixture))
}

impl Network {
    async fn start(data: &Path, offline: bool) -> Result<(Self, Ready)> {
        Self::start_with_args(data, offline, &[]).await
    }

    async fn start_with_args(data: &Path, offline: bool, args: &[&str]) -> Result<(Self, Ready)> {
        let (mut command, _fixture) = up(data, offline, true)?;
        command.args(args);
        let mut network = Self(command.spawn()?);
        let mut out = BufReader::new(network.0.stdout.as_mut().unwrap()).lines();
        let line = timeout(Duration::from_secs(110), out.next_line())
            .await
            .context("waiting for up readiness")??
            .context("atoll up exited before reporting readiness")?;
        let ready: Ready = serde_json::from_str(&line)?;
        assert!(ready.ready && ready.limbo);
        assert_eq!(ready.online_mode, !offline);
        assert!(ready.api.ip().is_loopback() && ready.public.ip().is_loopback());
        assert_ne!(ready.api.port(), 0);
        assert_ne!(ready.public.port(), 0);
        // A completed rollout leaves its retired lifetime listed as stopped.
        let live: Vec<_> = ready
            .lobby
            .iter()
            .filter(|row| row["phase"] != "stopped")
            .collect();
        assert_eq!(live.len(), 1, "{:?}", ready.lobby);
        assert_eq!(live[0]["phase"], "ready");
        assert_eq!(live[0]["players"], 0);
        Ok((network, ready))
    }

    fn pid(&self) -> Pid {
        Pid::from_u32(self.0.id().unwrap())
    }

    async fn restart_agent(&self, data: &Path) -> Result<Vec<Pid>> {
        let pid = status(data).await?.node_pid;
        let system = processes();
        let node = system
            .process(Pid::from_u32(pid))
            .context("node not running")?;
        ensure!(node.parent() == Some(self.pid()));
        // The detached monitor will be reparented on agent exit. Keep the
        // original PIDs so a leak cannot hide outside the replacement's tree.
        let originals = tree(&system, node.pid());
        ensure!(originals.len() >= 3, "missing native monitor or server");
        assert_eq!(node.kill_with(Signal::Term), Some(true));
        timeout(WAIT, async {
            loop {
                sleep(Duration::from_millis(250)).await;
                if let Ok(status) = status(data).await
                    && status.node_pid != pid
                    && processes()
                        .process(Pid::from_u32(status.node_pid))
                        .is_some_and(|p| p.parent() == Some(self.pid()))
                {
                    break;
                }
            }
        })
        .await
        .context("waiting for agent restart")?;
        Ok(originals)
    }

    async fn shutdown(mut self) -> Result<()> {
        let system = processes();
        let pid = self.pid();
        let owned = tree(&system, pid);
        let process = system.process(pid).context("up exited prematurely")?;
        assert_eq!(process.kill_with(Signal::Interrupt), Some(true));
        ensure!(
            timeout(WAIT, self.0.wait())
                .await
                .context("draining up")??
                .success()
        );
        confirm_exit(&owned).await
    }
}

async fn status(data: &Path) -> Result<Ready> {
    let response = atoll()
        .args(["status", "--json", "--data-dir"])
        .arg(data)
        .output()
        .await?;
    ensure!(response.status.success());
    Ok(serde_json::from_slice(&response.stdout)?)
}

async fn bootstrap(data: &Path, expect_success: bool) -> Result<String> {
    let password = OperationId::generate().to_string();
    let mut child = atoll()
        .args(["auth", "bootstrap", "--data-dir"])
        .arg(data)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(password.as_bytes())
        .await?;
    assert_eq!(
        timeout(WAIT, child.wait()).await??.success(),
        expect_success
    );
    Ok(password)
}

impl Ready {
    fn origin(&self) -> String {
        format!("http://{}", self.api)
    }

    async fn studio(&self, password: &str) -> Result<Client> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(WAIT)
            .build()?;
        let origin = self.origin();
        let page = http.get(&origin).send().await?.error_for_status()?;
        assert_eq!(page.headers()["content-type"], "text/html; charset=utf-8");
        assert!(page.text().await?.contains("studio-"));

        let login = |call: Value| {
            http.post(format!("{origin}/v1/operations/auth.login"))
                .header("origin", &origin)
                .json(&call)
                .send()
        };
        let input = json!({"handle":"owner","password":password});
        let plan = login(json!({"mode":"plan","input":input}))
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        let response =
            login(json!({"mode":"apply","input":input,"plan_id":plan["output"]["plan_id"]}))
                .await?
                .error_for_status()?;
        let session = response.headers()["set-cookie"]
            .to_str()?
            .split(';')
            .next()
            .unwrap()
            .strip_prefix("atoll_session=")
            .context("missing Studio session")?;
        Ok(Client::new(&origin)?.cookie(session))
    }

    async fn scale(&self, owner: &Client, replicas: u32) -> Result<()> {
        let input =
            json!({"network_id":self.network_id,"group_id":self.group_id,"replicas":replicas});
        let group = change(owner, "group.scale", input).await?;
        assert_eq!(group["policy"]["fixed"]["replicas"], replicas);
        Ok(())
    }

    // A runtime heartbeat can include a connection before it has loaded.
    // Wait for the child's authenticated proof, then inspect the committed seat.
    async fn occupied(&self, owner: &Client) -> Result<Value> {
        let input = json!({"network_id": self.network_id});
        timeout(WAIT, async {
            loop {
                let snapshot = owner
                    .read::<Value>("reservation.inspect", &input)
                    .await?
                    .output;
                if snapshot["occupied"] == 1 {
                    ensure!(snapshot["held"] == 0);
                    let rows = snapshot["reservations"]
                        .as_array()
                        .context("missing seat list")?;
                    ensure!(rows.len() == 1 && rows[0]["status"] == "occupied");
                    ensure!(rows[0]["role"] == "participant");
                    return Ok(rows[0].clone());
                }
                sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .context("waiting for confirmed Java arrival")?
    }

    // Same operation, input and session as Studio's network overview.
    async fn instance(&self, owner: &Client, phase: &str) -> Result<Value> {
        let input = json!({"network_id":self.network_id});
        timeout(WAIT, async {
            loop {
                let rows = owner
                    .read::<Vec<Value>>("instance.list", &input)
                    .await?
                    .output;
                assert_eq!(rows.len(), 1);
                let instance = &rows[0];
                assert_eq!(instance["group_id"], json!(self.group_id));
                if instance["phase"] == phase
                    && (phase == "stopped" || !instance["runtime"].is_null())
                {
                    return Ok(instance.clone());
                }
                sleep(Duration::from_millis(500)).await;
            }
        })
        .await
        .with_context(|| format!("waiting for lobby phase {phase}"))?
    }
}

async fn change(owner: &Client, name: &str, input: Value) -> Result<Value> {
    let plan = owner.plan(name, &input).await?;
    Ok(owner
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(name, &input, plan.plan_id, None)
        .await?
        .output)
}

#[tokio::test]
#[ignore = "CL-047 samples the process tree after five idle minutes"]
async fn idle_management_rss() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), false).await?;
    let owner = ready.studio(&password).await?;
    ready.scale(&owner, 0).await?;
    ready.instance(&owner, "stopped").await?;
    drop(owner);

    let mut hardware = System::new().unwrap();
    hardware.refresh_cpu_all();
    hardware.refresh_memory();
    println!(
        "{} {} / {} / {} logical CPUs / {} MiB RAM",
        std::env::consts::OS,
        std::env::consts::ARCH,
        hardware.cpus()[0].brand(),
        hardware.cpus().len(),
        hardware.total_memory() >> 20,
    );
    println!("No active worlds. Sampling up and all descendants at seconds 300 through 304.");
    sleep(Duration::from_secs(300)).await;
    for second in 300..=304 {
        if second > 300 {
            sleep(Duration::from_secs(1)).await;
        }
        let snapshot = processes();
        let pids = tree(&snapshot, network.pid());
        ensure!(
            pids.len() == 2 && pids.contains(&Pid::from_u32(ready.node_pid)),
            "expected only the host and local node after stopping the world"
        );
        let mut bytes = 0;
        for pid in &pids {
            let rss = snapshot
                .process(*pid)
                .context("management process missing")?
                .memory();
            ensure!(rss > 0, "RSS unavailable");
            bytes += rss;
        }
        println!(
            "{second}s / {} processes / {:.2} MiB RSS / 256 MiB target",
            pids.len(),
            bytes as f64 / 1048576.0
        );
    }
    let owner = ready.studio(&password).await?;
    ready.instance(&owner, "stopped").await?;
    network.shutdown().await
}

fn check_players(instance: &Value, players: u32) {
    assert_eq!(instance["intent"], "run");
    assert_eq!(
        instance["phase"],
        if players == 0 { "ready" } else { "allocated" }
    );
    let runtime = &instance["runtime"];
    assert_eq!(
        runtime["phase"],
        if players == 0 { "ready" } else { "serving" }
    );
    assert_eq!(runtime["connections"], players);
    assert_eq!(runtime["metrics"]["players"], players);
}

impl Ready {
    async fn agent(&self, owner: &Client) -> Result<String> {
        let issued = change(
            owner,
            "token.create",
            json!({
                "kind":"agent", "scope":Scope::Network(self.network_id),
                "label":"test", "capabilities":["network.read"],
                "expires_at":Timestamp::now().checked_add(Duration::from_secs(600)).unwrap()
            }),
        )
        .await?;
        Ok(issued["token"]
            .as_str()
            .context("missing delegation")?
            .to_owned())
    }

    async fn check_mcp(
        &self,
        data: &Path,
        agent: &str,
        instance: &Value,
        players: u32,
    ) -> Result<()> {
        const VERSION: &str = "2025-11-25";
        let origin = self.origin();
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(WAIT)
            .build()?;
        let profile = data.join("client.toml");
        fs::write(
            &profile,
            format!(
                r#"
            audience = "agent"
            token_env = "ATOLL_TEST_AGENT"
            scope = {{ network = "{}" }}
            server = "{origin}"
        "#,
                self.network_id
            ),
        )?;
        let mut mcp = atoll()
            .args(["mcp", "--stdio", "--profile"])
            .arg(profile)
            .env("ATOLL_TEST_AGENT", agent)
            .env("RUST_LOG", "debug")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut input = mcp.stdin.take().unwrap();
        let mut output = BufReader::new(mcp.stdout.take().unwrap()).lines();

        // Send identical frames directly to Streamable HTTP and to the packaged
        // stdio client. The latter must not try to open the live installation.
        for frame in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":VERSION, "capabilities":{}, "clientInfo":{"name":"fixture","version":"1"}
            }}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                "name":"instance_list","arguments":{"network_id":self.network_id}
            }}),
        ] {
            let response = http
                .post(format!("{origin}/v1/mcp"))
                .header("accept", "application/json, text/event-stream")
                .header(
                    "x-atoll-scope",
                    json!(Scope::Network(self.network_id)).to_string(),
                )
                .header("mcp-protocol-version", VERSION)
                .bearer_auth(agent)
                .json(&frame)
                .send()
                .await?
                .error_for_status()?;
            input.write_all(format!("{frame}\n").as_bytes()).await?;
            if frame.get("id").is_none() {
                assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
                continue;
            }
            let line = output
                .next_line()
                .await?
                .context("MCP exited before replying")?;
            ensure!(!line.contains(agent));
            for reply in [
                response.json::<Value>().await?,
                serde_json::from_str(&line)?,
            ] {
                assert_eq!(reply["jsonrpc"], "2.0");
                assert_eq!(reply["id"], frame["id"]);
                ensure!(reply.get("error").is_none());
                let result = &reply["result"];
                if frame["id"] == 1 {
                    assert!(result["capabilities"]["tools"].is_object());
                } else {
                    ensure!(result["isError"] != true);
                    let rows = result["structuredContent"]["items"].as_array().unwrap();
                    assert_eq!(rows.len(), 1);
                    for key in ["id", "group_id", "generation"] {
                        assert_eq!(rows[0][key], instance[key]);
                    }
                    check_players(&rows[0], players);
                }
            }
        }
        drop(input);
        ensure!(mcp.wait().await?.success());
        ensure!(output.next_line().await?.is_none());
        Ok(())
    }
}

async fn lobby_echo(bot: &mut Bot, message: &str) -> Result<()> {
    // The proxy's waiting room cannot echo a normal world chat packet.
    bot.chat(message).await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::Chat { text, .. } if text.contains(message)),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn bundled_proxy_enforces_an_owner_ban_on_reconnect() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    // Sharing the loopback listener must not grant access to the feed.
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()?
        .post(format!("{}/sanctions", ready.origin()))
        .header("x-atoll-network", ready.network_id.to_string())
        .bearer_auth(OperationId::generate())
        .json(&"snapshot")
        .send()
        .await?;
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    let mut bot = Bot::connect(ready.public, BotOptions::named("Visitor")).await?;
    ready.occupied(&staff).await?;
    // Publishing a new rule set must reach the running proxy without
    // replacing its sanction feed or interrupting established players.
    assert_eq!(ready.routing_revision, 0);
    change(
        &staff,
        "routing.policy.publish",
        json!({
            "network_id": ready.network_id,
            "expected_revision": 0,
            "policy": {"rules": [{"name": "pause-joins", "selection": "deny"}]}
        }),
    )
    .await?;
    timeout(WAIT, async {
        while status(data.path()).await?.routing_revision != 1 {
            sleep(Duration::from_millis(100)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("waiting for routing policy at bundled proxy")??;
    lobby_echo(&mut bot, "before ban").await?;
    let history = staff
        .read::<Vec<atoll_types::chat::DeliveryRecord>>("chat.delivery.list", &json!({"limit": 1}))
        .await?
        .output;
    let last = history.first().context("missing listener chat record")?;
    assert_eq!(last.channel, "public");
    assert_eq!(last.delivered, 1);
    let evidence = staff
        .read::<atoll_types::chat::Evidence>("chat.evidence.public", &json!({"id": last.id}))
        .await?
        .output;
    assert_eq!(evidence.dispatch.displayed[0].display.text, "before ban");
    let subject = staff
        .read::<PlayerRef>("player.lookup", &json!({"name":"Visitor"}))
        .await?
        .output;
    let message = "Access suspended";
    change(
        &staff,
        "sanction.issue",
        json!({
            "subject": subject, "expected_revision": 0, "case_id": CaseId::generate(),
            "kind": "ban", "scope": "network", "starts_at": Timestamp::now(),
            "reason": "Launcher test", "explanation": Explanation::plain(message)
        }),
    )
    .await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::Disconnect { reason } if reason == message),
        WAIT,
    )
    .await?;
    assert!(matches!(
        Bot::connect(ready.public, BotOptions::named("Visitor")).await,
        Err(BotError::Disconnected(reason)) if reason == message
    ));
    network.shutdown().await
}

#[tokio::test]
async fn one_installation_serves_the_bot_studio_and_both_mcp_transports() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path();
    let (first, original) = Network::start(data, true).await?;
    assert!(!original.owner_exists);
    assert!(tree(&processes(), first.pid()).len() >= 4);
    // Neither a competing offline writer nor an anonymous HTTP caller may
    // access the installation, even before its first owner has been created.
    bootstrap(data, false).await?;
    let anonymous = Client::new(&original.origin())?
        .read::<Vec<Value>>("network.list", &json!({}))
        .await;
    assert!(matches!(anonymous, Err(error) if error.code == ErrorCode::Unauthorized));
    first.shutdown().await?;
    assert!(status(data).await.is_err(), "stale status after shutdown");

    let password = bootstrap(data, true).await?;
    let (network, ready) = Network::start(data, true).await?;
    assert!(ready.owner_exists);
    assert_eq!(ready.network_id, original.network_id);
    assert_eq!(ready.group_id, original.group_id);
    let current = status(data).await?;
    assert_eq!(current.api, ready.api);
    assert_eq!(current.public, ready.public);

    let owner = ready.studio(&password).await?;
    let networks = owner
        .read::<Vec<Value>>("network.list", &json!({}))
        .await?
        .output;
    assert_eq!(networks.len(), 1);
    assert_eq!(networks[0]["id"], json!(ready.network_id));
    let input = json!({"network_id":ready.network_id});
    let groups = owner.read::<Vec<Value>>("group.list", &input).await?.output;
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["id"], json!(ready.group_id));
    assert_eq!(groups[0]["kind"], "lobby");
    let agent = ready.agent(&owner).await?;

    let mut bot = Bot::connect(ready.public, BotOptions::default()).await?;
    lobby_echo(&mut bot, "first visit").await?;
    let lobby = ready.instance(&owner, "allocated").await?;
    check_players(&lobby, 1);
    let first_seat = ready.occupied(&owner).await?;
    assert_eq!(first_seat["target"]["replica"], lobby["id"]);
    assert_eq!(first_seat["target"]["generation"], lobby["generation"]);
    let node = json!({"network_id":ready.network_id, "node_id":lobby["node_id"]});
    let samples = owner.read::<Vec<Value>>("node.health", &node).await?.output;
    let health = &samples.last().context("no heartbeat")?["heartbeat"]["instances"][0];
    assert_eq!(health["instance_id"], lobby["id"]);
    assert_eq!(health["generation"], lobby["generation"]);
    assert_eq!(health["runtime"]["phase"], "serving");
    assert_eq!(health["runtime"]["metrics"]["players"], 1);
    timeout(WAIT, ready.check_mcp(data, &agent, &lobby, 1)).await??;

    let originals = network.restart_agent(data).await?;
    lobby_echo(&mut bot, "still connected").await?;

    // Withdraw the only lobby through control and wait for its confirmed exit
    // before allowing another generation. Keep the same Java connection.
    ready.scale(&owner, 0).await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby")),
        WAIT,
    ).await?;
    let stopped = ready.instance(&owner, "stopped").await?;
    assert_eq!(stopped["generation"], lobby["generation"]);
    let transitions = stopped["transitions"].as_array().unwrap();
    assert_eq!(transitions.last().unwrap()["reason"], "graceful_stop");
    confirm_exit(&originals).await?;
    ready.scale(&owner, 1).await?;
    bot.wait_for(|event| matches!(event, BotEvent::Reconfigured { .. }), WAIT)
        .await?;
    lobby_echo(&mut bot, "second visit").await?;
    let replacement = ready.instance(&owner, "allocated").await?;
    check_players(&replacement, 1);
    let next_seat = ready.occupied(&owner).await?;
    assert_ne!(first_seat["reservation"], next_seat["reservation"]);
    assert_eq!(next_seat["target"]["replica"], replacement["id"]);
    assert_eq!(next_seat["target"]["generation"], replacement["generation"]);
    assert_eq!(replacement["id"], lobby["id"]);
    assert!(replacement["generation"].as_u64().unwrap() > lobby["generation"].as_u64().unwrap());

    bot.disconnect().await?;
    let cleared = ready.instance(&owner, "ready").await?;
    check_players(&cleared, 0);
    timeout(WAIT, ready.check_mcp(data, &agent, &cleared, 0)).await??;
    network.shutdown().await
}

fn signal(pid: Pid, signal: Signal) -> Result<()> {
    let system = processes();
    let process = system.process(pid).context("process missing")?;
    ensure!(
        process.kill_with(signal) == Some(true),
        "signal not delivered"
    );
    Ok(())
}

// The lobby's generation directory and the processes its monitor recorded.
fn lobby(data: &Path, ready: &Ready) -> Result<(PathBuf, u64, Pid, Pid)> {
    let lobby = &ready.lobby[0];
    let generation = lobby["generation"].as_u64().context("missing generation")?;
    let dir = data
        .join("node/dev/instances")
        .join(lobby["id"].as_str().context("missing instance")?)
        .join(generation.to_string());
    let record: Value = serde_json::from_slice(&fs::read(dir.join("status.json"))?)?;
    let pid = |name: &str| -> Result<Pid> {
        Ok(Pid::from_u32(u32::try_from(
            record[name].as_u64().context("missing PID")?,
        )?))
    };
    Ok((dir.clone(), generation, pid("monitor_pid")?, pid("pid")?))
}

fn exit_receipt(dir: &Path) -> Result<Value> {
    let record: Value = serde_json::from_slice(&fs::read(dir.join("status.json"))?)?;
    Ok(record["exit"].clone())
}

#[tokio::test]
async fn a_killed_process_tree_restarts_with_a_new_generation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path();
    let (mut network, ready) = Network::start(data, true).await?;
    let (old, generation, monitor, server) = lobby(data, &ready)?;
    let agent = Pid::from_u32(ready.node_pid);
    let host = network.pid();
    let before = processes();
    let owned = tree(&before, host);
    for (pid, parent) in [(agent, host), (monitor, agent), (server, monitor)] {
        ensure!(
            before.process(pid).and_then(|p| p.parent()) == Some(parent),
            "unexpected parent for {pid}"
        );
    }
    let send = |pid, signal| -> Result<()> {
        let birth = before
            .process(pid)
            .context("missing original process")?
            .start_time();
        let now = processes();
        let target = now
            .process(pid)
            .with_context(|| format!("missing process {pid}"))?;
        ensure!(target.start_time() == birth, "process {pid} was replaced");
        ensure!(
            target.kill_with(signal) == Some(true),
            "could not signal {pid}"
        );
        Ok(())
    };
    // Freeze supervision before killing the agent. Otherwise the host can
    // adopt the old monitor, record the lost server and exit before SIGKILL.
    send(host, Signal::Stop)?;
    let killed = send(agent, Signal::Kill);
    network.0.start_kill()?;
    let status = network.0.wait().await?;
    ensure!(std::os::unix::process::ExitStatusExt::signal(&status) == Some(9));
    killed?;
    confirm_exit(&[host, agent]).await?;
    // Stop only after the process group is orphaned. The server must not
    // exit on monitor loss before we kill it, or leave an exit receipt.
    let _guard = Survivor(
        server,
        before
            .process(server)
            .context("server missing")?
            .start_time(),
    );
    send(server, Signal::Stop)?;
    send(monitor, Signal::Kill)?;
    confirm_exit(&[monitor]).await?;
    send(server, Signal::Kill)?;
    confirm_exit(&owned).await?;
    ensure!(exit_receipt(&old)?.is_null(), "an exit was recorded");

    let restarted = Instant::now();
    let (network, ready) = Network::start(data, true).await?;
    let elapsed = restarted.elapsed();
    println!("Restart to ready after SIGKILL of the tree: {elapsed:?}");
    ensure!(elapsed < RECOVERY, "no ready network within {RECOVERY:?}");
    let next = ready.lobby[0]["generation"]
        .as_u64()
        .context("generation")?;
    ensure!(next > generation, "lobby generation did not advance");
    assert_eq!(exit_receipt(&old)?, atoll_node::MONITOR_LOST);
    assert!(ready.orphans.is_empty());
    network.shutdown().await
}

// Ends a suspended server left behind by a failed assertion.
struct Survivor(Pid, u64);

impl Drop for Survivor {
    fn drop(&mut self) {
        if let Some(process) = processes().process(self.0)
            && process.start_time() == self.1
        {
            process.kill_with(Signal::Kill);
        }
    }
}

#[tokio::test]
async fn a_surviving_server_blocks_its_replacement_and_is_named() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path();
    let (mut network, ready) = Network::start(data, true).await?;
    let (old, generation, monitor, server) = lobby(data, &ready)?;
    let agent = Pid::from_u32(ready.node_pid);
    let birth = processes()
        .process(server)
        .context("server missing")?
        .start_time();
    let _survivor = Survivor(server, birth);
    // Kill the agent before suspending the server. Its exit orphans the
    // monitor's process group. Had the server already been stopped, the
    // kernel would hang it up. The monitor dies last, so nothing records an
    // exit and the server cannot notice the lost link.
    let host = network.pid();
    for pid in [agent, host] {
        signal(pid, Signal::Kill)?;
    }
    network.0.wait().await?;
    confirm_exit(&[agent, host]).await?;
    signal(server, Signal::Stop)?;
    signal(monitor, Signal::Kill)?;
    confirm_exit(&[monitor]).await?;
    let suspended = |system: &System| {
        system
            .process(server)
            .is_some_and(|p| p.start_time() == birth && p.status() == sysinfo::ProcessStatus::Stop)
    };
    ensure!(
        suspended(&processes()),
        "server did not survive its monitor"
    );

    let (mut command, _fixture) = up(data, true, false)?;
    let mut child = command.stderr(Stdio::piped()).spawn()?;
    let mut out = BufReader::new(child.stdout.take().context("stdout")?).lines();
    let mut err = BufReader::new(child.stderr.take().context("stderr")?).lines();
    let restarted = Network(child);
    let advice = format!("kill -9 {server}");
    let mut notice = String::new();
    timeout(WAIT, async {
        while !notice.contains(&advice) {
            let line = err.next_line().await?.context("up exited while blocked")?;
            notice.push_str(&line);
            notice.push('\n');
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("waiting for the blocking process to be named")??;
    // Keep draining stderr so logging can never block the process.
    tokio::spawn(async move { while let Ok(Some(_)) = err.next_line().await {} });
    let instance = ready.lobby[0]["id"].as_str().context("instance")?;
    for expected in [
        format!("Process {server}"),
        format!("instance {instance}, generation {generation}"),
        format!("group {}", ready.group_id),
        format!("kill -CONT {server}"),
    ] {
        ensure!(
            notice.contains(&expected),
            "missing {expected:?} in {notice}"
        );
    }
    // Give the node several polls to (wrongly) adopt or replace the server.
    sleep(Duration::from_secs(5)).await;
    let blocked = status(data).await?;
    ensure!(!blocked.ready && blocked.lobby[0]["generation"] == generation);
    ensure!(blocked.orphans.len() == 1 && blocked.orphans[0]["pid"] == server.as_u32());
    let next = old.with_file_name((generation + 1).to_string());
    ensure!(!next.exists(), "a replacement started");
    ensure!(exit_receipt(&old)?.is_null());
    ensure!(suspended(&processes()), "server no longer suspended");

    signal(server, Signal::Kill)?;
    let resolved = Instant::now();
    timeout(RECOVERY, async {
        loop {
            let line = out.next_line().await?.context("up exited")?;
            if line.starts_with("Atoll is ready") {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .context("waiting for readiness after the server exited")??;
    println!(
        "Ready {:?} after the blocking server exited",
        resolved.elapsed()
    );
    tokio::spawn(async move { while let Ok(Some(_)) = out.next_line().await {} });
    let current = status(data).await?;
    ensure!(current.ready && current.orphans.is_empty());
    ensure!(current.lobby[0]["generation"].as_u64() > Some(generation));
    assert_eq!(exit_receipt(&old)?, atoll_node::MONITOR_LOST);
    restarted.shutdown().await
}

#[tokio::test]
async fn the_controller_expires_a_lobby_override_and_returns_to_policy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let (network, ready) = Network::start(dir.path(), true).await?;
    let owner = ready.studio(&password).await?;
    let group = json!({"network_id":ready.network_id,"group_id":ready.group_id});
    let view = owner
        .read::<Value>("group.scaling.plan", &group)
        .await?
        .output;
    assert_eq!(view["plan"]["target"], 1);
    assert_eq!(view["policy"]["fixed"]["replicas"], 1);
    let mut automatic = group.clone();
    automatic["policy"] = json!({"ready_buffer":{"ready":1,"max":1}});
    automatic["counter"] = json!({"unit":"players","idle_seconds":1});
    change(&owner, "group.scaling.set", automatic).await?;
    let mut input = group.clone();
    input["replicas"] = json!(0);
    input["expires_at"] = json!(atoll_types::Timestamp::now().checked_add(Duration::from_secs(20)));
    change(&owner, "group.scale", input).await?;
    let old = ready.instance(&owner, "stopped").await?;
    let new = ready.instance(&owner, "ready").await?;
    assert_eq!(old["id"], new["id"]);
    assert_ne!(old["generation"], new["generation"]);
    let view = owner
        .read::<Value>("group.scaling.plan", &group)
        .await?
        .output;
    assert_eq!(view["plan"]["target"], 1);
    assert!(view["manual"].is_null());
    assert_eq!(view["events"]["drains"], 1);
    network.shutdown().await
}

// CL-045: a console line sent through control reaches the bundled lobby's
// command dispatcher over the runtime link, and the server's answer appears
// in the instance log that Studio follows.
#[tokio::test]
async fn a_console_command_runs_on_the_lobby_and_its_output_is_followed() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let owner = ready.studio(&password).await?;
    let lobby = ready.instance(&owner, "ready").await?;
    let target = json!({
        "network_id":ready.network_id, "group_id":ready.group_id, "instance_id":lobby["id"]
    });
    let logs = |after: &Value| {
        let mut input = target.clone();
        input["filter"] = json!({ "after": after });
        input
    };
    let tail = owner
        .read::<Value>("instance.logs", &logs(&Value::Null))
        .await?
        .output;
    assert_eq!(tail["generation"], lobby["generation"]);
    let mut cursor = tail["next"].clone();
    let mut command = target.clone();
    command["generation"] = lobby["generation"].clone();
    command["command"] = json!("/list");
    let receipt = change(&owner, "instance.console.send", command).await?;
    assert_eq!(receipt["sequence"], 1);
    let answer = timeout(WAIT, async {
        loop {
            let page = owner
                .read::<Value>("instance.logs", &logs(&cursor))
                .await?
                .output;
            cursor = page["next"].clone();
            let lines = page["lines"].as_array().cloned().unwrap_or_default();
            if let Some(text) = lines
                .iter()
                .filter_map(|line| line["text"].as_str())
                .find(|text| text.contains("players online"))
            {
                return anyhow::Ok(text.to_owned());
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .context("waiting for the console answer in the followed log")??;
    assert!(answer.contains("There are 0 of a max of"), "{answer}");
    network.shutdown().await
}

async fn publish_lobby_pack(staff: &Client) -> Result<Value> {
    change(staff, "kraken.schema.install_packs", json!({})).await?;
    let created = change(
        staff,
        "kraken.draft.create",
        json!({"environment":"dev", "name":"Welcome"}),
    )
    .await?;
    let draft = &created["draft_id"];
    change(
        staff,
        "kraken.draft.add",
        json!({
            "draft_id":draft,"expected":0,"key":"hub:panel","schema":"atoll.font","version":1,
            "payload":{"glyphs":{"spacer":{"kind":"space","advance":4}}}
        }),
    )
    .await?;
    let request = change(
        staff,
        "kraken.review.request",
        json!({"draft_id":draft,"expected":1}),
    )
    .await?;
    let candidate = json!({"draft_id":draft,"candidate":request["candidate"]});
    change(staff, "kraken.review.approve", candidate.clone()).await?;
    let published = change(staff, "kraken.release.publish", candidate).await?;
    let selection = json!({"release":published["release_id"]});
    let staged = change(staff, "pack.build", selection.clone()).await?;
    ensure!(staged["release"] == published["release_id"]);
    ensure!(staged == change(staff, "pack.publish", selection.clone()).await?);
    Ok(selection)
}

#[tokio::test]
async fn bundled_lobby_offers_only_a_published_pack_and_reports_real_replies() -> Result<()> {
    use atoll_wire::packs::Status;
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let origin = "https://assets.example.org/store";
    let (network, ready) =
        Network::start_with_args(data.path(), true, &["--pack-base-url", origin]).await?;
    let scope = Scope::Network(ready.network_id);
    let staff = ready.studio(&password).await?.with_scope(scope.clone());
    let selection = publish_lobby_pack(&staff).await?;
    let delivery = staff
        .read::<Value>("pack.delivery", &selection)
        .await?
        .output;
    ensure!(
        delivery["packs"][0]["url"]
            .as_str()
            .is_some_and(|url| url.starts_with(&format!("{origin}/packs/")))
    );
    // Publishing alone must leave the bundled lobby vanilla.
    let mut vanilla = Bot::connect(ready.public, BotOptions::named("Vanilla"))
        .await
        .context("joining the lobby without a pack")?;
    lobby_echo(&mut vanilla, "unmodified lobby")
        .await
        .context("waiting for chat without a pack")?;
    vanilla.disconnect().await?;
    let reports = staff
        .read::<Value>("pack.sessions", &selection)
        .await?
        .output;
    ensure!(reports == json!({"attached":true,"rows":[]}));
    network.shutdown().await?;

    let (mut absent, _fixture) = up(data.path(), true, true)?;
    absent
        .arg("--lobby-pack")
        .arg(atoll_types::ReleaseId::generate().to_string());
    ensure!(!timeout(WAIT, absent.output()).await??.status.success());

    let release = selection["release"]
        .as_str()
        .context("missing Kraken release")?;
    let (network, ready) =
        Network::start_with_args(data.path(), true, &["--lobby-pack", release]).await?;
    let staff = ready.studio(&password).await?.with_scope(scope);
    let delivery = staff
        .read::<Value>("pack.delivery", &selection)
        .await?
        .output;
    ensure!(delivery["release"] == release);
    let layer = &delivery["packs"][0];
    let mut loaded = BotOptions::named("Loaded");
    loaded.pack_responses = vec![vec![Status::Accepted, Status::Downloaded, Status::Loaded]];
    let mut bot = Bot::connect(ready.public, loaded)
        .await
        .context("joining the lobby with a published pack")?;
    let BotEvent::PackPush { pack, in_play } = bot
        .wait_for(|event| matches!(event, BotEvent::PackPush { .. }), WAIT)
        .await
        .context("waiting for the published pack")?
    else {
        anyhow::bail!("missing configuration push");
    };
    ensure!(!in_play && pack.required);
    ensure!(layer["url"] == pack.url && layer["sha1"] == pack.sha1);
    ensure!(pack.url.starts_with(&format!("{}/packs/", ready.origin())));
    let zip = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()?
        .get(&pack.url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    ensure!(zip.starts_with(b"PK") && layer["digest"] == blake3::hash(&zip).to_string());
    lobby_echo(&mut bot, "applied pack")
        .await
        .context("waiting for chat after pack application")?;
    bot.disconnect().await?;
    let mut declined = BotOptions::named("Declined");
    declined.pack_responses = vec![vec![Status::Declined]];
    ensure!(matches!(
        Bot::connect(ready.public, declined).await,
        Err(BotError::Disconnected(_))
    ));
    let reports = staff
        .read::<Value>("pack.sessions", &selection)
        .await?
        .output;
    ensure!(reports["attached"] == true);
    let rows = reports["rows"]
        .as_array()
        .context("missing client reports")?;
    ensure!(rows.len() == 2 && rows[0]["session"] != rows[1]["session"]);
    ensure!(rows[0]["outcome"] == "Declined" && rows[1]["outcome"] == "Loaded");
    ensure!(rows[1]["push"] == pack.uuid.to_string());
    network.shutdown().await
}

// Content releases reach deployed servers: publish, follow, deliver, roll back.

/// Approve and publish a submitted draft, then stage and publish its Java
/// build, exactly as a person does in Studio. Returns the release ID.
async fn release_submission(staff: &Client, submitted: &Value) -> Result<String> {
    let candidate = json!({"draft_id": submitted["draft_id"], "candidate": submitted["candidate"]});
    change(staff, "kraken.review.approve", candidate.clone()).await?;
    let published = change(staff, "kraken.release.publish", candidate).await?;
    let selection = json!({"release": published["release_id"]});
    if let Err(error) = change(staff, "pack.build", selection.clone()).await {
        let check = json!({"source": {"release": published["release_id"]}});
        let report = staff.read::<Value>("pack.check", &check).await;
        anyhow::bail!("{error}: {:?}", report.map(|r| r.output));
    }
    change(staff, "pack.publish", selection).await?;
    Ok(published["release_id"]
        .as_str()
        .context("missing Kraken release")?
        .to_owned())
}

/// Author one custom paper item in `dev` and publish it. No public
/// operation binds an asset to a release on this base (uploads are separate
/// work), so this step uses the Kraken API on the stopped installation,
/// like the item fixture in `crates/atoll-ops/tests/all/items.rs`.
fn publish_item(data: &Path, network: NetworkId) -> Result<(String, String)> {
    use atoll_kraken::{BuildOutput, DraftEdit, Kraken, builtin::ITEM};
    use atoll_store::Storage;
    let store = atoll_store::Store::open(data)?;
    let hash = store.blobs().put(br#"{"parent":"minecraft:item/paper"}"#)?;
    let cms = Kraken::new(store, network);
    let row = cms.create(
        "demo:coin".parse()?,
        ITEM,
        1,
        json!({
            "material": "minecraft:paper",
            "model": {"path": "demo:coin.json", "hash": hash},
            "display_name": [{"text": "Coin"}],
        }),
    )?;
    let author = atoll_types::AccountId::generate();
    let draft = cms.create_draft("dev", "Coin", author)?;
    let draft = cms.save_draft(draft.id, draft.edit_version, &[DraftEdit::Pin(row.reference())])?;
    let candidate = cms.submit_with(draft.id, draft.edit_version, |_| {
        Ok(BuildOutput {
            artifacts: [("demo:coin.json".to_owned(), hash)].into(),
            ..Default::default()
        })
    })?;
    let release = cms.publish(draft.id, candidate.digest, author)?.release;
    Ok((release.to_string(), row.id.to_string()))
}

impl Ready {
    /// Wait until the group's single serving instance reports this content
    /// release in its status, the event that proves the rollout finished.
    async fn serving_release(&self, staff: &Client, release: &str) -> Result<Value> {
        let input = json!({"network_id": self.network_id});
        let group = json!({"network_id": self.network_id, "group_id": self.group_id});
        timeout(Duration::from_secs(240), async {
            loop {
                let rows = staff
                    .read::<Vec<Value>>("instance.list", &input)
                    .await?
                    .output;
                let live: Vec<_> = rows
                    .iter()
                    .filter(|row| !matches!(row["phase"].as_str(), Some("stopped" | "failed")))
                    .collect();
                // Stay well below the API request limit while waiting.
                sleep(Duration::from_millis(1500)).await;
                let state = staff.read::<Value>("group.get", &group).await?.output;
                if let [row] = live.as_slice()
                    && matches!(row["phase"].as_str(), Some("ready" | "allocated"))
                    && row["runtime"]["release"] == release
                    && state["rollout"]["status"] == "completed"
                {
                    return Ok((*row).clone());
                }
                ensure!(
                    state["rollout"]["status"] != "rolled_back",
                    "content rollout rolled back: {}",
                    state["rollout"]
                );
                sleep(Duration::from_millis(500)).await;
            }
        })
        .await
        .with_context(|| format!("waiting for the lobby to serve release {release}"))?
    }
}

fn engine(ready: &Ready, row: &Value, release: &str) -> Value {
    json!({
        "network_id": ready.network_id, "group_id": ready.group_id,
        "instance_id": row["id"], "generation": row["generation"], "release": release,
    })
}

#[tokio::test]
async fn a_published_item_reaches_the_lobby_and_a_rollback_follows() -> Result<()> {
    use atoll_wire::items::ItemPacket;
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let scope = Scope::Network(ready.network_id);
    let staff = ready.studio(&password).await?.with_scope(scope.clone());
    // The bundled lobby follows the default environment and starts vanilla.
    let group = json!({"network_id": ready.network_id, "group_id": ready.group_id});
    let state = staff.read::<Value>("group.get", &group).await?.output;
    ensure!(state["content"]["follow"] == "dev", "{state}");
    let vanilla = ready.instance(&staff, "ready").await?;
    ensure!(vanilla["runtime"]["release"].is_null(), "{vanilla}");
    // The node applies the manifest's distro, and the status names it.
    ensure!(
        vanilla["runtime"]["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|c| c == "distro.lobby")),
        "{vanilla}"
    );

    // A release published through public operations only reaches the lobby.
    let selection = publish_lobby_pack(&staff).await?;
    let first = selection["release"]
        .as_str()
        .context("missing Kraken release")?
        .to_owned();
    ready.serving_release(&staff, &first).await?;
    network.shutdown().await?;

    let (items, coin) = publish_item(data.path(), ready.network_id)?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let staff = ready.studio(&password).await?.with_scope(scope);
    let selection = json!({"release": items});
    change(&staff, "pack.build", selection.clone()).await?;
    change(&staff, "pack.publish", selection).await?;
    let row = ready.serving_release(&staff, &items).await?;
    let installed = staff
        .read::<Vec<Value>>("item.engine.list", &engine(&ready, &row, &items))
        .await?
        .output;
    ensure!(installed.len() == 1, "{installed:?}");

    // The lobby may offer the release's pack. Load it like a player would.
    let mut collector = BotOptions::named("Collector");
    let load = vec![
        atoll_wire::packs::Status::Accepted,
        atoll_wire::packs::Status::Downloaded,
        atoll_wire::packs::Status::Loaded,
    ];
    collector.pack_responses = vec![load.clone(), load.clone(), load];
    let mut bot = Bot::connect(ready.public, collector)
        .await
        .context("joining the lobby")?;
    // Connecting ends in the proxy's waiting room. The new play login is the
    // arrival in the lobby, which must happen before the delivery.
    bot.wait_for(|event| matches!(event, BotEvent::Reconfigured { .. }), WAIT)
        .await
        .context("waiting for arrival in the lobby")?;
    let mut give = engine(&ready, &row, &items);
    give["player"] = json!(bot.uuid());
    give["id"] = json!(coin);
    give["count"] = json!(3);
    let queued = change(&staff, "item.deliver", give).await?;
    let custom = |stack: &atoll_wire::items::SlotStack| {
        stack.material == "minecraft:paper"
            && stack.count == 3
            && stack
                .component("minecraft:custom_data")
                .is_some_and(|data| data.contains(coin.as_str()))
    };
    let mut seen = Vec::new();
    let delivered = bot
        .wait_for(
            |event| match event {
                BotEvent::Item(ItemPacket::Slot {
                    window: 0,
                    stack: Some(stack),
                    ..
                }) => {
                    seen.push(format!("{stack:?}"));
                    custom(stack)
                }
                BotEvent::PackPush { in_play, pack } => {
                    seen.push(format!("pack push in_play={in_play} {}", pack.url));
                    false
                }
                BotEvent::Reconfigured { entity_id } => {
                    seen.push(format!("reconfigured {entity_id}"));
                    false
                }
                BotEvent::Item(ItemPacket::Content { window: 0, slots }) => {
                    seen.extend(slots.iter().flatten().map(|s| format!("{s:?}")));
                    slots.iter().flatten().any(custom)
                }
                _ => false,
            },
            WAIT,
        )
        .await;
    if delivered.is_err() {
        let mut lookup = engine(&ready, &row, &items);
        lookup.as_object_mut().context("lookup")?.remove("release");
        lookup["request"] = queued["request"].clone();
        let status = staff.read::<Value>("item.delivery.get", &lookup).await;
        anyhow::bail!(
            "no custom stack: {:?}, seen {seen:?}, bot {}",
            status.map(|s| s.output),
            bot.uuid()
        );
    }
    bot.disconnect().await?;

    // Rolling back in Kraken restores the first release's content as a new
    // release of `dev`. The lobby follows it and no longer has the item.
    let restore = change(
        &staff,
        "kraken.release.restore",
        json!({"release_id": first}),
    )
    .await?;
    let restored = release_submission(&staff, &restore).await?;
    let row = ready.serving_release(&staff, &restored).await?;
    ensure!(
        !row["runtime"]["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|c| c == "items")),
        "{row}"
    );
    network.shutdown().await
}
