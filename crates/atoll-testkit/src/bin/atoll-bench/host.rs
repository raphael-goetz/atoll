//! The `host` scenario: a whole network started with `atoll up`.
//!
//! It measures the management processes without a game server first. Then it
//! sets up a lobby, two arenas with a running match each and a survival server
//! through the same operations that Studio uses, and adds bots in steps until
//! a target of `docs/vision.md` breaks.

use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, bail, ensure};
use atoll_testkit::Bot;
use serde_json::{Value, json};
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    sync::watch,
    task::JoinSet,
    time::{Instant, MissedTickBehavior, sleep, timeout},
};

use crate::{
    Args, baseline, bot_name,
    bots::{self, Expected, Load, Places, Role, Tally},
    fresh_dir, prepared,
    procs::{self, Proc, Usage},
    record::{self, Observation, Players, Process, Snapshot, Step, Ticks},
    role,
};

/// Name of the scenario.
pub(crate) const SCENARIO: &str = "host";

/// The two arenas. Both run the capture template with the largest teams.
const ARENAS: [&str; 2] = ["arena-one", "arena-two"];
const LOBBY: &str = "bench-lobby";
const SURVIVAL: &str = "bench-survival";

/// Players of one match: two teams of eight, the most a match can hold.
const SEATS: usize = 16;
/// Bots that wait for a third match, which has no server.
const QUEUED: usize = 2;
/// Fewest bots: both matches full, two waiting and somebody left to walk.
pub(crate) const LEAST: usize = ARENAS.len() * SEATS + QUEUED + 3;

/// Where the fighters circle: on the field, between the two bases and outside
/// the hill, so that nobody scores and the match goes on.
const RING: [f64; 2] = [3.5, 1.0];

/// Targets of docs/vision.md.
const IDLE_MIB: f64 = 256.0;
const HOST_MIB: f64 = 8.0 * 1024.0;
/// p99 below 50 ms: less than one in a hundred ticks may take longer.
const LATE_SHARE: f64 = 0.01;

/// Longest wait for one call of an operation. None of them waits for a server.
const ANSWER: Duration = Duration::from_secs(60);
/// Longest wait for a game to pass its test.
const PATIENCE: Duration = Duration::from_secs(300);
/// Longest wait for servers to start or stop. The control plane gives up on a
/// start after the same time.
const SERVERS: Duration = Duration::from_secs(180);

/// What a bot of the scenario is there for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Part {
    /// Fights in a match of this arena.
    Arena(usize),
    /// Waits for a match that cannot start.
    Queue,
    /// Moves between the lobby and survival, and starts in the lobby.
    Lobby,
    /// The same, but starts in survival.
    Survival,
}

fn part(index: usize) -> Part {
    let fighters = ARENAS.len() * SEATS;
    if index < fighters {
        Part::Arena(index / SEATS)
    } else if index < fighters + QUEUED {
        Part::Queue
    } else if index.is_multiple_of(3) {
        Part::Survival
    } else {
        Part::Lobby
    }
}

fn parts(bots: usize) -> Value {
    let count = |wanted: fn(Part) -> bool| (0..bots).filter(|index| wanted(part(*index))).count();
    json!({
        "arenas": count(|part| matches!(part, Part::Arena(_))),
        "queue": count(|part| part == Part::Queue),
        "lobby": count(|part| part == Part::Lobby),
        "survival": count(|part| part == Part::Survival),
    })
}

/// A refused call of the command line.
#[derive(Debug, thiserror::Error)]
#[error("{operation}: {message}")]
struct Refused {
    operation: String,
    message: String,
    conflict: bool,
}

/// The network's operations through the shipped command line, signed in as its
/// owner. The session is saved below the run's own directory.
struct Control {
    program: PathBuf,
    home: PathBuf,
    server: String,
    scope: String,
    network: Value,
}

