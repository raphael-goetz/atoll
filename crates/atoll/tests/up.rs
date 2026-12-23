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
        assert_eq!(ready.lobby.len(), 1);
        assert_eq!(ready.lobby[0]["phase"], "ready");
        assert_eq!(ready.lobby[0]["players"], 0);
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
    let opened = change(
        &staff,
        "moderation.case.open",
        json!({"subject": subject, "reason": "Launcher test"}),
    )
    .await?;
    change(
        &staff,
        "sanction.issue",
        json!({
            "subject": subject, "expected_revision": 0, "case_id": opened["case_id"],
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
    let mut answer = String::new();
    // A normal answer, an announcement and a refusal must all be visible.
    for (sequence, line, expected) in [
        (1, "/definitely-not-a-command", "nknown"),
        (2, "say audit-marker-42", "audit-marker-42"),
        (3, "/list", "players online"),
    ] {
        let mut command = target.clone();
        command["generation"] = lobby["generation"].clone();
        command["command"] = json!(line);
        let receipt = change(&owner, "instance.console.send", command).await?;
        assert_eq!(receipt["sequence"], sequence);
        answer = timeout(WAIT, async {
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
                    .find(|text| text.contains(expected))
                {
                    return anyhow::Ok(text.to_owned());
                }
                sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .with_context(|| format!("waiting for the answer to {line}"))??;
    }
    assert!(answer.contains("There are 0 of a max of"), "{answer}");
    network.shutdown().await
}

async fn located(staff: &Client, name: &str) -> Result<Value> {
    timeout(WAIT, async {
        loop {
            let page = staff
                .read::<Value>("player.directory", &json!({"limit":50,"query":name}))
                .await?
                .output;
            let row = page["players"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["name"] == name));
            if let Some(row) = row
                && row["session"]["destination"]["world"] != "atoll:holding"
            {
                return anyhow::Ok(row.clone());
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .with_context(|| format!("waiting for {name} in the directory"))?
}

/// Read events until one matches, and return everything seen up to it.
async fn until(bot: &mut Bot, wanted: impl Fn(&[BotEvent]) -> bool) -> Result<Vec<BotEvent>> {
    let mut seen = Vec::new();
    let done = timeout(WAIT, async {
        while !wanted(&seen) {
            seen.push(bot.events().recv().await?);
        }
        anyhow::Ok(())
    })
    .await;
    match done {
        Ok(result) => result?,
        Err(_) => anyhow::bail!("staff client timed out after {seen:?}"),
    }
    Ok(seen)
}

fn told(seen: &[BotEvent], text: &str) -> bool {
    seen.iter()
        .any(|event| matches!(event, BotEvent::SystemMessage(line) if line.contains(text)))
}

// MD-035, MD-036: the whole path on a deployed network. The proxy worker
// drives two supervised lobbies. No part of the handoff is simulated.
#[tokio::test]
async fn a_staff_member_links_a_character_and_spectates_across_deployed_servers() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let owner = ready.studio(&password).await?;
    ready.scale(&owner, 2).await?;
    let input = json!({"network_id":ready.network_id});
    timeout(WAIT, async {
        loop {
            let rows = owner
                .read::<Vec<Value>>("instance.list", &input)
                .await?
                .output;
            if rows.iter().filter(|row| row["phase"] == "ready").count() == 2 {
                return anyhow::Ok(());
            }
            sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .context("waiting for two lobbies")??;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));

    let mut warden = Bot::connect(ready.public, BotOptions::named("Warden")).await?;
    let home = located(&staff, "Warden").await?["server"].clone();
    // Placement spreads players over the lobbies. Find one on the other.
    let mut suspects = Vec::new();
    let mut found = None;
    for index in 0..4 {
        let name = format!("Suspect{index}");
        suspects.push(Bot::connect(ready.public, BotOptions::named(&name)).await?);
        let row = located(&staff, &name).await?;
        if row["server"] != home {
            found = Some(row);
            break;
        }
    }
    let target = found.context("every player joined the same lobby")?;
    let away = target["server"].clone();
    let request = |mode: &str| {
        json!({"mode":mode, "target":{
            "reference":target["reference"],
            "epoch":target["session"]["epoch"],
            "destination":target["session"]["destination"],
        }})
    };

    // Without a linked character the request is refused.
    let refused = staff.plan("observe.start", &request("spectate")).await;
    assert!(matches!(refused, Err(error) if error.code == ErrorCode::Conflict));
    let code = change(&staff, "observe.link", json!({})).await?;
    let command = code["command"].as_str().context("no link command")?;
    warden.command(command).await?;
    until(&mut warden, |seen| told(seen, "/link confirm only if")).await?;
    warden.command("link confirm").await?;
    until(&mut warden, |seen| told(seen, "now linked")).await?;
    let before = warden.position();

    for (mode, ending) in [("spectate", "Observation ended"), ("teleport", "left")] {
        let own = warden.entity_id();
        change(&staff, "observe.start", request(mode)).await?;
        let seen = until(&mut warden, |seen| {
            told(seen, "Observation started")
                && (mode == "teleport" || seen.iter().any(|e| matches!(e, BotEvent::Camera(_))))
        })
        .await?;
        let arrived = seen
            .iter()
            .position(|e| matches!(e, BotEvent::Reconfigured { .. }))
            .context("the staff character did not change servers")?;
        assert!(
            !seen[..arrived]
                .iter()
                .any(|e| matches!(e, BotEvent::GameMode(3))
                    || matches!(e, BotEvent::Camera(id) if *id != own)
                    || matches!(e, BotEvent::SystemMessage(text) if text.contains("started"))),
            "changed before the destination answered: {seen:?}"
        );
        assert_eq!(located(&staff, "Warden").await?["server"], away);
        let view = staff.read::<Value>("observe.get", &json!({})).await?.output;
        assert_eq!(view["stage"], "active");
        if mode == "spectate" {
            change(&staff, "observe.stop", json!({})).await?;
        } else {
            // The target leaves the network, which ends the observation.
            suspects
                .pop()
                .context("target client missing")?
                .disconnect()
                .await?;
        }
        let seen = until(&mut warden, |seen| told(seen, "You are back")).await?;
        assert!(told(&seen, ending), "{seen:?}");
        assert_eq!(located(&staff, "Warden").await?["server"], home);
        let view = staff.read::<Value>("observe.get", &json!({})).await?.output;
        assert_eq!(view["stage"]["closed"]["restored"], true);
        let last = seen.iter().rev().find_map(|e| match e {
            BotEvent::GameMode(mode) => Some(*mode),
            _ => None,
        });
        assert_ne!(last, Some(3), "left in spectator mode: {seen:?}");
        // The restoring teleport can still be on its way to the client.
        timeout(WAIT, async {
            while (0..3).any(|axis| (warden.position()[axis] - before[axis]).abs() > 0.1) {
                warden.events().recv().await?;
            }
            anyhow::Ok(())
        })
        .await
        .with_context(|| format!("{:?} is not {before:?}", warden.position()))??;
    }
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

// Log in a staff account through the same REST call Studio uses.
async fn staff_login(ready: &Ready, handle: &str, password: &str) -> Result<Client> {
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()?;
    let origin = ready.origin();
    let login = |call: Value| {
        http.post(format!("{origin}/v1/operations/auth.login"))
            .header("origin", &origin)
            .json(&call)
            .send()
    };
    let input = json!({"handle": handle, "password": password});
    let plan = login(json!({"mode":"plan","input":input}))
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    let response = login(json!({"mode":"apply","input":input,"plan_id":plan["output"]["plan_id"]}))
        .await?
        .error_for_status()?;
    let session = response.headers()["set-cookie"]
        .to_str()?
        .split(';')
        .next()
        .and_then(|cookie| cookie.strip_prefix("atoll_session="))
        .context("missing staff session")?
        .to_owned();
    Ok(Client::new(&origin)?
        .cookie(session)
        .with_scope(Scope::Network(ready.network_id)))
}

async fn refused(client: &Client, name: &str, input: Value, code: ErrorCode, needle: &str) {
    let error = change(client, name, input)
        .await
        .expect_err("the change must be refused");
    let error = error
        .downcast::<atoll_types::ApiError>()
        .expect("an API error");
    assert_eq!(error.code, code, "{}", error.message);
    assert!(error.message.contains(needle), "{}", error.message);
}

fn timed_ban(subject: PlayerRef, case: &Value, revision: u64) -> Value {
    timed(subject, case, revision, json!("ban"))
}

fn timed(subject: PlayerRef, case: &Value, revision: u64, kind: Value) -> Value {
    let now = Timestamp::now();
    json!({
        "subject": subject, "expected_revision": revision, "case_id": case,
        "kind": kind, "scope": "network", "starts_at": now,
        "expires_at": now.checked_add(Duration::from_secs(3600)).unwrap(),
        "reason": "Griefing", "explanation": Explanation::plain("Suspended for an hour")
    })
}

#[tokio::test]
async fn two_moderators_run_a_case_and_the_owner_manages_the_staff_directory() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(Scope::Network(ready.network_id));

    // A role assignment is the only step that makes someone a moderator.
    let mut moderators = vec![];
    for handle in ["mod-first", "mod-second"] {
        let secret = OperationId::generate().to_string();
        let account = change(
            &owner,
            "account.create",
            json!({"handle": handle, "display_name": handle, "password": secret}),
        )
        .await?;
        let assigned = json!({"account_id": account,
            "scope": Scope::Network(ready.network_id), "role": "moderator"});
        change(&owner, "role.assign", assigned).await?;
        moderators.push((account, staff_login(&ready, handle, &secret).await?));
    }
    let (first_id, first) = &moderators[0];
    let (_, second) = &moderators[1];

    let mut bot = Bot::connect(ready.public, BotOptions::named("Griefer")).await?;
    ready.occupied(&staff).await?;
    let subject = first
        .read::<PlayerRef>("player.lookup", &json!({"name": "Griefer"}))
        .await?
        .output;

    // Invented cases and players are refused with the field named.
    let invented = json!(CaseId::generate());
    refused(
        first,
        "sanction.issue",
        timed_ban(subject, &invented, 0),
        ErrorCode::InvalidInput,
        "case_id",
    )
    .await;
    let opened = change(
        first,
        "moderation.case.open",
        json!({"subject": subject, "reason": "Griefing at spawn",
            "evidence": ["chat log 12:04"]}),
    )
    .await?;
    let case = opened["case_id"].clone();
    refused(
        first,
        "sanction.issue",
        timed_ban(PlayerRef::generate(), &case, 0),
        ErrorCode::InvalidInput,
        "subject",
    )
    .await;

    // One moderator issues, the same one is refused the reversal, the other revokes.
    let mute = json!({"mute": {"channels": ["public"]}});
    let issued = change(
        first,
        "sanction.issue",
        timed(subject, &case, 0, mute.clone()),
    )
    .await?;
    let revoke = json!({"subject": subject, "id": issued["id"], "expected_revision": 1,
        "reason": "Wrong player"});
    refused(
        first,
        "sanction.revoke",
        revoke.clone(),
        ErrorCode::Forbidden,
        "plan.approve",
    )
    .await;
    let revoked = change(second, "sanction.revoke", revoke).await?;
    assert_eq!(revoked["revision"], 2);

    // The owner narrows the first moderator to warnings through the directory.
    let directory = staff
        .read::<Value>("moderation.staff.list", &json!({}))
        .await?
        .output;
    assert_eq!(directory["entries"], json!([]));
    let limits = json!({"rank": 5, "max_duration_secs": 600, "scopes": ["network"],
        "address_ranges": false, "kinds": ["warn"]});
    refused(
        first,
        "moderation.staff.set",
        json!({"account_id": first_id, "limits": limits}),
        ErrorCode::Forbidden,
        "Operation not permitted",
    )
    .await;
    change(
        &staff,
        "moderation.staff.set",
        json!({"account_id": first_id, "limits": limits}),
    )
    .await?;
    refused(
        first,
        "sanction.issue",
        timed_ban(subject, &case, 2),
        ErrorCode::Forbidden,
        "may not issue a ban",
    )
    .await;
    change(
        &staff,
        "moderation.staff.remove",
        json!({"account_id": first_id}),
    )
    .await?;
    change(first, "sanction.issue", timed(subject, &case, 2, mute)).await?;

    // The muted player appeals in game; the other moderator decides it.
    timeout(WAIT, async {
        loop {
            bot.command("/appeal I was quoting someone").await?;
            let received = bot
                .wait_for(
                    |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Appeal received")),
                    Duration::from_secs(5),
                )
                .await;
            if received.is_ok() {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .context("waiting for the in-game appeal")??;
    let pending = second
        .read::<Value>(
            "moderation.appeal.list",
            &json!({"pending": true, "limit": 10}),
        )
        .await?
        .output;
    let appeal = pending[0]["id"].clone();
    let revision = second
        .read::<Value>("moderation.case.get", &json!({"id": case}))
        .await?
        .output["case"]["revision"]
        .as_u64()
        .context("missing case revision")?;
    let claim = json!({"id": case, "expected_revision": revision, "change": "claim"});
    refused(
        first,
        "moderation.case.claim",
        claim.clone(),
        ErrorCode::Forbidden,
        "",
    )
    .await;
    change(second, "moderation.case.claim", claim).await?;
    let decided = change(
        second,
        "moderation.appeal.decide",
        json!({"id": appeal, "expected_revision": revision + 1, "outcome": "lift",
            "reason": "Quoted another player", "response": "The mute is lifted"}),
    )
    .await?;
    assert!(decided.to_string().contains("lift"), "{decided}");

    // The owner holds the manager limits in a network it creates.
    let created = change(
        &owner,
        "network.create",
        json!({"name": "second", "budget": {"cpu_millis": 500, "memory_mib": 512},
            "headroom": {"cpu_millis": 100, "memory_mib": 64}}),
    )
    .await?;
    let elsewhere = owner
        .clone()
        .with_scope(Scope::Network(serde_json::from_value(
            created["id"].clone(),
        )?));
    let directory = elsewhere
        .read::<Value>("moderation.staff.list", &json!({}))
        .await?
        .output;
    assert_eq!(directory["manager"]["rank"], 1000);
    network.shutdown().await
}

/// Blake3 digests of every file below `root`, keyed by relative path.
fn digests(root: &Path) -> Result<std::collections::BTreeMap<String, String>> {
    fn walk(
        root: &Path,
        dir: &Path,
        out: &mut std::collections::BTreeMap<String, String>,
    ) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "private-exports" || name.starts_with(".partial-") {
                continue;
            }
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                walk(root, &path, out)?;
            } else {
                let relative = path.strip_prefix(root)?.to_string_lossy().into_owned();
                out.insert(relative, blake3::hash(&fs::read(&path)?).to_string());
            }
        }
        Ok(())
    }
    let mut out = std::collections::BTreeMap::new();
    walk(root, root, &mut out)?;
    Ok(out)
}

async fn backup_status(owner: &Client) -> Result<Value> {
    timeout(WAIT, async {
        loop {
            let status = owner
                .read::<Value>("backup.status", &json!({}))
                .await?
                .output;
            ensure!(status["last_failure"].is_null(), "backup failed: {status}");
            if !status["last_success"].is_null() {
                return Ok(status);
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .context("waiting for the scheduled backup")?
}

/// Restore drill for CL-039 and CL-041: back up a running installation with
/// accounts, a network, published content, audit history, blobs and a world
/// checkpoint; destroy it; restore it offline into a fresh directory; start
/// it and compare. The limits are the provisional 15 minute recovery point
/// and 30 minute recovery time.
#[tokio::test]
async fn restore_drill_rebuilds_a_destroyed_installation_within_the_limits() -> Result<()> {
    const RECOVERY_POINT: Duration = Duration::from_secs(15 * 60);
    const RECOVERY_TIME: Duration = Duration::from_secs(30 * 60);
    let root = tempfile::tempdir()?;
    let data = root.path().join("control");
    let repository = root.path().join("backups");
    // The recovery key lives on separate media, never beside the backups.
    let media = tempfile::tempdir()?;
    let key_file = media.path().join("recovery.key");
    let password = bootstrap(&data, true).await?;
    let packs = ["--pack-base-url", "https://assets.example.org/store"];
    let (network, ready) = Network::start_with_args(&data, true, &packs).await?;
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(Scope::Network(ready.network_id));
    publish_lobby_pack(&staff).await?;
    let staff_password = OperationId::generate().to_string();
    change(
        &owner,
        "account.create",
        json!({"handle":"drill","display_name":"Drill","password":staff_password}),
    )
    .await?;
    let world = data.join("node/worlds/drill");
    let digest = "cd".repeat(32);
    let checkpoint = world.join(".atoll/checkpoints").join(&digest);
    fs::create_dir_all(checkpoint.join("region"))?;
    fs::write(checkpoint.join("level.dat"), b"drill level")?;
    fs::write(checkpoint.join("region/r.0.0.mca"), vec![5u8; 64 * 1024])?;
    fs::write(
        world.join(".atoll/CURRENT"),
        format!("generation = 3\ndigest = \"{digest}\"\n"),
    )?;
    fs::write(world.join("level.dat"), b"unsaved live state")?;

    let inside = atoll()
        .args(["backup", "keygen", "--json", "--out"])
        .arg(data.join("recovery.key"))
        .arg("--data-dir")
        .arg(&data)
        .output()
        .await?;
    ensure!(
        !inside.status.success(),
        "a key inside the data directory was accepted"
    );
    let keygen = atoll()
        .args(["backup", "keygen", "--json", "--out"])
        .arg(&key_file)
        .arg("--data-dir")
        .arg(&data)
        .output()
        .await?;
    ensure!(
        keygen.status.success(),
        "{}",
        String::from_utf8_lossy(&keygen.stderr)
    );
    let recipient = serde_json::from_slice::<Value>(&keygen.stdout)?["recipient"]
        .as_str()
        .context("missing recipient")?
        .to_owned();

    sleep(Duration::from_millis(20)).await;
    let before = Timestamp::now();
    sleep(Duration::from_millis(20)).await;
    change(
        &owner,
        "backup.configure",
        json!({"repository":repository,"recipient":recipient,"interval_minutes":15}),
    )
    .await?;
    let status = backup_status(&owner).await?;
    ensure!(status["unsatisfied"] == json!([]), "{status}");
    let interval = status["config"]["interval_minutes"]
        .as_u64()
        .context("interval")?;
    // Writes after the newest generation are lost; the schedule bounds them.
    ensure!(Duration::from_secs(interval * 60) <= RECOVERY_POINT);
    let verified = owner
        .read::<Value>("backup.verify", &json!({}))
        .await?
        .output;
    ensure!(verified["problems"] == json!([]), "{verified}");
    ensure!(!repository.join("recovery.key").exists());

    let audit = owner
        .read::<Value>("audit.query", &json!({"until": before}))
        .await?
        .output;
    ensure!(
        !audit["items"].as_array().is_none_or(Vec::is_empty),
        "{audit}"
    );
    // A new login after restore moves last_login; everything else must match.
    let identities = |list: Value| -> Vec<Value> {
        list.as_array()
            .into_iter()
            .flatten()
            .map(|account| {
                let mut account = account.clone();
                account["last_login"] = Value::Null;
                account
            })
            .collect()
    };
    let accounts = identities(
        owner
            .read::<Value>("account.list", &json!({}))
            .await?
            .output,
    );
    ensure!(accounts.len() == 2);
    let blobs = digests(&data.join("blobs"))?;
    ensure!(!blobs.is_empty());
    let saved = digests(&checkpoint)?;
    network.shutdown().await?;

    // Destroy the installation.
    fs::remove_dir_all(&data)?;
    let restored = root.path().join("restored");
    let missing = atoll()
        .args(["restore", "--json", "--repository"])
        .arg(&repository)
        .arg("--recovery-key")
        .arg(media.path().join("absent.key"))
        .arg("--target")
        .arg(&restored)
        .output()
        .await?;
    ensure!(!missing.status.success() && !restored.exists());
    ensure!(String::from_utf8_lossy(&missing.stderr).contains("recovery key"));

    let clock = Instant::now();
    let output = atoll()
        .args(["restore", "--json", "--repository"])
        .arg(&repository)
        .arg("--recovery-key")
        .arg(&key_file)
        .arg("--target")
        .arg(&restored)
        .output()
        .await?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout)?;
    ensure!(report["worlds"] == 1, "{report}");
    let (network, again) = Network::start_with_args(&restored, true, &packs).await?;
    let recovery = clock.elapsed();
    println!(
        "restore drill: restore {} ms, restore and start {} ms (limit {} s); recovery point bound {} s (limit {} s)",
        report["elapsed_ms"],
        recovery.as_millis(),
        RECOVERY_TIME.as_secs(),
        interval * 60,
        RECOVERY_POINT.as_secs()
    );
    ensure!(recovery < RECOVERY_TIME);
    ensure!(again.network_id == ready.network_id && again.owner_exists);

    let owner = again.studio(&password).await?;
    let restored_audit = owner
        .read::<Value>("audit.query", &json!({"until": before}))
        .await?
        .output;
    ensure!(restored_audit["items"] == audit["items"]);
    let restored_accounts = identities(
        owner
            .read::<Value>("account.list", &json!({}))
            .await?
            .output,
    );
    ensure!(restored_accounts == accounts);
    let restored_blobs = digests(&restored.join("blobs"))?;
    for (path, digest) in &blobs {
        ensure!(
            restored_blobs.get(path) == Some(digest),
            "blob {path} differs"
        );
    }
    let restored_world = restored.join("node/worlds/drill");
    ensure!(digests(&restored_world.join(".atoll/checkpoints").join(&digest))? == saved);
    ensure!(fs::read(restored_world.join("level.dat"))? == b"drill level");
    network.shutdown().await?;

    let again = atoll()
        .args(["restore", "--json", "--repository"])
        .arg(&repository)
        .arg("--recovery-key")
        .arg(&key_file)
        .arg("--target")
        .arg(&restored)
        .output()
        .await?;
    ensure!(
        !again.status.success(),
        "restore overwrote a non-empty directory"
    );
    Ok(())
}

/// Give a command and read until the answer holds this text.
async fn answer(bot: &mut Bot, command: &str, text: &str) -> Result<String> {
    bot.command(command).await?;
    let seen = until(bot, |seen| {
        seen.last().is_some_and(
            |event| matches!(event, BotEvent::SystemMessage(line) if line.contains(text)),
        )
    })
    .await
    .with_context(|| format!("/{command}"))?;
    match seen.last() {
        Some(BotEvent::SystemMessage(line)) => Ok(line.clone()),
        _ => anyhow::bail!("/{command} was not answered"),
    }
}

/// Read until the client was told that every one of these blocks has a state
/// that `wanted` accepts.
async fn blocks(bot: &mut Bot, area: [[i32; 3]; 2], wanted: impl Fn(u16) -> bool) -> Result<()> {
    let [min, max] = area;
    let mut left: std::collections::HashSet<[i32; 3]> = (min[0]..=max[0])
        .flat_map(|x| (min[1]..=max[1]).map(move |y| [x, y]))
        .flat_map(|[x, y]| (min[2]..=max[2]).map(move |z| [x, y, z]))
        .collect();
    timeout(WAIT, async {
        while !left.is_empty() {
            if let BotEvent::BlocksChanged { states, .. } = bot.events().recv().await? {
                for (pos, state) in states {
                    if wanted(state) {
                        left.remove(&pos);
                    }
                }
            }
        }
        anyhow::Ok(())
    })
    .await
    .with_context(|| format!("still waiting for {left:?}"))?
}

/// The final state of a build run.
async fn build_run(staff: &Client, run: &Value) -> Result<Value> {
    timeout(WAIT, async {
        loop {
            let state = staff.read::<Value>("build.run", run).await?.output;
            if !matches!(state["state"].as_str(), Some("waiting" | "running")) {
                return anyhow::Ok(state);
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("waiting for a build run")?
}

// MP-005, MP-010, MP-013, MP-015: what a builder can do on a network that
// `atoll up` started, with nothing but a client and an account.
#[tokio::test]
async fn a_builder_enters_a_project_edits_undoes_and_stops_at_a_closed_region() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let owner = ready.studio(&password).await?;
    let scope = Scope::Network(ready.network_id);
    let staff = owner.clone().with_scope(scope.clone());

    let (mut builders, mut secrets) = (Vec::new(), Vec::new());
    for handle in ["mason", "carver"] {
        let secret = OperationId::generate().to_string();
        secrets.push((handle, secret.clone()));
        let account = change(
            &owner,
            "account.create",
            json!({"handle": handle, "display_name": handle, "password": secret}),
        )
        .await?;
        let role = json!({"account_id": account, "scope": scope, "role": "builder"});
        change(&owner, "role.assign", role).await?;
        builders.push((account, staff_login(&ready, handle, &secret).await?));
    }
    let map = change(
        &staff,
        "map.create",
        json!({"name": "Castle", "generator": "flat"}),
    )
    .await?["id"]
        .clone();

    // A character without an account gets no further than the command.
    let mut stranger = Bot::connect(ready.public, BotOptions::named("Stranger")).await?;
    answer(
        &mut stranger,
        "build open Castle",
        "Link your staff account",
    )
    .await?;
    answer(&mut stranger, "build fill stone", "Open a project first").await?;

    let mut bots = Vec::new();
    for (name, (_, client)) in ["Mason", "Carver"].into_iter().zip(&builders) {
        let options = BotOptions {
            observe_chunks: true,
            ..BotOptions::named(name)
        };
        let mut bot = Bot::connect(ready.public, options).await?;
        located(&staff, name).await?;
        let code = change(client, "build.link", json!({})).await?;
        let command = code["command"].as_str().context("no link command")?;
        answer(&mut bot, command.trim_start_matches('/'), "/link confirm").await?;
        answer(&mut bot, "link confirm", "now linked").await?;
        answer(&mut bot, "build open Castle", "You are in Castle.").await?;
        bots.push(bot);
    }
    let [mason, carver] = &mut bots[..] else {
        anyhow::bail!("two builders");
    };

    // Two clicks with the wand select three blocks of the ground. The fill
    // happens three blocks higher, where the world is empty.
    answer(mason, "build wand", "Left click sets corner 1").await?;
    let [x, y, z] = mason.position().map(|n| n.floor() as i32);
    mason.dig([x + 2, y - 1, z], 1).await?;
    until(mason, |seen| told(seen, "Corner 1: ")).await?;
    mason.use_item_on([x + 4, y - 1, z], 1).await?;
    until(mason, |seen| told(seen, "3 x 1 x 1, 3 blocks")).await?;
    answer(mason, "build shift 4 up", "3 blocks").await?;
    let area = [[x + 2, y + 3, z], [x + 4, y + 3, z]];
    answer(mason, "build fill white_wool", "Done: 3 changes, edit 1").await?;
    blocks(carver, area, |state| state != 0).await?;
    answer(mason, "build undo", "Edit 1 undone: 3 changes").await?;
    blocks(carver, area, |state| state == 0).await?;

    // The same project through the API, with the same history.
    let mason_api = &builders[0].1;
    let edit = json!({"map": map, "edit": {"action": "fill", "pattern": "stone",
        "area": {"from": area[0], "to": area[1]}}});
    let run = change(mason_api, "build.edit", edit).await?;
    let done = build_run(mason_api, &run).await?;
    assert_eq!(
        (&done["state"], &done["changed"]),
        (&json!("done"), &json!(3))
    );
    blocks(carver, area, |state| state != 0).await?;
    let history = mason_api
        .read::<Vec<Value>>("build.history", &json!({"map": map}))
        .await?
        .output;
    let undone: Vec<_> = history.iter().map(|edit| edit["undone"].clone()).collect();
    assert_eq!(undone, [json!(true), json!(false)]);

    // Into the library, and from there back into the world.
    let asset = "castle:schematics/beam.schem";
    let export = json!({"map": map, "asset": asset,
        "area": {"from": area[0], "to": area[1]}});
    let saved = change(mason_api, "build.export", export).await?;
    assert_eq!(saved["path"], asset);
    answer(carver, &format!("build load {asset}"), "Loaded: 3 x 1 x 1").await?;
    let pasted = answer(carver, "build paste turn 1", "Done: ").await?;
    ensure!(pasted.contains("Done: 3 changes"), "{pasted}");
    answer(carver, "build undo", "3 changes").await?;

    // Nobody moves the head of the branch away from the open world: its last
    // save would fail, and what was built would be lost.
    let shown = staff
        .read::<Value>("map.metadata", &json!({"map": map, "branch": "main"}))
        .await?
        .output;
    let input = json!({"map": map, "branch": "main",
        "revision": shown["revision"], "metadata": shown["metadata"]});
    let refused = change(&staff, "map.metadata.update", input)
        .await
        .err()
        .context("the metadata of an open project changed")?;
    ensure!(
        format!("{refused:#}").contains("build session"),
        "{refused:#}"
    );

    // Two blocks more, a save, and the whole network starts again.
    let kept = [[x + 2, y + 7, z], [x + 3, y + 7, z]];
    let edit = json!({"map": map, "edit": {"action": "fill", "pattern": "gold_block",
        "area": {"from": kept[0], "to": kept[1]}}});
    let run = change(mason_api, "build.edit", edit).await?;
    assert_eq!(build_run(mason_api, &run).await?["state"], "done");
    answer(mason, "build save", "Saved.").await?;
    for bot in bots {
        bot.disconnect().await?;
    }
    stranger.disconnect().await?;
    network.shutdown().await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(scope.clone());
    let mut bots = Vec::new();
    for (name, (handle, secret)) in ["Mason", "Carver"].into_iter().zip(&secrets) {
        staff_login(&ready, handle, secret).await?;
        let options = BotOptions {
            observe_chunks: true,
            ..BotOptions::named(name)
        };
        let mut bot = Bot::connect(ready.public, options).await?;
        located(&staff, name).await?;
        answer(&mut bot, "build open Castle", "You are in Castle.").await?;
        bots.push(bot);
    }
    let [mason, carver] = &mut bots[..] else {
        anyhow::bail!("two builders");
    };
    // A fill with the same block finds nothing to change.
    for (n, [x, y, z]) in [(1, kept[0]), (2, kept[1])] {
        answer(mason, &format!("build corner {n} {x} {y} {z}"), "Corner").await?;
    }
    answer(mason, "build fill gold_block", "Nothing had to change").await?;

    // Everybody leaves, the world is saved, and the owner closes a region.
    for bot in [&mut *mason, &mut *carver] {
        answer(bot, "build leave", "Back to the lobby").await?;
    }
    let shown = timeout(Duration::from_secs(150), async {
        loop {
            let shown = staff
                .read::<Value>("map.metadata", &json!({"map": map, "branch": "main"}))
                .await?
                .output;
            // The first revision came from the generator.
            let mut metadata = shown["metadata"].clone();
            metadata["regions"]["keep"] = json!({
                "dimension": "minecraft:overworld", "priority": 1, "rules": {},
                "shape": {"kind": "cuboid", "bounds": {
                    "min": [x + 4, y, z], "max": [x + 9, y + 9, z + 5]}},
            });
            let input = json!({"map": map, "branch": "main",
                "revision": shown["revision"], "metadata": metadata});
            match change(&staff, "map.metadata.update", input).await {
                Ok(saved) => return anyhow::Ok(saved),
                // The build world still holds the branch.
                Err(_) => sleep(Duration::from_secs(1)).await,
            }
        }
    })
    .await
    .context("waiting for the build world to be saved")??;
    ensure!(shown["revision"].is_string(), "{shown}");
    let accounts = owner
        .read::<Value>("account.list", &json!({}))
        .await?
        .output;
    let admin = accounts
        .as_array()
        .or_else(|| accounts["accounts"].as_array())
        .and_then(|rows| rows.iter().find(|row| row["handle"] == "owner"))
        .and_then(|row| row["id"].as_str())
        .with_context(|| format!("no owner in {accounts}"))?;
    let ids: Vec<_> = builders
        .iter()
        .map(|(id, _)| id.as_str().context("no account ID"))
        .collect::<Result<_>>()?;
    let world = json!({admin: ["admin"], ids[0]: ["read", "edit"], ids[1]: ["read", "edit"]});
    let keep = json!({admin: ["admin"], ids[0]: ["read"], ids[1]: ["read", "edit"]});
    let policy = json!({"map": map, "version": 0,
        "policy": {"world": world, "regions": {"keep": keep}}});
    change(&staff, "map.access.set", policy).await?;

    for bot in [&mut *mason, &mut *carver] {
        answer(bot, "build open Castle", "You are in Castle.").await?;
    }
    // One of these three blocks lies in the region, so none may change. The
    // blocks beside it may.
    let corners = |[a, b]: [[i32; 3]; 2]| {
        [(1, a), (2, b)].map(|(n, [x, y, z])| format!("build corner {n} {x} {y} {z}"))
    };
    let high = [[x + 2, y + 5, z], [x + 4, y + 5, z]];
    for corner in corners(high) {
        answer(mason, &corner, "Corner").await?;
    }
    answer(mason, "build fill glass", "closed to you").await?;
    answer(mason, "build shrink 1 east", "2 blocks").await?;
    answer(mason, "build fill glass", "Done: 2 changes").await?;
    // The other builder saw the two and not the third, and may finish it.
    let two = [high[0], [high[1][0] - 1, high[1][1], high[1][2]]];
    let mut seen = Vec::new();
    timeout(WAIT, async {
        while !(two[0][0]..=two[1][0]).all(|x| seen.contains(&[x, two[0][1], two[0][2]])) {
            if let BotEvent::BlocksChanged { states, .. } = carver.events().recv().await? {
                seen.extend(
                    states
                        .into_iter()
                        .filter(|(_, s)| *s != 0)
                        .map(|(pos, _)| pos),
                );
            }
        }
        anyhow::Ok(())
    })
    .await
    .context("waiting for the allowed blocks")??;
    ensure!(!seen.contains(&high[1]), "a closed block changed: {seen:?}");
    for corner in corners(high) {
        answer(carver, &corner, "Corner").await?;
    }
    answer(carver, "build fill glass", "Done: 1 change,").await?;

    for bot in bots {
        bot.disconnect().await?;
    }
    network.shutdown().await
}
