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
mod cpus;
mod figures;
mod host;
mod prepared;
mod procs;
mod record;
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
use atoll_wire::stats;
use baseline::{Baseline, Class};
use bots::{Load, Role, Tally};
use cpus::Cpus;
use procs::Proc;
use record::{Idle, Observation, Players, Process, Snapshot, Step, Ticks};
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
                       settings of the committed baseline.
                       figures: 100 animated figures seen by 50 bots, and the
                       same without figures.
                       host: a whole network started with `atoll up`, first
                       without game servers, then with 50, 100, 150 and 200
                       bots until a target breaks.
                       Other options override single settings
  --scenarios LIST     lobby, arena, build, survival, survival-terrain, dev,
                       atoll, atoll-proxy, paper, velocity, velocity-fast
                       (Velocity at Atoll's compression level), figures,
                       figures-none, host
                       [atoll,atoll-proxy]
  --bots LIST          bot counts, ascending. A suite adds bots to the running
                       processes, other runs start new ones per count [20,100]
  --steps              add the bots of each count to the running processes, as a
                       suite does. Saves starts and warms up a Java server longer
  --repeat N           rounds; each round runs every scenario once, interleaved [3]
  --rounds A-B         run only these rounds, to split a long run
  --run LABEL          names this full run in the results [1]
  --idle SECS          measure the processes without players first. For host the
                       wait without game servers [0, distros 3, host 300]
  --warmup SECS        load before measuring [20, distros 12,
                       host 30]
  --duration SECS      measured window, at least 60 with Paper [60, distros 12,
                       host 120]
  --mix LIST           role weights for the scenarios without their own
                       [walk=30,sprint=15,jump=15,fight=30,idle=10]
  --chat-every SECS    mean seconds between chat messages per bot, 0 = off [30]
  --switch-every SECS  mean seconds between proxy switches per bot, in host
                       between moves to the other server, 0 = off
                       [60, suite host 300]
  --arena-size N       bots per arena [8]
  --arena-spacing B    blocks between arena centres [24, suite 16]
  --server-cpus LIST   CPUs of the measured processes, for example 0-3. Linux
                       only, together with --bot-cpus
  --bot-cpus LIST      CPUs of the bots, none of them in --server-cpus
  --profile            also profile every process with macOS `sample`, or `perf`
                       on Linux where it is installed and works without root
  --revision TEXT      commit of the measured build [asked from Git]
  --view-distance N    view and simulation distance of atoll, atoll-proxy, paper
                       and velocity, and what their bots ask for [4]
  --bin-dir DIR        atoll-server, atoll-proxy and atoll [directory of this binary]
  --work-dir DIR       runtime directories [target/atoll-bench/work]
  --out DIR            results.jsonl, summary.md and profiles [target/atoll-bench]
  --results LIST       start nothing, read these results.jsonl files instead
  --kinds-from FILE    a later results.jsonl of the same servers, which names
                       the undecoded packets that the read results only count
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
    kinds_from: Option<PathBuf>,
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
    /// Separate CPUs for the measured processes and the bots.
    cpus: Option<Cpus>,
    /// Commit of the measured Atoll build.
    revision: String,
    /// View and simulation distance of `atoll`, `atoll-proxy`, `paper` and `velocity`.
    view_distance: u8,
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
            kinds_from: None,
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
            cpus: None,
            revision: String::new(),
            view_distance: 4,
        };
        let (mut server_cpus, mut bot_cpus) = (None, None);
        let mut words: Vec<String> = input.collect();
        // The suite sets defaults, so it applies first wherever it stands.
        if let Some(at) = words.iter().position(|word| word == "--suite") {
            match words.get(at + 1).map(String::as_str) {
                Some("distros") => args.distros(),
                Some("figures") => args.figures(),
                Some("host") => args.host(),
                other => bail!(
                    "unknown suite {}, use distros, figures or host",
                    other.unwrap_or("")
                ),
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
                "--kinds-from" => args.kinds_from = Some(value.into()),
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
                "--view-distance" => args.view_distance = value.parse()?,
                "--server-cpus" => server_cpus = Some(value),
                "--bot-cpus" => bot_cpus = Some(value),
                "--revision" => args.revision = value,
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
        args.cpus = Cpus::new(server_cpus.as_deref(), bot_cpus.as_deref())?;
        if args.duration < 10 || args.bots.contains(&0) || args.arena_size == 0 {
            bail!("use at least 10 measured seconds, one bot and one bot per arena");
        }
        let paper = ["paper", "velocity", "velocity-fast"];
        let asked = |name: &String| paper.contains(&name.as_str());
        if args.results.is_empty() && args.duration < 60 && args.scenarios.iter().any(asked) {
            bail!(
                "measure Paper for at least 60 seconds: it reports its tick rate as an average \
                 over one minute, which would hold a part of the warm-up"
            );
        }
        if args.kinds_from.is_some() && args.results.is_empty() {
            bail!("--kinds-from explains earlier results, name them with --results");
        }
        if !(2..=32).contains(&args.view_distance) {
            bail!("use a view distance between 2 and 32");
        }
        if args.scenarios.iter().any(|name| name == host::SCENARIO)
            && args.bots.iter().any(|bots| *bots < host::LEAST)
        {
            bail!(
                "use at least {} bots with host, so that both matches start",
                host::LEAST
            );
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
        // Builders walk up to 38 blocks to their place, almost nine seconds.
        self.warmup = 12;
        self.duration = 12;
        self.arena_spacing = 16.0;
    }

    /// Settings of the run with 100 figures and 50 bots.
    fn figures(&mut self) {
        self.distros();
        self.scenarios = suite::FIGURES.map(String::from).to_vec();
        self.bots = vec![50];
        self.duration = 60;
    }

    /// Settings of the network on one host.
    fn host(&mut self) {
        self.suite = true;
        self.steps = true;
        self.scenarios = vec![host::SCENARIO.into()];
        self.bots = vec![50, 100, 150, 200];
        self.idle = 300;
        self.warmup = 30;
        self.duration = 120;
        // The waiting room lets in about one player per second.
        self.switch_every = 300.0;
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
            // The distros keep their own, see `suite_version`.
            "view_distance": self.view_distance,
            "server_cpus": self.cpus.as_ref().map(|cpus| cpus::text(&cpus.server)),
            "bot_cpus": self.cpus.as_ref().map(|cpus| cpus::text(&cpus.bots)),
        })
    }

    /// Threads that run the bots. More than they have CPUs would only wait.
    fn driver_threads(&self) -> usize {
        self.cpus
            .as_ref()
            .map_or(DRIVER_THREADS, |cpus| cpus.bots.len().min(OWN_CPUS_THREADS))
    }

    /// Bot counts of one session of a scenario: all of them on the same
    /// processes with `--steps`, one per session otherwise.
    fn sessions(&self, scenario: &str) -> Vec<Vec<usize>> {
        let most = suite::profile(scenario).map_or(usize::MAX, |profile| profile.max_bots);
        let counts: Vec<usize> = self.bots.iter().copied().filter(|n| *n <= most).collect();
        // The network starts once, and its first record holds the idle memory.
        if (self.steps || scenario == host::SCENARIO) && !counts.is_empty() {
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
fn flat(args: &Args) -> String {
    let distance = args.view_distance;
    format!("world = \"flat\"\nview_distance = {distance}\nsimulation_distance = {distance}\n")
}

/// Processes of one scenario and where the bots connect.
struct Topology {
    procs: Vec<Proc>,
    entry: SocketAddr,
    servers: Vec<String>,
    arena_server: Option<String>,
    lenient: bool,
    /// Versions of everything that is measured.
    software: Value,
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
    let mut proc = Proc::spawn(
        name,
        &args.bin_dir.join("atoll-server"),
        &argv,
        dir,
        Some(dir.join(format!("{name}.prom"))),
    )?;
    proc.server = true;
    Ok(proc)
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

/// The Atoll programs of a scenario. The proxy is a program of its own, so that
/// `atoll` looks the same in a direct and in a proxied record.
fn atoll_software(args: &Args, proxy: bool) -> Result<Value> {
    let program = |binary: &str| -> Result<Value> {
        Ok(json!({
            "version": args.revision,
            "binary": prepared::digest(&args.bin_dir.join(binary))?,
        }))
    };
    let mut software = json!({ "atoll": program("atoll-server")? });
    if proxy {
        software["atoll-proxy"] = program("atoll-proxy")?;
    }
    Ok(software)
}

/// The version a Java server printed at its start, and the digest of its jar.
fn jar_software(home: &Path, log: &str, jar: &str, markers: &[&str]) -> Result<Value> {
    let text = std::fs::read(home.join(log)).context("reading a server's log")?;
    Ok(json!({
        "version": prepared::version(&String::from_utf8_lossy(&text), markers),
        "jar": prepared::digest(&home.join(jar))?,
    }))
}

fn paper_software(args: &Args, home: &Path, log: &str, java: &Path) -> Result<Value> {
    let markers = ["running Paper version ", "Loading Paper "];
    let mut paper = jar_software(home, log, "paper.jar", &markers)?;
    paper["heap"] = json!(args.paper_heap);
    Ok(json!({ "paper": paper, "java": { "version": prepared::java_version(java)? } }))
}

/// A fresh Paper directory with the settings of the comparison. `compression`
/// is the threshold in bytes, or -1 for none.
fn paper_home(args: &Args, source: &Path, target: &Path, compression: &str) -> Result<PathBuf> {
    let distance = args.view_distance.to_string();
    let home = prepared::copy(source, target)?;
    prepared::set(
        &home.join("server.properties"),
        &[
            ("network-compression-threshold", compression),
            ("view-distance", distance.as_str()),
            ("simulation-distance", distance.as_str()),
            ("difficulty", "peaceful"),
        ],
    )?;
    Ok(home)
}

fn paper(args: &Args, dir: &Path, name: &str, rcon_port: u16) -> Result<Proc> {
    let java = args
        .java
        .as_deref()
        .context("--java is required for Paper")?;
    let mut argv = java_flags(&args.paper_heap);
    argv.extend(["-jar".into(), "paper.jar".into(), "--nogui".into()]);
    let mut proc = Proc::spawn(name, java, &argv, dir, None)?;
    proc.server = true;
    proc.rcon = Some((
        (Ipv4Addr::LOCALHOST, rcon_port).into(),
        args.rcon_password.clone(),
    ));
    Ok(proc)
}

async fn start(args: &Args, scenario: &str, dir: &Path, floor: Option<&Path>) -> Result<Topology> {
    let base = args.port_base;
    let local = |port: u16| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    if let Some(figures) = suite::figures(scenario) {
        let program = std::env::current_exe()?;
        let floor = floor.context("this scenario needs the published floor")?;
        let mut server = Proc::spawn(
            "server",
            &program,
            &figures::arguments(&dir.join("server-data"), base + 1, figures, floor),
            dir,
            Some(dir.join("server.prom")),
        )?;
        server.server = true;
        procs::wait_port(base + 1, Duration::from_secs(60)).await?;
        return Ok(Topology {
            procs: vec![server],
            entry: local(base + 1),
            servers: Vec::new(),
            arena_server: None,
            lenient: false,
            software: json!({ "atoll-bench": {
                "version": args.revision,
                "binary": prepared::digest(&program)?,
            } }),
        });
    }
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
            software: atoll_software(args, false)?,
        });
    }
    match scenario {
        "atoll" => {
            let server = atoll_server(args, dir, "server", base + 1, None, &flat(args))?;
            procs::wait_port(base + 1, Duration::from_secs(60)).await?;
            Ok(Topology {
                procs: vec![server],
                entry: local(base + 1),
                servers: Vec::new(),
                arena_server: None,
                lenient: false,
                software: atoll_software(args, false)?,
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
            let terrain = format!("{}{forwarding}", flat(args));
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
                software: atoll_software(args, true)?,
            })
        }
        "paper" => {
            let source = args
                .paper_dir
                .as_deref()
                .context("--paper-dir is required")?;
            let java = args.java.as_deref().context("--java is required")?;
            let home = paper_home(args, source, &dir.join("paper"), "256")?;
            let server = paper(args, &home, "paper", base + 22)?;
            procs::wait_port(base + 21, Duration::from_secs(240)).await?;
            Ok(Topology {
                procs: vec![server],
                entry: local(base + 21),
                servers: Vec::new(),
                arena_server: None,
                lenient: true,
                software: paper_software(args, &home, "paper.log", java)?,
            })
        }
        "velocity" | "velocity-fast" => {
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
            // Uncompressed towards a proxy on the same host, as Paper's and
            // Velocity's documentation recommend and as Atoll does by default.
            let home = |name: &str| paper_home(args, &source.join(name), &dir.join(name), "-1");
            let lobby = paper(args, &home("lobby")?, "lobby", base + 24)?;
            let arena = paper(args, &home("arena")?, "arena", base + 26)?;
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
            let velocity_dir = prepared::copy(velocity_dir, &dir.join("velocity"))?;
            // Velocity's own default is zlib's, level 6. Atoll always uses level 1.
            let level = if scenario == "velocity-fast" {
                "1"
            } else {
                "-1"
            };
            prepared::set(
                &velocity_dir.join("velocity.toml"),
                &[
                    ("compression-threshold", "256"),
                    ("compression-level", level),
                ],
            )?;
            let proxy = Proc::spawn("velocity", java, &argv, &velocity_dir, None)?;
            procs::wait_port(base + 27, Duration::from_secs(120)).await?;
            let mut software = paper_software(args, &dir.join("lobby"), "lobby.log", java)?;
            let markers = ["Booting up Velocity "];
            let mut velocity =
                jar_software(&velocity_dir, "velocity.log", "velocity.jar", &markers)?;
            velocity["heap"] = json!("512M");
            velocity["compression_level"] = json!(level);
            // The two levels are two things to measure, and may share a table.
            software[scenario] = velocity;
            Ok(Topology {
                procs: vec![proxy, lobby, arena],
                entry: local(base + 27),
                servers: vec!["lobby".into(), "arena".into()],
                arena_server: Some("arena".into()),
                lenient: true,
                software,
            })
        }
        other => bail!("unknown scenario {other}"),
    }
}

