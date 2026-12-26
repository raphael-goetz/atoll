//! Play-like CPU benchmark for Atoll and, optionally, a reference server.
//!
//! Starts the processes under test, connects bots that walk, sprint, jump,
//! turn, chat, fight in small arenas and switch servers through the proxy,
//! and records per process: user and system CPU time per connected
//! player-second, resident memory, tick percentiles, traffic and work
//! counters. See `docs/architecture/performance.md` for the method.
//!
//! ```text
//! atoll-bench --scenarios atoll,atoll-proxy --bots 20,100 --repeat 3
//! ```

mod bots;
mod procs;

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    io::Write as _,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use atoll_wire::stats::{self, WireStats};
use bots::{Load, Role, Tally};
use procs::{Proc, Usage};
use serde_json::{Value, json};
use tokio::{
    sync::watch,
    task::JoinSet,
    time::{Instant, sleep},
};

const HELP: &str = "\
atoll-bench: play-like CPU benchmark

Options (defaults in brackets):
  --scenarios LIST     atoll, atoll-proxy, paper, velocity [atoll,atoll-proxy]
  --bots LIST          bot counts per run [20,100]
  --repeat N           rounds; each round runs every scenario once, interleaved [3]
  --warmup SECS        load before measuring [20]
  --duration SECS      measured window [60]
  --mix LIST           role weights [walk=30,sprint=15,jump=15,fight=30,idle=10]
  --chat-every SECS    mean seconds between chat messages per bot, 0 = off [30]
  --switch-every SECS  mean seconds between proxy switches per bot, 0 = off [60]
  --arena-size N       bots per arena [8]
  --arena-spacing B    blocks between arena centres [24]
  --profile            also record a macOS `sample` profile of every process
  --bin-dir DIR        atoll-server and atoll-proxy [directory of this binary]
  --work-dir DIR       runtime directories [target/atoll-bench/work]
  --out DIR            results.jsonl, summary.md and profiles [target/atoll-bench]
  --port-base N        first local port for Atoll processes [25800]
  --java PATH          Java runtime for paper and velocity
  --paper-dir DIR      prepared Paper directory, direct scenario
  --paper-proxied-dir DIR  prepared Paper directory behind Velocity
  --velocity-dir DIR   prepared Velocity directory
  --paper-heap SIZE    Paper -Xms and -Xmx [2G]
  --rcon-password PW   RCON password of the prepared Paper directories [atoll-bench-local]
";

#[derive(Clone, Debug)]
struct Args {
    scenarios: Vec<String>,
    bots: Vec<usize>,
    repeat: usize,
    warmup: u64,
    duration: u64,
    mix: Vec<(Role, u32)>,
    chat_every: f64,
    switch_every: f64,
    arena_size: usize,
    arena_spacing: f64,
    profile: bool,
    bin_dir: PathBuf,
    work_dir: PathBuf,
    out: PathBuf,
    port_base: u16,
    java: Option<PathBuf>,
    paper_dir: Option<PathBuf>,
    paper_proxied_dir: Option<PathBuf>,
    velocity_dir: Option<PathBuf>,
    paper_heap: String,
    rcon_password: String,
}

fn list<T: std::str::FromStr>(text: &str) -> Result<Vec<T>> {
    text.split(',')
        .map(|item| {
            item.trim()
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid value {item}"))
        })
        .collect()
}

