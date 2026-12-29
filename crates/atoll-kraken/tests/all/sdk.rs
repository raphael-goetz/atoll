//! Exercise the real publisher and offline SDK using the in-process protocol.

#![cfg(feature = "client")]

use std::{path::Path, sync::Arc, time::Duration};

use atoll_kraken::{
    BuildOutput, ContentRevision, DraftEdit, Kraken, ReleaseManifest, Schema,
    client::{Boundary, Cache, Client, Compiler},
    distribution::{
        ClientMessage, ConsumerKind, Grant, Hub, Phase, ResetReason, ServerMessage, Subscription,
    },
};
use atoll_store::{Storage, Store};
use atoll_types::{AccountId, NetworkId, Timestamp};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    dir: tempfile::TempDir,
    network: NetworkId,
    store: Store,
    cms: Kraken,
    hub: Hub,
    row: ContentRevision,
}

impl Fixture {
    fn new() -> TestResult<Self> {
        Self::in_network(NetworkId::generate())
    }

    fn in_network(network: NetworkId) -> TestResult<Self> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path().join("control"))?;
        let cms = Kraken::new(store.clone(), network);
        let hub = Hub::new(cms.clone(), "dev", 10)?;
        cms.register_schema(Schema::new("route", 1, json!({"type":"integer"})))?;
        let mut next = Schema::new("route", 2, json!({"type":"integer"}));
        next.migrations.insert(1, "upgrade".into());
        cms.register_schema(next)?;
        let row = cms.create("edge:priority".parse()?, "route", 1, json!(1))?;
        Ok(Self {
            dir,
            network,
            store,
            cms,
            hub,
            row,
        })
    }

    fn publish(&mut self, n: u64, version: u32, artifact: bool) -> TestResult<ReleaseManifest> {
        if n > 1 {
            self.row = self
                .cms
                .update(self.row.id, self.row.revision, version, json!(n))?;
        }
        let author = AccountId::generate();
        let draft = self.cms.create_draft("dev", "Route", author)?;
        let draft = self.cms.save_draft(
            draft.id,
            draft.edit_version,
            &[DraftEdit::Pin(self.row.reference())],
        )?;
        let mut output = BuildOutput::default();
        if artifact {
            output
                .artifacts
                .insert("bundle".into(), self.store.blobs().put(&n.to_le_bytes())?);
        }
        let candidate = self
            .cms
            .submit_with(draft.id, draft.edit_version, |_| Ok(output))?;
        Ok(self.cms.publish(draft.id, candidate.digest, author)?)
    }

    async fn client(&self, grant: &Grant, path: &Path, versions: u32) -> TestResult<Client> {
        let mut compiler = Compiler::default();
        for v in 1..=versions {
            compiler.register::<u64>("route", v, Boundary::Live)?;
        }
        let hello = grant.hello();
        let projection = grant.projection(self.network, &hello)?;
        Ok(Client::open(
            Cache::open(self.dir.path().join(path))?,
            hello,
            projection,
            Arc::new(compiler),
        )
        .await?)
    }
}

fn grant(id: &str, kind: ConsumerKind) -> Grant {
    Grant::new(id, kind, "dev")
        .allow_schema("route")
        .allow_artifact("bundle")
}

async fn feed(
    client: &mut Client,
    sub: &mut Subscription,
    mut message: ServerMessage,
) -> TestResult<Vec<Phase>> {
    let mut phases = Vec::new();
    loop {
        let mut reply = None;
        for outgoing in client.receive(message).await? {
            if let ClientMessage::Ack(ack) = &outgoing {
                phases.push(ack.phase.clone());
            }
            if let Some(frame) = sub.receive(outgoing).await? {
                reply = Some(frame);
            }
        }
        let Some(next) = reply else { return Ok(phases) };
        message = next;
    }
}

async fn activate(client: &mut Client, sub: &mut Subscription, generation: u64) -> TestResult {
    let (applied, ack) = client.activate(
        generation,
        generation * 10,
        Boundary::Live,
        &Default::default(),
    )?;
    assert_eq!(applied.tick, generation * 10);
    assert!(applied.complete);
    sub.receive(ack.ok_or("incomplete activation")?).await?;
    Ok(())
}