fn snapshot(procs: &[Proc], tally: &Tally) -> Result<Snapshot> {
    Ok(Snapshot {
        at: Instant::now(),
        wall: SystemTime::now(),
        raw: record::raw_clock(),
        usage: procs.iter().map(Proc::usage).collect::<Result<_>>()?,
        metrics: procs.iter().map(Proc::metrics).collect(),
        wire: stats::snapshot(),
        driver: procs::own_usage()?,
        actions: tally.counts(),
        undecoded: tally.undecoded(),
    })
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
    let tally = Arc::new(Tally::default());
    let idle = if args.idle > 0 {
        // Startup work ends before the idle window begins.
        sleep(Duration::from_secs(1)).await;
        let first = snapshot(&topology.procs, &tally)?;
        sleep(Duration::from_secs(args.idle)).await;
        let last = snapshot(&topology.procs, &tally)?;
        Some(Idle {
            seconds: last.at.duration_since(first.at).as_secs_f64(),
            first,
            last,
        })
    } else {
        None
    };
    let most = counts.last().copied().unwrap_or(0);
    // Figures stand in the middle, so their bots stay as close as they fit.
    let grid = if args.suite && suite::figures(scenario).is_none() {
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
        ground: suite::ground(scenario),
        view_distance: i8::try_from(match profile {
            Some(profile) => profile.view_distance()?,
            None => args.view_distance,
        })?,
        ..Load::default()
    });
    let mix = match profile {
        Some(profile) => parse_mix(profile.mix)?,
        None => args.mix.clone(),
    };
    let roles: Vec<Role> = (0..most).map(|index| role(&mix, index)).collect();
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
                let (role, load) = (roles[index], load.clone());
                logins.spawn(async move {
                    let bot = bots::connect(entry, bot_name(index), role, &load).await;
                    (index, bot)
                });
            }
            while let Some(login) = logins.join_next().await {
                match login? {
                    (index, Ok(bot)) => {
                        players.spawn(bots::play(
                            index,
                            bot,
                            roles[index],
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
        result = match measure(
            args,
            &step,
            idle.as_ref(),
            topology,
            &roles[..bots],
            &load,
            &tally,
        )
        .await
        {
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

async fn measure(
    args: &Args,
    step: &Step<'_>,
    idle: Option<&Idle>,
    topology: &mut Topology,
    roles: &[Role],
    load: &Load,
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
    let first = snapshot(&topology.procs, tally)?;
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
    let last = snapshot(&topology.procs, tally)?;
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
    let processes = topology
        .procs
        .iter()
        .map(|proc| Process {
            name: proc.name.clone(),
            counters: proc.stats.is_some(),
            ticks: match (&proc.rcon, proc.server) {
                (_, false) => Ticks::None,
                (None, true) => Ticks::Counted,
                (Some(_), true) => Ticks::Reported(
                    reports
                        .get(&format!("{}:tps", proc.name))
                        .and_then(|report| procs::tps(report)),
                ),
            },
        })
        .collect();
    let players = Players {
        seconds: player_seconds,
        fewest: if minimum == usize::MAX { 0 } else { minimum },
        failed_joins: tally.failed.load(Relaxed),
        disconnects: tally.disconnected.load(Relaxed),
        undecoded_positions: tally.undecoded_positions.load(Relaxed),
        switches: tally.switches.load(Relaxed),
        switch_failures: tally.switch_failures.load(Relaxed),
    };
    Ok(record::build(&Observation {
        run: args.run.as_deref().unwrap_or("1"),
        machine: procs::machine(),
        settings: args.settings(),
        software: topology.software.clone(),
        step,
        processes,
        first: &first,
        last: &last,
        idle,
        driver_threads: args.driver_threads(),
        displays: suite::figures(scenario).map(|count| count * figures::BONES * bots),
        players,
        expected: bots::expected(roles, load, seconds).to_vec(),
        reports,
        profiled,
    }))
}

/// Every record of one results file.
fn read(path: &Path) -> Result<Vec<Value>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line)
                .with_context(|| format!("invalid record in {}", path.display()))
        })
        .collect()
}

/// Read earlier results, keeping the runs and scenarios this call asks for.
fn load(args: &Args) -> Result<Vec<Value>> {
    let mut records = Vec::new();
    for path in &args.results {
        for record in read(path)? {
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
    if let Some(path) = &args.kinds_from {
        baseline::explain(&mut records, &read(path)?);
    }
    Ok(records)
}

/// Run every scenario once per round, interleaved. A session that fails leaves
/// a record that says so.
async fn measure_all(args: &Args) -> Result<Vec<Value>> {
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
    let mut save = |record: Value| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&results)?;
        writeln!(file, "{record}")?;
        records.push(record);
        Ok(())
    };
    let (from, to) = args.rounds.unwrap_or((1, args.repeat));
    for round in from..=to {
        for scenario in &args.scenarios {
            for counts in args.sessions(scenario) {
                let mut measured = 0;
                let mut keep = |record: Value| -> Result<()> {
                    eprintln!(
                        "[bench] {scenario} {} bots: {:.3} CPU ms per player-second in total",
                        record["bots"],
                        record["total_cpu_ms_per_player_second"]
                            .as_f64()
                            .unwrap_or(f64::NAN)
                    );
                    if let Some(reason) = baseline::incomplete(&record) {
                        eprintln!("[bench] REFUSED: {reason}");
                    }
                    measured += 1;
                    save(record)
                };
                let result = if scenario == host::SCENARIO {
                    host::session(args, &counts, round, &mut keep).await
                } else {
                    session(args, scenario, &counts, round, floor.as_deref(), &mut keep).await
                };
                let Err(error) = result else {
                    continue;
                };
                eprintln!("[bench] {scenario} with {counts:?} bots failed: {error:#}");
                for &bots in &counts[measured..] {
                    let step = Step {
                        scenario,
                        bots,
                        round,
                        join_seconds: 0.0,
                    };
                    save(record::failure(
                        args.run.as_deref().unwrap_or("1"),
                        procs::machine(),
                        args.settings(),
                        &step,
                        &format!("{error:#}"),
                    ))?;
                }
            }
        }
    }
    Ok(records)
}

/// Most threads that run the bots. A record holds how busy they were.
const DRIVER_THREADS: usize = 4;

/// The most with CPUs of its own, where more threads take nothing from the
/// measured processes.
const OWN_CPUS_THREADS: usize = 8;

fn main() -> Result<()> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if let Some((figures::COMMAND, rest)) = words
        .split_first()
        .map(|(word, rest)| (word.as_str(), rest))
    {
        return figures::serve(rest);
    }
    let args = Args::parse(words.into_iter())?;
    if let Some(cpus) = args.cpus.as_ref().filter(|_| args.results.is_empty()) {
        // Afterwards this process sees only the CPUs of the bots.
        procs::machine();
        cpus::place(cpus)?;
    }
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(args.driver_threads())
        .enable_all()
        .build()
        .context("starting the driver")?
        .block_on(run(args))
}

async fn run(mut args: Args) -> Result<()> {
    // Read it first: a wrong path should not cost a whole run.
    let committed = match &args.check {
        Some(path) => Some(Baseline::parse(
            &std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?,
        )?),
        None => None,
    };
    let records = if args.results.is_empty() {
        if args.revision.is_empty() {
            args.revision = prepared::revision()
                .context("no Git commit found here, name the measured one with --revision")?;
        }
        measure_all(&args).await?
    } else {
        load(&args)?
    };
    let table = baseline::summary(&records)?;
    if args.results.is_empty() {
        write(&args.out.join("summary.md"), &table)?;
    }
    print!("{table}");
    if let Some(path) = &args.write_baseline {
        let text = serde_json::to_string_pretty(&Baseline::from_records(&records)?)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        write(path, &format!("{text}\n"))?;
    }
    if let Some(committed) = &committed {
        let classes = match &args.gate {
            Some(classes) => classes.clone(),
            None => committed.classes(&records)?,
        };
        if !classes.contains(&Class::Timing) {
            println!(
                "Timing is not checked: it needs the baseline's hardware, idle otherwise, and its CPU sets."
            );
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
    let refused: Vec<String> = records.iter().filter_map(baseline::incomplete).collect();
    if !refused.is_empty() {
        bail!("{} records refused:\n{}", refused.len(), refused.join("\n"));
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
            parse("--suite distros --warmup 13")?.settings(),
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
    fn direct_and_proxied_records_of_one_build_share_a_table() -> Result<()> {
        let release = tempfile::tempdir()?;
        std::fs::write(release.path().join("atoll-server"), "server")?;
        std::fs::write(release.path().join("atoll-proxy"), "proxy")?;
        let mut args = parse("--revision 0123456789ab")?;
        args.bin_dir = release.path().to_owned();
        let rounds = |args: &Args, scenario: &str, proxy: bool| -> Result<Vec<Value>> {
            let software = atoll_software(args, proxy)?;
            Ok((1..=3)
                .map(|round| {
                    let mut record = record::sample::record("a", round, 2.0, 30_000);
                    record["scenario"] = json!(scenario);
                    record["software"] = software.clone();
                    record
                })
                .collect())
        };
        let mut records = rounds(&args, "lobby", false)?;
        records.extend(rounds(&args, "atoll-proxy", true)?);
        let text = baseline::summary(&records)?;
        assert!(text.contains("- atoll: ") && text.contains("- atoll-proxy: "));
        let committed = Baseline::from_records(&records)?;
        let expected = [("lobby".to_owned(), 20), ("atoll-proxy".to_owned(), 20)];
        let outcome = baseline::check(&committed, &records, &Class::ALL, &expected)?;
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        // Another proxy binary is another build.
        std::fs::write(release.path().join("atoll-proxy"), "changed")?;
        records.extend(rounds(&args, "atoll-proxy", true)?);
        assert!(baseline::summary(&records).is_err());
        Ok(())
    }

    #[test]
    fn the_figures_suite_compares_two_runs() -> Result<()> {
        let args = parse("--suite figures")?;
        assert_eq!(args.scenarios, ["figures", "figures-none"]);
        assert_eq!(args.sessions("figures"), [vec![50]]);
        assert_eq!((args.duration, args.repeat), (60, 3));
        assert_eq!(suite::figures("figures"), Some(100));
        assert_eq!(suite::figures("lobby"), None);
        Ok(())
    }

    #[test]
    fn the_host_suite_adds_bots_to_one_network() -> Result<()> {
        let args = parse("--suite host --bots 50,100")?;
        assert_eq!(args.sessions("host"), [vec![50, 100]]);
        assert_eq!((args.idle, args.duration), (300, 120));
        assert_eq!(args.switch_every, 300.0);
        let alone = parse("--scenarios host --bots 50,100")?;
        assert_eq!(alone.sessions("host"), [vec![50, 100]]);
        assert!(parse("--suite host --bots 20").is_err());
        Ok(())
    }

    #[test]
    fn runs_on_other_cpus_are_never_combined() -> Result<()> {
        let args = parse("--server-cpus 0-3 --bot-cpus 8-15")?;
        let settings = args.settings();
        assert_eq!(settings["server_cpus"], "0-3");
        assert_eq!(settings["bot_cpus"], "8-15");
        assert_eq!(args.driver_threads(), 8);
        assert_eq!(
            parse("--server-cpus 0-3 --bot-cpus 8,9")?.driver_threads(),
            2
        );
        assert_eq!(parse("")?.driver_threads(), DRIVER_THREADS);
        assert_eq!(
            parse("--server-cpus 0,1-3 --bot-cpus 8-15")?.settings(),
            settings
        );
        assert_ne!(parse("")?.settings(), settings);
        let two = parse("--server-cpus 0-3 --bot-cpus 8-9")?;
        assert_ne!(two.settings(), settings);
        assert_eq!(two.driver_threads(), 2);
        let mut records = vec![record::sample::record("a", 1, 2.0, 30_000)];
        records.push(records[0].clone());
        records[0]["settings"] = settings;
        records[1]["settings"] = two.settings();
        let reason = baseline::summary(&records).err().context("combined")?;
        assert!(reason.to_string().contains("different settings"));
        assert!(parse("--server-cpus 0-3").is_err());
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
    fn paper_is_measured_for_the_minute_it_reports() -> Result<()> {
        for scenario in ["paper", "velocity", "atoll,velocity-fast"] {
            let short = parse(&format!("--scenarios {scenario} --duration 59"));
            let reason = short.err().context("accepted")?.to_string();
            assert!(reason.contains("at least 60 seconds"), "{reason}");
            parse(&format!("--scenarios {scenario} --duration 60"))?;
        }
        parse("--scenarios atoll,atoll-proxy --duration 30")?;
        // Reading earlier results measures nothing.
        parse("--scenarios paper --duration 30 --results a.jsonl")?;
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