impl Args {
    fn parse() -> Result<Self> {
        let exe = std::env::current_exe()?;
        let mut args = Self {
            scenarios: vec!["atoll".into(), "atoll-proxy".into()],
            bots: vec![20, 100],
            repeat: 3,
            warmup: 20,
            duration: 60,
            mix: parse_mix("walk=30,sprint=15,jump=15,fight=30,idle=10")?,
            chat_every: 30.0,
            switch_every: 60.0,
            arena_size: 8,
            arena_spacing: 24.0,
            profile: false,
            bin_dir: exe.parent().context("binary directory")?.to_owned(),
            work_dir: "target/atoll-bench/work".into(),
            out: "target/atoll-bench".into(),
            port_base: 25800,
            java: None,
            paper_dir: None,
            paper_proxied_dir: None,
            velocity_dir: None,
            paper_heap: "2G".into(),
            rcon_password: "atoll-bench-local".into(),
        };
        let mut input = std::env::args().skip(1);
        while let Some(flag) = input.next() {
            if flag == "--profile" {
                args.profile = true;
                continue;
            }
            if flag == "--help" || flag == "-h" {
                print!("{HELP}");
                std::process::exit(0);
            }
            let value = input
                .next()
                .with_context(|| format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--scenarios" => args.scenarios = list(&value)?,
                "--bots" => args.bots = list(&value)?,
                "--repeat" => args.repeat = value.parse()?,
                "--warmup" => args.warmup = value.parse()?,
                "--duration" => args.duration = value.parse()?,
                "--mix" => args.mix = parse_mix(&value)?,
                "--chat-every" => args.chat_every = value.parse()?,
                "--switch-every" => args.switch_every = value.parse()?,
                "--arena-size" => args.arena_size = value.parse()?,
                "--arena-spacing" => args.arena_spacing = value.parse()?,
                "--bin-dir" => args.bin_dir = value.into(),
                "--work-dir" => args.work_dir = value.into(),
                "--out" => args.out = value.into(),
                "--port-base" => args.port_base = value.parse()?,
                "--java" => args.java = Some(value.into()),
                "--paper-dir" => args.paper_dir = Some(value.into()),
                "--paper-proxied-dir" => args.paper_proxied_dir = Some(value.into()),
                "--velocity-dir" => args.velocity_dir = Some(value.into()),
                "--paper-heap" => args.paper_heap = value,
                "--rcon-password" => args.rcon_password = value,
                _ => bail!("unknown option {flag}, see --help"),
            }
        }
        if args.duration < 10 || args.bots.contains(&0) || args.arena_size == 0 {
            bail!("use at least 10 measured seconds, one bot and one bot per arena");
        }
        Ok(args)
    }

    fn role(&self, index: usize) -> Role {
        let total: u32 = self.mix.iter().map(|(_, w)| w).sum();
        // Spread the roles evenly, so every arena gets fighters and walkers.
        let slot = ((index as u64 * 7919) % u64::from(total.max(1))) as u32;
        let mut acc = 0;
        for (role, weight) in &self.mix {
            acc += weight;
            if slot < acc {
                return *role;
            }
        }
        Role::Idle
    }
}

fn parse_mix(text: &str) -> Result<Vec<(Role, u32)>> {
    let mut mix = Vec::new();
    for part in text.split(',') {
        let (name, weight) = part
            .split_once('=')
            .context("mix entries look like walk=30")?;
        let role = Role::ALL
            .into_iter()
            .find(|role| role.name() == name.trim())
            .with_context(|| format!("unknown role {name}"))?;
        mix.push((role, weight.trim().parse()?));
    }
    if mix.iter().all(|(_, w)| *w == 0) {
        bail!("the mix needs a positive weight");
    }
    Ok(mix)
}

/// Offline-mode profile ID, as the proxy and Java servers derive it.
fn offline_uuid(name: &str) -> uuid::Uuid {
    uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{name}")).0).into_uuid()
}

fn bot_name(index: usize) -> String {
    format!("bench{index:04}")
}

/// Same terrain and distances as the reference Paper setup.
const FLAT: &str = "world = \"flat\"\nview_distance = 4\nsimulation_distance = 4\n";

/// Processes of one scenario and where the bots connect.
struct Topology {
    procs: Vec<Proc>,
    entry: SocketAddr,
    servers: Vec<String>,
    arena_server: Option<String>,
    lenient: bool,
}

fn write(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

fn fresh_dir(path: &Path) -> Result<()> {
    if path.exists() {
        std::fs::remove_dir_all(path)?;
    }
    std::fs::create_dir_all(path)?;
    Ok(())
}

fn atoll_server(
    args: &Args,
    dir: &Path,
    name: &str,
    port: u16,
    distro: Option<&str>,
    body: &str,
) -> Result<Proc> {
    let config = dir.join(format!("{name}.toml"));
    write(
        &config,
        &format!(
            "[server]\nport = {port}\nmax_players = 2000\nmotd = \"bench\"\nonline_mode = false\n{body}"
        ),
    )?;
    let mut argv = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--data-dir".into(),
        dir.join(format!("{name}-data")).display().to_string(),
    ];
    if let Some(distro) = distro {
        argv.extend(["--distro".into(), distro.into()]);
        if distro == "dev" {
            argv.extend(["--environment".into(), "dev".into()]);
        }
    }
    Proc::spawn(
        name,
        &args.bin_dir.join("atoll-server"),
        &argv,
        dir,
        Some(dir.join(format!("{name}.prom"))),
    )
}