#[tokio::test]
async fn duplicates_gaps_reordering_replay_and_compaction_converge() -> TestResult {
    let mut f = Fixture::new()?;
    let grant = grant("arena", ConsumerKind::Server);
    let mut client = f.client(&grant, Path::new("server"), 1).await?;
    let mut sub = f.hub.subscribe(grant.clone(), client.hello()).await?;
    let empty = sub.next().await?;
    assert!(client.receive(empty).await?.is_empty());
    assert!(!client.readiness(Timestamp::now(), None).ready);
    f.publish(1, 1, false)?;
    let first = sub.next().await?;
    assert_eq!(client.receive(first.clone()).await?.len(), 2);
    assert!(client.receive(first).await?.is_empty());
    activate(&mut client, &mut sub, 1).await?;
    f.publish(2, 1, false)?;
    f.publish(3, 1, false)?;
    let delayed = sub.next().await?;
    let later = sub.next().await?;
    assert_eq!(client.receive(later).await?, [ClientMessage::Resync]);
    let repair = sub.receive(ClientMessage::Resync).await?.unwrap();
    feed(&mut client, &mut sub, repair).await?;
    assert!(client.receive(delayed).await?.is_empty());
    activate(&mut client, &mut sub, 3).await?;
    assert_eq!(client.view().unwrap().get::<u64>(f.row.id), Some(&3));

    client.disconnect();
    f.publish(4, 1, false)?;
    f.publish(5, 1, false)?;
    let mut sub = f.hub.subscribe(grant.clone(), client.hello()).await?;
    for generation in 4..=5 {
        let change = sub.next().await?;
        assert!(matches!(&change, ServerMessage::Change(d) if d.cursor.generation == generation));
        feed(&mut client, &mut sub, change).await?;
        activate(&mut client, &mut sub, generation).await?;
    }
    client.disconnect();
    f.publish(6, 1, false)?;
    f.publish(7, 1, false)?;
    f.hub.compact(7)?;
    let mut sub = f.hub.subscribe(grant.clone(), client.hello()).await?;
    let reset = sub.next().await?;
    assert_eq!(reset, ServerMessage::Reset(ResetReason::Compacted));
    assert!(client.receive(reset).await?.is_empty());
    let latest = sub.next().await?;
    let fresh = f
        .hub
        .subscribe(grant.clone(), grant.hello())
        .await?
        .next()
        .await?;
    assert_eq!(latest, fresh);
    let ServerMessage::Snapshot(snapshot) = &fresh else {
        panic!("missing snapshot")
    };
    feed(&mut client, &mut sub, latest).await?;
    activate(&mut client, &mut sub, 7).await?;
    assert_eq!(client.view().unwrap().cursor(), snapshot.cursor);
    assert_eq!(snapshot.entries[&f.row.id].digest, f.row.digest);
    Ok(())
}

#[tokio::test]
async fn a_delayed_snapshot_cannot_displace_a_newer_download() -> TestResult {
    let mut f = Fixture::new()?;
    let grant = grant("edge", ConsumerKind::Proxy);
    let mut client = f.client(&grant, Path::new("proxy"), 1).await?;
    f.publish(1, 1, false)?;
    let mut sub = f.hub.subscribe(grant, client.hello()).await?;
    let delayed = sub.next().await?;
    f.publish(2, 1, true)?;
    let fresh = sub.receive(ClientMessage::Resync).await?.unwrap();
    let fetch = client.receive(fresh).await?.pop().unwrap();
    assert!(matches!(fetch, ClientMessage::Fetch { .. }));
    assert!(client.receive(delayed).await?.is_empty());
    let bytes = sub.receive(fetch).await?.unwrap();
    let phases = feed(&mut client, &mut sub, bytes).await?;
    assert_eq!(phases, [Phase::Downloaded, Phase::Staged]);
    activate(&mut client, &mut sub, 2).await?;
    assert_eq!(client.view().unwrap().get::<u64>(f.row.id), Some(&2));
    Ok(())
}

