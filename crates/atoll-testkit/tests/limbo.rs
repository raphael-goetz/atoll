// Own test program: it measures the resident memory of its own process.
//! Idle memory regression gate. This binary runs alone, without any engines.
//! The 200 MiB RSS growth budget covers 200 loopback clients **and** the proxy,
//! including registry setup, compression, event queues and allocator overhead.
//! It measures idle residency after all joins, not peak memory or kernel buffers.

use std::{error::Error, net::Ipv4Addr, sync::Arc, time::Duration};

use atoll_proxy::{MojangVerifier, Proxy, ProxyConfig, StaticDirectory};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::{
    net::TcpListener,
    task::JoinSet,
    time::{sleep, timeout},
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const BOTS: usize = 200;
const MAX_GROWTH: u64 = 200 * 1024 * 1024;

fn rss() -> Result<u64> {
    let pid = sysinfo::get_current_pid()?;
    let mut system = System::new()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    let bytes = system
        .process(pid)
        .ok_or("current process not found")?
        .memory();
    assert!(bytes > 0, "RSS unavailable");
    Ok(bytes)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hundreds_of_idle_sessions_fit_the_limbo_budget() -> Result {
    let config = ProxyConfig {
        listen: (Ipv4Addr::LOCALHOST, 0).into(),
        online_mode: false,
        ..ProxyConfig::default()
    };
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|_| "test secret generation failed")?;
    let listener = TcpListener::bind(config.listen).await?;
    let addr = listener.local_addr()?;
    let proxy = Proxy::new(
        config,
        hex::encode(random),
        Arc::new(StaticDirectory::new(Vec::new())?),
        Arc::new(MojangVerifier::new()?),
    )
    .await?;
    let metrics = proxy.metrics();
    let server = tokio::spawn(proxy.serve(listener));
    let before = rss()?;
    let mut bots = Vec::with_capacity(BOTS);
    // Keep a small number of registry transfers in flight. This scenario
    // targets established idle sessions, not simultaneous login throughput.
    for first in (0..BOTS).step_by(8) {
        let mut pending = JoinSet::new();
        for index in first..(first + 8).min(BOTS) {
            pending.spawn(Bot::connect(
                addr,
                BotOptions::named(format!("Idle{index}")),
            ));
        }
        while let Some(join) = pending.join_next().await {
            bots.push(join??);
        }
    }
    assert_eq!(bots.len(), BOTS);
    for bot in &mut bots {
        let (mut status, mut keep_alive) = (false, false);
        bot.wait_for(
            |event| {
                status |= matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby"));
                keep_alive |= matches!(event, BotEvent::KeepAlive);
                status && keep_alive
            },
            Duration::from_secs(5),
        )
        .await?;
    }
    sleep(Duration::from_secs(1)).await;
    let growth = rss()?.saturating_sub(before);
    println!("{BOTS} idle bots and proxy added {growth} bytes RSS");
    assert!(growth <= MAX_GROWTH, "idle RSS grew by {growth} bytes");
    assert_eq!(atoll_wire::ping(addr).await?.online_players as usize, BOTS);
    assert!(
        metrics
            .render_prometheus()
            .contains(&format!("atoll_proxy_limbo_players {BOTS}\n"))
    );
    for bot in bots {
        bot.disconnect().await?;
    }
    timeout(Duration::from_secs(5), async {
        while !metrics
            .render_prometheus()
            .contains("atoll_proxy_limbo_players 0\n")
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    server.abort();
    Ok(())
}