fn java_flags(heap: &str) -> Vec<String> {
    // Aikar's G1 flags, the usual production launch line for Paper.
    let mut flags = vec![format!("-Xms{heap}"), format!("-Xmx{heap}")];
    flags.extend(
        [
            "-XX:+UseG1GC",
            "-XX:+ParallelRefProcEnabled",
            "-XX:MaxGCPauseMillis=200",
            "-XX:+UnlockExperimentalVMOptions",
            "-XX:+DisableExplicitGC",
            "-XX:+AlwaysPreTouch",
            "-XX:G1NewSizePercent=30",
            "-XX:G1MaxNewSizePercent=40",
            "-XX:G1HeapRegionSize=8M",
            "-XX:G1ReservePercent=20",
            "-XX:G1HeapWastePercent=5",
            "-XX:G1MixedGCCountTarget=4",
            "-XX:InitiatingHeapOccupancyPercent=15",
            "-XX:G1MixedGCLiveThresholdPercent=90",
            "-XX:G1RSetUpdatingPauseTimePercent=5",
            "-XX:SurvivorRatio=32",
            "-XX:+PerfDisableSharedMem",
            "-XX:MaxTenuringThreshold=1",
            "-Dusing.aikars.flags=https://mcflags.emc.gs",
            "-Daikars.new.flags=true",
        ]
        .map(String::from),
    );
    flags
}

fn paper(args: &Args, dir: &Path, name: &str, port: u16, rcon_port: u16) -> Result<Proc> {
    let java = args
        .java
        .as_deref()
        .context("--java is required for Paper")?;
    let mut argv = java_flags(&args.paper_heap);
    argv.extend(["-jar".into(), "paper.jar".into(), "--nogui".into()]);
    let mut proc = Proc::spawn(name, java, &argv, dir, None)?;
    proc.rcon = Some((
        (Ipv4Addr::LOCALHOST, rcon_port).into(),
        args.rcon_password.clone(),
    ));
    let _ = port;
    Ok(proc)
}

