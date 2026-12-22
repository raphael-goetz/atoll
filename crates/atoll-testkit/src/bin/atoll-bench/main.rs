//! Play-like CPU benchmark for Atoll and, optionally, a reference server.
//!
//! Starts the processes under test, connects bots that walk, sprint, jump,
//! turn, chat, fight in small arenas and switch servers through the proxy,
//! and records per process: user and system CPU time per connected
//! player-second, resident memory, tick percentiles, traffic and work
//! counters. See `docs/architecture/benchmarks.md` for the method and the
//! committed results per distro.
//!
//! ```text
//! atoll-bench --suite distros
//! atoll-bench --suite distros --check docs/architecture/benchmarks/distros-baseline.json
//! atoll-bench --scenarios atoll,atoll-proxy --bots 20,100 --repeat 3
//! ```

mod baseline;
mod bots;
mod procs;
mod suite;

use std::{
    collections::BTreeMap,
    io::Write as _,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, bail};
use atoll_wire::stats::{self, WireStats};
use baseline::{Baseline, Class};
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
  --suite NAME         distros: every server distro and the proxy, with the
                       settings of the committed baseline. Other options
                       override single settings
  --scenarios LIST     lobby, arena, build, survival, survival-terrain, dev,
                       atoll, atoll-proxy, paper, velocity [atoll,atoll-proxy]
  --bots LIST          bot counts, ascending. A suite adds bots to the running
                       processes, other runs start new ones per count [20,100]
  --steps              add the bots of each count to the running processes, as a
                       suite does. Saves starts and warms up a Java server longer
  --repeat N           rounds; each round runs every scenario once, interleaved [3]
  --rounds A-B         run only these rounds, to split a long run
  --run LABEL          names this full run in the results [1]
  --idle SECS          measure the processes without players first [0, suite 3]
  --warmup SECS        load before measuring [20, suite 8]
  --duration SECS      measured window [60, suite 12]
  --mix LIST           role weights for the scenarios without their own
                       [walk=30,sprint=15,jump=15,fight=30,idle=10]
  --chat-every SECS    mean seconds between chat messages per bot, 0 = off [30]
  --switch-every SECS  mean seconds between proxy switches per bot, 0 = off [60]
  --arena-size N       bots per arena [8]
  --arena-spacing B    blocks between arena centres [24, suite 16]
  --profile            also profile every process with macOS `sample`, or `perf`
                       on Linux where it is installed and works without root
  --bin-dir DIR        atoll-server and atoll-proxy [directory of this binary]
  --work-dir DIR       runtime directories [target/atoll-bench/work]
  --out DIR            results.jsonl, summary.md and profiles [target/atoll-bench]
  --results LIST       start nothing, read these results.jsonl files instead
  --check FILE         compare with a baseline and fail on a regression
  --gate LIST          metric classes to check: work, memory, timing [all on
                       the baseline's hardware, elsewhere work,memory]
  --write-baseline FILE  write the results as a new baseline
  --port-base N        first local port for Atoll processes [25800]
  --java PATH          Java runtime for paper and velocity
  --paper-dir DIR      prepared Paper directory, direct scenario
  --paper-proxied-dir DIR  directory with the prepared Paper servers lobby and
                       arena behind Velocity
  --velocity-dir DIR   prepared Velocity directory
  --paper-heap SIZE    Paper -Xms and -Xmx [2G]
  --rcon-password-file FILE  RCON password of the prepared Paper directories
";

#[derive(Clone, Debug)]
struct Args {
    suite: bool,
    steps: bool,
    rounds: Option<(usize, usize)>,
    run: Option<String>,
    idle: u64,
    results: Vec<PathBuf>,
    check: Option<PathBuf>,
    gate: Option<Vec<Class>>,
    write_baseline: Option<PathBuf>,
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
    fn parse(input: impl Iterator<Item = String>) -> Result<Self> {
        let exe = std::env::current_exe()?;
        let mut args = Self {
            suite: false,
            steps: false,
            rounds: None,
            run: None,
            idle: 0,
            results: Vec::new(),
            check: None,
            gate: None,
            write_baseline: None,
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
            rcon_password: String::new(),
        };
        let mut words: Vec<String> = input.collect();
        // The suite sets defaults, so it applies first wherever it stands.
        if let Some(at) = words.iter().position(|word| word == "--suite") {
            match words.get(at + 1).map(String::as_str) {
                Some("distros") => args.distros(),
                other => bail!("unknown suite {}, use distros", other.unwrap_or("")),
            }
            words.drain(at..at + 2);
        }
        let mut input = words.into_iter();
        while let Some(flag) = input.next() {
            if flag == "--profile" {
                args.profile = true;
                continue;
            }
            if flag == "--steps" {
                args.steps = true;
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
                "--suite" => bail!("name one suite"),
                "--rounds" => {
                    let (first, last) = value.split_once('-').unwrap_or((&value, &value));
                    args.rounds = Some((first.parse()?, last.parse()?));
                }
                "--run" => args.run = Some(value),
                "--idle" => args.idle = value.parse()?,
                "--results" => args.results = list(&value)?,
                "--check" => args.check = Some(value.into()),
                "--gate" => {
                    args.gate = Some(value.split(',').map(Class::parse).collect::<Result<_>>()?);
                }
                "--write-baseline" => args.write_baseline = Some(value.into()),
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
                // A file, because every local user can read an argument list.
                "--rcon-password-file" => {
                    args.rcon_password = std::fs::read_to_string(&value)
                        .with_context(|| format!("reading {value}"))?
                        .trim()
                        .to_owned();
                }
                _ => bail!("unknown option {flag}, see --help"),
            }
        }
        if args.duration < 10 || args.bots.contains(&0) || args.arena_size == 0 {
            bail!("use at least 10 measured seconds, one bot and one bot per arena");
        }
        if !args.bots.is_sorted() {
            bail!("list the bot counts in ascending order");
        }
        // The processes run in their own directories.
        args.bin_dir = std::path::absolute(&args.bin_dir)?;
        args.work_dir = std::path::absolute(&args.work_dir)?;
        for path in [
            &mut args.java,
            &mut args.paper_dir,
            &mut args.paper_proxied_dir,
            &mut args.velocity_dir,
        ]
        .into_iter()
        .flatten()
        {
            *path = std::path::absolute(&*path)?;
        }
        Ok(args)
    }

    /// Settings of the committed baseline.
    fn distros(&mut self) {
        self.suite = true;
        self.steps = true;
        self.scenarios = suite::DISTROS.map(String::from).to_vec();
        self.idle = 3;
        self.warmup = 8;
        self.duration = 12;
        self.arena_spacing = 16.0;
    }

    /// Everything that changes the load or the window. Two runs with different
    /// settings are not comparable. The bot counts are part of every key instead.
    fn settings(&self) -> Value {
        let mix: Vec<String> = self
            .mix
            .iter()
            .map(|(role, weight)| format!("{}={weight}", role.name()))
            .collect();
        json!({
            "suite_version": self.suite.then_some(suite::VERSION),
            "steps": self.steps,
            "idle_s": self.idle,
            "warmup_s": self.warmup,
            "window_s": self.duration,
            "mix": mix.join(","),
            "chat_every_s": self.chat_every,
            "switch_every_s": self.switch_every,
            "arena_size": self.arena_size,
            "arena_spacing": self.arena_spacing,
        })
    }

    /// Bot counts of one session of a scenario: all of them on the same
    /// processes with `--steps`, one per session otherwise.
    fn sessions(&self, scenario: &str) -> Vec<Vec<usize>> {
        let most = suite::profile(scenario).map_or(usize::MAX, |profile| profile.max_bots);
        let counts: Vec<usize> = self.bots.iter().copied().filter(|n| *n <= most).collect();
        if self.steps && !counts.is_empty() {
            vec![counts]
        } else {
            counts.into_iter().map(|count| vec![count]).collect()
        }
    }
}

/// The role of a bot, spread evenly so that every arena gets each kind.
fn role(mix: &[(Role, u32)], index: usize) -> Role {
    let total: u32 = mix.iter().map(|(_, w)| w).sum();
    let slot = ((index as u64 * 7919) % u64::from(total.max(1))) as u32;
    let mut acc = 0;
    for (role, weight) in mix {
        acc += weight;
        if slot < acc {
            return *role;
        }
    }
    Role::Idle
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

fn paper(args: &Args, dir: &Path, name: &str, rcon_port: u16) -> Result<Proc> {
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
    Ok(proc)
}

async fn start(args: &Args, scenario: &str, dir: &Path, floor: Option<&Path>) -> Result<Topology> {
    let base = args.port_base;
    let local = |port: u16| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    if let Some(profile) = suite::profile(scenario) {
        let body = profile.config(floor)?;
        if profile.operators {
            // Spawn protection stops everybody else from building near spawn.
            let access = dir.join("server-data/data");
            std::fs::create_dir_all(&access)?;
            let operators: Vec<Value> = (0..args.bots.last().copied().unwrap_or(0))
                .map(bot_name)
                .map(|name| json!({ "uuid": offline_uuid(&name), "name": name, "level": 4 }))
                .collect();
            write(&access.join("ops.json"), &json!(operators).to_string())?;
        }
        let server = atoll_server(args, dir, "server", base + 1, Some(profile.distro), &body)?;
        procs::wait_port(base + 1, Duration::from_secs(60)).await?;
        return Ok(Topology {
            procs: vec![server],
            entry: local(base + 1),
            servers: Vec::new(),
            arena_server: None,
            lenient: false,
        });
    }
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
            let server = paper(args, source, "paper", base + 22)?;
            procs::wait_port(base + 21, Duration::from_secs(240)).await?;
            Ok(Topology {
                procs: vec![server],
                entry: local(base + 21),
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
            // The same shape as `atoll-proxy`: two servers that bots switch between.
            let lobby = paper(args, &source.join("lobby"), "lobby", base + 24)?;
            let arena = paper(args, &source.join("arena"), "arena", base + 26)?;
            procs::wait_port(base + 23, Duration::from_secs(240)).await?;
            procs::wait_port(base + 25, Duration::from_secs(240)).await?;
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
            procs::wait_port(base + 27, Duration::from_secs(120)).await?;
            Ok(Topology {
                procs: vec![proxy, lobby, arena],
                entry: local(base + 27),
                servers: vec!["lobby".into(), "arena".into()],
                arena_server: Some("arena".into()),
                lenient: true,
            })
        }
        other => bail!("unknown scenario {other}"),
    }
}

/// Everything read at one instant of a run.
struct Snapshot {
    at: Instant,
    wall: SystemTime,
    usage: Vec<Usage>,
    metrics: Vec<BTreeMap<String, f64>>,
    wire: WireStats,
}

fn snapshot(procs: &[Proc]) -> Result<Snapshot> {
    Ok(Snapshot {
        at: Instant::now(),
        wall: SystemTime::now(),
        usage: procs.iter().map(Proc::usage).collect::<Result<_>>()?,
        metrics: procs.iter().map(Proc::metrics).collect(),
        wire: stats::snapshot(),
    })
}

/// How far the wall clock moved away from the monotonic clock. A machine whose
/// clocks disagree cannot time anything.
fn clock_step_ms(first: &Snapshot, last: &Snapshot) -> f64 {
    let wall = match last.wall.duration_since(first.wall) {
        Ok(forward) => forward.as_secs_f64(),
        Err(back) => -back.duration().as_secs_f64(),
    };
    (wall - last.at.duration_since(first.at).as_secs_f64()) * 1000.0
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

/// Processes without players over the idle window.
struct Idle {
    seconds: f64,
    first: Snapshot,
    last: Snapshot,
}

/// One start of a scenario's processes, with its bot counts as rising steps.
async fn session(
    args: &Args,
    scenario: &str,
    counts: &[usize],
    round: usize,
    floor: Option<&Path>,
    save: &mut dyn FnMut(Value) -> Result<()>,
) -> Result<()> {
    let label = counts.first().copied().unwrap_or(0);
    let dir = args.work_dir.join(format!("{scenario}-{label}"));
    fresh_dir(&dir)?;
    eprintln!("[bench] {scenario} with {counts:?} bots, round {round}: starting");
    let mut topology = start(args, scenario, &dir, floor).await?;
    let result = steps(args, scenario, counts, round, &mut topology, save).await;
    for proc in topology.procs.drain(..) {
        proc.stop(Duration::from_secs(20)).await;
    }
    result
}

async fn steps(
    args: &Args,
    scenario: &str,
    counts: &[usize],
    round: usize,
    topology: &mut Topology,
    save: &mut dyn FnMut(Value) -> Result<()>,
) -> Result<()> {
    let idle = if args.idle > 0 {
        // Startup work ends before the idle window begins.
        sleep(Duration::from_secs(1)).await;
        let first = snapshot(&topology.procs)?;
        sleep(Duration::from_secs(args.idle)).await;
        let last = snapshot(&topology.procs)?;
        Some(Idle {
            seconds: last.at.duration_since(first.at).as_secs_f64(),
            first,
            last,
        })
    } else {
        None
    };
    let most = counts.last().copied().unwrap_or(0);
    let grid = if args.suite {
        most.max(suite::GRID_BOTS)
    } else {
        most
    };
    let profile = suite::profile(scenario);
    let load = Arc::new(Load {
        chat_every: profile.map_or(args.chat_every, |profile| profile.chat_every),
        switch_every: args.switch_every,
        servers: topology.servers.clone(),
        arena_server: topology.arena_server.clone(),
        arena_size: args.arena_size,
        arena_spacing: args.arena_spacing,
        arenas: grid.div_ceil(args.arena_size),
        lenient: topology.lenient,
    });
    let mix = match profile {
        Some(profile) => parse_mix(profile.mix)?,
        None => args.mix.clone(),
    };
    let tally = Arc::new(Tally::default());
    let (stop, halt) = watch::channel(false);
    let mut players = JoinSet::new();
    let mut present = 0;
    let mut result = Ok(());
    for &bots in counts {
        let joined = Instant::now();
        // Join in waves of ten, like a crowd arriving, without overlapping logins too much.
        for wave in (present..bots).collect::<Vec<_>>().chunks(10) {
            let mut logins = JoinSet::new();
            for &index in wave {
                let entry = topology.entry;
                let lenient = load.lenient;
                logins.spawn(async move {
                    (index, bots::connect(entry, bot_name(index), lenient).await)
                });
            }
            while let Some(login) = logins.join_next().await {
                match login? {
                    (index, Ok(bot)) => {
                        players.spawn(bots::play(
                            index,
                            bot,
                            role(&mix, index),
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
        present = bots;
        let step = Step {
            scenario,
            bots,
            round,
            join_seconds,
        };
        result = match measure(args, &step, idle.as_ref(), topology, &tally).await {
            Ok(record) => save(record),
            Err(error) => Err(error),
        };
        if result.is_err() {
            break;
        }
    }
    let _ = stop.send(true);
    let stopping = Instant::now();
    while players.join_next().await.is_some() {
        if stopping.elapsed() > Duration::from_secs(10) {
            players.abort_all();
        }
    }
    result
}

/// One bot count of a session.
struct Step<'a> {
    scenario: &'a str,
    bots: usize,
    round: usize,
    join_seconds: f64,
}

/// Actions of all bots so far.
fn actions(tally: &Tally) -> [(&'static str, u64); 8] {
    [
        ("moves", tally.moves.load(Relaxed)),
        ("attacks", tally.attacks.load(Relaxed)),
        ("edits", tally.edits.load(Relaxed)),
        ("edit_acks", tally.edit_acks.load(Relaxed)),
        ("chats", tally.chats.load(Relaxed)),
        ("switches", tally.switches.load(Relaxed)),
        ("switch_failures", tally.switch_failures.load(Relaxed)),
        ("corrections", tally.corrections.load(Relaxed)),
    ]
}

async fn measure(
    args: &Args,
    step: &Step<'_>,
    idle: Option<&Idle>,
    topology: &mut Topology,
    tally: &Tally,
) -> Result<Value> {
    let Step { scenario, bots, .. } = *step;
    bots::settle(Duration::from_secs(5), || {
        tally.connected.load(Relaxed) + tally.failed.load(Relaxed) >= bots
    })
    .await;
    eprintln!(
        "[bench] {} of {bots} bots joined in {:.1} s, warming up {} s",
        tally.connected.load(Relaxed),
        step.join_seconds,
        args.warmup
    );
    sleep(Duration::from_secs(args.warmup)).await;
    for proc in &mut topology.procs {
        if !proc.alive() {
            bail!("{} exited during warm-up, see its log", proc.name);
        }
    }
    let first = snapshot(&topology.procs)?;
    let before = actions(tally);
    let mut profiles = Vec::new();
    if args.profile {
        std::fs::create_dir_all(&args.out)?;
        for proc in &topology.procs {
            let extension = if cfg!(target_os = "macos") {
                "txt"
            } else {
                "perf"
            };
            let file = args.out.join(format!(
                "profile-{scenario}-{bots}-{}.{extension}",
                proc.name
            ));
            match procs::profile(proc.pid, args.duration.saturating_sub(5).max(5), &file) {
                Ok(child) => profiles.push((proc.name.clone(), child)),
                Err(error) => eprintln!("[bench] no profile of {}: {error:#}", proc.name),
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
    let after = actions(tally);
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
    let mut profiled = false;
    for (name, mut child) in profiles {
        match child.wait() {
            Ok(status) if status.success() => profiled = true,
            Ok(status) => eprintln!(
                "[bench] no profile of {name}: the profiler exited with {status}, it may need more rights"
            ),
            Err(error) => eprintln!("[bench] no profile of {name}: {error}"),
        }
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
            "peak_rss_mib": last.usage[i].peak_kib.map(|kib| kib as f64 / 1024.0),
        });
        if let Some(idle) = idle {
            let (from, to) = (idle.first.usage[i], idle.last.usage[i]);
            entry["idle"] = json!({
                "rss_mib": to.rss_kib as f64 / 1024.0,
                "cores": (to.user + to.system - from.user - from.system).max(0.0) / idle.seconds,
            });
        }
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
    let mut acted = json!({ "disconnects": tally.disconnected.load(Relaxed) });
    for ((name, before), (_, after)) in before.into_iter().zip(after) {
        acted[name] = json!(after - before);
    }
    Ok(json!({
        "schema": baseline::SCHEMA,
        "run": args.run.as_deref().unwrap_or("1"),
        "machine": procs::machine(),
        "settings": args.settings(),
        "scenario": scenario,
        "bots": bots,
        "round": step.round,
        "join_seconds": step.join_seconds,
        "window_s": seconds,
        "clock_step_ms": clock_step_ms(&first, &last),
        "player_seconds": player_seconds,
        "connected_min": if minimum == usize::MAX { 0 } else { minimum },
        "failed_joins": tally.failed.load(Relaxed),
        "total_cpu_ms_per_player_second": total_cpu,
        "processes": processes,
        "bots_read": bots_read,
        "bots_written": bots_written,
        "actions": acted,
        "reports": reports,
        "profiled": profiled,
    }))
}

/// Read earlier results, keeping the runs and scenarios this call asks for.
fn load(args: &Args) -> Result<Vec<Value>> {
    let mut records = Vec::new();
    for path in &args.results {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let record: Value = serde_json::from_str(line)
                .with_context(|| format!("invalid record in {}", path.display()))?;
            let wanted = args
                .scenarios
                .iter()
                .any(|name| record["scenario"] == name.as_str())
                && args.bots.iter().any(|bots| record["bots"] == *bots)
                && args.run.as_deref().is_none_or(|run| record["run"] == run);
            if wanted {
                records.push(record);
            }
        }
    }
    Ok(records)
}

/// Run every scenario once per round, interleaved. Returns the records and
/// how many sessions failed.
async fn measure_all(args: &Args) -> Result<(Vec<Value>, usize)> {
    std::fs::create_dir_all(&args.out)?;
    std::fs::create_dir_all(&args.work_dir)?;
    let floor = if args.scenarios.iter().any(|name| {
        suite::profile(name).is_some_and(|profile| profile.terrain == suite::Terrain::Floor)
    }) {
        eprintln!("[bench] publishing the floor for the void distros");
        let dir = args.work_dir.join("floor");
        fresh_dir(&dir)?;
        Some(suite::publish_floor(&dir, args.port_base).await?)
    } else {
        None
    };
    let results = args.out.join("results.jsonl");
    let mut records = Vec::new();
    let mut failed = 0;
    let (from, to) = args.rounds.unwrap_or((1, args.repeat));
    for round in from..=to {
        for scenario in &args.scenarios {
            for counts in args.sessions(scenario) {
                let mut save = |record: Value| -> Result<()> {
                    let mut file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&results)?;
                    writeln!(file, "{record}")?;
                    eprintln!(
                        "[bench] {scenario} {} bots: {:.3} CPU ms per player-second in total",
                        record["bots"],
                        record["total_cpu_ms_per_player_second"]
                            .as_f64()
                            .unwrap_or(f64::NAN)
                    );
                    records.push(record);
                    Ok(())
                };
                if let Err(error) =
                    session(args, scenario, &counts, round, floor.as_deref(), &mut save).await
                {
                    eprintln!("[bench] {scenario} with {counts:?} bots failed: {error:#}");
                    failed += 1;
                }
            }
        }
    }
    Ok((records, failed))
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() -> Result<()> {
    let args = Args::parse(std::env::args().skip(1))?;
    // Read it first: a wrong path should not cost a whole run.
    let committed = match &args.check {
        Some(path) => Some(Baseline::parse(
            &std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?,
        )?),
        None => None,
    };
    let (records, failed) = if args.results.is_empty() {
        measure_all(&args).await?
    } else {
        (load(&args)?, 0)
    };
    let table = baseline::summary(&records)?;
    if args.results.is_empty() {
        write(&args.out.join("summary.md"), &table)?;
    }
    print!("{table}");
    if let Some(path) = &args.write_baseline {
        if failed > 0 {
            bail!("{failed} sessions failed, no baseline written");
        }
        let text = serde_json::to_string_pretty(&Baseline::from_records(&records)?)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        write(path, &format!("{text}\n"))?;
    }
    if let Some(committed) = &committed {
        let classes = args
            .gate
            .clone()
            .unwrap_or_else(|| committed.classes(&procs::machine()));
        if !classes.contains(&Class::Timing) {
            println!("Timing is not checked: it needs the baseline's hardware, idle otherwise.");
        }
        let expected: Vec<(String, u64)> = args
            .scenarios
            .iter()
            .flat_map(|scenario| {
                args.sessions(scenario)
                    .into_iter()
                    .flatten()
                    .map(|bots| (scenario.clone(), bots as u64))
            })
            .collect();
        let outcome = baseline::check(committed, &records, &classes, &expected)?;
        print!("{}", outcome.report(&classes));
        if !outcome.failures.is_empty() {
            bail!(
                "the run regressed against {} metrics",
                outcome.failures.len()
            );
        }
    }
    if failed > 0 {
        bail!("{failed} sessions failed");
    }
    if let Some(reason) = records.iter().find_map(baseline::incomplete) {
        bail!("the load was incomplete: {reason}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Args> {
        Args::parse(line.split_whitespace().map(String::from))
    }

    #[test]
    fn a_suite_keeps_processes_between_steps_and_can_be_narrowed() -> Result<()> {
        let args = parse("--suite distros")?;
        assert_eq!(args.sessions("lobby"), [vec![20, 100]]);
        assert_eq!(args.sessions("survival-terrain"), [vec![20]]);
        let nightly = parse("--suite distros --bots 20 --gate work,memory")?;
        assert_eq!(nightly.sessions("dev"), [vec![20]]);
        assert_eq!(nightly.gate, Some(vec![Class::Work, Class::Memory]));
        // A narrowed run stays comparable, other timings do not.
        assert_eq!(nightly.settings(), args.settings());
        assert_ne!(
            parse("--suite distros --warmup 1")?.settings(),
            args.settings()
        );
        Ok(())
    }

    #[test]
    fn a_suite_applies_wherever_it_stands() -> Result<()> {
        // `cargo xtask bench` puts its own option in front of the user's.
        let args = parse("--bin-dir /release --suite distros --bots 20")?;
        assert_eq!(args.bin_dir, Path::new("/release"));
        assert_eq!(args.scenarios, suite::DISTROS);
        assert_eq!(args.sessions("lobby"), [vec![20]]);
        let last = parse("--bots 20 --warmup 30 --suite distros")?;
        assert_eq!((last.bots.as_slice(), last.warmup), (&[20][..], 30));
        assert!(last.suite && last.steps);
        Ok(())
    }

    #[test]
    fn single_scenarios_start_new_processes_per_count() -> Result<()> {
        assert_eq!(parse("")?.sessions("atoll"), [vec![20], vec![100]]);
        assert_eq!(parse("--steps")?.sessions("paper"), [vec![20, 100]]);
        for wrong in [
            "--suite nightly",
            "--suite distros --suite distros",
            "--bots 100,20",
            "--gate speed",
            "--duration",
        ] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
        Ok(())
    }

    #[test]
    fn roles_follow_the_weights() -> Result<()> {
        let mix = parse_mix("build=50,walk=20,sprint=10,jump=10,idle=10")?;
        let builders = (0..100).filter(|i| role(&mix, *i) == Role::Build).count();
        assert_eq!(builders, 50);
        let first = (0..20).filter(|i| role(&mix, *i) == Role::Build).count();
        assert!((8..=12).contains(&first), "{first} builders in 20");
        Ok(())
    }
}