#[tokio::test]
async fn a_publisher_reset_can_replace_a_newer_offline_view() -> TestResult {
    let mut f = Fixture::new()?;
    let mut restored = Fixture::in_network(f.network)?;
    let grant = grant("arena", ConsumerKind::Server);
    let path = Path::new("server");
    f.publish(1, 1, true)?;
    f.publish(2, 1, true)?;
    let mut client = f.client(&grant, path, 1).await?;
    let mut sub = f.hub.subscribe(grant.clone(), client.hello()).await?;
    let latest = sub.next().await?;
    feed(&mut client, &mut sub, latest).await?;
    drop(client);

    let mut client = f.client(&grant, path, 1).await?;
    let cached = client.view().unwrap();
    assert_eq!(cached.get::<u64>(f.row.id), Some(&2));
    let release = restored.publish(1, 1, true)?;
    let mut sub = restored
        .hub
        .subscribe(grant.clone(), client.hello())
        .await?;
    let reset = sub.next().await?;
    assert_eq!(reset, ServerMessage::Reset(ResetReason::Gap));
    let snapshot = sub.next().await?;
    // A delayed frame by itself cannot authorize a rollback.
    assert!(client.receive(snapshot.clone()).await?.is_empty());
    assert!(client.receive(reset).await?.is_empty());
    let phases = feed(&mut client, &mut sub, snapshot).await?;
    assert_eq!(phases, [Phase::Downloaded, Phase::Staged]);
    assert_eq!(client.view().unwrap().cursor(), cached.cursor());
    activate(&mut client, &mut sub, 1).await?;
    assert_eq!(client.view().unwrap().release(), Some(release.release));
    assert_eq!(
        restored
            .hub
            .status("arena")?
            .unwrap()
            .active
            .unwrap()
            .generation,
        1
    );
    drop(client);

    let restarted = f.client(&grant, path, 1).await?;
    assert_eq!(restarted.view().unwrap().release(), Some(release.release));
    Ok(())
}

#[tokio::test]
async fn a_publisher_restored_to_before_its_first_release_takes_the_view_back() -> TestResult {
    let mut f = Fixture::new()?;
    let restored = Fixture::in_network(f.network)?;
    let grant = grant("arena", ConsumerKind::Server);
    let path = Path::new("server");
    f.publish(1, 1, true)?;
    f.publish(2, 1, true)?;
    let mut client = f.client(&grant, path, 1).await?;
    let mut sub = f.hub.subscribe(grant.clone(), client.hello()).await?;
    let latest = sub.next().await?;
    feed(&mut client, &mut sub, latest).await?;
    drop(client);

    let mut client = f.client(&grant, path, 1).await?;
    assert_eq!(client.view().unwrap().cursor().generation, 2);
    let hello = client.hello();
    let mut sub = restored.hub.subscribe(grant.clone(), hello).await?;
    let reset = sub.next().await?;
    assert_eq!(reset, ServerMessage::Reset(ResetReason::Gap));
    let empty = sub.next().await?;
    // A delayed frame by itself takes nothing back.
    assert!(client.receive(empty.clone()).await?.is_empty());
    assert!(client.view().is_some());
    assert!(client.receive(reset).await?.is_empty());
    assert!(client.receive(empty).await?.is_empty());
    assert!(client.view().is_none() && client.snapshot().is_none());
    assert!(client.hello().cursor.is_none());
    drop(client);

    let restarted = f.client(&grant, path, 1).await?;
    assert!(restarted.view().is_none());
    Ok(())
}

