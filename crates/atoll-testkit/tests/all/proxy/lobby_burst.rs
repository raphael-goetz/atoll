//! Shared by the unmodified proxy baseline and the cached-pack probe.
//! Keep this module usable on both revisions for an identical workload.

use std::time::Instant;

use atoll_pumpkin::Distro;
use tokio::{sync::Barrier, task::JoinSet};

use super::*;

const BOTS: usize = 50;
const BURSTS: usize = 8;
const TRIALS: usize = 5;

fn report(label: &str, run: usize, times: &mut [f64]) {
    times.sort_by(f64::total_cmp);
    let count = times.len();
    let percentile = |p: usize| times[(count * p).div_ceil(100) - 1];
    println!(
        "{label} bursts={run} n={count} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3}",
        percentile(50),
        percentile(95),
        percentile(99),
    );
}

pub(super) async fn measure(
    label: &str,
    release: Option<String>,
    install: impl Fn(Proxy) -> Result<Proxy>,
    options: impl Fn(String) -> BotOptions,
    verify: impl Fn(&RunningEngine, &mut Bot) -> Result,
) -> Result {
    for trial in 1..=TRIALS {
        println!("{label} trial={trial}");
        run_lobby(label, release.clone(), &install, &options, &verify).await?;
    }
    Ok(())
}

async fn run_lobby(
    label: &str,
    release: Option<String>,
    install: impl FnOnce(Proxy) -> Result<Proxy>,
    options: impl Fn(String) -> BotOptions,
    verify: impl Fn(&RunningEngine, &mut Bot) -> Result,
) -> Result {
    let root = tempfile::tempdir()?;
    let key = secret()?;
    let secret_file = root.path().join("forwarding.key");
    std::fs::write(&secret_file, &key)?;
    let lobby = Engine::start(EngineConfig {
        data_dir: root.path().join("lobby"),
        port: 0,
        online_mode: false,
        max_players: 100,
        forwarding: Some(ForwardingConfig {
            secret_file,
            trusted_proxies: vec![Ipv4Addr::LOCALHOST.into()],
        }),
        ..Distro::Lobby.settings()
    })
    .await?;
    let config = ProxyConfig {
        compression_threshold: 256,
        max_players: 100,
        ..offline()
    };
    let mut backend = Backend::ready("lobby", 1, lobby.local_addr(), 100);
    backend.release = release;
    let directory = StaticDirectory::new(vec![backend])?;
    let listener = TcpListener::bind(config.listen).await?;
    let proxy = Proxy::new(
        config,
        key,
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?;
    let edge = launch(listener, install(proxy)?)?;

    let mut all = Vec::with_capacity(BURSTS * BOTS);
    let mut hits = 0;
    for run in 0..=BURSTS {
        let start = Arc::new(Barrier::new(BOTS));
        let mut joins = JoinSet::new();
        let before = lobby.chunk_cache_stats();
        for index in 0..BOTS {
            let start = start.clone();
            let addr = edge.addr;
            let settings = options(format!("Probe{run}_{index}"));
            joins.spawn(async move {
                start.wait().await;
                let now = Instant::now();
                let mut bot = Bot::connect(addr, settings).await?;
                let elapsed = bot.first_batch_at(WAIT).await?.duration_since(now);
                Ok::<_, BotError>((bot, elapsed.as_secs_f64() * 1_000.0))
            });
        }
        let mut bots = Vec::with_capacity(BOTS);
        let mut times = Vec::with_capacity(BOTS);
        while let Some(join) = joins.join_next().await {
            let (bot, elapsed) = join??;
            bots.push(bot);
            times.push(elapsed);
        }

        // Exclude limbo, failed arrivals and lost peers before accepting samples.
        let online = lobby.online_players();
        assert_eq!(online.len(), BOTS);
        for bot in &mut bots {
            assert!(online.iter().any(|p| p.uuid == bot.uuid()));
            verify(&lobby, bot)?;
        }
        if run != 0 {
            let shared = lobby.chunk_cache_stats().hits - before.hits;
            assert!(shared >= BOTS as u64);
            hits += shared;
            report(label, run, &mut times);
            all.extend(times);
        }
        let mut leaves = JoinSet::new();
        for bot in bots {
            leaves.spawn(bot.disconnect());
        }
        while let Some(leave) = leaves.join_next().await {
            leave??;
        }
        timeout(WAIT, async {
            while !lobby.online_players().is_empty() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        // Allow disconnect work to settle before the next synchronized burst.
        sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(all.len(), BURSTS * BOTS);
    println!("bots={BOTS} warmup_bursts=1 measured_cache_hits={hits}");
    report(label, BURSTS, &mut all);
    lobby.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual 50-bot lobby join measurement without packs"]
async fn lobby_join_baseline() -> Result {
    measure("plain", None, Ok, BotOptions::named, |_, _| Ok(())).await
}