/// The command line without the caller's own sign-in.
fn atoll(program: &Path, home: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(home)
        .env("HOME", home)
        .env_remove("ATOLL_TOKEN")
        .env_remove("ATOLL_SESSION")
        .env_remove("ATOLL_SERVER")
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// Run a command that reads a password.
async fn with_password(mut command: Command, password: &str) -> Result<()> {
    let mut child = command.stdin(Stdio::piped()).spawn()?;
    let mut input = child.stdin.take().context("no input")?;
    input.write_all(password.as_bytes()).await?;
    drop(input);
    let output = child.wait_with_output().await?;
    ensure!(
        output.status.success(),
        "signing in: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

impl Control {
    async fn call(&self, name: &str, input: &Value, how: &[&str]) -> Result<Value> {
        let answer = atoll(&self.program, &self.home)
            .args(["--json", "--server", &self.server, "--scope", &self.scope])
            .args(["ops", "call", name, "--input", &input.to_string()])
            .args(how)
            .stdin(Stdio::null())
            .output();
        let output = timeout(ANSWER, answer)
            .await
            .with_context(|| format!("waited {ANSWER:?} for the answer of {name}"))??;
        if output.status.success() {
            let mut answer: Value = serde_json::from_slice(&output.stdout)
                .with_context(|| format!("reading the answer of {name}"))?;
            return Ok(answer["output"].take());
        }
        let text = String::from_utf8_lossy(&output.stderr);
        // The error is one JSON line. Anything else is a failure to start.
        let error: Value = text
            .lines()
            .rev()
            .find_map(|line| serde_json::from_str(line).ok())
            .unwrap_or_default();
        Err(Refused {
            operation: name.into(),
            message: error["message"].as_str().unwrap_or(text.trim()).to_owned(),
            conflict: error["code"] == "conflict",
        }
        .into())
    }

    async fn read(&self, name: &str, input: &Value) -> Result<Value> {
        self.call(name, input, &[]).await
    }

    /// Plan a change and apply that plan. A plan becomes stale while servers
    /// change their phase, and room for a server appears once another stopped.
    async fn change(&self, name: &str, input: Value) -> Result<Value> {
        let start = Instant::now();
        loop {
            let result = self.apply(name, &input).await;
            let again = result.as_ref().err().is_some_and(|error| {
                error.downcast_ref::<Refused>().is_some_and(|refused| {
                    refused.conflict || refused.message.contains("Placement blocked")
                })
            });
            if !again || start.elapsed() > Duration::from_secs(120) {
                return result;
            }
            sleep(Duration::from_secs(1)).await;
        }
    }

    async fn apply(&self, name: &str, input: &Value) -> Result<Value> {
        let plan = self.call(name, input, &["--plan"]).await?;
        let field = |field: &str| {
            plan[field]
                .as_str()
                .with_context(|| format!("the plan of {name} has no {field}"))
        };
        let (id, digest) = (field("plan_id")?, field("digest")?);
        self.call(name, input, &["--apply", id, "--approve-plan", digest])
            .await
    }

    /// Players in the waiting room who want a place on a server, without those
    /// who queue for a match. Nobody new joins directly while one waits.
    async fn waiting(&self) -> Result<usize> {
        let queue = self
            .read("queue.inspect", &json!({"network_id": self.network}))
            .await?;
        let tickets = queue["tickets"].as_array().context("no list of tickets")?;
        Ok(admissions(tickets))
    }

    async fn instances(&self) -> Result<Vec<Value>> {
        let rows = self
            .read("instance.list", &json!({"network_id": self.network}))
            .await?;
        Ok(rows.as_array().context("no list of servers")?.clone())
    }

    /// Wait until every server that is meant to run is ready, or until none runs.
    async fn settled(&self, servers: usize) -> Result<Vec<Value>> {
        let start = Instant::now();
        loop {
            let rows = self.instances().await?;
            let live: Vec<Value> = rows.iter().filter(|row| !ended(row)).cloned().collect();
            if live.len() == servers && live.iter().all(serving) {
                return Ok(live);
            }
            ensure!(
                start.elapsed() < SERVERS,
                "{} of {servers} servers run after {SERVERS:?}: {}",
                live.len(),
                phases(&rows)
            );
            sleep(Duration::from_secs(2)).await;
        }
    }

    async fn servers_of(&self, group: &Value) -> Result<Vec<Value>> {
        let mut rows = self.instances().await?;
        rows.retain(|row| row["group_id"] == *group);
        Ok(rows)
    }

    /// Wait until the only server of a group runs.
    async fn opened(&self, group: &Value, name: &str) -> Result<()> {
        let start = Instant::now();
        loop {
            let rows = self.servers_of(group).await?;
            if rows.iter().any(serving) {
                return Ok(());
            }
            // A server that starts again gets its next phase in the same write.
            ensure!(
                !rows.iter().any(|row| row["phase"] == "failed"),
                "the server of {name} did not start: {}",
                phases(&rows)
            );
            ensure!(
                start.elapsed() < SERVERS,
                "waited {SERVERS:?} for the server of {name} to run: {}",
                phases(&rows)
            );
            sleep(Duration::from_secs(1)).await;
        }
    }

    /// Stop the servers of a group. The control plane keeps a server that it does
    /// not know to be empty yet and forgets the request, so ask until it stops.
    async fn close(&self, group: &Value, name: &str) -> Result<()> {
        let start = Instant::now();
        loop {
            self.scale(group, 0).await?;
            let rows = self.servers_of(group).await?;
            if rows.iter().all(ended) {
                return Ok(());
            }
            ensure!(
                start.elapsed() < SERVERS,
                "waited {SERVERS:?} for the server of {name} to stop: {}",
                phases(&rows)
            );
            sleep(Duration::from_secs(2)).await;
        }
    }

    /// The server template with this name.
    async fn template(&self, name: &str) -> Result<Value> {
        let network = json!({"network_id": self.network});
        let templates = self.read("template.list", &network).await?;
        templates
            .as_array()
            .into_iter()
            .flatten()
            .find(|template| template["name"] == name)
            .cloned()
            .with_context(|| format!("the network has no template {name}"))
    }

    async fn new_template(&self, name: &str) -> Result<Value> {
        let named = json!({"network_id": self.network, "name": name});
        Ok(self.change("template.create", named).await?["id"].take())
    }

    /// Create a group with one server from a changed copy of the lobby's own
    /// template revision.
    async fn group(&self, name: &str, kind: &str, manifest: &Value) -> Result<Value> {
        let template = self.new_template(name).await?;
        self.change(
            "template.publish",
            json!({
                "network_id": self.network, "template_id": template, "manifest": manifest,
            }),
        )
        .await?;
        self.serve(name, kind, &template).await
    }

    /// Create a group with one server from the first revision of a template.
    async fn serve(&self, name: &str, kind: &str, template: &Value) -> Result<Value> {
        let group = self
            .change(
                "group.create",
                json!({
                    "network_id": self.network, "name": name, "environment": "dev",
                    "kind": kind, "template_id": template, "revision": 1,
                    "policy": {"fixed": {"replicas": 1}},
                }),
            )
            .await?;
        Ok(group["id"].clone())
    }

    /// Wait until players with this request get a server.
    async fn open(&self, request: Value) -> Result<()> {
        let request = json!({"network_id": self.network, "request": request});
        let start = Instant::now();
        loop {
            let decision = self.read("routing.simulate", &request).await?;
            if decision["outcome"] == "selected" {
                return Ok(());
            }
            ensure!(
                start.elapsed() < Duration::from_secs(60),
                "no server takes {}: {}",
                request["request"],
                decision["rejected"]
            );
            sleep(Duration::from_secs(1)).await;
        }
    }

    async fn scale(&self, group: &Value, replicas: u32) -> Result<()> {
        let input = json!({
            "network_id": self.network, "group_id": group, "replicas": replicas,
        });
        self.change("group.scale", input).await?;
        Ok(())
    }

    /// Create a game from the capture template, test it and start an arena
    /// with it.
    async fn arena(&self, key: &str) -> Result<Value> {
        self.change(
            "game.scaffold",
            json!({
                "template": "capture", "key": key, "name": key,
                "values": {
                    "teams": {"blue": SEATS / 2, "red": SEATS / 2},
                    // An hour, so that no window sees the end of a round.
                    "numbers": {"time_limit": 72_000},
                    "markers": {"blue": {"kind": "point", "at": [4.5, 64.0, 0.5]}},
                },
            }),
        )
        .await?;
        let job = self.change("game.test", json!({"key": key})).await?;
        let start = Instant::now();
        loop {
            let state = self.read("job.get", &job).await?;
            match state["state"].as_str() {
                Some("queued" | "running") if start.elapsed() < PATIENCE => {
                    sleep(Duration::from_secs(1)).await;
                }
                Some("committed") => break,
                Some(state @ ("queued" | "running")) => {
                    bail!("waited {PATIENCE:?} for the test of {key}, which is {state}")
                }
                state => bail!("the test of {key} ended as {}", state.unwrap_or("nothing")),
            }
        }
        self.change("game.deploy", json!({"key": key})).await?;
        let game = self.read("game.get", &json!({"key": key})).await?;
        let group = &game["group_id"];
        self.opened(group, key).await?;
        let deployed = self.template(&format!("game-{key}")).await?;
        // Older programs deploy to the arena profile.
        if deployed["revisions"]["1"]["distro"] == "arena" {
            return Ok(group.clone());
        }
        // Newer ones run a deployment on the development profile, with creative
        // players, mobs and weather. Players fight on the arena profile, so the
        // same game and map are published for that and the other server stops.
        self.close(group, key).await?;
        let first = json!({
            "network_id": self.network, "template_id": deployed["id"], "revision": 1,
        });
        let deployed = self.read("map.template.get", &first).await?;
        let mut manifest = deployed["template"]["manifest"].clone();
        ensure!(manifest.is_object(), "the game {key} has no template");
        manifest["distro"] = json!("arena");
        let template = self.new_template(key).await?;
        self.change(
            "map.template.publish",
            json!({
                "template": {
                    "network_id": self.network, "template_id": template, "manifest": manifest,
                },
                "sources": deployed["sources"], "roster": deployed["roster"],
            }),
        )
        .await?;
        let group = self.serve(key, "arena", &template).await?;
        self.opened(&group, key).await?;
        Ok(group)
    }
}

/// Whether a server takes players. The phase of its last report can be older.
fn serving(row: &Value) -> bool {
    let up = |phase: &Value| phase == "ready" || phase == "allocated" || phase == "serving";
    up(&row["phase"]) && up(&row["runtime"]["phase"])
}

fn ended(row: &Value) -> bool {
    row["phase"] == "stopped" || row["phase"] == "failed"
}

/// The phase of each server, with the reason that the node gave last.
fn phases(rows: &[Value]) -> String {
    let phases: Vec<String> = rows
        .iter()
        .map(|row| {
            let last = row["transitions"].as_array().and_then(|all| all.last());
            let reason = last.and_then(|last| last["reason"].as_str());
            let phase = row["phase"].as_str().unwrap_or("unknown");
            format!("{phase} ({})", reason.unwrap_or("no reason"))
        })
        .collect();
    if phases.is_empty() {
        return "no server is listed".into();
    }
    phases.join(", ")
}

/// A running `atoll up`.
struct Network {
    control: Control,
    up: Proc,
    node: u32,
    entry: SocketAddr,
    data: PathBuf,
    /// The bundled lobby, which only serves until the scenario's own runs.
    bundled: Value,
}

/// A small Studio bundle in the form the host checks. Nobody opens Studio here.
fn bundle(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let file = |extension: &str, bytes: &[u8]| -> Result<String> {
        let name = format!("studio-{}.{extension}", blake3::hash(bytes));
        std::fs::write(dir.join(&name), bytes)?;
        Ok(name)
    };
    let css = file("css", b"/* bench */")?;
    let js = file("js", b"")?;
    let wasm = file("wasm", b"\0asm\x01\0\0\0")?;
    let index = format!(
        r#"<!doctype html><html lang="en"><head><link rel="stylesheet" href="/{css}"><link rel="preload" href="/{wasm}"><script type="module" src="/{js}"></script></head><body></body></html>"#
    );
    std::fs::write(dir.join("index.html"), index)?;
    Ok(())
}

/// `atoll up` reads the game templates from `target/games` of its directory,
/// unless they were built in.
fn games(home: &Path) -> Result<()> {
    let target = home.join("target/games");
    std::fs::create_dir_all(&target)?;
    for name in ["capture.wasm", "capture.blake3"] {
        std::fs::copy(Path::new("target/games").join(name), target.join(name))
            .context("reading target/games, build it with `cargo xtask games`")?;
    }
    Ok(())
}

async fn start(args: &Args, dir: &Path) -> Result<Network> {
    let program = args.bin_dir.join("atoll");
    let (home, data) = (dir.join("home"), dir.join("data"));
    std::fs::create_dir_all(&home)?;
    bundle(&dir.join("studio"))?;
    games(&home)?;
    let password = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let mut bootstrap = atoll(&program, &home);
    bootstrap
        .args(["auth", "bootstrap", "--data-dir"])
        .arg(&data);
    with_password(bootstrap, &password).await?;

    let base = args.port_base;
    let words = [
        "up",
        "--json",
        "--offline-dev",
        "--listen-api",
        &format!("127.0.0.1:{base}"),
        "--listen-public",
        &format!("127.0.0.1:{}", base + 1),
        "--game-ports",
        &format!("{}-{}", base + 10, base + 29),
        "--data-dir",
        &data.display().to_string(),
        "--studio-dir",
        &dir.join("studio").display().to_string(),
    ]
    .map(String::from);
    let mut up = Proc::spawn("control", &program, &words, &home, None)?;
    let log = home.join("control.log");
    let ready = timeout(Duration::from_secs(180), async {
        loop {
            ensure!(up.alive(), "atoll up ended, see its log");
            let text = std::fs::read(&log)?;
            let ready = String::from_utf8_lossy(&text)
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .find(|line| line["ready"] == true);
            if let Some(ready) = ready {
                return anyhow::Ok(ready);
            }
            sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .context("waiting for atoll up")??;
    let text = |field: &str| {
        ready[field]
            .as_str()
            .with_context(|| format!("atoll up reported no {field}"))
    };
    let control = Control {
        program: program.clone(),
        home: home.clone(),
        server: format!("http://{}", text("api")?),
        scope: json!({"network": text("network_id")?}).to_string(),
        network: ready["network_id"].clone(),
    };
    let mut login = atoll(&program, &home);
    login.args(["auth", "login", "--server", &control.server]);
    with_password(login, &password).await?;
    // Keep the four-server scenario comparable across machines. The bundled
    // lobby is the only reservation while we set both ceilings.
    let budget = json!({"cpu_millis": 2_500, "memory_mib": 2_304});
    let headroom = json!({"cpu_millis": 500, "memory_mib": 256});
    control
        .change(
            "network.resources.set",
            json!({"network_id": control.network, "budget": budget, "headroom": headroom}),
        )
        .await?;
    control
        .change(
            "node.resources.set",
            json!({
                "network_id": control.network, "node_id": text("node_id")?,
                "capacity": budget, "headroom": headroom,
            }),
        )
        .await?;
    Ok(Network {
        entry: text("public")?.parse()?,
        node: ready["node_pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .context("atoll up reported no node")?,
        bundled: ready["group_id"].clone(),
        control,
        up,
        data,
    })
}

/// A process of the network and what it does.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Member {
    pid: u32,
    name: String,
}

/// The network's processes, from lines of `pid ppid arguments`. `servers`
/// names the server of an instance ID.
fn members(list: &str, up: u32, node: u32, servers: &BTreeMap<String, String>) -> Vec<Member> {
    let rows: Vec<(u32, u32, &str)> = list
        .lines()
        .filter_map(|line| {
            let (pid, rest) = line.trim_start().split_once(char::is_whitespace)?;
            let (parent, arguments) = rest
                .trim_start()
                .split_once(char::is_whitespace)
                .unwrap_or((rest.trim(), ""));
            Some((pid.parse().ok()?, parent.parse().ok()?, arguments))
        })
        .collect();
    let mut found = vec![Member {
        pid: up,
        name: "control".into(),
    }];
    let mut next = 0;
    while next < found.len() {
        let parent = found[next].clone();
        next += 1;
        for (pid, _, arguments) in rows.iter().filter(|(_, above, _)| *above == parent.pid) {
            // The node starts one monitor per server, which starts the server.
            let instance = arguments
                .split_once("/instances/")
                .and_then(|(_, path)| path.split('/').next())
                .filter(|_| arguments.contains("supervise"));
            let name = if *pid == node {
                "node".into()
            } else if let Some(instance) = instance {
                let server = servers.get(instance).map_or("unknown", String::as_str);
                format!("{server} monitor")
            } else if let Some(server) = parent.name.strip_suffix(" monitor") {
                server.into()
            } else {
                format!("other below {}", parent.name)
            };
            found.push(Member { pid: *pid, name });
        }
    }
    found
}

impl Network {
    async fn members(&self, servers: &BTreeMap<String, String>) -> Result<Vec<Member>> {
        let output = Command::new("ps")
            .args(["-axww", "-o", "pid=,ppid=,args="])
            .output()
            .await
            .context("listing the processes")?;
        let list = String::from_utf8_lossy(&output.stdout);
        let mut members = members(&list, self.up.pid, self.node, servers);
        // The same order in every snapshot, by name.
        members.sort_by(|a, b| (&a.name, a.pid).cmp(&(&b.name, b.pid)));
        Ok(members)
    }

    /// Memory of the management processes with no game server active.
    async fn idle(&self, seconds: u64) -> Result<Value> {
        self.scale_bundled(0).await?;
        self.control.settled(0).await?;
        sleep(Duration::from_secs(seconds)).await;
        ensure!(
            self.control.settled(0).await?.is_empty(),
            "a game server started during the idle time"
        );
        let mut processes = BTreeMap::new();
        for member in self.members(&BTreeMap::new()).await? {
            let usage = usage(&member)?;
            *processes.entry(member.name).or_insert(0.0) += mib(&usage);
        }
        Ok(json!({
            "seconds": seconds,
            "total_mib": processes.values().sum::<f64>(),
            "processes": processes,
        }))
    }

    async fn scale_bundled(&self, replicas: u32) -> Result<()> {
        self.control.scale(&self.bundled, replicas).await
    }

    /// Start the servers of the scenario and send players to them by address.
    /// Returns the name of each server by its instance ID.
    async fn furnish(&self, most: usize) -> Result<BTreeMap<String, String>> {
        let control = &self.control;
        let network = json!({"network_id": control.network});
        // `atoll up` also offers a template for development servers.
        let mut manifest = control.template("lobby").await?["revisions"]["1"].take();
        ensure!(manifest.is_object(), "the bundled lobby has no template");
        for schemas in ["install_gameplay", "install_packs"] {
            control
                .change(&format!("kraken.schema.{schemas}"), json!({}))
                .await?;
        }
        // A game server reserves twice its memory while it starts, so the
        // arenas come first. All four fill the node's fixed budget exactly.
        let mut names = Vec::new();
        for key in ARENAS {
            eprintln!("[bench] testing and starting {key}");
            let arena = control.arena(key).await?;
            names.push((arena, key));
        }
        let share = json!({"cpu_millis": 500, "memory_mib": 512});
        manifest["resources"] = json!({"steady": share, "startup": share});
        manifest["capacity"]["players"] = json!(most + 20);
        eprintln!("[bench] starting the lobby and survival");
        let lobby = control.group(LOBBY, "lobby", &manifest).await?;
        manifest["distro"] = json!("survival");
        manifest["world"] = json!("writable");
        let survival = control.group(SURVIVAL, "survival", &manifest).await?;
        // A player who comes back within the grace period is led to the old
        // server or a lobby, whatever host they ask for. Without the period a
        // bot that leaves for the other server gets there.
        let mut limits = control.read("reservation.limits.get", &network).await?;
        limits["limits"]["reconnect_seconds"] = json!(0);
        control
            .change(
                "reservation.limits.set",
                json!({
                    "network_id": control.network, "expected_revision": limits["revision"],
                    "limits": limits["limits"],
                }),
            )
            .await?;
        let rules = rules(&lobby, &survival);
        control
            .change(
                "routing.policy.publish",
                json!({
                    "network_id": control.network, "expected_revision": 0,
                    "policy": {"rules": rules},
                }),
            )
            .await?;
        let rooms: Vec<Value> = names
            .iter()
            .map(|(group, key)| {
                json!({
                    "host": key, "group": group, "minimum": SEATS, "shorten_at": SEATS,
                    "capacity": SEATS, "countdown_seconds": 0, "short_seconds": 0,
                    "matchmaking": {
                        "revision": 1, "teams": 2, "team_size": SEATS / 2,
                        "prepare_seconds": 120, "round_seconds": 7200,
                    },
                })
            })
            .collect();
        control
            .change(
                "queue.settings.set",
                json!({
                    "network_id": control.network, "expected_revision": 0,
                    "policy": {"rooms": rooms, "lobby": lobby},
                }),
            )
            .await?;
        names.extend([(lobby, LOBBY), (survival, SURVIVAL)]);
        let live = control.settled(names.len()).await?;
        self.routed().await?;
        for host in [LOBBY, SURVIVAL] {
            control.open(json!({"host": host})).await?;
        }
        // What the queue asks before it places a match.
        for (group, host) in names.iter().filter(|(_, name)| ARENAS.contains(name)) {
            let team = json!({
                "host": host, "group": group, "purpose": "party_move", "party_size": SEATS,
            });
            control.open(team).await?;
        }
        Ok(live
            .iter()
            .filter_map(|row| {
                let (_, name) = names.iter().find(|(group, _)| *group == row["group_id"])?;
                Some((row["id"].as_str()?.to_owned(), (*name).to_owned()))
            })
            .collect())
    }

    /// Wait until the proxy uses the published addresses.
    async fn routed(&self) -> Result<()> {
        let start = Instant::now();
        loop {
            let output = atoll(&self.control.program, &self.control.home)
                .args(["status", "--json", "--data-dir"])
                .arg(&self.data)
                .stdin(Stdio::null())
                .output()
                .await?;
            let status: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
            if status["routing_revision"].as_u64().is_some_and(|n| n >= 1) {
                return Ok(());
            }
            ensure!(
                start.elapsed() < Duration::from_secs(60),
                "the proxy did not take over the addresses"
            );
            sleep(Duration::from_millis(500)).await;
        }
    }

    /// Stop everything. Servers have their own monitors, so what is left after
    /// the clean stop is ended one by one.
    async fn stop(self) {
        let owned = self.members(&BTreeMap::new()).await.unwrap_or_default();
        self.up.stop(Duration::from_secs(90)).await;
        for member in owned {
            // A process of the same number that is no part of the network any
            // more is not ours to stop.
            let ours = std::process::Command::new("ps")
                .args(["-ww", "-o", "args=", "-p", &member.pid.to_string()])
                .output()
                .is_ok_and(|output| {
                    let data = self.data.display().to_string();
                    String::from_utf8_lossy(&output.stdout).contains(&data)
                });
            if ours {
                eprintln!("[bench] {} did not stop and is ended", member.name);
                let _ = std::process::Command::new("kill")
                    .args(["-KILL", &member.pid.to_string()])
                    .status();
            }
        }
    }
}

fn usage(member: &Member) -> Result<Usage> {
    procs::usage(member.pid).with_context(|| format!("{} is not running", member.name))
}

fn mib(usage: &Usage) -> f64 {
    usage.rss_kib as f64 / 1024.0
}

/// What a server reported about its ticks: counters since its start and its
/// recent rate. The length of single ticks is not used. A report holds one of
/// them, always taken at the same place of the tick grid, which misses slow ones.
#[derive(Clone, Debug, Default)]
struct Heard {
    first: Option<(u64, u64)>,
    last: (u64, u64),
    rates: Vec<f64>,
}

impl Heard {
    fn hear(&mut self, metrics: &Value) {
        let number = |field: &str| metrics[field].as_u64();
        let (Some(ticks), Some(missed), Some(rate)) = (
            number("tick_count"),
            number("missed_deadlines"),
            number("tps_milli"),
        ) else {
            return;
        };
        let now = (ticks, missed);
        match self.first {
            None => self.first = Some(now),
            // The same report as before.
            Some(_) if self.last == now => return,
            Some(_) => self.rates.push(rate as f64 / 1000.0),
        }
        self.last = now;
    }

    fn rate(&self) -> Option<f64> {
        (!self.rates.is_empty()).then(|| self.rates.iter().sum::<f64>() / self.rates.len() as f64)
    }

    /// Ticks since the first report, and those that ended too late.
    fn counted(&self) -> (u64, u64) {
        let (ticks, missed) = self.first.unwrap_or(self.last);
        (
            self.last.0.saturating_sub(ticks),
            self.last.1.saturating_sub(missed),
        )
    }

    fn reported(&self) -> Value {
        let (ticks, missed) = self.counted();
        json!({
            "reports": self.rates.len(),
            "ticks": ticks,
            "missed_share": (ticks > 0).then(|| missed as f64 / ticks as f64),
        })
    }
}

/// One target and how close a step came to it.
fn limit(name: String, value: Option<f64>, target: f64, broke: bool) -> Value {
    json!({"limit": name, "value": value, "target": target, "broke": broke})
}

/// Every target of docs/vision.md that this scenario can judge, most basic first.
fn limits(
    idle_mib: f64,
    total_mib: f64,
    lost: usize,
    waiting: f64,
    heard: &BTreeMap<String, Heard>,
) -> Vec<Value> {
    let mut limits = vec![
        limit(
            "bots that could not join or were lost".into(),
            Some(lost as f64),
            0.0,
            lost > 0,
        ),
        // They are connected and play nowhere. One that waits for a moment does
        // not count, a line that stands for half of the window does.
        limit(
            "bots in the waiting room".into(),
            Some(waiting),
            0.0,
            waiting > 0.0,
        ),
    ];
    for (server, heard) in heard {
        let rate = heard.rate();
        limits.push(limit(
            format!("ticks per second of {server}"),
            rate,
            20.0,
            rate.is_some_and(|rate| rate < baseline::TICK_RATE),
        ));
        let late = heard.reported()["missed_share"].as_f64();
        limits.push(limit(
            format!("share of late ticks of {server}"),
            late,
            LATE_SHARE,
            late.is_some_and(|late| late >= LATE_SHARE),
        ));
    }
    limits.push(limit(
        "memory of all processes in MiB".into(),
        Some(total_mib),
        HOST_MIB,
        total_mib >= HOST_MIB,
    ));
    // It does not depend on the bots, so it never ends the steps.
    limits.push(limit(
        "memory without game servers in MiB".into(),
        Some(idle_mib),
        IDLE_MIB,
        idle_mib >= IDLE_MIB,
    ));
    limits
}

/// The first target that the bots broke.
fn broken(limits: &[Value]) -> Option<&str> {
    limits
        .iter()
        .filter(|limit| limit["limit"] != "memory without game servers in MiB")
        .find(|limit| limit["broke"] == true)
        .and_then(|limit| limit["limit"].as_str())
}

/// Who asks for a host gets its server. A player in the waiting room can only go
/// to a lobby. Without the first rule, one who asked for survival would wait
/// there forever and hold up everybody behind. The last rule is the one of a new
/// network. The queue needs it to place a match, whose hosts have no rule.
fn rules(lobby: &Value, survival: &Value) -> Value {
    json!([
        {"name": "waiting", "when": {"purpose": "fallback"}, "group": lobby},
        {"name": LOBBY, "when": {"host": LOBBY}, "group": lobby},
        {"name": SURVIVAL, "when": {"host": SURVIVAL}, "group": survival},
        {"name": "default"},
    ])
}

/// Tickets for any server rather than for the room of a match.
fn admissions(tickets: &[Value]) -> usize {
    tickets
        .iter()
        .filter(|ticket| ticket["room"].is_null())
        .count()
}

const FIGHTERS: usize = ARENAS.len() * SEATS;

/// How long the queue may take to fill both arenas.
const SEATING: Duration = Duration::from_secs(150);

/// The loads of the four kinds of places.
struct Loads {
    arenas: Vec<Arc<Load>>,
    lobby: Arc<Load>,
    survival: Arc<Load>,
}

impl Loads {
    fn new(args: &Args) -> Self {
        let base = Load {
            chat_every: args.chat_every,
            arena_size: SEATS,
            view_distance: 6,
            ..Load::default()
        };
        let place = |name: &str| Load {
            host: Some(name.into()),
            servers: vec![name.into()],
            ..base.clone()
        };
        Self {
            arenas: ARENAS
                .iter()
                .map(|name| {
                    Arc::new(Load {
                        ground: Some(64.0),
                        center: Some(RING),
                        queued: true,
                        arenas: ARENAS.len(),
                        ..place(name)
                    })
                })
                .collect(),
            // The bundled platform is nine blocks wide, as wide as the bots roam.
            lobby: Arc::new(Load {
                ground: Some(64.0),
                center: Some([0.5, 0.5]),
                ..place(LOBBY)
            }),
            survival: Arc::new(Load {
                placed: true,
                ..place(SURVIVAL)
            }),
        }
    }

    fn of(&self, part: Part) -> &Arc<Load> {
        match part {
            Part::Arena(arena) => &self.arenas[arena],
            // Its match never starts, because the arena's only one is taken.
            Part::Queue => &self.arenas[0],
            Part::Lobby => &self.lobby,
            Part::Survival => &self.survival,
        }
    }
}

/// Roles in the lobby. Survival bots stand, because its terrain has hills.
const LOBBY_MIX: &str = "walk=35,sprint=15,jump=15,idle=35";

fn roles(bots: usize) -> Result<Vec<Role>> {
    let mix = crate::parse_mix(LOBBY_MIX)?;
    Ok((0..bots)
        .map(|index| match part(index) {
            Part::Arena(_) => Role::Fight,
            Part::Queue | Part::Survival => Role::Idle,
            Part::Lobby => role(&mix, index),
        })
        .collect())
}

/// What the bots should do. Whoever moves between the lobby and survival
/// spends half of the time in each.
fn expected(
    roles: &[Role],
    loads: &Loads,
    seconds: f64,
    moving: bool,
) -> Vec<(&'static str, Expected)> {
    let (fighters, others) = roles.split_at(roles.len().min(ARENAS.len() * SEATS));
    let fights = bots::expected(fighters, &loads.arenas[0], seconds);
    let share = if moving { 0.5 } else { 1.0 };
    let walks = bots::expected(others, &loads.lobby, seconds * share);
    fights
        .into_iter()
        .zip(walks)
        .map(|((name, fights), (_, walks))| (name, fights.plus(walks)))
        .collect()
}

/// Blocks from the spawn of survival, in each direction, over which its bots are
/// spread. Most of them stay in view of each other.
const RANGE: u32 = 50;

/// How long the spread may take. The node fetches a command every few seconds.
const SPREADING: Duration = Duration::from_secs(15);

/// Bots that touch one of them before the driver spreads them during a step. The
/// engine hurts a player who touches 24 others.
const CROWD: usize = 12;

/// The console command that puts players on the surface, three blocks apart.
fn spread_command([x, z]: [f64; 2], players: &str) -> String {
    format!("spreadplayers {x:.1} {z:.1} 3 {RANGE} false {players}")
}

/// Everybody who stands at this place.
fn players_at([x, y, z]: [f64; 3]) -> String {
    format!("@a[x={x:.1},y={y:.1},z={z:.1},distance=..2]")
}

/// Whether two players touch. One is 0.6 blocks wide.
fn touch(a: &[f64; 3], b: &[f64; 3]) -> bool {
    (a[0] - b[0]).abs() < 0.6 && (a[2] - b[2]).abs() < 0.6
}

/// How many others touch the bot at this place.
fn touching(places: &Places, at: &[f64; 3]) -> usize {
    let there = places.values().filter(|other| touch(at, other)).count();
    there.saturating_sub(1)
}

/// The place that most bots share, and how many others touch the one there.
fn busiest(places: &Places) -> Option<([f64; 3], usize)> {
    places
        .values()
        .map(|at| (*at, touching(places, at)))
        .max_by_key(|(_, others)| *others)
}

/// Bots that still stand where they stood before the spread, or touch another.
fn unplaced(before: &Places, now: &Places) -> usize {
    now.iter()
        .filter(|(index, at)| {
            before.get(*index).is_some_and(|old| touch(old, at)) || touching(now, at) > 0
        })
        .count()
}

/// Name of the operation behind Studio's console.
const CONSOLE: &str = "instance.console.send";

/// A line for the console of the survival server, as input of [`CONSOLE`].
async fn console_input(
    control: &Control,
    servers: &BTreeMap<String, String>,
    line: String,
) -> Result<Value> {
    let rows = control.instances().await?;
    let survival = |row: &&Value| {
        let name = row["id"].as_str().and_then(|id| servers.get(id));
        name.is_some_and(|name| name == SURVIVAL)
    };
    let row = rows
        .iter()
        .find(survival)
        .context("the survival server is not listed")?;
    Ok(json!({
        "network_id": control.network, "group_id": row["group_id"],
        "instance_id": row["id"], "generation": row["generation"], "command": line,
    }))
}

/// Spread the bots in survival. All of them join on one block, where the engine's
/// rule against crowding would kill them over and over. `waiting` bots are in the
/// waiting room, where no command reaches them.
async fn spread(
    network: &Network,
    servers: &BTreeMap<String, String>,
    tally: &Tally,
    spawn: [f64; 2],
    waiting: usize,
) -> Result<()> {
    let before = tally.places();
    let control = &network.control;
    let input = console_input(control, servers, spread_command(spawn, "@a")).await?;
    control.change(CONSOLE, input).await?;
    // A few can join, die or come back from the lobby in the meantime.
    let done = || {
        let now = tally.places();
        unplaced(&before, &now) <= now.len() / 10 + waiting
    };
    if !bots::settle(SPREADING, done).await {
        let now = tally.places();
        bail!(
            "{} of {} bots in survival do not stand apart {SPREADING:?} after the command to \
             spread them, see the log of the server {SURVIVAL}",
            unplaced(&before, &now),
            now.len()
        );
    }
    eprintln!(
        "[bench] {} bots in survival stand apart",
        tally.places().len()
    );
    Ok(())
}

/// Bots that come over from the lobby during a step join on the spawn. Spread
/// them before they are a crowd, and leave everybody else in place.
async fn disperse(
    network: &Network,
    servers: &BTreeMap<String, String>,
    tally: &Tally,
    spawn: [f64; 2],
) {
    let Some((at, _)) = busiest(&tally.places()).filter(|(_, others)| *others >= CROWD) else {
        return;
    };
    // One attempt, because a longer one would hold up the look at the servers.
    let sent = async {
        let control = &network.control;
        let line = spread_command(spawn, &players_at(at));
        let input = console_input(control, servers, line).await?;
        control.apply(CONSOLE, &input).await
    };
    if let Err(error) = sent.await {
        eprintln!("[bench] could not spread the bots that came to survival: {error:#}");
    }
}

fn snapshot(members: &[Member], tally: &Tally) -> Result<Snapshot> {
    Ok(Snapshot {
        at: Instant::now(),
        wall: SystemTime::now(),
        raw: record::raw_clock(),
        usage: members.iter().map(usage).collect::<Result<_>>()?,
        // Servers of a node get no stats file, see docs/architecture/benchmarks.md.
        metrics: vec![BTreeMap::new(); members.len()],
        wire: atoll_wire::stats::snapshot(),
        driver: procs::own_usage()?,
        actions: tally.counts(),
        undecoded: tally.undecoded(),
    })
}

/// Start the network once, measure it idle and then with each bot count.
pub(crate) async fn session(
    args: &Args,
    counts: &[usize],
    round: usize,
    save: &mut dyn FnMut(Value) -> Result<()>,
) -> Result<()> {
    let dir = args.work_dir.join(SCENARIO);
    fresh_dir(&dir)?;
    eprintln!("[bench] {SCENARIO} with {counts:?} bots, round {round}: starting atoll up");
    let network = start(args, &dir).await?;
    let result = run(args, counts, round, &network, save).await;
    network.stop().await;
    result
}

async fn run(
    args: &Args,
    counts: &[usize],
    round: usize,
    network: &Network,
    save: &mut dyn FnMut(Value) -> Result<()>,
) -> Result<()> {
    let most = counts.last().copied().context("no bot count")?;
    eprintln!(
        "[bench] measuring without game servers after {} s",
        args.idle
    );
    let idle = network.idle(args.idle).await?;
    let servers = network.furnish(most).await?;
    let loads = Loads::new(args);
    let roles = roles(most)?;
    let tally = Arc::new(Tally::default());
    let (stop, halt) = watch::channel(false);
    let mut players = JoinSet::new();
    let mut present = 0;
    let mut spawn = None;
    let mut result = Ok(());
    for &count in counts {
        let joined = Instant::now();
        let mut waited = Duration::ZERO;
        // A waiting room takes no more players until its match has started, so
        // the fighters come first and the two who wait after them.
        let (fighters, others): (Vec<_>, Vec<_>) =
            (present..count).partition(|index| matches!(part(*index), Part::Arena(_)));
        for wave in fighters.chunks(10).chain(others.chunks(10)) {
            if present < FIGHTERS && wave.first() == others.first() {
                let queued = Instant::now();
                seated(network, &tally).await?;
                waited = queued.elapsed();
            }
            let mut logins = JoinSet::new();
            for &index in wave {
                let (load, role) = (loads.of(part(index)).clone(), roles[index]);
                let entry = network.entry;
                logins.spawn(async move {
                    (
                        index,
                        bots::connect(entry, bot_name(index), role, &load).await,
                    )
                });
            }
            while let Some(login) = logins.join_next().await {
                match login? {
                    (index, Ok(bot)) => {
                        let role = roles[index];
                        join(
                            &mut players,
                            args,
                            network,
                            &loads,
                            index,
                            bot,
                            role,
                            &tally,
                            &halt,
                        );
                    }
                    (index, Err(error)) => {
                        eprintln!("[bench] bot {index} could not join: {error}");
                        tally.failed.fetch_add(1, Relaxed);
                    }
                }
            }
        }
        present = count;
        let step = Step {
            scenario: SCENARIO,
            bots: count,
            round,
            join_seconds: (joined.elapsed() - waited).as_secs_f64(),
        };
        let measured = Measured {
            idle: &idle,
            servers: &servers,
            loads: &loads,
            roles: &roles[..count],
        };
        match measure(args, &step, network, &measured, &tally, &mut spawn).await {
            Ok(record) => {
                let broke = record["host"]["broke"].as_str().map(String::from);
                result = save(record);
                if let Some(limit) = broke {
                    eprintln!("[bench] {count} bots broke a target first: {limit}");
                    break;
                }
            }
            Err(error) => result = Err(error),
        }
        if result.is_err() {
            break;
        }
    }
    let _ = stop.send(true);
    let stopping = Instant::now();
    while let Ok(Some(_)) = timeout(Duration::from_secs(10), players.join_next()).await {
        if stopping.elapsed() > Duration::from_secs(10) {
            break;
        }
    }
    players.abort_all();
    result
}

#[allow(clippy::too_many_arguments)]
fn join(
    players: &mut JoinSet<()>,
    args: &Args,
    network: &Network,
    loads: &Loads,
    index: usize,
    bot: Bot,
    role: Role,
    tally: &Arc<Tally>,
    halt: &watch::Receiver<bool>,
) {
    let part = part(index);
    let (tally, halt) = (tally.clone(), halt.clone());
    match part {
        Part::Arena(_) | Part::Queue => {
            let load = loads.of(part).clone();
            players.spawn(bots::play(index, bot, role, load, tally, halt));
        }
        Part::Lobby | Part::Survival => {
            let mut places = vec![
                (loads.lobby.clone(), role),
                (loads.survival.clone(), Role::Idle),
            ];
            if part == Part::Survival {
                places.reverse();
            }
            players.spawn(bots::wander(
                index,
                bot,
                network.entry,
                places,
                args.switch_every,
                tally,
                halt,
            ));
        }
    }
}

/// What stays the same over the steps of a session.
struct Measured<'a> {
    idle: &'a Value,
    servers: &'a BTreeMap<String, String>,
    loads: &'a Loads,
    roles: &'a [Role],
}

/// Wait until every fighter plays. The servers report every ten seconds, and a
/// match takes several reports to start.
async fn seated(network: &Network, tally: &Tally) -> Result<()> {
    let start = Instant::now();
    let done = || tally.seated.load(Relaxed) >= FIGHTERS;
    if bots::settle(SEATING, done).await {
        let seconds = start.elapsed().as_secs_f64();
        eprintln!("[bench] all {FIGHTERS} fighters play after {seconds:.0} s");
        return Ok(());
    }
    // The record is refused for the missing fights. This says why.
    let queue = json!({"network_id": network.control.network});
    eprintln!(
        "[bench] only {} of {FIGHTERS} fighters play, the queue says: {}",
        tally.seated.load(Relaxed),
        network.control.read("queue.inspect", &queue).await?
    );
    Ok(())
}

async fn measure(
    args: &Args,
    step: &Step<'_>,
    network: &Network,
    about: &Measured<'_>,
    tally: &Tally,
    spawn: &mut Option<[f64; 2]>,
) -> Result<Value> {
    bots::settle(Duration::from_secs(5), || {
        tally.online() + tally.failed.load(Relaxed) + tally.disconnected.load(Relaxed) >= step.bots
    })
    .await;
    // One refused bot makes everybody behind it wait too, about a second each.
    let start = Instant::now();
    let waiting = loop {
        let waiting = network.control.waiting().await?;
        if waiting == 0 {
            break waiting;
        }
        if start.elapsed() > SEATING {
            eprintln!("[bench] {waiting} bots are still in the waiting room");
            break waiting;
        }
        sleep(Duration::from_secs(1)).await;
    };
    // Before the first spread everybody stands on the spawn.
    let ([x, _, z], _) = busiest(&tally.places()).context("no bot plays in survival")?;
    let spawn = *spawn.get_or_insert([x, z]);
    spread(network, about.servers, tally, spawn, waiting).await?;
    eprintln!(
        "[bench] {} of {} bots joined in {:.1} s, warming up {} s",
        tally.online(),
        step.bots,
        step.join_seconds,
        args.warmup
    );
    let warm = Instant::now() + Duration::from_secs(args.warmup);
    while Instant::now() < warm {
        let left = warm.saturating_duration_since(Instant::now());
        sleep(left.min(Duration::from_secs(5))).await;
        disperse(network, about.servers, tally, spawn).await;
    }
    let members = network.members(about.servers).await?;
    let first = snapshot(&members, tally)?;
    let mut heard: BTreeMap<String, Heard> = about
        .servers
        .values()
        .map(|name| (name.clone(), Heard::default()))
        .collect();
    let mut online_sum = 0;
    let mut looks = 0_u32;
    let mut fewest = usize::MAX;
    let mut waiting = Vec::new();
    let window = Instant::now();
    let mut second = tokio::time::interval(Duration::from_secs(1));
    // A read that takes longer than a second must not be followed by a burst.
    second.set_missed_tick_behavior(MissedTickBehavior::Delay);
    second.tick().await;
    while window.elapsed() < Duration::from_secs(args.duration) {
        second.tick().await;
        let online = tally.online();
        fewest = fewest.min(online);
        online_sum += online;
        if looks.is_multiple_of(5) {
            match network.control.waiting().await {
                Ok(bots) => waiting.push(bots as f64),
                Err(error) => eprintln!("[bench] skipped one look at the queue: {error:#}"),
            }
            disperse(network, about.servers, tally, spawn).await;
        }
        looks += 1;
        // The next answer holds the same counters, so one failed read loses nothing.
        let rows = network.control.instances().await.unwrap_or_else(|error| {
            eprintln!("[bench] skipped one look at the servers: {error:#}");
            Vec::new()
        });
        for row in rows {
            let name = row["id"].as_str().and_then(|id| about.servers.get(id));
            if let Some(heard) = name.and_then(|name| heard.get_mut(name)) {
                heard.hear(&row["runtime"]["metrics"]);
            }
        }
    }
    let last = snapshot(&members, tally)?;
    let seconds = last.at.duration_since(first.at).as_secs_f64();
    ensure!(
        network.members(about.servers).await? == members,
        "a process of the network started or ended during the window"
    );
    let processes = members
        .iter()
        .map(|member| Process {
            name: member.name.clone(),
            ticks: heard
                .get(&member.name)
                .map_or(Ticks::None, |heard| Ticks::Reported(heard.rate())),
            counters: false,
        })
        .collect();
    let (failed, lost) = (tally.failed.load(Relaxed), tally.disconnected.load(Relaxed));
    let mut record = record::build(&Observation {
        run: args.run.as_deref().unwrap_or("1"),
        machine: procs::machine(),
        settings: args.settings(),
        software: json!({ "atoll-network": {
            "version": args.revision,
            "binary": prepared::digest(&args.bin_dir.join("atoll"))?,
        }}),
        step,
        processes,
        first: &first,
        last: &last,
        idle: None,
        driver_threads: args.driver_threads(),
        displays: None,
        players: Players {
            seconds: online_sum as f64 / f64::from(looks.max(1)) * seconds,
            fewest: if fewest == usize::MAX { 0 } else { fewest },
            failed_joins: failed,
            disconnects: lost,
            undecoded_positions: tally.undecoded_positions.load(Relaxed),
            switches: tally.switches.load(Relaxed),
            switch_failures: tally.switch_failures.load(Relaxed),
        },
        expected: expected(about.roles, about.loads, seconds, args.switch_every > 0.0),
        reports: BTreeMap::new(),
        profiled: false,
    });
    for process in record["processes"].as_array_mut().into_iter().flatten() {
        let name = process["name"].as_str().unwrap_or_default().to_owned();
        if let Some(heard) = heard.get(&name) {
            process["missed_deadlines"] = json!(heard.counted().1);
            process["reported_ticks"] = heard.reported();
        }
    }
    let total_mib = last.usage.iter().map(mib).sum::<f64>();
    let busy = |snapshot: &Snapshot| -> f64 {
        snapshot.usage.iter().map(|one| one.user + one.system).sum()
    };
    let idle_mib = about.idle["total_mib"].as_f64().unwrap_or(f64::NAN);
    let waiting = json!({
        "median": baseline::median(&waiting),
        "most": waiting.iter().copied().fold(0.0, f64::max),
    });
    let stuck = waiting["median"].as_f64().unwrap_or(0.0);
    let limits = limits(idle_mib, total_mib, failed + lost, stuck, &heard);
    record["host"] = json!({
        "bots": parts(step.bots),
        "idle": about.idle,
        "waiting": waiting,
        "total_rss_mib": total_mib,
        "total_cores": (busy(&last) - busy(&first)) / seconds,
        "broke": broken(&limits),
        "limits": limits,
    });
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hundred_bots_fill_every_place() -> Result<()> {
        assert_eq!(
            parts(100),
            json!({"arenas": 32, "queue": 2, "lobby": 44, "survival": 22})
        );
        for place in ["arenas", "queue", "lobby", "survival"] {
            assert!(parts(LEAST)[place] != 0, "{place}");
        }
        let roles = roles(100)?;
        let fighters = roles.iter().filter(|role| **role == Role::Fight).count();
        assert_eq!((roles.len(), fighters), (100, 32));
        Ok(())
    }

    #[test]
    fn all_fighters_have_opponents_and_wanderers_walk_half_of_the_time() -> Result<()> {
        let args = Args::parse("--suite host".split(' ').map(String::from))?;
        let loads = Loads::new(&args);
        let roles = roles(100)?;
        let mean = |moving: bool, name: &str| {
            expected(&roles, &loads, 60.0, moving)
                .into_iter()
                .find_map(|(action, expected)| (action == name).then_some(expected.mean))
                .unwrap_or(f64::NAN)
        };
        // 32 fighters strike in one of twelve ticks each.
        assert_eq!(mean(false, "attacks"), 3200.0);
        let fights = 32.0 * 1200.0;
        let walks = mean(false, "moves") - fights;
        assert!(walks > 0.0);
        assert!((mean(true, "moves") - fights - walks / 2.0).abs() < 1e-6);
        Ok(())
    }

    #[test]
    fn bots_on_the_spawn_are_a_crowd_until_they_are_spread() {
        let spawn = [-7.5, 71.0, 8.5];
        assert_eq!(
            spread_command([spawn[0], spawn[2]], "@a"),
            "spreadplayers -7.5 8.5 3 50 false @a"
        );
        assert_eq!(players_at(spawn), "@a[x=-7.5,y=71.0,z=8.5,distance=..2]");
        let before: Places = (0..20).map(|index| (index, spawn)).collect();
        assert_eq!(busiest(&before), Some((spawn, 19)));
        assert_eq!(busiest(&Places::new()), None);
        assert_eq!(unplaced(&before, &before), 20);
        let mut now: Places = (0..20)
            .map(|index| (index, [index as f64 * 2.0 + 0.5, 70.0, 20.5]))
            .collect();
        assert_eq!(unplaced(&before, &now), 0);
        // One died and is back on the spawn. Two others stand in one place.
        now.insert(0, spawn);
        now.insert(1, [4.5, 70.0, 20.5]);
        assert_eq!(unplaced(&before, &now), 3);
        // A single bot that was not moved is not spread either.
        let alone = Places::from([(36, spawn)]);
        assert_eq!(unplaced(&alone, &alone), 1);
    }

    #[test]
    fn every_process_below_the_network_gets_its_name() {
        let list = "    1     0 init\n\
                    40     1 /b/atoll up --json --data-dir /w/data\n\
                    41    40 /b/atoll node local\n\
                    50    41 /b/atoll node supervise --directory /w/data/node/instances/ins_a/3\n\
                    51    50 /w/runtime --config atoll.toml --data-dir ../data --port 24212\n\
                    60    41 /b/atoll node supervise --directory /w/data/node/instances/ins_b/1\n\
                    70     1 /b/atoll up --data-dir /other\n\
                    71    70 /b/atoll node local\n";
        let servers = BTreeMap::from([("ins_a".to_owned(), LOBBY.to_owned())]);
        let found: Vec<(u32, String)> = members(list, 40, 41, &servers)
            .into_iter()
            .map(|member| (member.pid, member.name))
            .collect();
        let named = |pid: u32, name: &str| (pid, name.to_owned());
        assert_eq!(
            found,
            [
                named(40, "control"),
                named(41, "node"),
                named(50, "bench-lobby monitor"),
                named(60, "unknown monitor"),
                named(51, "bench-lobby"),
            ]
        );
    }

    #[test]
    fn a_wait_for_a_server_names_its_phase_and_the_reason() {
        let starting = json!({"phase": "starting", "transitions": [
            {"reason": "verifying_artifacts"}, {"reason": "process_started"},
        ]});
        let failed = json!({"phase": "failed", "transitions": [{"reason": "port_busy"}]});
        assert!(!ended(&starting) && !serving(&starting) && ended(&failed));
        assert_eq!(
            phases(&[starting, failed]),
            "starting (process_started), failed (port_busy)"
        );
        assert_eq!(phases(&[]), "no server is listed");
    }

    #[test]
    fn a_ticket_for_a_match_is_not_a_player_without_a_server() {
        let tickets = [
            json!({"ticket": "a", "room": "grp_a"}),
            json!({"ticket": "b", "room": null}),
        ];
        assert_eq!(admissions(&tickets), 1);
    }

    fn report(ticks: u64, missed: u64) -> Value {
        json!({"tick_count": ticks, "missed_deadlines": missed, "tps_milli": 20_000})
    }

    #[test]
    fn reports_count_once_and_late_ticks_exactly() {
        let mut heard = Heard::default();
        for metrics in [
            report(1000, 7),
            report(1100, 7),
            report(1100, 7),
            report(1200, 9),
            Value::Null,
        ] {
            heard.hear(&metrics);
        }
        // The first report describes a tick before the window.
        let reported = heard.reported();
        assert_eq!(reported["reports"], 2);
        assert_eq!((heard.rate(), heard.counted()), (Some(20.0), (200, 2)));
        assert_eq!(reported["missed_share"], 0.01);
        assert_eq!(Heard::default().rate(), None);
        assert_eq!(Heard::default().reported()["missed_share"], Value::Null);
    }

    #[test]
    fn the_first_broken_target_has_a_name() {
        let mut fine = Heard::default();
        fine.hear(&report(1000, 0));
        fine.hear(&report(1100, 0));
        let mut heard = BTreeMap::from([(LOBBY.to_owned(), fine.clone())]);
        assert_eq!(broken(&limits(200.0, 900.0, 0, 0.0, &heard)), None);
        // More memory than allowed without players is reported and does not
        // depend on the number of bots.
        let idle = limits(300.0, 900.0, 0, 0.0, &heard);
        assert_eq!(broken(&idle), None);
        assert!(idle.iter().any(|limit| limit["broke"] == true));
        fine.hear(&report(1200, 40));
        heard.insert(SURVIVAL.to_owned(), fine);
        let slow = limits(200.0, 9000.0, 0, 0.0, &heard);
        assert_eq!(broken(&slow), Some("share of late ticks of bench-survival"));
        let lost = limits(200.0, 9000.0, 2, 0.0, &heard);
        assert_eq!(broken(&lost), Some("bots that could not join or were lost"));
        let line = limits(200.0, 900.0, 0, 3.0, &heard);
        assert_eq!(broken(&line), Some("bots in the waiting room"));
        let memory = limits(200.0, 9000.0, 0, 0.0, &BTreeMap::new());
        assert_eq!(broken(&memory), Some("memory of all processes in MiB"));
    }

    #[test]
    fn the_bundle_names_its_files_by_their_content() -> Result<()> {
        let dir = tempfile::tempdir()?;
        bundle(dir.path())?;
        let index = std::fs::read_to_string(dir.path().join("index.html"))?;
        let mut files = 0;
        for entry in std::fs::read_dir(dir.path())? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != "index.html" {
                let digest = blake3::hash(&std::fs::read(entry.path())?).to_string();
                assert!(name.contains(&digest) && index.contains(&name), "{name}");
                files += 1;
            }
        }
        assert_eq!(files, 3);
        Ok(())
    }
}
