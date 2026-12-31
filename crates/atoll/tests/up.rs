//! Exercise the packaged process tree, Java edge, Studio session and both MCP transports.

#![cfg(test)]
#![cfg(unix)]

#[path = "up/bedrock.rs"]
mod bedrock;
#[path = "up/calm_lobby.rs"]
mod calm_lobby;
#[path = "up/client_rollout.rs"]
mod client_rollout;
#[path = "up/dev.rs"]
mod dev;
#[path = "support/ghost_guest.rs"]
mod ghost_guest;
#[path = "up/ghost_house.rs"]
mod ghost_house;
#[path = "up/hot_reload.rs"]
mod hot_reload;
#[path = "up/live.rs"]
mod live;
#[path = "up/live_games.rs"]
mod live_games;
#[path = "up/map_picture.rs"]
mod map_picture;
#[path = "up/parts.rs"]
mod parts;
#[path = "up/recovery.rs"]
mod recovery;
#[path = "up/redaction.rs"]
mod redaction;
#[path = "up/scenes.rs"]
mod scenes;
mod support;

use std::{
    collections::HashMap,
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use atoll_client::Client;
use atoll_store::{
    Store,
    backup::{BackupOptions, RecoveryKey, Repository},
};
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions};
use atoll_types::{
    ApiError, CaseId, ErrorCode, GroupId, NetworkId, OperationId, Scope, Timestamp,
    moderation::Explanation, players::PlayerRef,
};
use atoll_wire::serverbound::SNEAK;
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

