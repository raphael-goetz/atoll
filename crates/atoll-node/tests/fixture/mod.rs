//! Test server run by the supervision harness in a separate process.

pub(super) mod world;

use std::{
    env, fs,
    io::{self, Write},
    net::Ipv4Addr,
    path::Path,
    time::Duration,
};

use atoll_control::{RuntimeOutcome, RuntimePhase, RuntimeReport};
use atoll_node::RuntimeLink;
use atoll_types::TemplateId;
use serde::Deserialize;
use tokio::net::TcpListener;

#[derive(Deserialize)]
struct Launch {
    instance: atoll_types::InstanceId,
    template: atoll_types::TemplateId,
    map: Option<atoll_world::MapId>,
    generation: u64,
    port: u16,
    steady: atoll_control::Resources,
}

fn settings() -> io::Result<(u16, Option<i64>)> {
    let launch: Launch = serde_json::from_slice(&fs::read("launch.json")?)?;
    let args: Vec<_> = env::args().skip(1).collect();
    if args
        != [
            "--config",
            "atoll.toml",
            "--data-dir",
            "../data",
            "--port",
            &launch.port.to_string(),
        ]
        || launch.port == 0
    {
        return Err(io::Error::other("unexpected server arguments"));
    }
    let threads = launch.steady.cpu_millis.div_ceil(1000).clamp(
        1,
        std::thread::available_parallelism().map_or(1, |n| n.get() as u32),
    );
    for (name, value) in [
        ("ATOLL_INSTANCE_ID", launch.instance.to_string()),
        ("ATOLL_TEMPLATE_ID", launch.template.to_string()),
        ("ATOLL_GENERATION", launch.generation.to_string()),
        ("TOKIO_WORKER_THREADS", threads.to_string()),
        ("RAYON_NUM_THREADS", threads.to_string()),
    ] {
        if env::var(name).ok() != Some(value) {
            return Err(io::Error::other(
                "incorrect process identity or worker count",
            ));
        }
    }
    if env::var("ATOLL_MAP_ID").ok() != launch.map.map(|id| id.to_string()) {
        return Err(io::Error::other("incorrect map identity"));
    }
    if env::vars_os().any(|(name, _)| name.to_string_lossy().contains("TOKEN")) {
        return Err(io::Error::other("unexpected inherited credential"));
    }
    let config: toml::Table = toml::from_str(&fs::read_to_string("atoll.toml")?)
        .map_err(|_| io::Error::other("invalid instance configuration"))?;
    let server = &config["server"];
    #[cfg(target_os = "linux")]
    if server["distro"].as_str() == Some("dev") && launch.map.is_some() {
        probe_isolation()?;
    }
    if server["port"].as_integer() != Some(i64::from(launch.port))
        || server["data_dir"].as_str() != Some("../data")
        || server["bind_address"]
            .as_str()
            .and_then(|s| s.parse::<Ipv4Addr>().ok())
            != Some(Ipv4Addr::LOCALHOST)
    {
        return Err(io::Error::other("incorrect instance configuration"));
    }
    for worker in ["simulation", "compute", "generation", "chunk_io"] {
        if !server["workers"][worker]
            .as_integer()
            .is_some_and(|n| (1..=i64::from(threads)).contains(&n))
        {
            return Err(io::Error::other("worker limit exceeded"));
        }
    }
    Ok((
        launch.port,
        server
            .get("fixture_schema")
            .and_then(toml::Value::as_integer),
    ))
}

// Both sides derive the expected test value without passing it to the
// child through a file, an environment variable or an extra argument.
pub(super) fn synthetic(template: TemplateId, generation: u64) -> String {
    format!("synthetic-{template}-{generation}")
}

fn credentials(link: &mut RuntimeLink, schema: Option<i64>) -> io::Result<()> {
    let values = link.take_secrets();
    if !Path::new("../data/expect-secrets").try_exists()? {
        return if values.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other("unexpected service credentials"))
        };
    }
    let template = link
        .template()
        .ok_or_else(|| io::Error::other("missing template"))?;
    // A restored writer must receive only the old revision's grant,
    // even though it runs under a new assignment generation.
    let (name, version) = match schema {
        Some(1) => ("database_v1", 1),
        Some(2) => ("database_v2", 2),
        _ => ("database", link.assignment().1),
    };
    let expected = synthetic(template, version);
    if values.len() != 1
        || values
            .get(name)
            .is_none_or(|value| value.expose() != expected)
        || !link.take_secrets().is_empty()
        || env::vars_os().any(|(k, v)| {
            k.to_string_lossy().contains(&expected) || v.to_string_lossy().contains(&expected)
        })
    {
        return Err(io::Error::other("incorrect startup credential"));
    }
    writeln!(io::stdout().lock(), "startup grant {values:?}")?;
    Ok(())
}

