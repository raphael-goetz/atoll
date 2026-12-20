//! Exercise the real ticker and producer handles without relying on elapsed tick intervals.

use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use atoll_pumpkin::{CommandError, Engine, EngineConfig};
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bounded_commands_and_completed_ticks() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let config = EngineConfig {
        data_dir: dir.path().to_owned(),
        port: 0,
        online_mode: false,
        command_capacity: 2_u16.try_into()?,
        ..Default::default()
    };
    let engine = Engine::start(config).await?;
    let start = engine.metrics();
    assert!(start.tick_count >= 1);
    assert_eq!(start.players_online, 0);

    let queue = engine.commands();
    let producer = queue.clone();
    let result = timeout(Duration::from_secs(5), async {
        // Fill the next batch from the ticker itself. The consumer cannot race
        // these sends, even if the test runner is paused between instructions.
        let receipt = producer.try_enqueue(move |ctx| {
            let order = Arc::new(AtomicUsize::new(0));
            let first_order = order.clone();
            let first = queue.try_enqueue(move |_| {
                (
                    thread::current().id(),
                    first_order.fetch_add(1, Ordering::SeqCst),
                )
            })?;
            let second = queue.try_enqueue(move |ctx| {
                ctx.drain();
                order.fetch_add(1, Ordering::SeqCst)
            })?;
            let overflow = queue.try_enqueue(|_| ()).err();
            Ok::<_, CommandError>((ctx.tick, thread::current().id(), first, second, overflow))
        })?;
        let (tick, batch) = receipt.wait().await?;
        let (seen_tick, ticker, first, second, overflow) = batch?;
        assert_eq!(tick, seen_tick);
        assert!(tick > start.tick_count);
        assert_ne!(ticker, thread::current().id());
        assert_eq!(overflow, Some(CommandError::Full));
        assert_eq!(first.wait().await?, (tick + 1, (ticker, 0)));
        assert_eq!(second.wait().await?, (tick + 1, 1));

        // A receipt acknowledges pre-tick work. Crossing one more boundary
        // ensures the corresponding post-tick sample has been published.
        producer.try_enqueue(|_| ())?.wait().await?;
        Ok::<_, CommandError>(tick + 1)
    })
    .await;
    let sample = engine.metrics();
    let rendered = engine.tick_registry().render_prometheus();
    engine.shutdown().await?;
    assert!(sample.tick_count >= result??);
    assert!(
        sample.duration
            >= sample.simulation_duration + sample.command_duration + sample.end_event_duration
    );
    assert!(rendered.contains("atoll_tick_queue_full_total 1\n"));
    let count: u64 = rendered
        .lines()
        .find_map(|line| line.strip_prefix("atoll_tick_seconds_count "))
        .ok_or("missing tick histogram")?
        .parse()?;
    assert!(count >= sample.tick_count);
    assert!(matches!(
        producer.try_enqueue(|_| ()),
        Err(CommandError::Closed)
    ));
    Ok(())
}