async fn start(args: &Args, scenario: &str, dir: &Path) -> Result<Topology> {
    let base = args.port_base;
    let local = |port: u16| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    match scenario {
        "atoll" => {
            let server = atoll_server(args, dir, "server", base + 1, None, FLAT)?;
            procs::wait_port(base + 1, Duration::from_secs(60)).await?;
            Ok(Topology {
                procs: vec![server],
                entry: local(base + 1),
                servers: Vec::new(),
                arena_server: None,
                lenient: false,
            })
        }
        "atoll-proxy" => {
            let secret = format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            );
            write(&dir.join("forwarding.secret"), &format!("{secret}\n"))?;
            let forwarding = "[server.forwarding]\nsecret_file = \"forwarding.secret\"\ntrusted_proxies = [\"127.0.0.1\"]\n";
            // Flat terrain like the direct scenario: void distros kick walking bots for floating.
            let terrain = format!("{FLAT}{forwarding}");
            let lobby = atoll_server(args, dir, "lobby", base + 11, None, &terrain)?;
            let arena = atoll_server(args, dir, "arena", base + 12, None, &terrain)?;
            let staff: Vec<String> = (0..args.bots.iter().copied().max().unwrap_or(1))
                .map(|i| format!("\"{}\"", offline_uuid(&bot_name(i))))
                .collect();
            let backend = |name: &str, port: u16, lobby: bool| {
                format!(
                    "[[backends]]\nreplica = \"{name}\"\ngeneration = 1\nendpoint = \"127.0.0.1:{port}\"\nready = true\ncapacity = 2000\nconnections = 0\nlobby = {lobby}\n"
                )
            };
            write(
                &dir.join("proxy.toml"),
                &format!(
                    "[proxy]\nlisten = \"127.0.0.1:{}\"\nonline_mode = false\nmotd = \"bench\"\nmax_players = 2000\ncompression_threshold = 256\nlogin_timeout_ms = 30000\nmax_connections = 4096\nsecret_file = \"forwarding.secret\"\nswitch_staff = [{}]\n\n{}\n{}",
                    base + 10,
                    staff.join(", "),
                    backend("lobby", base + 11, true),
                    backend("arena", base + 12, false),
                ),
            )?;
            procs::wait_port(base + 11, Duration::from_secs(60)).await?;
            procs::wait_port(base + 12, Duration::from_secs(60)).await?;
            let proxy = Proc::spawn(
                "proxy",
                &args.bin_dir.join("atoll-proxy"),
                &[
                    "--config".into(),
                    dir.join("proxy.toml").display().to_string(),
                ],
                dir,
                Some(dir.join("proxy.prom")),
            )?;
            procs::wait_port(base + 10, Duration::from_secs(60)).await?;
            Ok(Topology {
                procs: vec![proxy, lobby, arena],
                entry: local(base + 10),
                servers: vec!["lobby".into(), "arena".into()],
                arena_server: Some("arena".into()),
                lenient: false,
            })
        }
        "paper" => {
            let source = args
                .paper_dir
                .as_deref()
                .context("--paper-dir is required")?;
            let server = paper(args, source, "paper", 25711, 25712)?;
            procs::wait_port(25711, Duration::from_secs(240)).await?;
            Ok(Topology {
                procs: vec![server],
                entry: local(25711),
                servers: Vec::new(),
                arena_server: None,
                lenient: true,
            })
        }
        "velocity" => {
            let java = args.java.as_deref().context("--java is required")?;
            let source = args
                .paper_proxied_dir
                .as_deref()
                .context("--paper-proxied-dir is required")?;
            let velocity_dir = args
                .velocity_dir
                .as_deref()
                .context("--velocity-dir is required")?;
            let server = paper(args, source, "paper", 25713, 25714)?;
            procs::wait_port(25713, Duration::from_secs(240)).await?;
            let argv: Vec<String> = [
                "-Xms512M",
                "-Xmx512M",
                "-XX:+UseG1GC",
                "-XX:G1HeapRegionSize=4M",
                "-XX:+UnlockExperimentalVMOptions",
                "-XX:+ParallelRefProcEnabled",
                "-XX:+AlwaysPreTouch",
                "-XX:MaxInlineLevel=15",
                "-jar",
                "velocity.jar",
            ]
            .map(String::from)
            .to_vec();
            let proxy = Proc::spawn("velocity", java, &argv, velocity_dir, None)?;
            procs::wait_port(25721, Duration::from_secs(120)).await?;
            Ok(Topology {
                procs: vec![proxy, server],
                entry: local(25721),
                servers: Vec::new(),
                arena_server: None,
                lenient: true,
            })
        }
        other => bail!("unknown scenario {other}"),
    }
}

/// Everything read at one instant of a run.
struct Snapshot {
    at: Instant,
    usage: Vec<Usage>,
    metrics: Vec<BTreeMap<String, f64>>,
    wire: WireStats,
}

fn snapshot(procs: &[Proc]) -> Result<Snapshot> {
    Ok(Snapshot {
        at: Instant::now(),
        usage: procs.iter().map(Proc::usage).collect::<Result<_>>()?,
        metrics: procs.iter().map(Proc::metrics).collect(),
        wire: stats::snapshot(),
    })
}

fn delta(a: &BTreeMap<String, f64>, b: &BTreeMap<String, f64>, key: &str) -> f64 {
    b.get(key).copied().unwrap_or(0.0) - a.get(key).copied().unwrap_or(0.0)
}

/// Quantiles of a cumulative histogram's change between two scrapes.
fn quantiles(a: &BTreeMap<String, f64>, b: &BTreeMap<String, f64>, name: &str) -> Option<Value> {
    let prefix = format!("{name}_bucket{{le=\"");
    let mut buckets: Vec<(f64, f64)> = b
        .iter()
        .filter_map(|(key, value)| {
            let bound = key.strip_prefix(&prefix)?.strip_suffix("\"}")?;
            let bound = if bound == "+Inf" {
                f64::INFINITY
            } else {
                bound.parse().ok()?
            };
            Some((bound, value - a.get(key).copied().unwrap_or(0.0)))
        })
        .collect();
    buckets.sort_by(|x, y| x.0.total_cmp(&y.0));
    let total = buckets.last()?.1;
    if total <= 0.0 {
        return None;
    }
    let at = |q: f64| {
        let goal = q * total;
        let mut previous = (0.0, 0.0);
        for &(bound, count) in &buckets {
            if count >= goal {
                if !bound.is_finite() {
                    return previous.0 * 1000.0;
                }
                let span = (count - previous.1).max(1.0);
                return (previous.0 + (bound - previous.0) * (goal - previous.1) / span) * 1000.0;
            }
            previous = (bound, count);
        }
        previous.0 * 1000.0
    };
    let sum = delta(a, b, &format!("{name}_sum"));
    Some(json!({
        "ticks": total,
        "mean_ms": sum / total * 1000.0,
        "p50_ms": at(0.50),
        "p95_ms": at(0.95),
        "p99_ms": at(0.99),
    }))
}