#[tokio::test]
async fn offline_proxy_requires_verified_compatible_and_fresh_policy() -> TestResult {
    let mut f = Fixture::new()?;
    let grant = grant("edge", ConsumerKind::Proxy);
    let path = Path::new("proxy");
    let mut client = f.client(&grant, path, 2).await?;
    let cold = client.readiness(Timestamp::now(), None);
    assert!(!cold.ready && cold.degraded && cold.active.is_none());
    f.publish(1, 1, true)?;
    let mut sub = f.hub.subscribe(grant.clone(), client.hello()).await?;
    let first = sub.next().await?;
    let phases = feed(&mut client, &mut sub, first).await?;
    assert_eq!(phases, [Phase::Downloaded, Phase::Staged]);
    assert!(!client.readiness(Timestamp::now(), None).ready);
    activate(&mut client, &mut sub, 1).await?;
    let pinned = client.view().unwrap();
    assert_eq!(
        pinned.artifact("bundle"),
        Some(1_u64.to_le_bytes().as_slice())
    );
    drop(client);

    let mut client = f.client(&grant, path, 2).await?;
    let warm = client.readiness(Timestamp::now(), None);
    assert!(warm.ready && warm.degraded);
    assert_eq!(warm.active, Some(pinned.cursor()));
    let future = Timestamp::now()
        .checked_add(Duration::from_secs(90))
        .unwrap();
    let stale = client.readiness(future, Some(Duration::from_secs(60)));
    assert!(stale.degraded && !stale.ready && stale.age.unwrap() >= Duration::from_secs(90));
    let mut sub = f.hub.subscribe(grant.clone(), client.hello()).await?;
    let current = sub.next().await?;
    assert_eq!(current, ServerMessage::Current(pinned.cursor()));
    feed(&mut client, &mut sub, current).await?;
    assert!(!client.readiness(Timestamp::now(), None).degraded);
    f.publish(2, 2, true)?;
    let second = sub.next().await?;
    feed(&mut client, &mut sub, second).await?;
    activate(&mut client, &mut sub, 2).await?;
    assert_eq!(client.view().unwrap().get::<u64>(f.row.id), Some(&2));
    assert_eq!(pinned.get::<u64>(f.row.id), Some(&1));
    drop(client);
    let old_binary = f.client(&grant, path, 1).await?;
    assert_eq!(old_binary.view().unwrap().cursor(), pinned.cursor());
    drop(old_binary);
    let other = f
        .client(&grant.clone().capability("different"), path, 2)
        .await?;
    assert!(!other.readiness(Timestamp::now(), None).ready);
    Ok(())
}

#[tokio::test]
async fn one_rejection_keeps_the_old_view_while_peers_activate() -> TestResult {
    let mut f = Fixture::new()?;
    f.publish(1, 1, false)?;
    let mut peers = Vec::new();
    for (id, kind, versions) in [
        ("legacy", ConsumerKind::Server, 1),
        ("healthy", ConsumerKind::Server, 2),
        ("edge", ConsumerKind::Proxy, 2),
    ] {
        let grant = grant(id, kind);
        let mut client = f.client(&grant, Path::new(id), versions).await?;
        let mut sub = f.hub.subscribe(grant, client.hello()).await?;
        let snapshot = sub.next().await?;
        feed(&mut client, &mut sub, snapshot).await?;
        activate(&mut client, &mut sub, 1).await?;
        peers.push((id, client, sub));
    }
    f.publish(2, 2, false)?;
    for (id, client, sub) in &mut peers {
        let change = sub.next().await?;
        let response = feed(client, sub, change).await?;
        assert_eq!(response[0], Phase::Downloaded);
        let status = f.hub.status(id)?.unwrap();
        assert_eq!(status.desired, 2);
        assert_eq!(status.downloaded.unwrap().generation, 2);
        assert_eq!(status.active.unwrap().generation, 1);
        if *id == "legacy" {
            let Phase::Rejected(error) = &response[1] else {
                panic!("expected rejection")
            };
            assert_eq!(error.details["version"], 2);
            assert_eq!(error.details["schema"], "route");
            assert_eq!(status.rejected.unwrap().phase, response[1]);
            assert_eq!(status.staged.unwrap().generation, 1);
            assert_eq!(client.view().unwrap().get::<u64>(f.row.id), Some(&1));
            assert_eq!(client.hello().cursor.unwrap().generation, 1);
        } else {
            assert_eq!(response[1], Phase::Staged);
            assert_eq!(status.staged.unwrap().generation, 2);
            activate(client, sub, 2).await?;
            assert_eq!(client.view().unwrap().get::<u64>(f.row.id), Some(&2));
            assert_eq!(f.hub.status(id)?.unwrap().active.unwrap().generation, 2);
        }
    }
    Ok(())
}

