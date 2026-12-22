// Own test program: a benchmark that re-runs its own executable as a fixture child.
//! KR-030 and KR-031. Run alone with a release build for meaningful timings.
//! `cargo test --release -p atoll-kraken --features client --test distribution_bench -- --ignored --nocapture`

#![cfg(feature = "client")]

use std::{
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use atoll_kraken::{
    DraftEdit, Kraken, ReleaseManifest, Schema,
    client::{Boundary, Cache, Client, Compiler},
    distribution::{ClientMessage, ConsumerKind, Grant, Hub, Phase, ServerMessage},
};
use atoll_store::Store;
use atoll_types::{AccountId, ApiError, NetworkId};
use futures_util::future::try_join_all;
use serde_json::json;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OBJECTS: usize = 10_000;
const CONSUMERS: usize = 20;
const ROUNDS: usize = 20;
const FIXTURE_NETWORK: &str = "ATOLL_TEST_KRAKEN_FIXTURE_NETWORK";

fn publish(cms: &Kraken, edits: &[DraftEdit]) -> atoll_kraken::Result<ReleaseManifest> {
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Latency fixture", author)?;
    let draft = cms.save_draft(draft.id, draft.edit_version, edits)?;
    let digest = cms.submit_draft(draft.id, draft.edit_version)?.digest;
    cms.publish(draft.id, digest, author)
}

// Build the fixture in another process. Allocator pages left behind by 10,000
// authoring transactions must not count as resident idle distribution memory.
fn create_fixture(network: NetworkId) -> TestResult {
    let cms = Kraken::new(Store::open("publisher")?, network);
    cms.register_schema(Schema::new("card", 1, json!({"type": "integer"})))?;
    let mut edits = Vec::with_capacity(OBJECTS);
    for value in 0..OBJECTS {
        let item = cms.create(
            format!("bench:card/{value}").parse()?,
            "card",
            1,
            json!(value),
        )?;
        edits.push(DraftEdit::Pin(item.reference()));
    }
    assert_eq!(publish(&cms, &edits)?.content.len(), OBJECTS);
    Ok(())
}

fn rss(system: &mut System) -> TestResult<u64> {
    let pid = sysinfo::get_current_pid()?;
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

fn report_latency(label: &str, samples: &mut [Duration]) {
    samples.sort_unstable();
    let millis = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1].as_secs_f64() * 1000.0;
    println!(
        "{label} n={} commit-to-staged p50={:.2} ms p95={:.2} ms",
        samples.len(),
        millis(50),
        millis(95)
    );
}

fn check_staged(responses: &[ClientMessage], generation: u64) {
    assert!(
        responses.iter().any(|message| matches!(message,
            ClientMessage::Ack(ack) if ack.generation == generation && ack.phase == Phase::Staged
        )),
        "generation {generation} failed to stage"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "20 consumers, 10,000 authored objects, 20 durable releases"]
async fn local_distribution() -> TestResult {
    if let Ok(id) = std::env::var(FIXTURE_NETWORK) {
        return create_fixture(id.parse()?);
    }
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let status = Command::new(std::env::current_exe()?)
        .args(["--exact", "local_distribution", "--ignored"])
        .env(FIXTURE_NETWORK, network.to_string())
        .current_dir(dir.path())
        .status()?;
    assert!(status.success(), "fixture creation failed");

    let mut system = System::new()?;
    system.refresh_cpu_all();
    system.refresh_memory();
    println!(
        "{} {} logical CPUs, {} MiB RAM, {} {}, debug_assertions={}",
        system
            .cpus()
            .first()
            .map_or("CPU not found", |cpu| cpu.brand()),
        system.cpus().len(),
        system.total_memory() / (1024 * 1024),
        std::env::consts::OS,
        std::env::consts::ARCH,
        cfg!(debug_assertions)
    );
    let baseline = rss(&mut system)?;
    let cms = Kraken::new(Store::open(dir.path().join("publisher"))?, network);
    let hub = Hub::new(cms.clone(), "dev", 16)?;
    let mut compiler = Compiler::default();
    compiler.register::<u64>("card", 1, Boundary::Live)?;
    let compiler = Arc::new(compiler);
    let mut peers = Vec::with_capacity(CONSUMERS);
    for i in 0..CONSUMERS {
        let id = format!("bench-{i}");
        let grant = Grant::new(&id, ConsumerKind::Server, "dev").allow_schema("card");
        let hello = grant.hello();
        let projection = grant.projection(network, &hello)?;
        let cache = Cache::open(dir.path().join(&id))?;
        let mut client = Client::open(cache, hello.clone(), projection, compiler.clone()).await?;
        let mut sub = hub.subscribe(grant, hello).await?;
        let frame = sub.next().await?;
        let ServerMessage::Snapshot(snapshot) = &frame else {
            panic!("expected initial snapshot")
        };
        assert_eq!(snapshot.entries.len(), OBJECTS);
        if i == 0 {
            println!(
                "{OBJECTS} distinct u64 JSON objects, {} bytes projected snapshot, no assets",
                serde_json::to_vec(snapshot)?.len()
            );
        }
        let generation = snapshot.cursor.generation;
        let responses = client.receive(frame).await?;
        check_staged(&responses, generation);
        for response in responses {
            assert!(sub.receive(response).await?.is_none());
        }
        let (_, ack) = client.activate(generation, 1, Boundary::Live, &Default::default())?;
        assert!(
            sub.receive(ack.ok_or("initial activation failed")?)
                .await?
                .is_none()
        );
        peers.push((client, sub));
        if peers.len() == 1 || peers.len() == CONSUMERS {
            let loaded = rss(&mut system)?;
            println!(
                "Idle RSS baseline={baseline} bytes, publisher + {} consumers={loaded} bytes, delta={:.2} MiB",
                peers.len(),
                (loaded as f64 - baseline as f64) / (1024.0 * 1024.0)
            );
        }
    }

    let mut card = cms
        .get_by_key(&"bench:card/0".parse()?, None)?
        .ok_or("missing fixture")?;
    let mut per_peer: [Vec<Duration>; CONSUMERS] =
        std::array::from_fn(|_| Vec::with_capacity(ROUNDS));
    for round in 0..ROUNDS {
        card = cms.update(card.id, card.revision, 1, json!(OBJECTS + round))?;
        let release = publish(&cms, &[DraftEdit::Pin(card.reference())])?;
        let committed = Instant::now();
        let generation = release.generation;
        let staged = try_join_all(peers.iter_mut().map(|(client, sub)| async move {
            let frame = sub.next().await?;
            assert!(matches!(&frame, ServerMessage::Change(delta) if delta.upsert.len() == 1));
            let replies = client.receive(frame).await?;
            let latency = committed.elapsed();
            check_staged(&replies, generation);
            Ok::<_, ApiError>((latency, replies))
        }))
        .await?;

        // Activation and delivery of the acknowledgements happen outside the
        // timed interval. All clients begin each round on the same live pin.
        for (index, ((client, sub), (elapsed, replies))) in peers.iter_mut().zip(staged).enumerate()
        {
            per_peer[index].push(elapsed);
            for reply in replies {
                assert!(sub.receive(reply).await?.is_none());
            }
            let (_, ack) =
                client.activate(generation, generation, Boundary::Live, &Default::default())?;
            assert!(
                sub.receive(ack.ok_or("activation failed")?)
                    .await?
                    .is_none()
            );
        }
    }
    let mut all = per_peer.iter().flatten().copied().collect::<Vec<_>>();
    report_latency("all consumers", &mut all);
    for (index, samples) in per_peer.iter_mut().enumerate() {
        report_latency(&format!("bench-{index}"), samples);
    }
    Ok(())
}