// Probe support in a fresh thread. Restricting the harness itself would also
// restrict the monitor and invalidate the child process test.
#[cfg(target_os = "linux")]
pub(super) fn landlock_supported() -> super::Result<bool> {
    use landlock::{AccessFs, Ruleset, RulesetAttr, RulesetStatus};

    let status = std::thread::spawn(|| {
        Ruleset::default()
            .handle_access(AccessFs::ReadFile)?
            .create()?
            .restrict_self()
    })
    .join()
    .map_err(|_| "Landlock probe failed")??;
    Ok(status.ruleset == RulesetStatus::FullyEnforced)
}

#[cfg(target_os = "linux")]
fn probe_isolation() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let foreign = Path::new("../../../../production/instances/other/data/private");
    assert_eq!(env::temp_dir(), env::current_dir()?);
    assert_eq!(fs::read("../../../../forwarding.secret")?, b"fixture");
    assert!(!fs::read("/proc/self/stat")?.is_empty());
    let pid = Pid::from_u32(std::process::id());
    let mut system = System::new().map_err(io::Error::other)?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_memory()
            .with_cpu(),
    );
    assert!(system.process(pid).is_some_and(|p| p.memory() > 0));
    fs::write("../data/probe", b"local")?;
    let denied = io::ErrorKind::PermissionDenied;
    assert!(fs::read(foreign).is_err_and(|e| e.kind() == denied));
    assert!(fs::read("../data/alias/private").is_err_and(|e| e.kind() == denied));
    assert!(fs::write(foreign, b"changed").is_err_and(|e| e.kind() == denied));
    assert!(symlink(foreign, "alias").is_err_and(|e| e.kind() == denied));
    assert!(fs::read_dir("/proc").is_err_and(|e| e.kind() == denied));
    Ok(())
}