#[tokio::test]
async fn late_or_corrupt_downloads_never_replace_a_working_compiled_policy() -> TestResult {
    let mut f = Fixture::new()?;
    f.publish(1, 1, true)?;
    let policy = f.row.id;
    let grant = grant("edge", ConsumerKind::Proxy);
    let projection = grant.projection(f.network, &grant.hello())?;
    let tick = std::thread::current().id();
    let mut compiler = Compiler::default();
    compiler.register_with::<u64, String>("route", 1, Boundary::Live, move |n| {
        assert_ne!(std::thread::current().id(), tick);
        Ok(format!("priority-{n}"))
    })?;
    compiler.require_entry(policy, "route")?;
    compiler.require_artifact("route", 1, "bundle")?;
    let mut client = Client::open(
        Cache::open(f.dir.path().join("proxy"))?,
        grant.hello(),
        projection,
        Arc::new(compiler),
    )
    .await?;
    let mut sub = f.hub.subscribe(grant, client.hello()).await?;
    let snapshot = sub.next().await?;
    feed(&mut client, &mut sub, snapshot).await?;
    activate(&mut client, &mut sub, 1).await?;
    let first = client.view().unwrap();

    f.publish(2, 1, true)?;
    let fetch = client.receive(sub.next().await?).await?.pop().unwrap();
    let late = sub.receive(fetch).await?.unwrap();
    f.publish(3, 1, true)?;
    let fetch = client.receive(sub.next().await?).await?.pop().unwrap();
    assert!(client.receive(late).await?.is_empty());
    let mut corrupt = sub.receive(fetch).await?.unwrap();
    if let ServerMessage::Artifact { bytes, .. } = &mut corrupt {
        bytes.clear();
    }
    let responses = client.receive(corrupt).await?;
    assert!(
        matches!(&responses[..], [ClientMessage::Ack(ack)] if matches!(&ack.phase, Phase::Rejected(_)))
    );
    assert_eq!(client.view().unwrap().cursor(), first.cursor());
    assert_eq!(client.hello().cursor, Some(first.cursor()));

    let retry = sub.receive(ClientMessage::Resync).await?.unwrap();
    feed(&mut client, &mut sub, retry).await?;
    activate(&mut client, &mut sub, 3).await?;
    let current = client.view().unwrap();
    // Destroy the actual stores and workers before exercising gameplay reads.
    drop((sub, client, f));
    for (view, n) in [(first, 1_u64), (current, 3)] {
        assert_eq!(view.get::<String>(policy), Some(&format!("priority-{n}")));
        assert_eq!(
            view.artifact_for(policy, "bundle"),
            Some(n.to_le_bytes().as_slice())
        );
    }
    Ok(())
}

#[tokio::test]
async fn changed_grant_replaces_the_view_even_without_a_new_publication() -> TestResult {
    let mut f = Fixture::new()?;
    f.publish(1, 1, true)?;
    let original = grant("edge", ConsumerKind::Proxy);
    let restricted = Grant::new("edge", ConsumerKind::Proxy, "dev");
    for interrupt in [false, true] {
        let path = Path::new(if interrupt {
            "interrupted"
        } else {
            "continuous"
        });
        let mut client = f.client(&original, path, 1).await?;
        let mut sub = f.hub.subscribe(original.clone(), client.hello()).await?;
        let initial = sub.next().await?;
        feed(&mut client, &mut sub, initial).await?;
        activate(&mut client, &mut sub, 1).await?;
        assert!(client.view().unwrap().artifact("bundle").is_some());
        client.disconnect();
        let mut sub = f.hub.subscribe(restricted.clone(), client.hello()).await?;
        let reset = sub.next().await?;
        assert_eq!(reset, ServerMessage::Reset(ResetReason::ProjectionChanged));
        assert!(client.receive(reset).await?.is_empty());
        assert!(client.view().is_none());
        if interrupt {
            drop(client);
            let offline = f.client(&original, path, 1).await?;
            assert!(!offline.readiness(Timestamp::now(), None).ready);
        } else {
            let replacement = sub.next().await?;
            feed(&mut client, &mut sub, replacement).await?;
            activate(&mut client, &mut sub, 1).await?;
            let active = client.view().unwrap();
            assert!(active.get::<u64>(f.row.id).is_none());
            assert!(active.artifact("bundle").is_none());
            assert_eq!(
                active.cursor().projection,
                restricted.projection(f.network, &restricted.hello())?
            );
            drop(client);
            assert!(f.client(&original, path, 1).await?.view().is_none());
        }
    }
    Ok(())
}