async fn run(args: &Args, scenario: &str, bots: usize, round: usize) -> Result<Value> {
    let dir = args.work_dir.join(format!("{scenario}-{bots}"));
    fresh_dir(&dir)?;
    eprintln!("[bench] {scenario} with {bots} bots, round {round}: starting");
    let mut topology = start(args, scenario, &dir).await?;
    let result = measure(args, scenario, bots, round, &mut topology).await;
    for proc in topology.procs.drain(..) {
        proc.stop(Duration::from_secs(20)).await;
    }
    result
}

async fn measure(
    args: &Args,
    scenario: &str,
    bots: usize,
    round: usize,
    topology: &mut Topology,
) -> Result<Value> {
    let load = Arc::new(Load {
        chat_every: args.chat_every,
        switch_every: args.switch_every,
        servers: topology.servers.clone(),
        arena_server: topology.arena_server.clone(),
        arena_size: args.arena_size,
        arena_spacing: args.arena_spacing,
        arenas: bots.div_ceil(args.arena_size),
        lenient: topology.lenient,
    });
    let tally = Arc::new(Tally::default());
    let (stop, halt) = watch::channel(false);
    let mut players = JoinSet::new();
    let joined = Instant::now();
    // Join in waves of ten, like a crowd arriving, without overlapping logins too much.
    for wave in (0..bots).collect::<Vec<_>>().chunks(10) {
        let mut logins = JoinSet::new();
        for &index in wave {
            let entry = topology.entry;
            let lenient = load.lenient;
            logins.spawn(
                async move { (index, bots::connect(entry, bot_name(index), lenient).await) },
            );
        }
        while let Some(login) = logins.join_next().await {
            match login? {
                (index, Ok(bot)) => {
                    players.spawn(bots::play(
                        index,
                        bot,
                        args.role(index),
                        load.clone(),
                        tally.clone(),
                        halt.clone(),
                    ));
                }
                (index, Err(error)) => {
                    eprintln!("[bench] bot {index} could not join: {error}");
                    tally.failed.fetch_add(1, Relaxed);
                }
            }
        }
    }
    let join_seconds = joined.elapsed().as_secs_f64();
    bots::settle(Duration::from_secs(5), || {
        tally.connected.load(Relaxed) + tally.failed.load(Relaxed) >= bots
    })
    .await;
    eprintln!(
        "[bench] {} of {bots} bots joined in {join_seconds:.1} s, warming up {} s",
        tally.connected.load(Relaxed),
        args.warmup
    );
    sleep(Duration::from_secs(args.warmup)).await;
    for proc in &mut topology.procs {
        if !proc.alive() {
            bail!("{} exited during warm-up, see its log", proc.name);
        }
    }
    let first = snapshot(&topology.procs)?;
    let mut profiles = Vec::new();
    if args.profile {
        std::fs::create_dir_all(&args.out)?;
        for proc in &topology.procs {
            let file = args
                .out
                .join(format!("profile-{scenario}-{bots}-{}.txt", proc.name));
            if let Some(child) =
                procs::profile(proc.pid, args.duration.saturating_sub(5).max(5), &file)
            {
                profiles.push(child);
            }
        }
    }
    let mut player_seconds = 0.0;
    let mut minimum = usize::MAX;
    let window = Instant::now();
    while window.elapsed() < Duration::from_secs(args.duration) {
        sleep(Duration::from_secs(1)).await;
        let online = tally.connected.load(Relaxed);
        minimum = minimum.min(online);
        player_seconds += online as f64;
    }
    let last = snapshot(&topology.procs)?;
    let mut reports = BTreeMap::new();
    for proc in &topology.procs {
        if let Some((addr, password)) = &proc.rcon {
            for command in ["mspt", "tps"] {
                let text =
                    procs::rcon(*addr, password, command).unwrap_or_else(|e| format!("error: {e}"));
                reports.insert(format!("{}:{command}", proc.name), text);
            }
        }
    }
    let _ = stop.send(true);
    let stopping = Instant::now();
    while players.join_next().await.is_some() {
        if stopping.elapsed() > Duration::from_secs(10) {
            players.abort_all();
        }
    }
    for mut child in profiles {
        let _ = child.wait();
    }
    let seconds = last.at.duration_since(first.at).as_secs_f64();
    let mut processes = Vec::new();
    for (i, proc) in topology.procs.iter().enumerate() {
        let (a, b) = (&first.metrics[i], &last.metrics[i]);
        let user = last.usage[i].user - first.usage[i].user;
        let system = last.usage[i].system - first.usage[i].system;
        let mut entry = json!({
            "name": proc.name,
            "cpu_user_s": user,
            "cpu_system_s": system,
            "cpu_ms_per_player_second": (user + system) * 1000.0 / player_seconds.max(1.0),
            "cores": (user + system) / seconds,
            "rss_mib": last.usage[i].rss_kib as f64 / 1024.0,
        });
        if let Some(ticks) = quantiles(a, b, "atoll_tick_work_seconds") {
            entry["ticks"] = ticks;
            entry["missed_deadlines"] = json!(delta(a, b, "atoll_tick_missed_deadlines_total"));
        }
        if a.contains_key("atoll_proxy_client_packets_out_total") {
            let d = |key: &str| delta(a, b, key);
            let delivered = d("atoll_proxy_client_packets_out_total")
                + d("atoll_proxy_backend_packets_out_total");
            entry["traffic"] = json!({
                "client_bytes_in": d("atoll_proxy_client_bytes_in_total"),
                "client_bytes_out": d("atoll_proxy_client_bytes_out_total"),
                "backend_bytes_in": d("atoll_proxy_backend_bytes_in_total"),
                "backend_bytes_out": d("atoll_proxy_backend_bytes_out_total"),
                "client_packets_out": d("atoll_proxy_client_packets_out_total"),
                "backend_packets_in": d("atoll_proxy_backend_packets_in_total"),
            });
            entry["work"] = json!({
                "packets_encoded": d("atoll_wire_frames_written_total"),
                "compressions": d("atoll_wire_compressions_total"),
                "bytes_compressed": d("atoll_wire_compress_in_bytes_total"),
                "decompressions": d("atoll_wire_decompressions_total"),
                "bytes_decompressed": d("atoll_wire_decompress_out_bytes_total"),
                "bytes_encrypted": d("atoll_wire_encrypted_bytes_total"),
                "socket_writes": d("atoll_wire_socket_writes_total"),
                "compressions_per_delivered_packet": d("atoll_wire_compressions_total") / delivered.max(1.0),
                "decompressions_per_delivered_packet": d("atoll_wire_decompressions_total") / delivered.max(1.0),
                "socket_writes_per_delivered_packet": d("atoll_wire_socket_writes_total") / delivered.max(1.0),
            });
            entry["switches"] = json!(d("atoll_proxy_switches_total"));
        }
        processes.push(entry);
    }
    // The bots are the far end of every direct connection: what they read
    // the server encoded, compressed and wrote.
    let bots_read = json!({
        "packets": last.wire.frames_read - first.wire.frames_read,
        "wire_bytes": last.wire.wire_bytes_read - first.wire.wire_bytes_read,
        "inflated_packets": last.wire.decompressions - first.wire.decompressions,
        "inflated_bytes": last.wire.decompress_out_bytes - first.wire.decompress_out_bytes,
    });
    let bots_written = json!({
        "packets": last.wire.frames_written - first.wire.frames_written,
        "wire_bytes": last.wire.wire_bytes_written - first.wire.wire_bytes_written,
    });
    let total_cpu: f64 = processes
        .iter()
        .filter_map(|p| p["cpu_ms_per_player_second"].as_f64())
        .sum();
    Ok(json!({
        "scenario": scenario,
        "bots": bots,
        "round": round,
        "join_seconds": join_seconds,
        "warmup_s": args.warmup,
        "window_s": seconds,
        "player_seconds": player_seconds,
        "connected_min": if minimum == usize::MAX { 0 } else { minimum },
        "failed_joins": tally.failed.load(Relaxed),
        "total_cpu_ms_per_player_second": total_cpu,
        "processes": processes,
        "bots_read": bots_read,
        "bots_written": bots_written,
        "actions": {
            "moves": tally.moves.load(Relaxed),
            "attacks": tally.attacks.load(Relaxed),
            "chats": tally.chats.load(Relaxed),
            "switches": tally.switches.load(Relaxed),
            "switch_failures": tally.switch_failures.load(Relaxed),
            "corrections": tally.corrections.load(Relaxed),
            "disconnects": tally.disconnected.load(Relaxed),
        },
        "reports": reports,
        "profiled": args.profile,
    }))
}