#[derive(Clone, Deserialize)]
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
    // Two consecutive ports from here, or free ones.
    let base = match std::env::var("ATOLL_UP_TEST_PORT") {
        Ok(port) => port.parse::<u16>().context("ATOLL_UP_TEST_PORT")?,
        Err(_) => 0,
    };
    let address = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port)).to_string();
    let mut command = atoll();
    command
        .args(["up", "--listen-api", &address(base)])
        .args([
            "--listen-public",
            &address(if base == 0 { 0 } else { base + 1 }),
        ])
        .arg("--data-dir")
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
        Self::start_logged(data, offline, args, Stdio::inherit()).await
    }

    async fn start_logged(
        data: &Path,
        offline: bool,
        args: &[&str],
        log: Stdio,
    ) -> Result<(Self, Ready)> {
        let (command, _fixture) = up(data, offline, true)?;
        Self::launch(command, offline, args, log).await
    }

    async fn launch(
        mut command: Command,
        offline: bool,
        args: &[&str],
        log: Stdio,
    ) -> Result<(Self, Ready)> {
        command.args(args).stderr(log);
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
        // A rollout leaves its retired lifetime listed as stopped, or its
        // replacement as failed. Neither has a process.
        let live: Vec<_> = ready
            .lobby
            .iter()
            .filter(|row| row["phase"] != "stopped" && row["phase"] != "failed")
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

    async fn shutdown(self) -> Result<()> {
        ensure!(self.stop().await?.success());
        Ok(())
    }

    /// Simulate power loss with the players still connected. Stop supervision
    /// first so it cannot replace the children or record their exits.
    async fn hard_stop(mut self) -> Result<()> {
        let host = self.pid();
        let before = processes();
        let owned = tree(&before, host);
        signal(host, Signal::Stop)?;
        for process in owned[1..].iter().filter_map(|pid| before.process(*pid)) {
            process.kill_with(Signal::Kill);
        }
        self.0.start_kill()?;
        self.0.wait().await?;
        confirm_exit(&owned).await
    }

    /// Interrupt the network and wait until all its processes are gone.
    async fn stop(mut self) -> Result<std::process::ExitStatus> {
        let system = processes();
        let pid = self.pid();
        let owned = tree(&system, pid);
        let process = system.process(pid).context("up exited prematurely")?;
        assert_eq!(process.kill_with(Signal::Interrupt), Some(true));
        let status = timeout(WAIT, self.0.wait())
            .await
            .context("draining up")??;
        confirm_exit(&owned).await?;
        Ok(status)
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
        let session = self.session(password).await?;
        Ok(Client::new(&self.origin())?.cookie(session))
    }

    async fn session(&self, password: &str) -> Result<String> {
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
        Ok(session.to_owned())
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
        // Right after a change of phase the last runtime report can be older.
        let runtime = match phase {
            "allocated" => "serving",
            other => other,
        };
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
                    && (phase == "stopped" || instance["runtime"]["phase"] == runtime)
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

/// Like [`change`] while instances still change phase. Each such report makes
/// an open plan stale, and a client then plans again.
async fn replanned(owner: &Client, name: &str, input: Value) -> Result<Value> {
    for _ in 0..5 {
        match change(owner, name, input.clone()).await {
            Err(error)
                if error
                    .downcast_ref::<ApiError>()
                    .is_some_and(|e| e.code == ErrorCode::Conflict) => {}
            result => return result,
        }
    }
    change(owner, name, input).await
}

/// Like [`replanned`] for a change that starts a server. A lobby rollout
/// can hold the remaining capacity until its old server stops.
async fn placed(owner: &Client, name: &str, input: Value) -> Result<Value> {
    timeout(WAIT * 4, async {
        loop {
            match replanned(owner, name, input.clone()).await {
                Err(error) if error.to_string().contains("Placement blocked") => {}
                result => return result,
            }
            sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .with_context(|| format!("waiting for room for {name}"))?
}

/// Like [`replanned`] for a player who joined a moment ago. The directory lists
/// them before the server has confirmed the arrival.
async fn on_arrival(owner: &Client, name: &str, input: Value) -> Result<Value> {
    timeout(WAIT, async {
        loop {
            match replanned(owner, name, input.clone()).await {
                Err(error)
                    if error
                        .downcast_ref::<ApiError>()
                        .is_some_and(|e| e.details["reason"] == "arriving") => {}
                result => return result,
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .with_context(|| format!("waiting until {name} accepts the player"))?
}

#[tokio::test]
#[ignore = "CL-047 samples the process tree after five idle minutes"]
async fn idle_management_rss() -> Result<()> {
    measure_idle_management(0).await
}

async fn measure_idle_management(part_count: usize) -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), false).await?;
    let owner = ready.studio(&password).await?;
    ready.scale(&owner, 0).await?;
    ready.instance(&owner, "stopped").await?;
    if part_count > 0 {
        let scoped = owner.clone().with_scope(Scope::Network(ready.network_id));
        parts::install_idle(&scoped, part_count).await?;
    }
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
        if part_count > 0 {
            ensure!(
                bytes < 256 * 1024 * 1024,
                "RSS exceeds the target with {part_count} idle parts"
            );
        }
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

/// Send one chat line and wait for its echo from the lobby. A connection can
/// begin in the proxy's waiting room, which drops ordinary chat, so wait for
/// the player's confirmed seat on the lobby first.
async fn lobby_echo(ready: &Ready, staff: &Client, bot: &mut Bot, message: &str) -> Result<()> {
    ready.occupied(staff).await?;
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
    lobby_echo(&ready, &staff, &mut bot, "before ban").await?;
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
    lobby_echo(&ready, &owner, &mut bot, "first visit").await?;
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
    lobby_echo(&ready, &owner, &mut bot, "still connected").await?;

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
    lobby_echo(&ready, &owner, &mut bot, "second visit").await?;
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
async fn up_keeps_studio_and_limbo_open_until_the_lobby_fits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path();
    let password = bootstrap(data, true).await?;
    let (network, ready) = Network::start(data, true).await?;
    let owner = ready.studio(&password).await?;
    // The running lobby fits, but its next generation cannot start.
    let budget = |cpu| {
        json!({
            "network_id": ready.network_id,
            "budget": {"cpu_millis": cpu, "memory_mib": 2816},
            "headroom": {"cpu_millis": 500, "memory_mib": 256}
        })
    };
    replanned(&owner, "network.resources.set", budget(1_000)).await?;
    network.shutdown().await?;

    let (mut command, _fixture) = up(data, true, true)?;
    let log = data.join("restart.log");
    let mut restarted = Network(command.stderr(fs::File::create(&log)?).spawn()?);
    let warning = "Waiting for room to start the lobby";
    timeout(WAIT, async {
        loop {
            ensure!(
                restarted.0.try_wait()?.is_none(),
                "up stopped without a lobby"
            );
            let lines = fs::read_to_string(&log)?;
            if let Some(line) = lines.lines().find(|line| line.contains(warning)) {
                ensure!(
                    line.contains("Placement blocked") && line.contains("network.resources.set"),
                    "{line}"
                );
                return Ok::<_, anyhow::Error>(());
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .context("waiting for the lobby budget warning")??;
    let blocked = status(data).await?;
    ensure!(!blocked.ready && blocked.limbo);
    let owner = blocked.studio(&password).await?;
    let mut bot = Bot::connect(blocked.public, BotOptions::default()).await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby")),
        WAIT,
    ).await?;

    // The owner fixes only the budget. The controller places the lobby
    // without another restart or an explicit reconcile.
    replanned(&owner, "network.resources.set", budget(1_500)).await?;
    let mut out = BufReader::new(restarted.0.stdout.take().context("stdout")?).lines();
    let line = timeout(RECOVERY, out.next_line())
        .await
        .context("waiting for lobby recovery")??
        .context("up exited before lobby recovery")?;
    let recovered: Ready = serde_json::from_str(&line)?;
    ensure!(recovered.ready && recovered.group_id == blocked.group_id);
    lobby_echo(&recovered, &owner, &mut bot, "room again").await?;
    bot.disconnect().await?;
    restarted.shutdown().await?;
    assert_eq!(fs::read_to_string(log)?.matches(warning).count(), 1);
    Ok(())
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

// The lobby distro registers no game commands. Its console still answers
// `list` and `say`, and refuses every other built-in command.
#[tokio::test]
async fn a_lobby_console_keeps_list_and_say_and_refuses_other_commands() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let owner = ready.studio(&password).await?;
    let mut bot = Bot::connect(ready.public, BotOptions::named("Listener")).await?;
    ready.occupied(&owner).await?;
    let lobby = ready
        .until(&owner, "the player in the status", |row, _| {
            row["phase"] == "allocated" && row["runtime"]["connections"] == 1
        })
        .await?;
    let target = json!({
        "network_id": ready.network_id, "group_id": ready.group_id, "instance_id": lobby["id"]
    });
    for (line, expected) in [
        ("/list", "players online: Listener"),
        ("say Doors open soon", "[Server] Doors open soon"),
        ("time set day", "Unknown or incomplete command"),
    ] {
        let mut command = target.clone();
        command["generation"] = lobby["generation"].clone();
        command["command"] = json!(line);
        change(&owner, "instance.console.send", command).await?;
        timeout(WAIT, async {
            loop {
                let page = owner.read::<Value>("instance.logs", &target).await?.output;
                let lines = page["lines"].as_array().cloned().unwrap_or_default();
                if lines
                    .iter()
                    .filter_map(|line| line["text"].as_str())
                    .any(|text| text.contains(expected))
                {
                    return anyhow::Ok(());
                }
                sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .with_context(|| format!("waiting for the answer to {line}"))??;
    }
    // Players see the announcement, not only the console.
    bot.wait_for(
        |event| matches!(event, BotEvent::Chat { text, .. } if text.contains("Doors open soon")),
        WAIT,
    )
    .await?;
    bot.disconnect().await?;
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

/// Author one entry in `dev` and publish it, as a person does in Studio.
/// Returns the release ID.
async fn publish_entry(staff: &Client, key: &str, schema: &str, payload: Value) -> Result<String> {
    let name = json!({"environment": "dev", "name": "Welcome"});
    let created = change(staff, "kraken.draft.create", name).await?;
    let draft = &created["draft_id"];
    change(
        staff,
        "kraken.draft.add",
        json!({
            "draft_id": draft, "expected": 0, "key": key, "schema": schema, "version": 1,
            "payload": payload,
        }),
    )
    .await?;
    let submitted = change(
        staff,
        "kraken.review.request",
        json!({"draft_id": draft, "expected": 1}),
    )
    .await?;
    release_submission(staff, draft, &submitted).await
}

/// Approve and publish a submitted draft. Returns the release ID.
async fn release_submission(staff: &Client, draft: &Value, submitted: &Value) -> Result<String> {
    let candidate = json!({"draft_id": draft, "candidate": submitted["candidate"]});
    change(staff, "kraken.review.approve", candidate.clone()).await?;
    let published = change(staff, "kraken.release.publish", candidate).await?;
    Ok(published["release_id"]
        .as_str()
        .context("missing Kraken release")?
        .to_owned())
}

async fn publish_font(staff: &Client) -> Result<String> {
    change(staff, "kraken.schema.install_packs", json!({})).await?;
    let glyphs = json!({"glyphs": {"spacer": {"kind": "space", "advance": 4}}});
    publish_entry(staff, "hub:panel", "atoll.font", glyphs).await
}

async fn publish_lobby_pack(staff: &Client) -> Result<Value> {
    let selection = json!({"release": publish_font(staff).await?});
    let staged = change(staff, "pack.build", selection.clone()).await?;
    ensure!(staged["release"] == selection["release"]);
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
    // This lobby stays on its own revision, which pins no content.
    ready.follow(&staff, None).await?;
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
    lobby_echo(&ready, &staff, &mut vanilla, "unmodified lobby")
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
    let log = tempfile::NamedTempFile::new()?;
    let (network, ready) = Network::start_logged(
        data.path(),
        true,
        &["--lobby-pack", release],
        log.reopen()?.into(),
    )
    .await?;
    let started = fs::read_to_string(log.path())?;
    ensure!(
        started.contains("packs of published content are not offered"),
        "{started}"
    );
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
    lobby_echo(&ready, &staff, &mut bot, "applied pack")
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

    // The option also replaces the pack of a release that the lobby follows.
    let glyphs = json!({"glyphs": {"gap": {"kind": "space", "advance": 7}}});
    let next = publish_entry(&staff, "hub:title", "atoll.font", glyphs).await?;
    ready.follow(&staff, Some("dev")).await?;
    ready.serving_release(&staff, &next).await?;
    let own = staff
        .read::<Value>("pack.delivery", &json!({"release": next}))
        .await?
        .output;
    ensure!(own["packs"][0]["sha1"] != layer["sha1"]);
    let mut bot = Bot::connect(ready.public, collector("Override"))
        .await
        .context("joining the following lobby with an override")?;
    let BotEvent::PackPush { pack, .. } = bot
        .wait_for(|event| matches!(event, BotEvent::PackPush { .. }), WAIT)
        .await?
    else {
        anyhow::bail!("missing override push");
    };
    ensure!(layer["sha1"] == pack.sha1);
    bot.disconnect().await?;
    network.shutdown().await
}

// Content releases reach deployed servers: publish, follow, deliver, roll back.

/// Author one custom paper item in `dev` and publish it. No public
/// operation binds an asset to a release on this base (uploads are separate
/// work), so this step uses the Kraken API on the stopped installation,
/// like the item fixture in `crates/atoll-ops/tests/all/items.rs`.
fn publish_item(data: &Path, network: NetworkId, name: &str) -> Result<(String, String)> {
    use atoll_kraken::{BuildOutput, DraftEdit, Kraken, builtin::ITEM};
    use atoll_store::Storage;
    let store = atoll_store::Store::open(data)?;
    let hash = store.blobs().put(item_model(name).as_bytes())?;
    let cms = Kraken::new(store, network);
    cms.register_items()?;
    let row = cms.create(
        format!("demo:{name}").parse()?,
        ITEM,
        1,
        json!({
            "material": "minecraft:paper",
            "model": {"path": format!("demo:{name}.json"), "hash": hash},
            "display_name": [{"text": name}],
        }),
    )?;
    let author = atoll_types::AccountId::generate();
    let draft = cms.create_draft("dev", name, author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(row.reference())],
    )?;
    let candidate = cms.submit_with(draft.id, draft.edit_version, |_| {
        Ok(BuildOutput {
            // A release carries the models of everything it contains.
            artifacts: ["coin", name]
                .map(|name| {
                    let model = atoll_store::BlobId::digest(item_model(name).as_bytes());
                    (format!("demo:{name}.json"), model)
                })
                .into(),
            ..Default::default()
        })
    })?;
    let release = cms.publish(draft.id, candidate.digest, author)?.release;
    Ok((release.to_string(), row.id.to_string()))
}

/// Upload a file and register it in the network's library, as Studio does.
async fn register(staff: &Client, path: &str, used_as: &str, bytes: Vec<u8>) -> Result<Value> {
    let name = path.rsplit(['/', ':']).next();
    let receipt: Value = staff.upload("asset", name, bytes).await?;
    let input = json!({"upload": receipt["upload"], "path": path, "used_as": used_as});
    change(staff, "asset.register", input).await
}

// What a new installation meets first: an idle player in the lobby, then the
// first item someone publishes. Everything goes through the public API while
// the network runs.
#[tokio::test]
#[ignore = "watches the lobby for three minutes"]
async fn an_idle_player_is_safe_and_an_uploaded_item_reaches_the_lobby() -> Result<()> {
    use atoll_wire::player::PlayerPacket;
    const IDLE: Duration = Duration::from_secs(180);
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let (network, ready) = Network::start(dir.path(), true).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    let lobby = ready.instance(&staff, "ready").await?;
    println!("lobby capabilities: {}", lobby["runtime"]["capabilities"]);
    ensure!(capable(&lobby, "distro.lobby"), "{lobby}");

    let mut bot = Bot::connect(ready.public, collector("Idler")).await?;
    ready.occupied(&staff).await?;
    let started = Instant::now();
    let mut seen = 0;
    while let Some(left) = IDLE.checked_sub(started.elapsed()) {
        let Ok(event) = timeout(left, bot.events().recv()).await else {
            break;
        };
        seen += 1;
        match event? {
            BotEvent::OtherSpawned { kind, .. } => anyhow::bail!("a {kind} appeared"),
            BotEvent::Player(PlayerPacket::Health { health, .. }) if health <= 0.0 => {
                anyhow::bail!("the player died")
            }
            BotEvent::Disconnect { reason } => anyhow::bail!("disconnected: {reason}"),
            _ => {}
        }
    }
    ensure!(seen > 0, "no event from the lobby");
    println!("no mob in {:?}, {seen} events", started.elapsed());
    // Still alive and connected to the same server.
    lobby_echo(&ready, &staff, &mut bot, "still here").await?;
    bot.disconnect().await?;

    change(&staff, "kraken.schema.install_packs", json!({})).await?;
    let mut texture = Vec::new();
    let mut encoder = png::Encoder::new(&mut texture, 16, 16);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[180; 16 * 16 * 4])?;
    writer.finish()?;
    register(&staff, "demo:textures/wood.png", "texture", texture).await?;
    let sides = json!({"texture": 0, "uv": [0, 0, 16, 16]});
    let project = serde_json::to_vec(&json!({
        "meta": {"format_version": "5.0"}, "resolution": {"width": 16, "height": 16},
        "textures": [{"id": "skin", "name": "wood.png", "relative_path": "textures/wood.png",
                      "uv_width": 16, "uv_height": 16}],
        "outliner": [{"uuid": "base", "name": "base", "origin": [8, 0, 8], "children": ["cube"]}],
        "elements": [{"uuid": "cube", "from": [4, 0, 4], "to": [12, 8, 12], "origin": [8, 0, 8],
                      "faces": {"north": sides, "south": sides}}],
    }))?;
    let model = register(&staff, "demo:lantern.bbmodel", "blockbench", project).await?;
    let item = json!({
        "display_name": [{"text": "Lantern"}], "material": "minecraft:paper",
        "model": {"path": model["path"], "hash": model["hash"]},
    });
    let release = publish_entry(&staff, "demo:lantern", "atoll.item", item).await?;
    let row = ready.serving_release(&staff, &release).await?;
    ensure!(
        capable(&row, "distro.lobby") && capable(&row, "items"),
        "{row}"
    );
    let installed = staff
        .read::<Vec<Value>>("item.engine.list", &engine(&ready, &row, &release))
        .await?
        .output;
    println!("release {release} serves {installed:?}");
    ensure!(installed.len() == 1, "{installed:?}");

    let mut bot = Bot::connect(ready.public, collector("Collector")).await?;
    ready.occupied(&staff).await?;
    let row = ready
        .until(&staff, "the player in the status", |row, _| {
            row["phase"] == "allocated" && row["runtime"]["connections"] == 1
        })
        .await?;
    let mut give = engine(&ready, &row, &release);
    give["player"] = json!(bot.uuid());
    give["id"] = installed[0]["id"].clone();
    give["count"] = json!(1);
    change(&staff, "item.deliver", give).await?;
    bot.wait_for(
        |event| {
            use atoll_wire::items::ItemPacket;
            let custom = |stack: &atoll_wire::items::SlotStack| {
                stack.material == "minecraft:paper"
                    && stack.component("minecraft:custom_data").is_some()
            };
            match event {
                BotEvent::Item(ItemPacket::Slot {
                    window: 0,
                    stack: Some(stack),
                    ..
                }) => custom(stack),
                BotEvent::Item(ItemPacket::Content { window: 0, slots }) => {
                    slots.iter().flatten().any(custom)
                }
                _ => false,
            }
        },
        WAIT,
    )
    .await
    .context("waiting for the uploaded item")?;
    println!("the uploaded item arrived in the player's inventory");
    bot.disconnect().await?;
    network.shutdown().await
}

async fn wolf_model(staff: &Client) -> Result<Value> {
    let mut texture = Vec::new();
    let mut writer = png::Encoder::new(&mut texture, 2, 2).write_header()?;
    writer.write_image_data(&[90; 4])?;
    writer.finish()?;
    register(staff, "demo:textures/fur.png", "texture", texture).await?;
    let side = json!({"texture": 0, "uv": [0, 0, 16, 16]});
    let project = serde_json::to_vec(&json!({
        "meta": {"format_version": "5.0"}, "resolution": {"width": 16, "height": 16},
        "textures": [{"id": "skin", "name": "fur.png", "relative_path": "textures/fur.png"}],
        "outliner": [{"uuid": "body", "name": "body", "origin": [0, 0, 0], "children": ["cube"]}],
        "elements": [{"uuid": "cube", "from": [-4, 0, -4], "to": [4, 16, 4],
                      "faces": {"north": side, "south": side}}],
    }))?;
    register(staff, "demo:wolf.bbmodel", "blockbench", project).await
}

// CT-046 on a real network: a model from the asset library becomes a rig and a
// mob, both reach the servers with the release, and an operator spawns the mob.
// The player sees it, hits two boxes of it, and sees it die and drop its item.
// The bundled lobby has only a small platform, so the fight is on a flat server
// next to it.
#[tokio::test]
async fn an_uploaded_model_becomes_a_mob_that_a_player_can_kill_for_its_drop() -> Result<()> {
    use atoll_testkit::InteractionChange;
    use atoll_wire::{items::ItemPacket, sounds::SoundPacket};

    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    // Room for a second server next to the lobby and its replacement.
    let range = free_ports(21_900..22_000)?;
    let (network, ready) =
        Network::start_with_args(data.path(), true, &["--game-ports", &range]).await?;
    let scope = Scope::Network(ready.network_id);
    let staff = ready.studio(&password).await?.with_scope(scope);
    change(&staff, "kraken.schema.install_packs", json!({})).await?;
    let model = wolf_model(&staff).await?;

    let name = json!({"environment": "dev", "name": "Wolf"});
    let draft = change(&staff, "kraken.draft.create", name).await?["draft_id"].clone();
    let add = |expected: u32, key: &str, schema: &str, payload: Value| {
        json!({"draft_id": draft, "expected": expected, "key": key, "schema": schema,
            "version": 1, "payload": payload})
    };
    let rig = json!({"model": {"path": model["path"], "hash": model["hash"]}});
    let rig = change(
        &staff,
        "kraken.draft.add",
        add(0, "demo:wolf_rig", "atoll.rig", rig),
    )
    .await?;
    let fang = json!({"display_name": [{"text": "Fang"}], "material": "minecraft:bone"});
    let fang = change(
        &staff,
        "kraken.draft.add",
        add(1, "demo:fang", "atoll.item", fang),
    )
    .await?;
    let mob = json!({
        "model": rig["entry_id"],
        "drops": [{"item": fang["entry_id"], "min": 2, "max": 2, "chance": 1}],
        "spawn_rules": [{"biome": "minecraft:desert", "min_light": 0, "max_light": 15,
                         "weight": 1}],
        "stats": {"max_health": 3, "movement_speed": 0, "attack_damage": 0},
        "hitboxes": [
            {"min": [-0.5, 0, -0.5], "max": [0.5, 1, 0.5]},
            {"min": [-0.5, 1.4, -0.5], "max": [0.5, 2.4, 0.5], "damage": 2}
        ],
    });
    let mob = change(
        &staff,
        "kraken.draft.add",
        add(2, "demo:wolf", "atoll.mob", mob),
    )
    .await?;
    let review = json!({"draft_id": draft, "expected": 3});
    let submitted = change(&staff, "kraken.review.request", review).await?;
    let release = release_submission(&staff, &draft, &submitted).await?;
    let lobby = ready.serving_release(&staff, &release).await?;

    // The lobby never spawns mobs by itself, and its log tells an operator.
    let target = json!({
        "network_id": ready.network_id, "group_id": ready.group_id, "instance_id": lobby["id"]
    });
    timeout(WAIT, async {
        loop {
            let page = staff.read::<Value>("instance.logs", &target).await?.output;
            let lines = page["lines"].as_array().cloned().unwrap_or_default();
            if let Some(line) = lines
                .iter()
                .filter_map(|line| line["text"].as_str())
                .find(|text| text.contains("natural spawning is off"))
            {
                println!("the log says: {line}");
                return anyhow::Ok(());
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .context("waiting for the refused spawn rule in the log")??;

    let ready = writable_server(&staff, ready, &release, "dev").await?;
    route_joins(&staff, &ready, data.path()).await?;

    let mut options = collector("Hunter");
    options.observe_sounds = true;
    let mut bot = Bot::connect(ready.public, options).await?;
    ready.occupied(&staff).await?;
    let row = ready
        .until(&staff, "the player in the status", |row, _| {
            row["phase"] == "allocated" && row["runtime"]["connections"] == 1
        })
        .await?;
    let [x, y, z] = bot.position();
    let mut spawn = engine(&ready, &row, &release);
    spawn["mob"] = mob["entry_id"].clone();
    spawn["position"] = json!([x, y, z + 2.]);
    spawn["yaw"] = json!(180);
    let _receipt = change(&staff, "mob.spawn", spawn.clone()).await?;
    let mut boxes = Vec::new();
    let mut display = None;
    while boxes.len() < 2 || display.is_none() {
        let event = bot
            .wait_for(
                |event| {
                    matches!(
                        event,
                        BotEvent::DisplaySpawned { .. }
                            | BotEvent::Interaction(InteractionChange::Spawned(..))
                    )
                },
                WAIT,
            )
            .await
            .context("waiting for the mob")?;
        match event {
            BotEvent::DisplaySpawned { entity_id, .. } => display = Some(entity_id),
            BotEvent::Interaction(InteractionChange::Spawned(id, _)) => boxes.push(id),
            _ => {}
        }
    }
    println!("the player sees the mob: display {display:?}, boxes {boxes:?}");
    let kind = mob["entry_id"].as_str().context("mob identity")?;
    let one = json!({"live": 1, "saved": 0});
    ready
        .until(&staff, "the mob in the server's report", |row, _| {
            row["runtime"]["mobs"][kind] == one
        })
        .await?;
    // Two points for the head and one for the body, each with a full charge.
    // The mob has three.
    bot.look(0., 0.).await?;
    sleep(Duration::from_secs(1)).await;
    bot.attack(boxes[0]).await?;
    // The server also tries a view that arrives right after the click, so turn
    // only when the first hit is heard.
    bot.wait_for(
        |event| {
            matches!(event, BotEvent::Heard(SoundPacket::Play { name, .. })
                if name == "minecraft:entity.generic.hurt")
        },
        WAIT,
    )
    .await
    .context("waiting for the first hit")?;
    bot.look(0., 30.).await?;
    sleep(Duration::from_secs(1)).await;
    bot.attack(boxes[0]).await?;
    let (mut gone, mut dropped) = (false, None);
    timeout(WAIT, async {
        while !gone || dropped.is_none() {
            match bot.events().recv().await? {
                BotEvent::EntitiesRemoved(ids) => gone |= boxes.iter().all(|id| ids.contains(id)),
                BotEvent::OtherSpawned {
                    entity_id,
                    kind: "item",
                } => {
                    dropped = Some(entity_id);
                }
                BotEvent::Disconnect { reason } => anyhow::bail!("disconnected: {reason}"),
                _ => {}
            }
        }
        anyhow::Ok(())
    })
    .await
    .with_context(|| format!("waiting for the death {gone} and the drop {dropped:?}"))??;
    println!("two hits on two boxes killed the mob, and the item entity {dropped:?} appeared");
    // It lies where the mob stood, and it is the drop of this mob.
    bot.move_to(x, y, z + 2.).await?;
    bot.wait_for(
        |event| {
            matches!(event, BotEvent::Item(ItemPacket::Slot { window: 0, stack: Some(stack), .. })
                if stack.material == "minecraft:bone" && stack.count == 2
                    && stack.component("minecraft:custom_data").is_some())
        },
        WAIT,
    )
    .await
    .context("waiting for the drop in the inventory")?;
    println!("the player picked up two fangs");

    // A second one goes without a fight.
    let _receipt = change(&staff, "mob.spawn", spawn).await?;
    let mut boxes = Vec::new();
    while boxes.len() < 2 {
        let event = bot
            .wait_for(
                |event| matches!(event, BotEvent::Interaction(InteractionChange::Spawned(..))),
                WAIT,
            )
            .await
            .context("waiting for the second mob")?;
        if let BotEvent::Interaction(InteractionChange::Spawned(id, _)) = event {
            boxes.push(id);
        }
    }
    let mut clear = json!({
        "network_id": ready.network_id, "group_id": ready.group_id,
        "instance_id": row["id"], "generation": row["generation"],
    });
    clear["mob"] = json!(kind);
    change(&staff, "mob.clear", clear).await?;
    bot.wait_for(
        |event| {
            matches!(event, BotEvent::EntitiesRemoved(gone)
                if boxes.iter().all(|id| gone.contains(id)))
        },
        WAIT,
    )
    .await
    .context("waiting for the removal")?;
    bot.disconnect().await?;
    network.shutdown().await
}

/// A free block of five ports in this range, as `--game-ports` takes it. Stay
/// below the ephemeral ports of Linux and macOS, or a listener of another test
/// could take a port of this block at any time.
fn free_ports(range: std::ops::Range<u16>) -> Result<String> {
    let first = range
        .step_by(5)
        .find(|first| {
            (*first..first + 5)
                .all(|port| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok())
        })
        .context("no free block of ports")?;
    Ok(format!("{first}-{}", first + 4))
}

fn template_named<'a>(templates: &'a [Value], name: &str) -> Result<&'a Value> {
    templates
        .iter()
        .find(|t| t["name"] == name)
        .with_context(|| format!("missing {name} template"))
}

/// Start one writable server using the lobby's release and bundled runtime.
async fn writable_server(
    staff: &Client,
    ready: Ready,
    release: &str,
    distro: &str,
) -> Result<Ready> {
    let network = json!(ready.network_id);
    let id = json!({"network_id": network});
    let templates = staff.read::<Vec<Value>>("template.list", &id).await?.output;
    let revisions = template_named(&templates, "lobby")?["revisions"].as_object();
    let mut manifest = revisions
        .and_then(|all| all.values().find(|m| m["content_release"] == release))
        .context("no lobby revision with the release")?
        .clone();
    manifest["distro"] = json!(distro);
    manifest["world"] = json!("writable");
    let input = json!({"network_id": network, "name": "field"});
    let template = replanned(staff, "template.create", input).await?;
    let input = json!({"network_id": network, "template_id": template["id"], "manifest": manifest});
    replanned(staff, "template.publish", input).await?;
    let input = json!({
        "network_id": network, "name": "field", "environment": "dev", "kind": distro,
        "template_id": template["id"], "revision": 1, "policy": {"fixed": {"replicas": 1}},
    });
    let group = replanned(staff, "group.create", input).await?;
    let server = Ready {
        group_id: serde_json::from_value(group["id"].clone())?,
        ..ready
    };
    server
        .until(staff, "the writable server", |row, _| {
            row["phase"] == "ready" && row["runtime"]["release"] == release
        })
        .await?;
    Ok(server)
}

/// Send fresh connections to this group and wait for the proxy to catch up.
async fn route_joins(staff: &Client, ready: &Ready, data: &Path) -> Result<()> {
    let entry = json!({
        "network_id": ready.network_id, "expected_revision": 0,
        "policy": {"rules": [{"name": "ground", "group": ready.group_id}]},
    });
    change(staff, "routing.policy.publish", entry).await?;
    timeout(WAIT, async {
        while status(data).await?.routing_revision != 1 {
            sleep(Duration::from_millis(100)).await;
        }
        anyhow::Ok(())
    })
    .await
    .context("waiting for the route to the writable server")?
}

fn item_model(name: &str) -> String {
    format!(r#"{{"parent":"minecraft:item/paper","credit":"{name}"}}"#)
}

/// Move a stored object away, as a damaged or incomplete disk would. The
/// returned pair restores it.
fn lose_blob(data: &Path, digest: &Value) -> Result<(PathBuf, PathBuf)> {
    let digest = digest.as_str().context("missing digest")?;
    let path = data.join("blobs").join(&digest[..2]).join(&digest[2..]);
    let aside = data.join(format!("lost-{digest}"));
    fs::rename(&path, &aside).with_context(|| format!("losing {}", path.display()))?;
    Ok((aside, path))
}

impl Ready {
    fn group(&self) -> Value {
        json!({"network_id": self.network_id, "group_id": self.group_id})
    }

    async fn follow(&self, staff: &Client, environment: Option<&str>) -> Result<Value> {
        let mut input = self.group();
        input["follow"] = json!(environment);
        change(staff, "group.content.set", input).await
    }

    async fn instances(&self, staff: &Client) -> Result<Vec<Value>> {
        let input = json!({"network_id": self.network_id});
        Ok(staff.read("instance.list", &input).await?.output)
    }

    /// Poll the lobby's instances well below the API request limit until one
    /// matches, and give up early when a content rollout failed.
    async fn until(
        &self,
        staff: &Client,
        what: &str,
        matches: impl Fn(&Value, &Value) -> bool,
    ) -> Result<Value> {
        let mut last = (Vec::new(), Value::Null);
        let found = timeout(Duration::from_secs(240), async {
            loop {
                let rows = self.instances(staff).await?;
                let state = staff.read::<Value>("group.get", &self.group()).await?;
                let group = json!(self.group_id);
                let row = rows
                    .iter()
                    .find(|row| row["group_id"] == group && matches(row, &state.output))
                    .cloned();
                last = (rows, state.output);
                if let Some(row) = row {
                    return Ok::<_, anyhow::Error>(row);
                }
                sleep(Duration::from_millis(1500)).await;
            }
        })
        .await;
        found.with_context(|| format!("waiting for {what}, last seen {last:?}"))?
    }

    /// Wait until the lobby serves this content release and the rollout that
    /// brought it is complete.
    async fn serving_release(&self, staff: &Client, release: &str) -> Result<Value> {
        self.until(staff, &format!("release {release}"), |row, group| {
            matches!(row["phase"].as_str(), Some("ready" | "allocated"))
                && row["content_release"] == release
                && row["runtime"]["release"] == release
                && group["rollout"]["status"] == "completed"
        })
        .await
    }
}

fn engine(ready: &Ready, row: &Value, release: &str) -> Value {
    json!({
        "network_id": ready.network_id, "group_id": ready.group_id,
        "instance_id": row["id"], "generation": row["generation"], "release": release,
    })
}

fn capable(row: &Value, name: &str) -> bool {
    row["runtime"]["capabilities"]
        .as_array()
        .is_some_and(|all| all.iter().any(|c| c == name))
}

/// A player who accepts and applies every offered pack.
fn collector(name: &str) -> BotOptions {
    use atoll_wire::packs::Status;
    let mut options = BotOptions::named(name);
    options.pack_responses = vec![vec![Status::Accepted, Status::Downloaded, Status::Loaded]; 4];
    options
}

/// The controller's own build and publication of a release each leave one
/// audit entry with the account that published or rolled back to it.
async fn automatic_audit(owner: &Client, release: &str) -> Result<()> {
    let audit = async |filter: Value| -> Result<Vec<Value>> {
        let page = owner.read::<Value>("audit.query", &filter).await?.output;
        Ok(page["items"].as_array().cloned().unwrap_or_default())
    };
    let own = audit(json!({"kind": "staff"})).await?;
    let account = &own.first().context("staff audit entries")?["actor"];
    for operation in ["pack.build", "pack.publish"] {
        let rows = audit(json!({"operation": operation, "target": release})).await?;
        ensure!(rows.len() == 1, "{rows:?}");
        ensure!(&rows[0]["actor"] == account, "{rows:?}");
        ensure!(rows[0]["kind"] == "local", "{rows:?}");
        let request = &rows[0]["metadata"]["request"];
        ensure!(request["surface"] == "automatic", "{rows:?}");
        ensure!(request["params"]["release"] == release, "{rows:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_published_item_reaches_the_lobby_and_a_rollback_follows() -> Result<()> {
    use atoll_wire::items::ItemPacket;
    let dir = tempfile::tempdir()?;
    let data = dir.path();
    let password = bootstrap(data, true).await?;
    let (network, ready) = Network::start(data, true).await?;
    let scope = Scope::Network(ready.network_id);
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(scope.clone());
    // The bundled lobby follows the default environment and starts vanilla.
    let state = staff
        .read::<Value>("group.get", &ready.group())
        .await?
        .output;
    ensure!(state["content"]["follow"] == "dev", "{state}");
    let vanilla = ready.instance(&staff, "ready").await?;
    ensure!(vanilla["runtime"]["release"].is_null(), "{vanilla}");
    ensure!(vanilla["content_release"].is_null(), "{vanilla}");
    // The node applies the manifest's distro, and the status names it.
    ensure!(capable(&vanilla, "distro.lobby"), "{vanilla}");
    let directory = data
        .join("node/dev/instances")
        .join(vanilla["id"].as_str().context("instance")?);
    ensure!(!directory.join("data/content.json").exists());

    // Publishing in Kraken is the only step. The controller builds the pack
    // and replaces the lobby.
    let first = publish_font(&staff).await?;
    ready.serving_release(&staff, &first).await?;
    automatic_audit(&owner, &first).await?;
    network.shutdown().await?;

    let (items, coin) = publish_item(data, ready.network_id, "coin")?;
    let (network, ready) = Network::start(data, true).await?;
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(scope);
    let row = ready.serving_release(&staff, &items).await?;
    ensure!(capable(&row, "items"), "{row}");
    let installed = staff
        .read::<Vec<Value>>("item.engine.list", &engine(&ready, &row, &items))
        .await?
        .output;
    ensure!(installed.len() == 1, "{installed:?}");

    let mut bot = Bot::connect(ready.public, collector("Collector"))
        .await
        .context("joining the lobby")?;
    // Deliver once the seat is confirmed and the status shows the player.
    ready.occupied(&staff).await?;
    let row = ready
        .until(&staff, "the player in the status", |row, _| {
            row["phase"] == "allocated" && row["runtime"]["connections"] == 1
        })
        .await?;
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
    let delivered = bot
        .wait_for(
            |event| match event {
                BotEvent::Item(ItemPacket::Slot {
                    window: 0,
                    stack: Some(stack),
                    ..
                }) => custom(stack),
                BotEvent::Item(ItemPacket::Content { window: 0, slots }) => {
                    slots.iter().flatten().any(custom)
                }
                _ => false,
            },
            WAIT,
        )
        .await;
    if let Err(error) = delivered {
        let mut lookup = engine(&ready, &row, &items);
        lookup.as_object_mut().context("lookup")?.remove("release");
        lookup["request"] = queued["request"].clone();
        let status = staff.read::<Value>("item.delivery.get", &lookup).await;
        anyhow::bail!("no custom stack: {error}, {:?}", status.map(|s| s.output));
    }
    // The connection survived the switch to a content server.
    lobby_echo(&ready, &staff, &mut bot, "collected").await?;
    bot.disconnect().await?;

    // A crashed server comes back on the release its node already verified,
    // even though control can no longer hand out one of its artifacts.
    let build = staff
        .read::<Value>("pack.delivery", &json!({"release": items}))
        .await?
        .output;
    ensure!(build["release"] == items.as_str());
    let record = data
        .join("node/dev/instances")
        .join(row["id"].as_str().context("instance")?);
    let cache = atoll_node::managed_content_dir(&record.join("data"), Some(items.parse()?));
    let local: Value = serde_json::from_slice(&fs::read(cache.join("content.json"))?)?;
    ensure!(local["release"] == items.as_str());
    let (aside, path) = lose_blob(data, &local["items"]["registry"])?;
    let kill = |row: &Value| -> Result<()> {
        let generation = row["generation"].as_u64().context("generation")?;
        let status: Value = serde_json::from_slice(&fs::read(
            record.join(generation.to_string()).join("status.json"),
        )?)?;
        let server = u32::try_from(status["pid"].as_u64().context("missing PID")?)?;
        signal(Pid::from_u32(server), Signal::Kill)?;
        Ok(())
    };
    kill(&row)?;
    let restarted = ready
        .until(&staff, "the restarted server", |next, _| {
            next["phase"] == "ready"
                && next["runtime"]["release"] == items.as_str()
                && (&next["generation"], &next["restarts"])
                    != (&row["generation"], &row["restarts"])
        })
        .await?;
    ensure!(capable(&restarted, "items"), "{restarted}");
    fs::rename(aside, path)?;

    // A record from before the Java build existed gets the items later.
    let mut early = local.clone();
    early["items"] = Value::Null;
    fs::write(cache.join("content.json"), serde_json::to_vec(&early)?)?;
    kill(&restarted)?;
    let row = restarted;
    let restarted = ready
        .until(&staff, "the server with late items", |next, _| {
            next["phase"] == "ready"
                && next["runtime"]["release"] == items.as_str()
                && next["generation"] != row["generation"]
        })
        .await?;
    ensure!(capable(&restarted, "items"), "{restarted}");

    // Rolling back in Kraken restores the first release's content as a new
    // release of `dev`. The lobby follows it and no longer has the item.
    let restore = change(
        &staff,
        "kraken.release.restore",
        json!({"release_id": first}),
    )
    .await?;
    let restored = release_submission(&staff, &restore["draft_id"], &restore).await?;
    let row = ready.serving_release(&staff, &restored).await?;
    automatic_audit(&owner, &restored).await?;
    let installed = staff
        .read::<Vec<Value>>("item.engine.list", &engine(&ready, &row, &restored))
        .await?
        .output;
    ensure!(installed.is_empty(), "{installed:?}");
    network.shutdown().await
}

#[tokio::test]
async fn an_unavailable_release_is_reported_and_the_previous_lobby_keeps_serving() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path();
    let password = bootstrap(data, true).await?;
    let (network, ready) = Network::start(data, true).await?;
    let scope = Scope::Network(ready.network_id);
    let staff = ready.studio(&password).await?.with_scope(scope.clone());
    ready.follow(&staff, None).await?;
    network.shutdown().await?;

    // Stage the pack while no group follows, then lose the private registry.
    // Control verifies the release itself, so only the node can notice.
    let (items, _) = publish_item(data, ready.network_id, "coin")?;
    let (network, ready) = Network::start(data, true).await?;
    let staff = ready.studio(&password).await?.with_scope(scope);
    let selection = json!({"release": items});
    let build = change(&staff, "pack.build", selection.clone()).await?;
    change(&staff, "pack.publish", selection).await?;
    let _lost = lose_blob(data, &build["registry"])?;
    let serving = ready.instance(&staff, "ready").await?;
    ready.follow(&staff, Some("dev")).await?;
    let failed = ready
        .until(&staff, "the failed replacement", |row, group| {
            row["content_release"] == items.as_str()
                && row["phase"] == "failed"
                && group["rollout"]["status"] == "rolled_back"
        })
        .await?;
    let reasons: Vec<_> = failed["transitions"]
        .as_array()
        .context("history")?
        .iter()
        .map(|t| t["reason"].as_str().unwrap_or_default())
        .collect();
    ensure!(reasons.contains(&"content_unavailable"), "{reasons:?}");
    // The first lifetime never stopped and still takes players.
    let rows = ready.instances(&staff).await?;
    let old = rows
        .iter()
        .find(|row| row["id"] == serving["id"])
        .context("previous lobby missing")?;
    ensure!(old["phase"] == "ready" && old["generation"] == serving["generation"]);
    let mut bot = Bot::connect(ready.public, BotOptions::named("Visitor")).await?;
    lobby_echo(&ready, &staff, &mut bot, "still here").await?;
    bot.disconnect().await?;
    network.shutdown().await?;

    // A release control itself cannot verify is refused before any rollout,
    // and the group says why.
    let (second, _) = publish_item(data, ready.network_id, "gem")?;
    let model = atoll_store::BlobId::digest(item_model("gem").as_bytes());
    let _model = lose_blob(data, &json!(model))?;
    let (network, ready) = Network::start(data, true).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    ready
        .until(&staff, "the reason on the group", |_, group| {
            group["content"]["blocked"]["release"] == second.as_str()
        })
        .await?;
    network.shutdown().await
}

#[tokio::test]
async fn a_restart_in_the_middle_of_a_content_rollout_recovers_and_finishes_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let (network, ready) = Network::start(dir.path(), true).await?;
    let scope = Scope::Network(ready.network_id);
    let staff = ready.studio(&password).await?.with_scope(scope.clone());
    let release = publish_font(&staff).await?;
    ready
        .until(&staff, "the running rollout", |row, group| {
            row["content_release"] == release.as_str() && group["rollout"]["status"] == "running"
        })
        .await?;
    network.shutdown().await?;

    let (network, ready) = Network::start(dir.path(), true).await?;
    let staff = ready.studio(&password).await?.with_scope(scope);
    ready.serving_release(&staff, &release).await?;
    network.shutdown().await
}

#[tokio::test]
async fn a_lobby_rollout_skips_ports_taken_since_setup() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    let lobby = ready.instance(&staff, "ready").await?;
    // Keep two of the three otherwise unassigned ports busy until the
    // replacement has passed its rollout gates. Only the last one works.
    let mut listeners = (24_580..=24_589)
        .filter_map(|port| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok())
        .take(3)
        .collect::<Vec<_>>();
    ensure!(listeners.len() == 3, "need three loopback ports");
    let mut ports = vec![json!({"first": lobby["port"], "last": lobby["port"]})];
    for listener in &listeners {
        let port = listener.local_addr()?.port();
        ports.push(json!({"first": port, "last": port}));
    }
    replanned(
        &staff,
        "node.ports.set",
        json!({
            "network_id": ready.network_id, "node_id": lobby["node_id"], "ports": ports
        }),
    )
    .await?;
    let spare = listeners
        .pop()
        .context("missing spare")?
        .local_addr()?
        .port();
    let release = publish_font(&staff).await?;
    let replacement = ready.serving_release(&staff, &release).await?;
    ensure!(replacement["port"] == spare, "{replacement}");
    ensure!(replacement["node_id"] == lobby["node_id"]);
    drop(listeners);
    network.shutdown().await
}

#[tokio::test]
async fn server_side_content_needs_no_pack_and_an_arena_group_manages_matches() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let range = free_ports(21_100..21_200)?;
    let (network, ready) =
        Network::start_with_args(dir.path(), true, &["--game-ports", &range]).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    let id = json!({"network_id": ready.network_id});
    let nodes = staff.read::<Vec<Value>>("node.list", &id).await?.output;
    // The automatically chosen ports stay, including the lobby's port.
    let ports = nodes[0]["ports"].as_array().context("no ports")?;
    let (first, last) = range.split_once('-').context("no range")?;
    let added = json!({"first": first.parse::<u16>()?, "last": last.parse::<u16>()?});
    ensure!(
        (5..=33).contains(&ports.len()) && ports.contains(&added),
        "{ports:?}"
    );

    change(&staff, "kraken.schema.install_builtins", json!({})).await?;
    let release = publish_entry(
        &staff,
        "hub:welcome",
        "atoll.message",
        json!({
            "locales": {"network_default": "en", "required": ["en"]}, "placeholders": {},
            "text": {"translations": {"en": "Welcome"}, "packaged": "Welcome"},
        }),
    )
    .await?;
    let row = ready.serving_release(&staff, &release).await?;
    ensure!(!capable(&row, "items"), "{row}");
    let mut bot = Bot::connect(ready.public, BotOptions::named("Plain")).await?;
    let mut offered = false;
    ready.occupied(&staff).await?;
    bot.chat("no pack").await?;
    bot.wait_for(
        |event| {
            offered |= matches!(event, BotEvent::PackPush { .. });
            matches!(event, BotEvent::Chat { text, .. } if text.contains("no pack"))
        },
        WAIT,
    )
    .await?;
    ensure!(!offered, "a release without visual content offered a pack");
    bot.disconnect().await?;

    // The arena reuses the lobby's bundled runtime under another distro.
    let templates = staff.read::<Vec<Value>>("template.list", &id).await?.output;
    let mut manifest = template_named(&templates, "lobby")?["revisions"]["1"].clone();
    manifest["distro"] = json!("arena");
    manifest["capacity"] = json!({"players": 8, "matches": 1});
    let network_id = &id["network_id"];
    let template = replanned(
        &staff,
        "template.create",
        json!({"network_id": network_id, "name": "duels"}),
    )
    .await?;
    replanned(
        &staff,
        "template.publish",
        json!({"network_id": network_id, "template_id": template["id"], "manifest": manifest}),
    )
    .await?;
    let group = replanned(
        &staff,
        "group.create",
        json!({
            "network_id": network_id, "name": "duels", "environment": "dev", "kind": "arena",
            "template_id": template["id"], "revision": 1, "policy": {"fixed": {"replicas": 1}},
        }),
    )
    .await?;
    let arena = Ready {
        group_id: serde_json::from_value(group["id"].clone())?,
        ..ready
    };
    let row = arena
        .until(&staff, "the arena", |row, _| {
            row["phase"] == "ready" && !row["runtime"]["arena"].is_null()
        })
        .await?;
    ensure!(capable(&row, "distro.arena"), "{row}");
    let mut input = arena.group();
    input["instance_id"] = row["id"].clone();
    input["generation"] = row["generation"].clone();
    replanned(&staff, "arena.match.create", input)
        .await
        .context("opening a match on the arena")?;
    arena
        .until(&staff, "the open match", |row, _| {
            row["runtime"]["arena"]["matches"]
                .as_array()
                .is_some_and(|all| all.len() == 1)
        })
        .await?;
    network.shutdown().await
}

/// The payload of an entry, given the IDs of the entries before it.
type Payload<'a> = &'a dyn Fn(&[Value]) -> Value;

/// Publish several entries in one release. Each payload may name the entries
/// before it by their position.
async fn publish_entries(
    staff: &Client,
    entries: &[(&str, &str, Payload<'_>)],
) -> Result<(String, Vec<Value>)> {
    let name = json!({"environment": "dev", "name": "Shop"});
    let created = change(staff, "kraken.draft.create", name).await?;
    let draft = &created["draft_id"];
    let mut ids = Vec::new();
    for (key, schema, payload) in entries {
        let version = match *schema {
            "atoll.menu"
            | "atoll.furniture"
            | "atoll.scene"
            | "atoll.sound_emitter"
            | "atoll.hologram" => 2,
            "atoll.npc" => 4,
            _ => 1,
        };
        let added = change(
            staff,
            "kraken.draft.add",
            json!({
                "draft_id": draft, "expected": ids.len(), "key": key, "schema": schema,
                "version": version, "payload": payload(&ids),
            }),
        )
        .await
        .with_context(|| format!("adding {key}"))?;
        ids.push(added["entry_id"].clone());
    }
    let submitted = change(
        staff,
        "kraken.review.request",
        json!({"draft_id": draft, "expected": ids.len()}),
    )
    .await?;
    let release = release_submission(staff, draft, &submitted).await?;
    Ok((release, ids))
}

/// The window's ID, state and the name in its first slot.
async fn page(bot: &mut Bot) -> Result<(i32, i32, String)> {
    use atoll_wire::menus::WindowPacket;

    let event = bot
        .wait_for(
            |e| matches!(e, BotEvent::Window(WindowPacket::Content { window, .. }) if *window != 0),
            WAIT,
        )
        .await?;
    let BotEvent::Window(WindowPacket::Content {
        window,
        state,
        slots,
        ..
    }) = event
    else {
        anyhow::bail!("no window");
    };
    let name = slots.first().and_then(|slot| slot.as_ref()?.name.clone());
    Ok((window, state, name.unwrap_or_default()))
}

// Step 40: the count of a group covers all of its servers. A bot joins the
// other server, and the page that is open on the first one changes.
#[tokio::test]
async fn an_open_page_counts_the_players_on_every_server_of_the_group() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let (network, ready) = Network::start(dir.path(), true).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    for schemas in ["install_packs", "install_interactions"] {
        change(&staff, &format!("kraken.schema.{schemas}"), json!({})).await?;
    }
    let text = |text: &str| json!({"translations": {}, "packaged": text});
    let item =
        |_: &[Value]| json!({"display_name": [{"text": "Gem"}], "material": "minecraft:emerald"});
    let menu = |ids: &[Value]| {
        json!({"locales": {"network_default": "en", "required": []},
            "pages": [{"title": text("Group"), "rows": 1, "slots": [{"index": 0, "item": ids[0],
                "label": text("<server_online:int> of <group_online:int>"), "action": null}]}]})
    };
    let (release, ids) = publish_entries(
        &staff,
        &[
            ("hub:gem", "atoll.item", &item),
            ("hub:menu", "atoll.menu", &menu),
        ],
    )
    .await?;
    ready.serving_release(&staff, &release).await?;
    ready.scale(&staff, 2).await?;
    let rows = timeout(WAIT, async {
        loop {
            let rows = ready.instances(&staff).await?;
            if rows.iter().filter(|row| row["phase"] == "ready").count() == 2 {
                return anyhow::Ok(rows);
            }
            sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .context("waiting for two lobbies")??;

    let mut bot = Bot::connect(ready.public, collector("Viewer")).await?;
    let home = located(&staff, "Viewer").await?["server"].clone();
    let row = rows
        .iter()
        .find(|row| row["id"] == home)
        .context("the player's server is not in the group")?;
    let mut open = ready.group();
    open["instance_id"] = home.clone();
    open["generation"] = row["generation"].clone();
    open["player"] = json!(bot.uuid());
    open["menu"] = ids[1].clone();
    on_arrival(&staff, "menu.open", open).await?;
    while page(&mut bot).await?.2 != "1 of 1" {}

    // Placement spreads players over the lobbies. Find one on the other.
    let (mut here, mut others) = (1, Vec::new());
    loop {
        ensure!(others.len() < 4, "every player joined the same lobby");
        let name = format!("Other{}", others.len());
        others.push(Bot::connect(ready.public, collector(&name)).await?);
        if located(&staff, &name).await?["server"] != home {
            break;
        }
        here += 1;
    }
    let expected = format!("{here} of {}", others.len() + 1);
    while page(&mut bot).await?.2 != expected {}
    network.shutdown().await
}

/// A transfer destination with the lobby's own runtime and world, initially stopped.
async fn arcade_group(staff: &Client, ready: &Ready) -> Result<Ready> {
    let id = json!({"network_id": ready.network_id});
    let templates = staff.read::<Vec<Value>>("template.list", &id).await?.output;
    let manifest = template_named(&templates, "lobby")?["revisions"]["1"].clone();
    let template = replanned(
        staff,
        "template.create",
        json!({"network_id": ready.network_id, "name": "arcade"}),
    )
    .await?;
    replanned(
        staff,
        "template.publish",
        json!({"network_id": ready.network_id, "template_id": template["id"], "manifest": manifest}),
    )
    .await?;
    let group = replanned(
        staff,
        "group.create",
        json!({
            "network_id": ready.network_id, "name": "arcade", "environment": "dev", "kind": "lobby",
            "template_id": template["id"], "revision": 1, "policy": {"fixed": {"replicas": 0}},
        }),
    )
    .await?;
    Ok(Ready {
        group_id: serde_json::from_value(group["id"].clone())?,
        ..ready.clone()
    })
}

// Step 40: every action that leaves the game, on a deployed network.
#[tokio::test]
async fn a_menu_shows_the_network_and_moves_scales_and_equips_a_player() -> Result<()> {
    use atoll_wire::menus::{ClickMode, WindowPacket};

    /// Click a slot and wait for the new contents and for a chat line with one
    /// of these texts, in any order. Returns which text it was.
    async fn click(
        bot: &mut Bot,
        slot: i16,
        seen: &mut (i32, i32, String),
        texts: &[&str],
    ) -> Result<usize> {
        bot.click_window(seen.0, seen.1, slot, 0, ClickMode::Pickup)
            .await?;
        let heard = |line: &str| texts.iter().position(|text| line.contains(text));
        let (mut updated, mut told) = (false, None);
        loop {
            if let (true, Some(told)) = (updated, told) {
                return Ok(told);
            }
            let event = bot
                .wait_for(
                    |e| match e {
                        BotEvent::SystemMessage(line) => heard(line).is_some(),
                        BotEvent::Window(WindowPacket::Content { window, .. }) => *window != 0,
                        _ => false,
                    },
                    WAIT,
                )
                .await
                .with_context(|| format!("slot {slot}, waiting for {texts:?}"))?;
            match event {
                BotEvent::SystemMessage(line) => told = heard(&line),
                BotEvent::Window(WindowPacket::Content { window, state, .. }) => {
                    (seen.0, seen.1) = (window, state);
                    updated = true;
                }
                _ => {}
            }
        }
    }

    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let first = (21_000_u16..21_100)
        .step_by(5)
        .find(|first| {
            (*first..first + 5)
                .all(|port| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok())
        })
        .context("no free block of ports")?;
    let range = format!("{first}-{}", first + 4);
    let (network, ready) =
        Network::start_with_args(dir.path(), true, &["--game-ports", &range]).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    for schemas in ["install_packs", "install_interactions", "install_gameplay"] {
        change(&staff, &format!("kraken.schema.{schemas}"), json!({})).await?;
    }

    let arcade = arcade_group(&staff, &ready).await?;

    let text = |text: &str| json!({"translations": {}, "packaged": text});
    let target = arcade.group_id;
    let settings = |_: &[Value]| json!({"routes": {"arcade": target}});
    let item = |_: &[Value]| {
        json!({"display_name": [{"text": "Gem"}], "material": "minecraft:emerald",
            "components": {"max_stack_size": 16}})
    };
    let kit = |ids: &[Value]| {
        json!({"inventory_slots": 9, "cooldown_seconds": 600, "entries": [
            {"id": "kitentry_01J00000000000000000000001", "slot": 0, "item": ids[1], "quantity": 4}]})
    };
    let menu = |ids: &[Value]| {
        let slot = |index: u8, label: &str, action: Value| json!({"index": index, "item": ids[1], "label": text(label), "action": action});
        json!({"locales": {"network_default": "en", "required": []},
            "pages": [{"title": text("Network"), "rows": 1, "slots": [
                slot(0, "<online:int> online", Value::Null),
                slot(1, "Arcade", json!({"kind": "transfer", "network": ids[0], "route": "arcade"})),
                slot(2, "Open the arcade", json!({"kind": "run_operation",
                    "operation": "group.scale", "parameters": {"replicas": 1}})),
                slot(3, "Starter kit", json!({"kind": "give_kit", "kit": ids[2]}))]}]})
    };
    let (release, ids) = publish_entries(
        &staff,
        &[
            ("hub:network", "atoll.network_settings", &settings),
            ("hub:gem", "atoll.item", &item),
            ("hub:starter", "atoll.kit", &kit),
            ("hub:menu", "atoll.menu", &menu),
        ],
    )
    .await?;
    let row = ready.serving_release(&staff, &release).await?;

    let mut bot = Bot::connect(ready.public, collector("Viewer")).await?;
    ready.occupied(&staff).await?;
    let lobby = located(&staff, "Viewer").await?["server"].clone();
    ensure!(lobby == row["id"], "{lobby} {row}");
    let mut open = ready.group();
    open["instance_id"] = row["id"].clone();
    open["generation"] = row["generation"].clone();
    open["player"] = json!(bot.uuid());
    open["menu"] = ids[3].clone();
    on_arrival(&staff, "menu.open", open).await?;
    let mut seen = page(&mut bot).await?;
    while seen.2 != "1 online" {
        // The values can be from the moment before this player joined.
        ensure!(
            ["– online", "0 online"].contains(&seen.2.as_str()),
            "{seen:?}"
        );
        seen = page(&mut bot).await?;
    }
    // The open page follows a player who joins the network.
    let other = Bot::connect(ready.public, collector("Other")).await?;
    while seen.2 != "2 online" {
        seen = page(&mut bot).await?;
    }

    click(&mut bot, 3, &mut seen, &["You received the kit"]).await?;
    click(&mut bot, 3, &mut seen, &["You can get this kit again in"]).await?;

    // The group has no server, so the player stays and reads why.
    click(&mut bot, 1, &mut seen, &["not available right now"]).await?;

    // Naming the operation in a release does not approve it.
    click(&mut bot, 2, &mut seen, &["not enabled on this network"]).await?;
    let approval = json!({"operation": "group.scale", "action": {
        "capability": "network.scale", "fixed": {"group_id": arcade.group_id},
        "bind": {"network_id": "network"},
        "parameters": {"replicas": {"kind": "integer", "min": 0, "max": 1}}}});
    change(&staff, "menu.actions.approve", approval).await?;
    click(&mut bot, 2, &mut seen, &["Done."]).await?;
    let started = arcade
        .until(&staff, "the arcade server", |row, _| {
            row["phase"] == "ready"
        })
        .await?;

    // The proxy learns about a ready server a moment later than the staff API.
    // Until then the click is refused with the reason read above. The switch
    // closes the window, so the last click gets no answer on this server.
    let deadline = Instant::now() + WAIT;
    while located(&staff, "Viewer").await?["server"] != started["id"] {
        ensure!(Instant::now() < deadline, "the player never arrived");
        bot.click_window(seen.0, seen.1, 1, 0, ClickMode::Pickup)
            .await?;
        sleep(Duration::from_secs(3)).await;
    }
    other.disconnect().await?;
    bot.disconnect().await?;
    network.shutdown().await
}

/// Open the network menu for a player in the lobby and click its first slot
/// until the player is on the group's server.
async fn travel(
    staff: &Client,
    lobby: &Ready,
    menu: &Value,
    to: &Value,
    bot: &mut Bot,
    name: &str,
) -> Result<()> {
    use atoll_wire::menus::ClickMode;

    let row = lobby
        .until(staff, "a lobby with players", |row, _| {
            row["phase"] == "allocated"
        })
        .await?;
    ensure!(located(staff, name).await?["server"] == row["id"], "{row}");
    let mut open = lobby.group();
    open["instance_id"] = row["id"].clone();
    open["generation"] = row["generation"].clone();
    open["player"] = json!(bot.uuid());
    open["menu"] = menu.clone();
    on_arrival(staff, "menu.open", open).await?;
    let (window, state, _) = page(bot).await?;
    // The proxy learns about a ready server a moment later than the staff API.
    let deadline = Instant::now() + WAIT;
    while located(staff, name).await?["server"] != *to {
        ensure!(Instant::now() < deadline, "{name} never arrived");
        bot.click_window(window, state, 0, 0, ClickMode::Pickup)
            .await?;
        sleep(Duration::from_secs(3)).await;
    }
    Ok(())
}

/// The clickable box of the only piece in view.
async fn piece(bot: &mut Bot) -> Result<i32> {
    use atoll_testkit::InteractionChange::{Sized, Spawned};

    let seen = until(bot, |seen| {
        matches!(seen.last(), Some(BotEvent::Interaction(Sized(..))))
    })
    .await?;
    let ids: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            BotEvent::Interaction(Spawned(id, _)) => Some(*id),
            _ => None,
        })
        .collect();
    ensure!(ids.len() == 1, "{ids:?}");
    Ok(ids[0])
}

/// Look at the middle of a block.
async fn aim(bot: &mut Bot, block: [i32; 3]) -> Result<()> {
    let eye = bot.position();
    let to = |axis: usize| f64::from(block[axis]) + 0.5 - eye[axis];
    let eyes = if bot.sneaking() { 1.27 } else { 1.62 };
    let (x, y, z) = (to(0), to(1) - eyes, to(2));
    let yaw = (-x).atan2(z).to_degrees();
    let pitch = -y.atan2(x.hypot(z)).to_degrees();
    bot.look(yaw as f32, pitch as f32).await?;
    Ok(())
}

/// Sit down, check the optional menu and stand up again with the sneak key,
/// which stays held. Return the height of the actual seat above the floor.
async fn sit_and_stand(
    bot: &mut Bot,
    cell: [i32; 3],
    shown: i32,
    menu: Option<&str>,
) -> Result<f64> {
    use atoll_wire::menus::WindowPacket;

    let own = bot.entity_id();
    aim(bot, cell).await?;
    bot.interact(shown).await?;
    let sits = |event: &BotEvent| match event {
        BotEvent::Passengers { vehicle, riders } if riders.contains(&own) => Some(*vehicle),
        _ => None,
    };
    let seat = |seen: &[BotEvent]| {
        let vehicle = seen.iter().find_map(sits)?;
        seen.iter().find_map(|event| match event {
            BotEvent::DisplaySpawned {
                entity_id,
                position,
                ..
            } if *entity_id == vehicle => Some((vehicle, position[1] - f64::from(cell[1]))),
            _ => None,
        })
    };
    let seen = until(bot, |seen| {
        let opened = |event: &BotEvent| matches!(event, BotEvent::Window(WindowPacket::Open { title, .. }) if Some(title.as_str()) == menu);
        (menu.is_none() || seen.iter().any(opened)) && seat(seen).is_some()
    })
    .await
    .context("sitting down")?;
    let gone = |event: &BotEvent, id: i32| matches!(event, BotEvent::EntitiesRemoved(ids) if ids.contains(&id));
    ensure!(!seen.iter().any(|event| gone(event, shown)), "it turned");
    let (seat, height) = seat(&seen).context("no seat")?;
    bot.input(SNEAK).await?;
    let seen = until(bot, |seen| {
        // The way back to where the bot stood comes as a new position.
        seen.iter().any(|event| gone(event, seat))
            && seen
                .iter()
                .any(|event| matches!(event, BotEvent::PositionSync { .. }))
    })
    .await
    .context("standing up")?;
    ensure!(!seen.iter().any(|event| gone(event, shown)), "it turned");
    Ok(height)
}

/// Turn a piece by one step, while sneaking with an empty hand. A client sees
/// its boxes go and new ones come. Returns the new one.
async fn turn(bot: &mut Bot, cell: [i32; 3], shown: i32) -> Result<i32> {
    use atoll_testkit::InteractionChange::Spawned;

    ensure!(bot.sneaking(), "the bot does not sneak");
    aim(bot, cell).await?;
    let mut seen = Vec::new();
    let turned = timeout(WAIT, async {
        // The server takes a use shortly after another one for the same press.
        // Once the piece turned, this box is gone and a use of it does nothing.
        let mut presses = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = presses.tick() => bot.interact(shown).await?,
                event = bot.events().recv() => seen.push(event?),
            }
            let gone = seen
                .iter()
                .any(|e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&shown)));
            let new = seen.iter().find_map(|event| match event {
                BotEvent::Interaction(Spawned(id, _)) => Some(*id),
                _ => None,
            });
            if let (true, Some(new)) = (gone, new) {
                return anyhow::Ok(new);
            }
        }
    })
    .await;
    turned.with_context(|| format!("turning the piece, saw {seen:?}"))?
}

/// One persistent group, its route from the lobby and a placeable stool.
struct Survival {
    world: Ready,
    server: Value,
    release: String,
    ids: Vec<Value>,
}

async fn survival_with_stool(
    ready: &Ready,
    staff: &Client,
    fast_checkpoints: Option<&Path>,
) -> Result<Survival> {
    let id = json!({"network_id": ready.network_id});
    for schemas in ["install_packs", "install_interactions", "install_gameplay"] {
        change(staff, &format!("kraken.schema.{schemas}"), json!({})).await?;
    }

    // The lobby's runtime also runs the survival profile. Its worlds persist.
    let templates = staff.read::<Vec<Value>>("template.list", &id).await?.output;
    let mut manifest = template_named(&templates, "lobby")?["revisions"]["1"].clone();
    manifest["distro"] = json!("survival");
    manifest["world"] = json!("writable");
    if let Some(data) = fast_checkpoints {
        // The restored lobby and this server fit together in steady state,
        // but their combined startup peaks exceed the host's 2048 MiB.
        manifest["resources"]["startup"]["memory_mib"] = json!(1536);
        // Pin a short interval on this template only. Keep the network's
        // forwarding, flat terrain and all other server settings.
        let blobs = atoll_store::BlobStore::open(data)?;
        let mut config = blobs.get(serde_json::from_value(manifest["configuration"].clone())?)?;
        config.extend_from_slice(b"\n[server.storage]\ncheckpoint_seconds = 2\n");
        manifest["configuration"] = json!(blobs.put(&config)?);
    }
    let template = replanned(
        staff,
        "template.create",
        json!({"network_id": ready.network_id, "name": "survival"}),
    )
    .await?;
    replanned(
        staff,
        "template.publish",
        json!({"network_id": ready.network_id, "template_id": template["id"], "manifest": manifest}),
    )
    .await?;
    // The restore drill publishes an entry before this. The new lobby for it
    // and this server do not fit on the host at the same time.
    let group = placed(
        staff,
        "group.create",
        json!({
            "network_id": ready.network_id, "name": "survival", "environment": "dev",
            "kind": "survival", "template_id": template["id"], "revision": 1,
            "policy": {"fixed": {"replicas": 1}},
        }),
    )
    .await?;
    let world = Ready {
        group_id: serde_json::from_value(group["id"].clone())?,
        ..ready.clone()
    };
    let mut follow = world.group();
    follow["follow"] = json!("dev");
    follow["accept_replacement"] = json!(true);
    replanned(staff, "group.content.set", follow).await?;

    let sides = json!({"texture": 0, "uv": [0, 0, 16, 16]});
    let mut texture = Vec::new();
    let mut encoder = png::Encoder::new(&mut texture, 16, 16);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[180; 16 * 16 * 4])?;
    writer.finish()?;
    register(staff, "demo:textures/wood.png", "texture", texture).await?;
    let project = serde_json::to_vec(&json!({
        "meta": {"format_version": "5.0"}, "resolution": {"width": 16, "height": 16},
        "textures": [{"id": "skin", "name": "wood.png", "relative_path": "textures/wood.png",
                      "uv_width": 16, "uv_height": 16}],
        "outliner": [{"uuid": "base", "name": "base", "origin": [8, 0, 8], "children": ["cube"]}],
        "elements": [{"uuid": "cube", "from": [0, 0, 0], "to": [16, 16, 16], "origin": [8, 0, 8],
                      "faces": {"north": sides, "south": sides}}],
    }))?;
    let model = register(staff, "demo:stool.bbmodel", "blockbench", project).await?;
    let text = |text: &str| json!({"translations": {}, "packaged": text});
    let target = group["id"].clone();
    let settings = |_: &[Value]| json!({"routes": {"survival": target}});
    let item = |_: &[Value]| {
        json!({"display_name": [{"text": "Stool"}], "material": "minecraft:paper",
            "components": {"max_stack_size": 16}})
    };
    let menu = |title: &str, ids: &[Value], action: Value| {
        json!({"locales": {"network_default": "en", "required": []},
            "pages": [{"title": text(title), "rows": 1, "slots": [
                {"index": 0, "item": ids[1], "label": text("Stool"), "action": action}]}]})
    };
    let network_menu = |ids: &[Value]| {
        let action = json!({"kind": "transfer", "network": ids[0], "route": "survival"});
        menu("Network", ids, action)
    };
    let board = |ids: &[Value]| menu("Board", ids, Value::Null);
    let stool = |ids: &[Value]| {
        json!({"item": ids[1], "on_use": {"kind": "open_menu", "menu": ids[3]}, "shape": {
            "model": {"path": model["path"], "hash": model["hash"]}, "rotation": "cardinal",
            "collision_boxes": [{"min": [-0.5, 0, -0.5], "max": [0.5, 1, 0.5]}],
            "seats": [{"position": [0, 0.5, 0], "yaw": 0}]}})
    };
    let (release, ids) = publish_entries(
        staff,
        &[
            ("hub:network", "atoll.network_settings", &settings),
            ("demo:stool_item", "atoll.item", &item),
            ("hub:menu", "atoll.menu", &network_menu),
            ("hub:board", "atoll.menu", &board),
            ("demo:stool", "atoll.furniture", &stool),
        ],
    )
    .await?;
    ready.serving_release(staff, &release).await?;
    let server = world.serving_release(staff, &release).await?;
    ensure!(capable(&server, "distro.survival"), "{server}");
    Ok(Survival {
        world,
        server,
        release,
        ids,
    })
}

fn stools(id: &Value, event: &BotEvent, count: u8) -> bool {
    use atoll_wire::items::ItemPacket;

    let custom = |stack: &atoll_wire::items::SlotStack| {
        stack.count == count
            && stack
                .component("minecraft:custom_data")
                .is_some_and(|data| id.as_str().is_some_and(|id| data.contains(id)))
    };
    match event {
        BotEvent::Item(ItemPacket::Slot {
            window: 0,
            stack: Some(stack),
            ..
        }) => custom(stack),
        BotEvent::Item(ItemPacket::Content { window: 0, slots }) => {
            slots.iter().flatten().any(custom)
        }
        _ => false,
    }
}

async fn place_stool(
    owner: &Client,
    staff: &Client,
    survival: &Survival,
    builder: &mut Bot,
) -> Result<([i32; 3], i32)> {
    let Survival {
        world,
        server,
        release,
        ids,
    } = survival;
    // Everything happens in the protected spawn, where operators build.
    let mut command = world.group();
    command["instance_id"] = server["id"].clone();
    command["generation"] = server["generation"].clone();
    command["command"] = json!("op Builder");
    change(owner, "instance.console.send", command).await?;
    let mut give = engine(world, server, release);
    give["player"] = json!(builder.uuid());
    give["id"] = ids[1].clone();
    give["count"] = json!(1);
    change(staff, "item.deliver", give).await?;
    builder
        .wait_for(|event| stools(&ids[1], event, 1), WAIT)
        .await
        .context("waiting for the item")?;

    let [x, y, z] = builder.position().map(|v| v.floor() as i32);
    let cell = [x + 2, y, z];
    aim(builder, [x + 2, y - 1, z]).await?;
    builder.use_item_on([x + 2, y - 1, z], 1).await?;
    let shown = piece(builder).await.context("placing the stool")?;
    Ok((cell, shown))
}

/// The report belongs to this generation and can lag a change by a few seconds.
async fn furniture(staff: &Client, input: &Value, count: usize) -> Result<Vec<Value>> {
    timeout(WAIT, async {
        loop {
            match staff.read::<Value>("furniture.list", input).await {
                Err(error) if error.code == ErrorCode::NotFound => {}
                Err(error) => return Err(error.into()),
                Ok(page) => {
                    let pieces = page.output["pieces"].as_array().context("pieces")?;
                    if pieces.len() == count && pieces.iter().all(|p| p["state"] == "ready") {
                        return Ok(pieces.clone());
                    }
                }
            }
            sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .with_context(|| format!("waiting for the report of {count} pieces of furniture"))?
}

// Step 38 (CT-030, CT-031): publish a stool, place it on a survival server,
// kill that server and find the piece there once.
#[tokio::test]
async fn furniture_survives_a_hard_stop_of_its_server() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path();
    let password = bootstrap(data, true).await?;
    let range = free_ports(23_600..23_650)?;
    let (network, ready) = Network::start_with_args(data, true, &["--game-ports", &range]).await?;
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(Scope::Network(ready.network_id));
    let survival = survival_with_stool(&ready, &staff, None).await?;
    let Survival {
        world,
        server,
        release,
        ids,
    } = &survival;
    let stools = |event: &BotEvent, count| stools(&ids[1], event, count);

    let mut builder = Bot::connect(ready.public, collector("Builder")).await?;
    travel(
        &staff,
        &ready,
        &ids[2],
        &server["id"],
        &mut builder,
        "Builder",
    )
    .await?;
    // The writer cannot be drained for an upgrade whose credentials are missing.
    // Prove the same player can still use the same world after the refusal.
    let id = json!({"network_id": ready.network_id});
    let templates = staff.read::<Vec<Value>>("template.list", &id).await?.output;
    let current = templates
        .iter()
        .find(|t| t["name"] == "survival")
        .context("survival template")?;
    let revision = server["revision"].as_u64().context("writer revision")?;
    let mut replacement = current["revisions"][revision.to_string()].clone();
    replacement["secrets"] = json!(["database"]);
    let published = replanned(
        &staff,
        "template.publish",
        json!({
            "network_id": ready.network_id, "template_id":current["id"], "manifest":replacement
        }),
    )
    .await?;
    let mut rollout = world.group();
    rollout["expected_revision"] = json!(revision);
    rollout["revision"] = published["revision"].clone();
    rollout["settings"] = json!({"canary":1, "batch":1, "migration":"restore_required",
        "limits":{"max_startup_seconds":120, "max_tick_ns":50000000,
        "max_rss_bytes":1073741824, "min_tps_milli":18000}});
    let error = staff
        .plan("group.rollout.begin", &rollout)
        .await
        .unwrap_err();
    ensure!(
        error.message.contains("survival") && error.message.contains("database"),
        "{error}"
    );
    builder.chat("still building").await?;
    builder
        .wait_for(
            |event| matches!(event, BotEvent::Chat { text, .. } if text.contains("still building")),
            WAIT,
        )
        .await?;
    let mut guest = Bot::connect(ready.public, collector("Guest")).await?;
    travel(&staff, &ready, &ids[2], &server["id"], &mut guest, "Guest").await?;
    let (cell, shown) = place_stool(&owner, &staff, &survival, &mut builder).await?;
    let [x, y, z] = builder.position().map(|v| v.floor() as i32);
    ensure!(piece(&mut guest).await? == shown, "two pieces");
    // A use sits down, and the same use while sneaking turns the piece.
    sit_and_stand(&mut builder, cell, shown, Some("Board")).await?;
    let turned = turn(&mut builder, cell, shown).await?;
    builder.input(0).await?;

    // The guest may sit on it but gets neither the piece nor through it.
    let target = piece(&mut guest).await?;
    ensure!(target == turned, "{target} is not {turned}");
    sit_and_stand(&mut guest, cell, target, Some("Board"))
        .await
        .context("the guest")?;
    guest.input(0).await?;
    aim(&mut guest, cell).await?;
    guest.attack(target).await?;
    guest
        .wait_for(
            |e| matches!(e, BotEvent::SystemMessage(text) if text == "This belongs to another player."),
            WAIT,
        )
        .await?;
    let _ = guest
        .move_to(f64::from(cell[0]) + 0.5, f64::from(y), f64::from(z) + 0.5)
        .await;
    while guest.position()[0] + 0.3 > f64::from(cell[0]) + 0.001 {
        guest
            .wait_for(|e| matches!(e, BotEvent::PositionSync { .. }), WAIT)
            .await
            .context("the guest walked into the stool")?;
    }

    // Kill the server while both are on it. Nothing gets a chance to save.
    let record = data
        .join("node/dev/instances")
        .join(server["id"].as_str().context("instance")?)
        .join(
            server["generation"]
                .as_u64()
                .context("generation")?
                .to_string(),
        );
    let status: Value = serde_json::from_slice(&fs::read(record.join("status.json"))?)?;
    let pid = u32::try_from(status["pid"].as_u64().context("missing PID")?)?;
    signal(Pid::from_u32(pid), Signal::Kill)?;
    let _ = builder.disconnect().await;
    let _ = guest.disconnect().await;
    let restarted = world
        .until(&staff, "the restarted server", |next, _| {
            next["phase"] == "ready"
                && next["runtime"]["release"] == release.as_str()
                && (&next["generation"], &next["restarts"])
                    != (&server["generation"], &server["restarts"])
        })
        .await?;
    ensure!(restarted["id"] == server["id"], "{restarted}");

    let mut builder = Bot::connect(ready.public, collector("Builder")).await?;
    travel(
        &staff,
        &ready,
        &ids[2],
        &server["id"],
        &mut builder,
        "Builder",
    )
    .await?;
    let shown = piece(&mut builder).await.context("after the hard stop")?;
    aim(&mut builder, cell).await?;
    builder.attack(shown).await?;
    let seen = until(&mut builder, |seen| {
        let gone =
            |e: &BotEvent| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&shown));
        seen.iter().any(gone) && seen.iter().any(|event| stools(event, 1))
    })
    .await
    .context("removing the stool")?;
    ensure!(!seen.iter().any(|event| stools(event, 2)), "two items");

    // Staff see the next piece and take it away without a click.
    aim(&mut builder, [x + 2, y - 1, z]).await?;
    builder.use_item_on([x + 2, y - 1, z], 1).await?;
    piece(&mut builder).await.context("placing it again")?;
    let mut input = world.group();
    input["instance_id"] = restarted["id"].clone();
    input["generation"] = restarted["generation"].clone();
    let pieces = furniture(&staff, &input, 1).await?;
    ensure!(pieces[0]["cell"] == json!(cell), "{pieces:?}");
    ensure!(pieces[0]["owner"] == json!(builder.uuid()), "{pieces:?}");
    ensure!(pieces[0]["known"] == true && pieces[0]["kind"] == ids[4]);
    let mut remove = input.clone();
    remove["target"] = json!({"kind": ids[4]});
    change(&staff, "furniture.remove", remove).await?;
    builder
        .wait_for(|event| stools(event, 1), WAIT)
        .await
        .context("the item of the removed piece")?;
    furniture(&staff, &input, 0).await?;
    builder.disconnect().await?;
    network.shutdown().await
}

/// Wait until the bot sees an NPC with this name and a text with these lines.
/// Returns the NPC's entity and the texture of its skin, which the server sends
/// once the player has the pack.
async fn cast(bot: &mut Bot, name: &str, lines: &str) -> Result<(i32, String)> {
    use atoll_wire::figures::FigurePacket;

    let (mut npc, mut skins, mut read) = (None, HashMap::new(), false);
    loop {
        if let (Some(entity), true) = (npc, read)
            && let Some(skin) = skins.remove(&entity)
        {
            return Ok((entity, skin));
        }
        let event = bot
            .wait_for(
                |e| matches!(e, BotEvent::Figure(FigurePacket::Data { .. })),
                WAIT,
            )
            .await
            .with_context(|| format!("waiting for {name} ({npc:?}) and {lines:?} ({read})"))?;
        if let BotEvent::Figure(FigurePacket::Data { entity, data }) = event {
            if data.name.as_deref() == Some(name) {
                npc = Some(entity);
            }
            read |= data.text.as_deref() == Some(lines);
            if let Some(Some(skin)) = data.skin {
                skins.insert(entity, skin);
            }
        }
    }
}

/// Click an NPC and read its dialogue: the text, and each reply with the ID
/// that its button sends.
async fn talk(bot: &mut Bot, npc: i32) -> Result<(String, Vec<(String, String)>)> {
    use atoll_wire::figures::FigurePacket;

    bot.interact(npc).await?;
    let event = bot
        .wait_for(
            |e| matches!(e, BotEvent::Figure(FigurePacket::Dialog(_))),
            WAIT,
        )
        .await
        .context("waiting for the dialogue")?;
    let BotEvent::Figure(FigurePacket::Dialog(screen)) = event else {
        anyhow::bail!("no dialogue");
    };
    Ok((screen.text, screen.buttons))
}

// Step 49: an NPC and a hologram at a place of the lobby's template. Two
// players read them in their own languages, and a reply runs an operation
// only after the network approved it.
#[tokio::test]
async fn an_npc_in_the_lobby_talks_and_runs_an_approved_operation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let range = free_ports(22_100..22_200)?;
    let (network, ready) =
        Network::start_with_args(dir.path(), true, &["--game-ports", &range]).await?;
    let scope = Scope::Network(ready.network_id);
    let staff = ready.studio(&password).await?.with_scope(scope);
    let id = json!({"network_id": ready.network_id});
    for schemas in ["install_packs", "install_interactions"] {
        change(&staff, &format!("kraken.schema.{schemas}"), json!({})).await?;
    }
    let mut image = Vec::new();
    let mut encoder = png::Encoder::new(&mut image, 64, 64);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[180; 64 * 64 * 4])?;
    writer.finish()?;
    let skin = register(&staff, "hub:skins/guide.png", "texture", image).await?;

    let probe = Bot::connect(ready.public, collector("Probe")).await?;
    let [x, y, z] = probe.position();
    probe.disconnect().await?;

    // The operation that the reply names: it starts a server of this group.
    let templates = staff.read::<Vec<Value>>("template.list", &id).await?.output;
    let starter = template_named(&templates, "lobby")?;
    let lobby = starter["id"].clone();
    let manifest = starter["revisions"]["1"].clone();
    let network_id = json!(ready.network_id);
    let input = json!({"network_id": network_id, "name": "arcade"});
    let template = replanned(&staff, "template.create", input).await?;
    let input =
        json!({"network_id": network_id, "template_id": template["id"], "manifest": manifest});
    replanned(&staff, "template.publish", input).await?;
    let input = json!({
        "network_id": network_id, "name": "arcade", "environment": "dev", "kind": "lobby",
        "template_id": template["id"], "revision": 1, "policy": {"fixed": {"replicas": 0}},
    });
    let group = replanned(&staff, "group.create", input).await?;

    let text = |en: &str, de: &str| json!({"translations": {"en": en, "de": de}, "packaged": en});
    let locales = json!({"network_default": "en", "required": ["en", "de"]});
    let place = |position: [f64; 3]| json!([{"place": {"kind": "template", "template": lobby}, "position": position, "yaw": 180}]);
    let npc = |_: &[Value]| {
        json!({
            "locales": locales, "name": text("Guide", "Führer"),
            "skin": {"path": skin["path"], "hash": skin["hash"]},
            "placements": place([x, y, z + 2.]),
            "dialogue": [
                {"id": "welcome", "text": text("Welcome, <player>!", "Willkommen, <player>!"),
                 "choices": [
                    {"label": text("Open the arcade", "Arcade öffnen"), "action": {
                        "kind": "run_operation", "operation": "group.scale",
                        "parameters": {"replicas": 1}}},
                    {"label": text("Help", "Hilfe"), "next": "help"}]},
                {"id": "help", "text": text("Ask me again.", "Frag noch einmal.")}],
        })
    };
    let sign = |_: &[Value]| {
        json!({
            "locales": locales, "placements": place([x + 2., y + 1., z + 2.]),
            "lines": [text("Hello <player>", "Hallo <player>"), text("Have fun", "Viel Spaß")],
        })
    };
    let (release, _) = publish_entries(
        &staff,
        &[
            ("hub:guide", "atoll.npc", &npc),
            ("hub:welcome", "atoll.hologram", &sign),
        ],
    )
    .await?;
    ready.serving_release(&staff, &release).await?;

    let mut viewer = Bot::connect(ready.public, collector("Viewer")).await?;
    let german = BotOptions {
        locale: "de_de".into(),
        ..collector("Zweiter")
    };
    let mut other = Bot::connect(ready.public, german).await?;
    let (guide, texture) = cast(&mut viewer, "Guide", "Hello Viewer\nHave fun").await?;
    let wanted = format!("atoll:npc/{}", skin["hash"].as_str().context("no hash")?);
    ensure!(texture == wanted, "{texture}");
    let (same, _) = cast(&mut other, "Führer", "Hallo Zweiter\nViel Spaß").await?;

    for bot in [&mut viewer, &mut other] {
        bot.look(0., 0.).await?;
    }
    let (said, replies) = talk(&mut other, same).await?;
    ensure!(said == "Willkommen, Zweiter!", "{said}");
    ensure!(replies[1].0 == "Hilfe", "{replies:?}");

    // Naming the operation in a release does not approve it.
    let approval = json!({"operation": "group.scale", "action": {
        "capability": "network.scale", "fixed": {"group_id": group["id"]},
        "bind": {"network_id": "network"},
        "parameters": {"replicas": {"kind": "integer", "min": 0, "max": 1}}}});
    for expected in ["not enabled on this network", "Done."] {
        let (said, replies) = talk(&mut viewer, guide).await?;
        ensure!(said == "Welcome, Viewer!", "{said}");
        viewer.answer_dialog(&replies[0].1).await?;
        viewer
            .wait_for(
                |e| matches!(e, BotEvent::SystemMessage(line) if line.contains(expected)),
                WAIT,
            )
            .await
            .with_context(|| format!("waiting for {expected:?}"))?;
        if expected != "Done." {
            change(&staff, "menu.actions.approve", approval.clone()).await?;
        }
    }
    let arcade = Ready {
        group_id: serde_json::from_value(group["id"].clone())?,
        ..ready.clone()
    };
    arcade
        .until(&staff, "the arcade server", |row, _| {
            row["phase"] == "ready"
        })
        .await?;
    viewer.disconnect().await?;
    other.disconnect().await?;
    network.shutdown().await
}

// Log in a staff account through the same REST call Studio uses.
async fn staff_session(ready: &Ready, handle: &str, password: &str) -> Result<Client> {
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
    Ok(Client::new(&origin)?.cookie(session))
}

async fn staff_login(ready: &Ready, handle: &str, password: &str) -> Result<Client> {
    let client = staff_session(ready, handle, password).await?;
    Ok(client.with_scope(Scope::Network(ready.network_id)))
}

/// The temporary password of an invitation.
fn handed_over(secret: &str) -> String {
    format!("first-{secret}")
}

/// Sign in with an invitation and choose the password of later sign-ins.
async fn accept_invitation(ready: &Ready, handle: &str, secret: &str) -> Result<Client> {
    let first = handed_over(secret);
    let client = staff_session(ready, handle, &first).await?;
    change(
        &client,
        "account.password.change",
        json!({"current_password": first, "new_password": secret}),
    )
    .await?;
    // The session has a new secret now, which only a browser keeps by itself.
    staff_login(ready, handle, secret).await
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
            json!({"handle": handle, "display_name": handle, "password": handed_over(&secret)}),
        )
        .await?;
        let assigned = json!({"account_id": account,
            "scope": Scope::Network(ready.network_id), "role": "moderator"});
        change(&owner, "role.assign", assigned).await?;
        moderators.push((account, accept_invitation(&ready, handle, &secret).await?));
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

/// Wait for the first backup, and until the scheduler that prunes after it no
/// longer holds the repository.
async fn backup_status(owner: &Client) -> Result<Value> {
    timeout(WAIT, async {
        loop {
            let status = owner
                .read::<Value>("backup.status", &json!({}))
                .await?
                .output;
            ensure!(status["last_failure"].is_null(), "backup failed: {status}");
            let busy = status["unsatisfied"].as_array().is_some_and(|problems| {
                problems
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|problem| problem.starts_with("The backup repository is busy"))
            });
            if !status["last_success"].is_null() && !busy {
                return Ok(status);
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .context("waiting for the scheduled backup")?
}

/// Verify the newest generation. The scheduler can start to prune after a
/// status that found the repository free.
async fn verify_backup(owner: &Client) -> Result<Value> {
    timeout(WAIT, async {
        loop {
            match owner.read::<Value>("backup.verify", &json!({})).await {
                Ok(verified) => return Ok(verified.output),
                Err(error)
                    if error.code == ErrorCode::Unavailable
                        && error.message.contains("another backup or prune is running") => {}
                Err(error) => return Err(error.into()),
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .context("waiting to verify the backup")?
}

// Open only a stopped installation. Verification follows each release back
// through its revisions and schemas, and checks the bytes at every address.
struct KrakenHistory {
    editorial: atoll_store::BlobId,
    checksum: atoll_store::BlobId,
    mutations: Vec<atoll_store::BlobId>,
}

fn kraken_digests(data: &Path, network: NetworkId) -> Result<KrakenHistory> {
    let cms = atoll_kraken::Kraken::new(Store::open(data)?, network);
    ensure!(cms.release_history("dev", 2, None)?.items.len() == 2);
    ensure!(cms.schema("atoll.font", 1)?.is_some());
    let archive = cms.export_history()?;
    archive.verify(network)?;
    let mut mutations = Vec::new();
    let mut cursor = None;
    loop {
        let page = cms.mutation_history(50, cursor.as_ref())?;
        for change in page.items {
            mutations.push(atoll_store::BlobId::digest(&serde_json::to_vec(&change)?));
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    ensure!(!mutations.is_empty());
    mutations.reverse();
    Ok(KrakenHistory {
        editorial: archive.digest,
        checksum: archive.checksum,
        mutations,
    })
}

/// CL-039, CL-041 and KR-045. Compare the bot's last saved writes with what
/// it sees after recovery, and Kraken's releases, schemas and history with
/// the source. Report both times without turning CI speed into a test.
#[tokio::test]
async fn restore_drill_recovers_a_playable_survival_world() -> Result<()> {
    let root = tempfile::tempdir()?;
    let data = root.path().join("control");
    let repository = root.path().join("backups");
    // The recovery key lives on separate media, never beside the backups.
    let media = tempfile::tempdir()?;
    let key_file = media.path().join("recovery.key");
    let password = bootstrap(&data, true).await?;
    let range = free_ports(23_650..23_700)?;
    let args = ["--game-ports", &range];
    let (network, ready) = Network::start_with_args(&data, true, &args).await?;
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(Scope::Network(ready.network_id));
    // Keep an older manifest as well as the active release.
    change(&staff, "kraken.schema.install_packs", json!({})).await?;
    publish_entry(
        &staff,
        "hub:greeting",
        "atoll.message",
        json!({
            "locales": {"network_default": "en", "required": ["en"]}, "placeholders": {},
            "text": {"translations": {"en": "Welcome"}, "packaged": "Welcome"},
        }),
    )
    .await?;
    let survival = survival_with_stool(&ready, &staff, Some(&data)).await?;
    let staff_password = OperationId::generate().to_string();
    change(
        &owner,
        "account.create",
        json!({"handle":"drill","display_name":"Drill","password":staff_password}),
    )
    .await?;
    let world = Path::new("node/dev/instances")
        .join(
            survival.server["id"]
                .as_str()
                .context("survival instance")?,
        )
        .join("data/world");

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

    let (mut bot, saved) = recovery::populate(&ready, &owner, &staff, &survival).await?;
    let last_recovered_write = Instant::now();
    let before = Timestamp::now();
    recovery::checkpoint(&data.join(&world)).await?;
    change(
        &owner,
        "backup.configure",
        json!({"repository":repository,"recipient":recipient,"interval_minutes":15}),
    )
    .await?;
    let status = backup_status(&owner).await?;
    ensure!(status["unsatisfied"] == json!([]), "{status}");
    ensure!(status["config"]["interval_minutes"] == 15);
    ensure!(
        status["last_success"]["sequence"]
            .as_u64()
            .is_some_and(|n| n > 0)
    );
    let verified = verify_backup(&owner).await?;
    ensure!(
        verified["worlds"] == 1 && verified["problems"] == json!([]),
        "{verified}"
    );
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
    saved.overwrite(&mut bot, &survival).await?;
    let lost = last_recovered_write.elapsed();
    network.hard_stop().await?;
    drop(bot);
    let original = kraken_digests(&data, ready.network_id)?;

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
    ensure!(
        report["generation"] == verified["generation"] && report["worlds"] == 1,
        "{report}"
    );
    let recovered = kraken_digests(&restored, ready.network_id)?;
    assert_eq!(
        recovered.editorial, original.editorial,
        "Kraken schemas, revisions, reviews or releases changed"
    );
    assert_eq!(
        recovered.checksum, original.checksum,
        "Kraken mutation history changed during restore"
    );
    recovery::check_files(&restored.join(&world))?;
    // Unfinished transfers start again after a restore. Check before the
    // restored host can accept new ones.
    ensure!(
        !restored.join("blobs/uploads").exists(),
        "the backup brought temporary uploads back"
    );
    let (network, again) = Network::start_with_args(&restored, true, &args).await?;
    ensure!(again.network_id == ready.network_id && again.owner_exists);

    let owner = again.studio(&password).await?;
    let staff = owner.clone().with_scope(Scope::Network(again.network_id));
    let suspended = owner
        .read::<Value>("backup.status", &json!({}))
        .await?
        .output;
    ensure!(
        suspended["suspended"] == true && suspended["pending"] == false,
        "{suspended}"
    );
    saved.check(&again, &staff, &survival).await?;
    println!(
        "restore drill: {:.3} s of changes lost (last recovered write to crash), {:.3} s to recover through bot verification ({} ms offline restore)",
        lost.as_secs_f64(),
        clock.elapsed().as_secs_f64(),
        report["elapsed_ms"]
    );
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
    let published: Vec<_> = blobs
        .iter()
        .filter(|(path, _)| !path.starts_with("uploads/"))
        .collect();
    ensure!(!published.is_empty(), "no published blob to compare");
    for (path, digest) in published {
        ensure!(
            restored_blobs.get(path) == Some(digest),
            "blob {path} differs"
        );
    }
    network.shutdown().await?;
    // Starting the host can append mutations. Every original row must
    // survive unchanged and in order.
    let restarted = kraken_digests(&restored, again.network_id)?;
    assert_eq!(restarted.editorial, original.editorial);
    ensure!(
        restarted.mutations.starts_with(&original.mutations),
        "Kraken lost or rewrote history on startup"
    );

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

/// Wait until this player is no longer in the directory of online players.
async fn left(staff: &Client, name: &str) -> Result<()> {
    timeout(WAIT, async {
        loop {
            let page = staff
                .read::<Value>("player.directory", &json!({"limit":50,"query":name}))
                .await?
                .output;
            if page["players"].as_array().is_some_and(Vec::is_empty) {
                return anyhow::Ok(());
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .with_context(|| format!("waiting for {name} to leave"))?
}

/// The support lines among these events, in order.
fn support_lines(seen: &[BotEvent]) -> Vec<&str> {
    seen.iter()
        .filter_map(|event| match event {
            BotEvent::SystemMessage(line) => line.strip_prefix("[Support] "),
            _ => None,
        })
        .collect()
}

// Step 87: MD-037 to MD-041 on a deployed network. The player only ever uses
// the game, staff only ever use operations.
#[tokio::test]
async fn a_player_and_staff_talk_across_absence_and_a_killed_network() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), true).await?;
    let owner = ready.studio(&password).await?;
    let mut team = vec![];
    for (handle, role) in [
        ("help-one", "supporter"),
        ("help-two", "supporter"),
        ("mod-one", "moderator"),
    ] {
        let secret = OperationId::generate().to_string();
        let account = change(
            &owner,
            "account.create",
            json!({"handle": handle, "display_name": handle, "password": handed_over(&secret)}),
        )
        .await?;
        let assigned = json!({"account_id": account,
            "scope": Scope::Network(ready.network_id), "role": role});
        change(&owner, "role.assign", assigned).await?;
        team.push((
            account,
            accept_invitation(&ready, handle, &secret).await?,
            secret,
        ));
    }
    let staff = [&team[0].1, &team[1].1];
    let moderator = &team[2].1;
    let watch = owner.clone().with_scope(Scope::Network(ready.network_id));

    let mut bot = Bot::connect(ready.public, BotOptions::named("Visitor")).await?;
    located(&watch, "Visitor").await?;
    plays(&mut bot).await?;
    // Muted from here on. Support stays open.
    let subject = moderator
        .read::<PlayerRef>("player.lookup", &json!({"name": "Visitor"}))
        .await?
        .output;
    let case = change(
        moderator,
        "moderation.case.open",
        json!({"subject": subject, "reason": "Spam", "evidence": ["chat log 12:04"]}),
    )
    .await?;
    let mute = json!({"mute": {"channels": ["public"]}});
    change(
        moderator,
        "sanction.issue",
        timed(subject, &case["case_id"], 0, mute),
    )
    .await?;
    answer(&mut bot, "support", "You have no support conversation").await?;
    answer(
        &mut bot,
        "support I lost my items",
        "Your message was sent to the staff",
    )
    .await?;
    let inbox = staff[0]
        .read::<Value>(
            "support.list",
            &json!({"show": "waiting_for_staff", "limit": 10}),
        )
        .await?
        .output;
    let id = inbox[0]["id"].clone();

    // Both claim the conversation they saw. One wins, the other learns who.
    let claim = json!({"id": id, "expected_revision": inbox[0]["revision"]});
    let results = tokio::join!(
        change(staff[0], "support.claim", claim.clone()),
        change(staff[1], "support.claim", claim.clone())
    );
    let results = [results.0, results.1];
    let won = usize::from(results[0].is_err());
    let lost = results[1 - won]
        .as_ref()
        .expect_err("two winners")
        .downcast_ref::<ApiError>()
        .context("no API error")?;
    assert_eq!(lost.code, ErrorCode::Conflict);
    let winner = team[won].0.as_str().context("no account ID")?;
    assert!(lost.message.contains(winner), "{}", lost.message);
    let (handle, secret) = (["help-one", "help-two"][won], team[won].2.clone());
    let clerk = staff[won].clone();
    let send = async |clerk: &Client, body: &str| {
        let reply = json!({"id": id, "key": OperationId::generate(), "body": body});
        change(clerk, "support.reply", reply).await
    };
    let note = async |clerk: &Client| {
        let note = json!({"id": id, "key": OperationId::generate(), "body": "PRIVATE NOTE"});
        change(clerk, "support.note.add", note).await
    };
    let transcript = async |clerk: &Client| {
        let thread = clerk
            .read::<Value>("support.get", &json!({"id": id, "limit": 100}))
            .await?
            .output;
        let messages = thread["messages"].as_array().context("no messages")?;
        anyhow::Ok(
            messages
                .iter()
                .map(|m| {
                    let text = |name: &str| m[name].as_str().unwrap_or_default().to_owned();
                    (text("body"), text("delivery"))
                })
                .collect::<Vec<_>>(),
        )
    };

    send(&clerk, "Which world?").await?;
    let seen = until(&mut bot, |seen| told(seen, "Which world?")).await?;
    assert_eq!(support_lines(&seen), ["Which world? [Reply]"]);
    let settled = async |clerk: &Client| {
        timeout(WAIT, async {
            while transcript(clerk)
                .await?
                .last()
                .is_none_or(|m| m.1 == "queued")
            {
                sleep(Duration::from_millis(100)).await;
            }
            anyhow::Ok(())
        })
        .await
        .context("waiting for the acknowledgement")?
    };
    settled(&clerk).await?;

    // The lobby goes away and comes back under the same connection. A reply
    // in the middle of that still arrives once.
    ready.scale(&owner, 0).await?;
    ready.instance(&owner, "stopped").await?;
    send(&clerk, "While you wait").await?;
    ready.scale(&owner, 1).await?;
    let seen = until(&mut bot, |seen| {
        told(seen, "While you wait")
            && seen
                .iter()
                .any(|event| matches!(event, BotEvent::Reconfigured { .. }))
    })
    .await?;
    assert_eq!(support_lines(&seen), ["While you wait [Reply]"]);
    ready.instance(&owner, "allocated").await?;
    settled(&clerk).await?;

    // A moderator assigns, but answering is the duty of a supporter.
    let refused = send(moderator, "From a moderator").await.unwrap_err();
    let refused = refused.downcast_ref::<ApiError>().context("no API error")?;
    assert_eq!(refused.code, ErrorCode::Forbidden);

    // Two replies for a player who is away, with a note between them.
    bot.disconnect().await?;
    left(&watch, "Visitor").await?;
    send(&clerk, "Found one").await?;
    note(&clerk).await?;
    send(&clerk, "Found two").await?;
    assert_eq!(transcript(&clerk).await?[4].1, "queued");
    let mut bot = Bot::connect(ready.public, BotOptions::named("Visitor")).await?;
    let seen = until(&mut bot, |seen| {
        told(seen, "Found two") && told(seen, "Write /support to read it")
    })
    .await?;
    // "While you wait" counts as delivered, but nothing shows it was seen.
    // The fixed hint can come before, between or after the queued lines.
    let mut lines = support_lines(&seen);
    lines.retain(|line| line.ends_with("[Reply]"));
    assert_eq!(lines, ["Found one [Reply]", "Found two [Reply]"]);
    assert!(!format!("{seen:?}").contains("PRIVATE NOTE"));
    settled(&clerk).await?;

    // Kill everything the moment the next line shows. Whether its
    // acknowledgement was stored is open. Nothing may be lost either way.
    send(&clerk, "Take them at spawn").await?;
    until(&mut bot, |seen| told(seen, "Take them at spawn")).await?;
    network.hard_stop().await?;
    drop(bot);
    let (network, ready) = Network::start(data.path(), true).await?;
    let clerk = staff_login(&ready, handle, &secret).await?;
    let mut bot = Bot::connect(ready.public, BotOptions::named("Visitor")).await?;
    let owner = ready.studio(&password).await?;
    let watch = owner.with_scope(Scope::Network(ready.network_id));
    located(&watch, "Visitor").await?;
    plays(&mut bot).await?;
    settled(&clerk).await?;
    let stated = json!({"id": id, "expected_revision": clerk
        .read::<Value>("support.get", &json!({"id": id, "limit": 1}))
        .await?
        .output["ticket"]["revision"]});
    change(&clerk, "support.close", stated).await?;
    let history = answer(&mut bot, "support", "Support conversation: closed").await?;
    assert!(history.contains("Staff: Take them at spawn"), "{history}");
    assert!(!history.contains("PRIVATE NOTE"), "{history}");
    answer(
        &mut bot,
        "support Thank you",
        "Your conversation is open again",
    )
    .await?;
    let bodies: Vec<_> = transcript(&clerk).await?.into_iter().map(|m| m.0).collect();
    assert_eq!(
        bodies,
        [
            "I lost my items",
            "Which world?",
            "While you wait",
            "Found one",
            "Found two",
            "Take them at spawn",
            "Thank you"
        ]
    );

    // Erasing the player removes the conversation and every body in it.
    bot.disconnect().await?;
    left(&watch, "Visitor").await?;
    let request = json!({"reference": subject, "reason": "subject_request"});
    change(&watch, "privacy.erase", request).await?;
    timeout(WAIT, async {
        loop {
            let input = json!({"id": id, "limit": 100});
            match clerk.read::<Value>("support.get", &input).await {
                Err(error) if error.code == ErrorCode::NotFound => return anyhow::Ok(()),
                Err(error) => return Err(error.into()),
                Ok(_) => sleep(Duration::from_millis(100)).await,
            }
        }
    })
    .await
    .context("waiting for the erasure")??;
    network.shutdown().await
}

/// The files of a running node are read after the store snapshot. This builds
/// the backup that a node which moved on in between leaves behind.
#[tokio::test]
async fn a_backup_with_newer_node_files_restores_and_starts() -> Result<()> {
    let root = tempfile::tempdir()?;
    let data = root.path().join("control");
    let password = bootstrap(&data, true).await?;
    let (mut network, ready) = Network::start(&data, true).await?;
    // The host dies, so the store still calls the lobby ready.
    let owned = tree(&processes(), network.pid());
    network.0.kill().await?;
    timeout(WAIT, async { while confirm_exit(&owned).await.is_err() {} })
        .await
        .context("waiting for the servers of the dead host")?;

    let cursor = data.join("node/dev/cursor.json");
    let seen: u64 = serde_json::from_slice(&fs::read(&cursor)?)?;
    fs::write(&cursor, serde_json::to_vec(&(seen + 1_000))?)?;
    // One more generation of the lobby, which got another port.
    let instance = fs::read_dir(data.join("node/dev/instances"))?
        .next()
        .context("no instance")??
        .path();
    let last = fs::read_dir(&instance)?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u64>().ok())
        .max()
        .context("no generation")?;
    // It ended by itself, for a reason that asks for no replacement.
    let receipt = instance.join(last.to_string()).join("status.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&receipt)?)?;
    ensure!(!record["exit"].is_null(), "the lobby still runs");
    record["exit"] = json!("forced_stop");
    fs::write(&receipt, serde_json::to_vec(&record)?)?;
    let newer = instance.join((last + 1).to_string());
    fs::create_dir(&newer)?;
    for name in ["launch.json", "status.json"] {
        let from = instance.join(last.to_string()).join(name);
        let mut record: Value = serde_json::from_slice(&fs::read(from)?)?;
        record["generation"] = json!(last + 1);
        if let Some(port) = record.get("port").and_then(Value::as_u64) {
            record["port"] = json!(port - 1);
        }
        fs::write(newer.join(name), serde_json::to_vec(&record)?)?;
    }

    let key = RecoveryKey::generate()?;
    let key_file = root.path().join("recovery.key");
    fs::write(&key_file, key.encode().as_bytes())?;
    let repository = root.path().join("backups");
    let options = BackupOptions {
        dedup_key: zeroize::Zeroizing::new([7; 32]),
        max_bytes: None,
        created_at: None,
    };
    let store = Store::open(&data)?;
    store.backup(&Repository::init(&repository, &key.recipient())?, &options)?;
    drop(store);
    fs::remove_dir_all(&data)?;

    let restored = root.path().join("restored");
    let output = atoll()
        .args(["restore", "--json", "--repository"])
        .arg(&repository)
        .arg("--recovery-key")
        .arg(&key_file)
        .arg("--target")
        .arg(&restored)
        .output();
    let output = timeout(WAIT, output).await.context("restoring")??;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let (network, again) = Network::start(&restored, true).await?;
    ensure!(again.network_id == ready.network_id);
    ensure!(!restored.join("node/dev/restored").exists());
    // The next start is an ordinary one.
    network.shutdown().await?;
    let (network, again) = Network::start(&restored, true).await?;
    again.studio(&password).await?;
    network.shutdown().await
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

/// Wait until the network takes commands from this client. While a client loads
/// a server, the proxy drops them, and the directory names the lobby before
/// the client has loaded it.
async fn plays(bot: &mut Bot) -> Result<()> {
    timeout(WAIT, async {
        loop {
            bot.command("build help").await?;
            let answered = timeout(Duration::from_secs(1), async {
                while !matches!(bot.events().recv().await?,
                    BotEvent::SystemMessage(line) if line.contains("/build wand"))
                {}
                anyhow::Ok(())
            });
            if let Ok(answer) = answered.await {
                return answer;
            }
        }
    })
    .await
    .context("waiting until a client plays")?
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
            json!({"handle": handle, "display_name": handle, "password": handed_over(&secret)}),
        )
        .await?;
        let role = json!({"account_id": account, "scope": scope, "role": "builder"});
        change(&owner, "role.assign", role).await?;
        builders.push((account, accept_invitation(&ready, handle, &secret).await?));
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
        plays(&mut bot).await?;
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

    // Both left a record in the audit log, in the name of the account.
    let audit = async |operation: &str| -> Result<Vec<Value>> {
        let filter = json!({"operation": operation, "actor": builders[0].0});
        let page = owner.read::<Value>("audit.query", &filter).await?.output;
        Ok(page["items"].as_array().cloned().unwrap_or_default())
    };
    let mut fills = audit("build.edit").await?;
    fills.retain(|row| row["metadata"]["request"]["surface"] == "game");
    ensure!(fills.len() == 1, "{fills:?}");
    ensure!(fills[0]["outcome"] == "success", "{fills:?}");
    ensure!(fills[0]["target"] == map, "{fills:?}");
    let params = &fills[0]["metadata"]["request"]["params"];
    ensure!(
        params["kind"] == "fill" && params["changed"] == 3 && params["branch"] == "main",
        "{params}"
    );
    for operation in ["build.open", "build.undo"] {
        ensure!(audit(operation).await?.len() == 1, "{operation}");
    }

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
    // Staff see who made them, with the network selected.
    let everybody = staff
        .read::<Vec<Value>>("build.edits", &json!({"map": map}))
        .await?
        .output;
    ensure!(
        everybody.len() == 2 && everybody.iter().all(|edit| edit["actor"] == builders[0].0),
        "{everybody:?}"
    );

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
    let log = tempfile::NamedTempFile::new()?;
    let output = Stdio::from(log.reopen()?);
    let (network, ready) = Network::start_logged(data.path(), true, &[], output).await?;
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
        plays(&mut bot).await?;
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

    // The world cannot be saved any more, because it seems to have another
    // writer. The network stops all the same and says what is lost.
    let mut folders = std::fs::read_dir(data.path().join("build"))?;
    let folder = folders.next().context("no open world")??.path();
    std::fs::write(folder.join("instance/world/.atoll/generation"), "999")?;
    let status = network.stop().await;
    let said = std::fs::read_to_string(log.path())?;
    let status = status.with_context(|| said.clone())?;
    ensure!(!status.success(), "{said}");
    // The last line is the answer of the command, not a log line.
    let failure: Value = serde_json::from_str(said.trim_end().lines().last().unwrap_or_default())?;
    let message = failure["message"].as_str().unwrap_or_default();
    for part in ["\"Castle\"", "its last save failed", "build.abandon"] {
        ensure!(message.contains(part), "{part}: {failure}");
    }
    let name = folder.file_name().and_then(|name| name.to_str());
    ensure!(message.contains(name.context("folder name")?), "{failure}");
    Ok(())
}

/// Wait until the game's only server is ready with a component.
async fn game_server(
    staff: &Client,
    network: &NetworkId,
    key: &str,
    component: &Value,
) -> Result<Value> {
    timeout(WAIT * 3, async {
        loop {
            let game = staff
                .read::<Value>("game.get", &json!({"key": key}))
                .await?
                .output;
            let servers = game["servers"].as_array().context("no servers")?;
            if let Some(row) = servers.iter().find(|row| row["phase"] == "failed") {
                let target = json!({"network_id": network, "group_id": game["group_id"],
                    "instance_id": row["instance"]});
                let log = staff.read::<Value>("instance.logs", &target).await?;
                anyhow::bail!("a game server failed: {}", log.output);
            }
            let live: Vec<_> = servers
                .iter()
                .filter(|row| row["phase"] == "ready")
                .collect();
            if live.len() == 1 && live[0]["component"] == *component {
                return Ok(game);
            }
            sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .context("waiting for the game's server")?
}

// A pushed component can be tried before a rollout. The process and its
// template pin must survive the change, and game.get must follow the runtime.
async fn reload_game(staff: &Client, network: NetworkId, game: &Value) -> Result<()> {
    let group = json!({"network_id": network, "group_id": game["group_id"]});
    let source = timeout(WAIT, async {
        loop {
            let rows = staff
                .read::<Vec<Value>>("instance.list", &group)
                .await?
                .output;
            if let Some(server) = rows
                .into_iter()
                .find(|row| row["phase"] == "ready" && row["runtime"]["dev"]["build"].is_string())
            {
                return anyhow::Ok(server);
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .context("waiting for the game's development server")??;
    ensure!(source["runtime"]["dev"]["build"] != game["component"]);
    let target = json!({
        "network_id": network,
        "group_id": game["group_id"],
        "instance_id": source["id"],
        "generation": source["generation"],
    });
    let mut request = target.clone();
    request["key"] = json!("hill");
    let command = replanned(staff, "game.reload", request).await?;
    timeout(WAIT * 3, async {
        loop {
            let report = staff
                .read::<Value>("dev.profile.get", &target)
                .await?
                .output;
            if report["sequence"] == command["sequence"] {
                ensure!(
                    report["accepted"] == true && report["build"] == game["component"],
                    "{report}"
                );
                return anyhow::Ok(());
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .context("waiting for the replacement game")??;
    let active = game_server(staff, &network, "hill", &game["component"]).await?;
    ensure!(
        active["servers"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| {
                row["instance"] == source["id"]
                    && row["revision"] == source["revision"]
                    && row["component"] == game["component"]
            }))
    );
    Ok(())
}

async fn game_report(staff: &Client) -> Result<Value> {
    report_for_game(staff, "hill").await
}

async fn report_for_game(staff: &Client, key: &str) -> Result<Value> {
    let job = change(staff, "game.test", json!({"key": key})).await?;
    timeout(Duration::from_secs(600), async {
        loop {
            let state = staff.read::<Value>("job.get", &job).await?.output;
            match state["state"].as_str() {
                Some("queued" | "running") => sleep(Duration::from_secs(1)).await,
                Some("committed") => break,
                _ => anyhow::bail!("{state}"),
            }
        }
        Ok(staff
            .read::<Value>("game.report", &json!({"key": key}))
            .await?
            .output)
    })
    .await
    .context("waiting for the test")?
}

fn levels(report: &Value) -> Vec<bool> {
    report["report"]["levels"]
        .as_array()
        .map(|levels| levels.iter().map(|row| row["passed"] == true).collect())
        .unwrap_or_default()
}

// Exercise the same probe as game.test. The first runner sees a private cue,
// uses the kit and a block, then receives the other bot's actual attack.
#[tokio::test]
async fn game_check_replays_item_block_and_hit_with_private_feedback() -> Result<()> {
    let guests = atoll_game_host::testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))
        .map_err(anyhow::Error::msg)?;
    let project = tempfile::tempdir()?;
    let release = project.path().join("target/wasm32-wasip2/release");
    fs::create_dir_all(&release)?;
    fs::copy(guests.play, release.join("game.wasm"))?;
    let game = json!({
        "template": "parkour",
        "settings": {"round_ticks": "160", "spawn": "0.5 64 0.5", "start_sound": "minecraft:unknown_bell"},
        "capabilities": [
            "messages", "positions", "kits", "results", "sounds", "screen",
            "condition", "visibility", "combat", "events", "watching", "world-view", "items", "props", "rules"
        ],
        "scenario": {
            "players": 2,
            "steps": [
                {"act": {"do": "walk", "to": {"setting": "spawn"}}},
                {"told": "Run!", "act": {"do": "see_prop", "slot": 0, "item": "minecraft:lantern"}},
                {"told": "Run!", "act": {"do": "use_item", "slot": 0}},
                {"told": "Run!", "act": {"do": "hear", "text": "item used"}},
                {"act": {"do": "see_prop", "slot": 0}},
                {"told": "Run!", "act": {"do": "use_block", "at": {"setting": "spawn", "offset": [1, -1, 0]}}},
                {"told": "Run!", "act": {"do": "hear", "text": "block used"}},
                {"act": {"do": "hit", "target": 1}},
                {"told": "Run!", "act": {"do": "hear", "text": "hit"}}
            ],
            "expect": {"end": "winner", "name": "pursuer"}
        }
    });
    fs::write(project.path().join("game.json"), serde_json::to_vec(&game)?)?;
    let result = atoll()
        .args(["--json", "game", "check"])
        .arg(project.path())
        .output()
        .await?;
    ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: Value = serde_json::from_slice(&result.stdout)?;
    ensure!(report["playability"]["passed"] == true, "{report}");
    let timeline = report["timeline"]
        .as_array()
        .context("missing game report timeline")?;
    ensure!(
        timeline.iter().any(|entry| entry["text"]
            .as_str()
            .is_some_and(|s| s.contains("imports particles without a grant"))),
        "missing import warning: {report}"
    );
    for part in ["objective", "server"] {
        let seen = |text: &str| {
            timeline.iter().any(|entry| {
                entry["part"] == part && entry["text"].as_str().is_some_and(|s| s.contains(text))
            })
        };
        for cue in [
            "Game log: Starting the chase",
            "Game log: Denied particles",
            "Game log: Dropped sound minecraft:unknown_bell",
            "title to Bot1: Run!",
            "prop 0 to Bot1: minecraft:lantern",
            "prop 0 for Bot1 moves to",
            "remove prop 0",
            "sound to Bot1: minecraft:block.note_block.pling",
            "to Bot1: item used",
            "to Bot1: block used",
            "to Bot1: hit",
        ] {
            ensure!(seen(cue), "{part} missed {cue}: {report}");
        }
        ensure!(
            !seen("sound to Bot1: minecraft:unknown_bell")
                && !seen("title to Bot2: Run!")
                && !seen("prop 0 to Bot2")
                && !seen("sound to Bot2: minecraft:block.note_block.pling"),
            "{part}: {report}"
        );
    }
    Ok(())
}

/// Keep the returned Studio fixture alongside the network until shutdown.
async fn game_network(
    data: &Path,
    home: &Path,
    ports: std::ops::Range<u16>,
    guests: &atoll_game_host::testing::Fixtures,
) -> Result<(Network, Ready, Option<tempfile::TempDir>)> {
    // A build from source reads its templates from the working directory.
    let games = home.join("target/games");
    fs::create_dir_all(&games)?;
    for (name, from) in [
        ("capture", &guests.capture),
        ("ring", &guests.ring),
        ("parkour", &guests.parkour),
    ] {
        fs::copy(from, games.join(format!("{name}.wasm")))?;
        let digest = blake3::hash(&fs::read(from)?).to_hex().to_string();
        fs::write(games.join(format!("{name}.blake3")), digest)?;
    }
    let range = free_ports(ports)?;
    let (mut command, fixture) = up(data, true, true)?;
    if fixture.is_none() && !cfg!(feature = "embed-studio") {
        let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/studio");
        command.arg("--studio-dir").arg(bundle);
    }
    command.current_dir(home);
    let (network, ready) =
        Network::launch(command, true, &["--game-ports", &range], Stdio::inherit()).await?;
    Ok((network, ready, fixture))
}

// GM-041, GM-043, AI-018, AI-043: a fresh installation makes, tests, plays,
// publishes and rolls back a game. No model is configured and nothing is
// compiled on the host.
#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn a_fresh_installation_makes_a_game_from_a_template_and_plays_it() -> Result<()> {
    let guests = atoll_game_host::testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))
        .map_err(anyhow::Error::msg)?;
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let (network, ready, _fixture) =
        game_network(dir.path(), home.path(), 23_200..23_290, &guests).await?;
    let scope = Scope::Network(ready.network_id);
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(scope.clone());

    // The same input through Studio's session, a REST token, MCP and the CLI.
    let issue = |kind: &str| {
        json!({
            "kind": kind, "scope": scope, "label": "games",
            "capabilities": ["cms.write", "content.read", "maps.write", "maps.release"],
            "expires_at": Timestamp::now().checked_add(Duration::from_secs(600)).unwrap(),
        })
    };
    let api = change(&owner, "token.create", issue("api")).await?;
    let api = api["token"].as_str().context("no API token")?.to_owned();
    let agent = change(&owner, "token.create", issue("agent")).await?;
    let agent = agent["token"]
        .as_str()
        .context("no agent token")?
        .to_owned();
    change(&staff, "kraken.schema.install_gameplay", json!({})).await?;
    change(&staff, "kraken.schema.install_packs", json!({})).await?;
    let input = json!({"template": "capture", "key": "hill", "name": "Hill",
        "values": {"numbers": {"target": 3}}});
    let studio = staff.plan("game.scaffold", &input).await?.impact.changes["manifest"].clone();
    ensure!(studio["component"].is_string(), "{studio}");
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()?;
    let rest: Value = http
        .post(format!("{}/v1/operations/game.scaffold", ready.origin()))
        .bearer_auth(&api)
        .header("x-atoll-scope", json!(scope).to_string())
        .json(&json!({"mode": "plan", "input": input}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut arguments = input.clone();
    arguments["mode"] = json!("plan");
    let mcp: Value = http
        .post(format!("{}/v1/mcp", ready.origin()))
        .header("accept", "application/json, text/event-stream")
        .header("x-atoll-scope", json!(scope).to_string())
        .header("mcp-protocol-version", "2025-11-25")
        .bearer_auth(&agent)
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "game_scaffold", "arguments": arguments}}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    // A draft from a token needs a person's approval, so the owner applies it.
    let session = ready.session(&password).await?;
    let cli = |args: &[&str]| {
        let mut command = atoll();
        command
            .args(["--json", "--server", &ready.origin(), "--scope"])
            .arg(json!(scope).to_string())
            .args(args)
            .env("ATOLL_SESSION", &session);
        command
    };
    let shown = cli(&["ops", "call", "game.scaffold", "--plan", "--input"])
        .arg(input.to_string())
        .output()
        .await?;
    ensure!(shown.status.success(), "{shown:?}");
    let plan = serde_json::from_slice::<Value>(&shown.stdout)?["output"].take();
    let manifest = |value: &Value| -> Result<Value> {
        fn find(value: &Value) -> Option<&Value> {
            match value {
                Value::Object(map) => map.get("manifest").or_else(|| map.values().find_map(find)),
                Value::Array(rows) => rows.iter().find_map(find),
                _ => None,
            }
        }
        Ok(find(value)
            .with_context(|| format!("no manifest in {value}"))?
            .clone())
    };
    for (surface, value) in [("REST", &rest), ("MCP", &mcp), ("CLI", &plan)] {
        ensure!(manifest(value)? == studio, "{surface}: {value}");
    }

    let written = cli(&["ops", "call", "game.scaffold", "--input"])
        .arg(input.to_string())
        .args(["--apply", plan["plan_id"].as_str().context("no plan")?])
        .args([
            "--approve-plan",
            plan["digest"].as_str().context("no digest")?,
        ])
        .output()
        .await?;
    ensure!(written.status.success(), "{written:?}");

    let report = game_report(&staff).await?;
    ensure!(levels(&report) == [true; 5], "{report}");
    let built = change(&staff, "game.deploy", json!({"key": "hill"})).await?;
    let game = game_server(&staff, &ready.network_id, "hill", &built["component"]).await?;

    // Two players queue for the game and finish a match.
    change(
        &staff,
        "queue.settings.set",
        json!({
            "network_id": ready.network_id, "expected_revision": 0, "policy": {"rooms": [{
                "host": "127.0.0.1", "group": game["group_id"], "minimum": 2, "shorten_at": 2,
                "capacity": 2, "countdown_seconds": 0, "short_seconds": 0,
                "matchmaking": {"revision": 1, "teams": 2, "team_size": 1,
                    "prepare_seconds": 60, "round_seconds": 600}
            }]}
        }),
    )
    .await?;
    let mut bots = Vec::new();
    for name in ["Hill1", "Hill2"] {
        bots.push(Bot::connect(ready.public, BotOptions::named(name)).await?);
    }
    let mut red = None;
    for (index, bot) in bots.iter_mut().enumerate() {
        let seen = until(bot, |seen| {
            told(seen, "team red") || told(seen, "team blue")
        })
        .await?;
        if told(&seen, "team red") {
            red = Some(index);
        }
    }
    sleep(Duration::from_secs(1)).await;
    let red = &mut bots[red.context("nobody is red")?];
    red.move_to(11.5, 64.0, 1.0).await?;
    until(red, |seen| told(seen, "red wins")).await?;
    drop(bots);

    let published = change(&staff, "game.publish", json!({"key": "hill"})).await?;
    ensure!(published["release_id"].is_string(), "{published}");

    // Another kit needs a new test before it is deployed or published.
    let mut other = input.clone();
    other["values"]["kits"] =
        json!({"red": [{"item": "minecraft:stone_sword", "quantity": 1, "slot": 0}]});
    change(&staff, "game.scaffold", other).await?;
    let refused = staff.plan("game.publish", &json!({"key": "hill"})).await;
    ensure!(matches!(&refused, Err(error) if error.code == ErrorCode::Conflict));
    let report = game_report(&staff).await?;
    ensure!(levels(&report) == [true; 5], "{report}");
    staff.plan("game.publish", &json!({"key": "hill"})).await?;

    let second = placed(&staff, "game.deploy", json!({"key": "hill"})).await?;
    ensure!(second["revision"] != built["revision"]);
    // Both builds run the template's component, so compare the revision.
    let serving = |revision: Value| {
        let staff = staff.clone();
        let input = json!({"network_id": ready.network_id, "group_id": game["group_id"]});
        async move {
            timeout(WAIT * 4, async {
                loop {
                    let group = staff.read::<Value>("group.get", &input).await?.output;
                    let key = json!({"key": "hill"});
                    let game = staff.read::<Value>("game.get", &key).await?.output;
                    let servers = game["servers"].as_array().context("no servers")?;
                    // The replaced server gives its memory back when it stops.
                    let up = servers
                        .iter()
                        .filter(|row| row["phase"] != "stopped" && row["phase"] != "failed")
                        .count();
                    if group["revision"] == revision
                        && group["rollout"]["status"] != "running"
                        && up == 1
                    {
                        return anyhow::Ok(());
                    }
                    sleep(Duration::from_secs(1)).await;
                }
            })
            .await
            .context("waiting for the rollout")?
        }
    };
    serving(second["revision"].clone()).await?;
    let back = placed(&staff, "game.rollback", json!({"key": "hill"})).await?;
    ensure!(back["revision"] == built["revision"], "{back}");
    serving(built["revision"].clone()).await?;

    // An author pushes their own build from the command line. An empty custom
    // section stands for the change, so that nothing has to be compiled here.
    let project = home.path().join("mine");
    let made = atoll()
        .args(["--json", "game", "new", "--template", "capture"])
        .arg(&project)
        .output()
        .await?;
    ensure!(made.status.success(), "{made:?}");
    let mut component = fs::read(&guests.capture)?;
    component.extend(b"\0\x05\x04mine");
    let release = project.join("target/wasm32-wasip2/release");
    fs::create_dir_all(&release)?;
    fs::write(release.join("game.wasm"), &component)?;
    let pushed = cli(&["game", "push", "--key", "hill"])
        .arg(&project)
        .output()
        .await?;
    ensure!(pushed.status.success(), "{pushed:?}");
    let hill = json!({"key": "hill"});
    let game = staff.read::<Value>("game.get", &hill).await?.output;
    ensure!(
        game["pushed"] == true && game["component"] == blake3::hash(&component).to_string(),
        "{game}"
    );
    ensure!(staff.plan("game.publish", &hill).await.is_err());
    reload_game(&staff, ready.network_id, &game).await?;
    let report = game_report(&staff).await?;
    ensure!(levels(&report) == [true; 5], "{report}");
    ensure!(report["report"]["suite"] == "author", "{report}");
    let mine = placed(&staff, "game.deploy", hill).await?;
    serving(mine["revision"].clone()).await?;

    // This one starts, but nobody reaches the hill before the time limit.
    let hopeless = json!({"template": "capture", "key": "hill", "name": "Hill",
        "values": {"numbers": {"time_limit": 200}, "markers": {
            "hill": {"kind": "zone", "min": [90, 64, -2], "max": [95, 71, 4]}}}});
    change(&staff, "game.scaffold", hopeless).await?;
    let report = game_report(&staff).await?;
    ensure!(
        levels(&report) == [true, true, true, false, false],
        "{report}"
    );
    ensure!(
        staff
            .plan("game.publish", &json!({"key": "hill"}))
            .await
            .is_err()
    );
    network.shutdown().await
}

/// Bots do not fall, so the chunk that the lobby sends is the proof that a
/// person has something to stand on.
#[tokio::test]
async fn the_bundled_lobby_has_a_platform_under_the_spawn() -> Result<()> {
    use atoll_wire::blocks::ChunkColumn;
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let (network, ready) = Network::start(dir.path(), true).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    ready.instance(&staff, "ready").await?;
    let mut options = collector("Visitor");
    options.observe_chunks = true;
    let mut bot = Bot::connect(ready.public, options).await?;
    // The proxy's waiting room may send its own empty chunk first.
    let mut floor = None;
    bot.wait_for(
        |event| {
            if let BotEvent::Chunk { position, packet } = event
                && *position == [0, 0]
                && let Ok(column) = ChunkColumn::decode(&packet[1..])
                && column.get(0, 63, 0, -64) != Some(0)
            {
                floor = Some(column);
            }
            floor.is_some()
        },
        WAIT,
    )
    .await
    .context("waiting for a floor in the spawn chunk")?;
    ensure!(bot.position() == [0.5, 64.0, 0.5], "{:?}", bot.position());
    let column = floor.context("no chunk")?;
    // The first state after air in every version of the game.
    let stone = Some(1);
    for (x, z) in (0..256).map(|cell| (cell % 16, cell / 16)) {
        for y in -64..320 {
            let expected = if y == 63 && x <= 4 && z <= 4 {
                stone
            } else {
                Some(0)
            };
            ensure!(column.get(x, y, z, -64) == expected, "{x} {y} {z}");
        }
    }
    bot.disconnect().await?;
    network.shutdown().await
}

#[tokio::test]
#[ignore = "Needs managed types, services, settlement and Studio pages"]
async fn beacon_quests_survives_transfer_restart_and_a_lost_receipt() -> Result<()> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let output = atoll()
        .args(["--json", "part", "check"])
        .arg(&folder)
        .output()
        .await?;
    ensure!(
        output.status.success(),
        "The outside folder must pass the offline check"
    );
    let report: Value = serde_json::from_slice(&output.stdout)?;
    ensure!(
        report["pending"] == json!([]),
        "Required host paths are still missing"
    );

    // 1. Start the unchanged distribution. Install the locked folder, grant
    //    its rights and prove that an unauthorized staff account sees no page.
    // 2. Author Light the beacon, reorder steps, review the exact candidate
    //    and approve it. Wait for both servers to acknowledge the release.
    // 3. Accept in the lobby. Pin the quest and ten-token reward. Win on the
    //    specified arena map. Reject invented wins and a wrong map.
    // 4. Restart the arena, return to the lobby and submit the same beacon
    //    interaction concurrently. Drop the first acknowledgement and retry.
    // 5. Require one completion, one credit, one receipt and one public event
    //    on replay. Restore content and verify the same receipt still wins.
    // 6. Revoke the grant in flight. No further writes. Retire the part,
    //    preserve history and check export, erasure and retention.
    anyhow::bail!("Replace these steps with the two-server proof before enabling this test")
}