/// Bind the rendered endpoint, signal readiness, and respond to test controls.
pub(super) async fn server() -> io::Result<()> {
    let (port, schema) = settings()?;
    let mut link = RuntimeLink::register(port)
        .await?
        .ok_or_else(|| io::Error::other("no monitor"))?;
    credentials(&mut link, schema)?;
    if Path::new("../data/crash-always").try_exists()? {
        std::process::exit(42);
    }
    let mut report = RuntimeReport {
        phase: RuntimePhase::Ready,
        connection_limit: link.requirements().connection_limit,
        participant_limit: link.requirements().participant_limit,
        connections: Some(0),
        participants: Some(0),
        capabilities: [atoll_node::CONSOLE_CAPABILITY.to_owned()].into(),
        ..Default::default()
    };
    let _writer = if link.requirements().writable {
        report
            .capabilities
            .extend(["java".to_owned(), "velocity".to_owned()]);
        match world::open(schema, link.assignment().1) {
            Ok(lease) => Some(lease),
            Err(error) => {
                report.phase = RuntimePhase::Failed;
                report.outcome = Some(RuntimeOutcome::StartupFailed);
                link.report(&report).await?;
                return Err(error);
            }
        }
    } else {
        None
    };
    report.metrics.tick_count = 2;
    if link.requirements().development {
        report.dev = Some(atoll_control::DevReport::default());
        report
            .capabilities
            .insert(atoll_control::DEV_CAPABILITY.into());
        // With a pinned release this server also takes live content updates.
        report.release = link.requirements().release;
        if report.release.is_some() {
            report
                .capabilities
                .extend(["java", "velocity", atoll_control::RELOAD_CAPABILITY].map(str::to_owned));
            report.metrics.tps_milli = 20_000;
            report.metrics.tick_ns = 100_000;
            // Without a memory sample, control never completes a rollout.
            report.metrics.rss_bytes = 64 << 20;
            report.dev = Some(atoll_control::DevReport {
                build: Some(atoll_store::BlobId::digest(b"first build").to_string()),
                ..Default::default()
            });
        }
    }
    // Let the harness hold either prerequisite independently.
    while Path::new("defer-bind").try_exists()? {
        link.report(&report).await?;
        report.metrics.tick_count += 1;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut listener = Some(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?);
    if Path::new("defer-ready").try_exists()? {
        writeln!(io::stdout().lock(), "ATOLL_READY")?;
        fs::write("listening", [])?;
        while Path::new("defer-ready").try_exists()? {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    let mut flooded = false;
    let mut checkpoint = None;
    loop {
        tokio::select! {
            result = async {
                match &listener {
                    Some(socket) => socket.accept().await,
                    None => std::future::pending().await,
                }
            } => drop(result?),
            _ = tick.tick() => {
                // A failed test drops its temporary directory without stopping us.
                if !Path::new("launch.json").try_exists()? {
                    return Ok(());
                }
                if Path::new("crash").try_exists()? || Path::new("../data/crash-always").try_exists()? {
                    std::process::exit(42);
                }
                if Path::new("checkpoint").try_exists()? {
                    // Report to the real monitor throughout a slow save. No
                    // tick can finish until the save barrier is released.
                    link.set_checkpointing(!Path::new("legacy-report").try_exists()?);
                    let start = checkpoint.get_or_insert_with(tokio::time::Instant::now);
                    if start.elapsed() >= Duration::from_secs(8) {
                        fs::write("saved", [])?;
                    }
                } else {
                    link.set_checkpointing(false);
                    if Path::new("defer-probe").try_exists()? {
                        listener = None;
                    } else if listener.is_none() {
                        listener = Some(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?);
                    }
                    report.metrics.tick_count += 1;
                }
                if let Err(error) = link.report(&report).await {
                    // Outlive a lost monitor like a hung server, holding the
                    // inherited lease until killed or the test directory goes.
                    while Path::new("survive").try_exists()? && Path::new("launch.json").try_exists()? {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    return Err(error);
                }
                if let Some(command) = link.take_dev_command()
                    && let Some(dev) = &mut report.dev
                {
                    dev.sequence = command.sequence;
                    dev.accepted = true;
                    if let atoll_control::DevAction::Reload { build, manifest, .. } = command.action {
                        dev.accepted =
                            atoll_node::read_game_reload(&env::current_dir()?, build, manifest).is_ok();
                        if dev.accepted {
                            dev.build = Some(build.to_string());
                        }
                    }
                }
                report.withdrawn = link.withdrawal(report.release);
                if let Some(offer) = link.reload()
                    && Some(offer.expected) == report.release
                {
                    // Activate only what the node really staged.
                    if offer.source.is_err() || !offer.directory().is_dir() {
                        return Err(io::Error::other("incomplete content offer"));
                    }
                    report.release = Some(offer.release);
                }
                if link.draining() {
                    fs::File::create("term")?.sync_all()?;
                    report.phase = RuntimePhase::Draining;
                    if Path::new("ignore-term").try_exists()? {
                        // A session never leaves and the runtime stalls during drain.
                        report.metrics.players = 1;
                        report.connections = Some(1);
                        link.report(&report).await?;
                        std::future::pending::<()>().await;
                    }
                    link.report(&report).await?;
                    report.phase = RuntimePhase::Saving;
                    link.report(&report).await?;
                    report.phase = RuntimePhase::Stopped;
                    report.outcome = Some(if link.requirements().writable {
                        if Path::new("fail-save").try_exists()? {
                            fs::write("../data/world/inventory", "incomplete")?;
                            std::process::exit(42);
                        }
                        world::save()?
                    } else {
                        RuntimeOutcome::Discarded
                    });
                    link.report(&report).await?;
                    return Ok(());
                }
                // Answer console lines from the link in order, like a server console.
                for command in link.take_commands() {
                    writeln!(io::stdout().lock(), "INFO console: {command}")?;
                }
                if !flooded && Path::new("flood").try_exists()? {
                    let mut bytes = [b'x'; 16 * 1024];
                    bytes[bytes.len() - 1] = b'\n';
                    let mut out = io::stdout().lock();
                    out.write_all(&bytes)?;
                    out.flush()?;
                    io::stderr().lock().write_all(&bytes)?;
                    fs::File::create("flooded")?.sync_all()?;
                    flooded = true;
                }
            }
        }
    }
}