fn median_spread(values: &mut [f64]) -> String {
    if values.is_empty() {
        return "n/a".into();
    }
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    let median = if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    };
    if values.len() == 1 {
        return format!("{median:.3}");
    }
    format!(
        "{median:.3} ({:.3}–{:.3})",
        values[0],
        values[values.len() - 1]
    )
}

fn summary(records: &[Value]) -> String {
    let mut groups: BTreeMap<(String, u64), Vec<&Value>> = BTreeMap::new();
    for record in records {
        let key = (
            record["scenario"].as_str().unwrap_or_default().to_owned(),
            record["bots"].as_u64().unwrap_or_default(),
        );
        groups.entry(key).or_default().push(record);
    }
    let mut text = String::from(
        "| Scenario | Bots | Runs | Process | CPU ms per player-second, median (min–max) | RSS MiB | Tick p50 / p95 / p99 ms |\n|---|---|---|---|---|---|---|\n",
    );
    for ((scenario, bots), runs) in groups {
        let names: Vec<String> = runs[0]["processes"]
            .as_array()
            .map(|p| {
                p.iter()
                    .filter_map(|e| e["name"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        for name in names {
            let pick = |field: &dyn Fn(&Value) -> Option<f64>| -> Vec<f64> {
                runs.iter()
                    .filter_map(|run| {
                        run["processes"]
                            .as_array()?
                            .iter()
                            .find(|p| p["name"] == name.as_str())
                            .and_then(field)
                    })
                    .collect()
            };
            let mut cpu = pick(&|p| p["cpu_ms_per_player_second"].as_f64());
            let mut rss = pick(&|p| p["rss_mib"].as_f64());
            let mut p50 = pick(&|p| p["ticks"]["p50_ms"].as_f64());
            let mut p95 = pick(&|p| p["ticks"]["p95_ms"].as_f64());
            let mut p99 = pick(&|p| p["ticks"]["p99_ms"].as_f64());
            let ticks = if p50.is_empty() {
                "see reports".to_owned()
            } else {
                format!(
                    "{} / {} / {}",
                    median_spread(&mut p50),
                    median_spread(&mut p95),
                    median_spread(&mut p99)
                )
            };
            let _ = writeln!(
                text,
                "| {scenario} | {bots} | {} | {name} | {} | {} | {ticks} |",
                runs.len(),
                median_spread(&mut cpu),
                median_spread(&mut rss),
            );
        }
    }
    text
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() -> Result<()> {
    let args = Args::parse()?;
    std::fs::create_dir_all(&args.out)?;
    std::fs::create_dir_all(&args.work_dir)?;
    let results = args.out.join("results.jsonl");
    let mut records = Vec::new();
    for round in 1..=args.repeat {
        for &bots in &args.bots {
            for scenario in &args.scenarios {
                match run(&args, scenario, bots, round).await {
                    Ok(record) => {
                        let mut file = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&results)?;
                        writeln!(file, "{record}")?;
                        eprintln!(
                            "[bench] {scenario} {bots} bots: {:.3} CPU ms per player-second in total",
                            record["total_cpu_ms_per_player_second"]
                                .as_f64()
                                .unwrap_or(f64::NAN)
                        );
                        records.push(record);
                    }
                    Err(error) => {
                        eprintln!("[bench] {scenario} with {bots} bots failed: {error:#}")
                    }
                }
            }
        }
    }
    let table = summary(&records);
    write(&args.out.join("summary.md"), &table)?;
    print!("{table}");
    Ok(())
}
