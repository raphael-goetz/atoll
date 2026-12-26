//! A paired, cold-cache join burst. The server and bot processes are separate.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use atoll_pumpkin::{Distro, Engine, EngineConfig, SaveOutcome};
use atoll_store::{Storage, Store};
use atoll_testkit::{Bot, BotOptions};
use atoll_world::{Generator, MapStore};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};
use tokio::{
    task::JoinSet,
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(90);

async fn publish(root: &Path) -> Result<PathBuf> {
    let store = Store::open(root.join("catalog"))?;
    let maps = MapStore::new(store.clone());
    let initial = maps.stage_new(Generator::Flat)?;
    let map = store.write(|tx| Ok(maps.create(tx, "local", "Hub", None, &initial)?))?;
    let workspace = maps.open_workspace("local", map.id, "main")?;
    let mut profile = Distro::Build.settings();
    profile.storage.writer_generation = Some(workspace.generation());
    let publisher = Engine::start(EngineConfig {
        data_dir: root.join("publisher"),
        port: 0,
        online_mode: false,
        ..profile
    })
    .await?;
    // Include the extra ring the Java sender uses beyond the requested view.
    for z in -5..=5 {
        for x in -5..=5 {
            publisher.load_chunk(x, z, true).await?;
        }
    }
    let SaveOutcome::Saved { digest, .. } = publisher.drain(Duration::ZERO).await? else {
        anyhow::bail!("fixture was not published");
    };
    let revision = maps.checkpoint_writable(
        &workspace,
        initial.id(),
        &root.join("publisher/world"),
        digest.parse()?,
        None,
    )?;
    maps.close_workspace(&workspace)?;
    let published = root.join("published");
    maps.export(revision, &published)?;
    Ok(published)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lobby_loads_a_published_native_map_revision() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut config = Distro::Lobby.settings();
    config.data_dir = directory.path().join("instance");
    config.storage.source = Some(timeout(WAIT, publish(directory.path())).await??);
    config
        .lobby
        .as_mut()
        .context("missing lobby profile")?
        .spawn = [0, -60, 0];
    config.port = 0;
    config.online_mode = false;
    let engine = Engine::start(config).await?;
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::default()).await?;
    bot.first_batch_at(WAIT).await?;
    ensure!(bot.position() == [0.5, -60.0, 0.5]);
    ensure!(engine.light_at(0, -61, 0).await? == (0, 0));
    bot.disconnect().await?;
    engine.shutdown().await?;
    ensure!(!directory.path().join("instance").try_exists()?);
    Ok(())
}

fn sample(system: &mut System, pid: Pid) -> Result<(u64, u64)> {
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_memory()
            .with_cpu(),
    );
    let process = system.process(pid).context("server exited")?;
    ensure!(process.memory() > 0, "RSS unavailable");
    Ok((process.memory(), process.accumulated_cpu_time()))
}

#[derive(Default)]
struct Measurements {
    times: Vec<f64>,
    idle: u64,
    loaded: u64,
    join_cpu: u64,
    settled_cpu: u64,
}

impl Measurements {
    fn report(&mut self, step: u8, count: usize) {
        self.times.sort_by(f64::total_cmp);
        let n = self.times.len();
        let percentile = |p: usize| self.times[(n * p).div_ceil(100) - 1];
        let runs = n / count;
        let mean_mib = |bytes: u64| bytes as f64 / runs as f64 / 1_048_576.0;
        println!(
            "step={step} bots={count} runs={runs} p50_ms={:.2} p99_ms={:.2} cpu_ms_per_join={:.2} settled_cpu_ms_per_join={:.2} idle_mib={:.2} resident_mib={:.2} marginal_mib={:.3}",
            percentile(50),
            percentile(99),
            self.join_cpu as f64 / n as f64,
            self.settled_cpu as f64 / n as f64,
            mean_mib(self.idle),
            mean_mib(self.loaded),
            (mean_mib(self.loaded) - mean_mib(self.idle)) / count as f64
        );
    }
}

async fn burst(
    executable: &Path,
    source: &Path,
    count: usize,
    baseline: bool,
    results: &mut Measurements,
) -> Result<()> {
    let root = tempfile::tempdir()?;
    let spawn = if baseline {
        ""
    } else {
        "lobby.spawn = [0, -60, 0]"
    };
    let config = format!(
        "max_players = 250\n{spawn}\nstorage.source = '{}'",
        source.display()
    );
    let mut child = super::server_binary(root.path(), "lobby", &config, executable)?.spawn()?;
    let pid = Pid::from_u32(child.id().context("missing PID")?);
    let addr = super::listener(child.stdout.as_mut().context("missing stdout")?, "lobby").await?;
    sleep(Duration::from_secs(1)).await;
    let mut system = System::new()?;
    let (idle, start_cpu) = sample(&mut system, pid)?;
    let mut joins = JoinSet::new();
    for index in 0..count {
        // Avoid handing the loopback accept queue 200 sockets in a single
        // scheduler turn. Launch the next group without waiting for any login.
        if index != 0 && index % 50 == 0 {
            sleep(Duration::from_millis(25)).await;
        }
        joins.spawn(async move {
            let options = BotOptions {
                connect_timeout: WAIT,
                ..BotOptions::named(format!("Visitor{index}"))
            };
            let start = Instant::now();
            let mut bot = Bot::connect(addr, options).await.context("bot login")?;
            let elapsed = bot
                .first_batch_at(WAIT)
                .await
                .context("first batch")?
                .duration_since(start);
            Ok::<_, anyhow::Error>((bot, elapsed))
        });
    }
    let mut bots = Vec::new();
    while let Some(join) = joins.join_next().await {
        let (bot, elapsed) = join??;
        results.times.push(elapsed.as_secs_f64() * 1000.0);
        bots.push(bot);
    }
    let (_, end_cpu) = sample(&mut system, pid)?;
    ensure!(end_cpu > start_cpu, "CPU timer unavailable");
    sleep(Duration::from_secs(2)).await;
    let (resident, settled_cpu) = sample(&mut system, pid)?;
    let online = atoll_wire::ping(addr)
        .await
        .context("population ping")?
        .online_players;
    ensure!(
        online as usize == count,
        "only {online}/{count} bots remained online"
    );
    results.idle += idle;
    results.loaded += resident;
    results.join_cpu += end_cpu - start_cpu;
    results.settled_cpu += settled_cpu - start_cpu;
    ensure!(
        system
            .process(pid)
            .context("server exited")?
            .kill_with(Signal::Term)
            == Some(true)
    );
    ensure!(child.wait().await?.success(), "server failed to drain");
    drop(bots);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual paired lobby load measurement"]
async fn lobby_join_bursts() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let source = timeout(WAIT, publish(directory.path())).await??;
    let baseline = std::env::var_os("ATOLL_LOBBY_BASELINE")
        .map(std::fs::canonicalize)
        .transpose()?;
    let current = Path::new(env!("CARGO_BIN_EXE_atoll-server"));
    for (count, runs) in [(1, 10), (50, 3), (200, 3)] {
        let mut previous = Measurements::default();
        let mut new = Measurements::default();
        for run in 1..=runs {
            if let Some(executable) = &baseline {
                timeout(
                    WAIT * 2,
                    burst(executable, &source, count, true, &mut previous),
                )
                .await?
                .with_context(|| format!("step 23, {count} bots, burst {run}"))?;
            }
            timeout(WAIT * 2, burst(current, &source, count, false, &mut new))
                .await?
                .with_context(|| format!("step 24, {count} bots, burst {run}"))?;
        }
        if baseline.is_some() {
            previous.report(23, count);
        }
        new.report(24, count);
    }
    Ok(())
}
