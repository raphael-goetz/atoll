use std::os::unix::fs::symlink;

use atoll_store::{Storage, Store, WriteTransaction};
use atoll_types::{Timestamp, TokenId, players::PlayerRef};
use serde_json::json;

use super::*;
use crate::{
    Desired, Network, Node, Resources,
    console_privacy::Subject,
    server_privacy::{Limits, deliver, inspect},
};

type Test = Result<(), Box<dyn std::error::Error>>;

const PLAYER: &str = "00000000-0000-4000-8000-000000000001";
const PEER: &str = "00000000-0000-4000-8000-000000000002";

fn enroll(store: &Store, network: NetworkId, id: NodeId, pending: bool) -> atoll_store::Result<()> {
    let mut desired = Desired::new(Network {
        id: network,
        name: "fixture".into(),
        budget: Resources::default(),
        headroom: Resources::default(),
    });
    desired.nodes.insert(
        id,
        Node {
            id,
            name: "fixture".into(),
            credential_id: TokenId::generate(),
            enrollment_id: pending.then(TokenId::generate),
            environment: Some("dev".into()),
            capacity: Resources::default(),
            headroom: Resources::default(),
            ports: Vec::new(),
            monthly_cost_cents: None,
            cordoned: true,
        },
    );
    store.write(|tx| tx.put(DESIRED, &network, &desired, None).map(drop))
}

fn mount(path: &Path, network: NetworkId, node: NodeId) -> io::Result<()> {
    fs::create_dir_all(path.join("dev/instances"))?;
    fs::write(
        path.join("identity.json"),
        serde_json::to_vec(&("control", network, node, "dev"))?,
    )?;
    fs::write(path.join("agent.lock"), [])?;
    Ok(())
}

#[test]
fn all_enrolled_hosts_must_be_identified_and_stopped() -> Test {
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let network = NetworkId::generate();
    let node = NodeId::generate();
    let root = data.path().join(DETACHED).join(node.to_string());
    let bound = || store.read(|tx| Ok(binding(tx, data.path(), network)?));
    enroll(&store, network, node, true)?;
    assert_eq!(bound()?.detached, 0);
    enroll(&store, network, node, false)?;
    assert!(bound().is_err());
    fs::create_dir_all(&root)?;
    assert!(bound().is_err());
    mount(&root, network, NodeId::generate())?;
    assert!(bound().is_err());
    mount(&root, network, node)?;
    assert_eq!(bound()?.detached, 1);
    let agent = File::open(root.join("agent.lock"))?;
    agent.lock()?;
    assert!(bound().is_err());
    drop(agent);
    let generation = root
        .join("dev/instances")
        .join(InstanceId::generate().to_string())
        .join("1");
    fs::create_dir_all(&generation)?;
    fs::write(generation.join("launch.json"), b"{}")?;
    assert!(bound().is_err());
    fs::write(generation.join("status.json"), br#"{"exit":null}"#)?;
    assert!(bound().is_err());
    fs::write(generation.join("status.json"), br#"{"exit":"stopped"}"#)?;
    for file in ["monitor.lock", "server.lock"] {
        let guard = File::create_new(generation.join(file))?;
        guard.lock()?;
        assert!(bound().is_err());
    }
    assert_eq!(bound()?.detached, 1);
    let detached = data.path().join("detached");
    fs::rename(&root, &detached)?;
    symlink(&detached, &root)?;
    assert!(bound().is_err());
    Ok(())
}

#[test]
fn projection_and_delivery_are_bound_to_the_original_world_across_restart() -> Test {
    let data = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let node = NodeId::generate();
    let root = data.path().join(DETACHED).join(node.to_string());
    let original = data.path().join("original");
    mount(&root, network, node)?;
    let relative = format!("dev/instances/{}/data/world/stats", InstanceId::generate());
    let stats = root.join(&relative);
    fs::create_dir_all(&stats)?;
    let saved = json!({"stats":{"minecraft:custom":{"minecraft:jump":7}}});
    for id in [PLAYER, PEER] {
        fs::write(
            stats.join(format!("{id}.json")),
            serde_json::to_vec(&saved)?,
        )?;
    }
    let who = Subject {
        network,
        player: PLAYER.parse()?,
        reference: PlayerRef::generate(),
        account: None,
        names: &[],
    };
    let now = Timestamp::now();
    let limits = Limits {
        now,
        results_after: now,
    };
    let store = Store::open(data.path())?;
    enroll(&store, network, node, false)?;
    let (found, exported) = store.read(|tx| Ok(inspect(tx, &who, limits, true)?))?;
    assert!(found);
    assert_eq!(exported, [json!({"statistics":saved["stats"]})]);
    let mut request = Erasure::for_profile(&who);
    let mounts = store.read(|tx| Ok(Mounts::open(tx, network)?))?;
    assert!(store.write(|tx| Ok(request.bind(tx, &mounts)?))?);
    drop(mounts);
    let receipt = BlobId::digest(b"fixture");
    let bytes = serde_json::to_vec(&request)?;
    assert!(!String::from_utf8_lossy(&bytes).contains(PLAYER));
    drop(store);
    let store = Store::open(data.path())?;
    let jobs = [(receipt, serde_json::from_slice(&bytes)?)];
    fs::rename(&root, &original)?;
    assert!(deliver(&store, limits, &jobs)?.deferred.contains(&receipt));
    // A copy with identical metadata and directory names is not the reviewed volume.
    mount(&root, network, node)?;
    fs::create_dir_all(&stats)?;
    let copy = stats.join(format!("{PLAYER}.json"));
    fs::write(&copy, serde_json::to_vec(&saved)?)?;
    assert!(deliver(&store, limits, &jobs)?.deferred.contains(&receipt));
    assert!(copy.exists());
    fs::rename(&root, data.path().join("copy"))?;
    fs::rename(&original, &root)?;
    let mut delivery = deliver(&store, limits, &jobs)?;
    assert!(delivery.pending.is_empty() && delivery.deferred.is_empty());
    assert!(!stats.join(format!("{PLAYER}.json")).exists());
    assert!(stats.join(format!("{PEER}.json")).exists());
    assert!(File::open(root.join("agent.lock"))?.try_lock().is_err());
    fs::rename(&root, &original)?;
    store.read(|tx| Ok(delivery.refresh(tx, &jobs)?))?;
    assert!(!store.write(|tx| Ok(delivery.verify(tx, &jobs)?))?);
    assert!(delivery.deferred.contains(&receipt));
    drop(delivery);
    fs::rename(&original, &root)?;
    let mut delivery = deliver(&store, limits, &jobs)?;
    store.read(|tx| Ok(delivery.refresh(tx, &jobs)?))?;
    assert!(store.write(|tx| Ok(delivery.verify(tx, &jobs)?))?);
    drop(delivery);
    // A lost store acknowledgment is safe even if a player saves again.
    fs::write(&copy, serde_json::to_vec(&saved)?)?;
    assert!(deliver(&store, limits, &jobs)?.pending.is_empty());
    assert!(copy.exists());
    Ok(())
}

#[test]
fn writer_checks_the_enrollment_snapshot_without_reopening_a_mount() -> Test {
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let network = NetworkId::generate();
    let node = NodeId::generate();
    enroll(&store, network, node, false)?;
    let root = data.path().join(DETACHED).join(node.to_string());
    mount(&root, network, node)?;
    let mounts = store.read(|tx| Ok(Mounts::open(tx, network)?))?;
    fs::rename(&root, data.path().join("detached"))?;
    store.write(|tx| {
        assert!(mounts.checked(tx, network).is_ok());
        tx.delete(DESIRED, &network, None)?;
        assert!(mounts.checked(tx, network).is_err());
        Ok(())
    })?;
    Ok(())
}

#[test]
fn post_commit_enrollment_and_unrelated_missing_hosts_do_not_strand_erasures() -> Test {
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let mut jobs = Vec::new();
    let mut saves = Vec::new();
    let later_host = NodeId::generate();
    for index in 0..2 {
        let network = NetworkId::generate();
        let node = NodeId::generate();
        enroll(&store, network, node, false)?;
        let root = data.path().join(DETACHED).join(node.to_string());
        mount(&root, network, node)?;
        let stats = root.join(format!(
            "dev/instances/{}/data/world/stats",
            InstanceId::generate()
        ));
        fs::create_dir_all(&stats)?;
        let file = stats.join(format!("{PLAYER}.json"));
        fs::write(&file, br#"{"stats":{}}"#)?;
        saves.push((root, file));
        let mut job = Erasure::new(network, PLAYER.parse()?);
        let mounts = store.read(|tx| Ok(Mounts::open(tx, network)?))?;
        assert!(store.write(|tx| Ok(job.bind(tx, &mounts)?))?);
        jobs.push((BlobId::digest(&[index]), job));
        if index == 1 {
            store.write(|tx| {
                let mut row = tx.get(DESIRED, &network)?.unwrap();
                let mut later = row.value.nodes.get(&node).unwrap().clone();
                later.id = later_host;
                later.credential_id = TokenId::generate();
                row.value.nodes.insert(later.id, later);
                tx.put(DESIRED, &network, &row.value, Some(row.version))
                    .map(drop)
            })?;
        }
    }
    let missing = data.path().join("missing");
    fs::rename(&saves[0].0, &missing)?;
    let now = Timestamp::now();
    let limits = Limits {
        now,
        results_after: now,
    };
    let mut delivery = deliver(&store, limits, &jobs)?;
    assert!(delivery.deferred.contains(&jobs[0].0));
    assert!(!delivery.deferred.contains(&jobs[1].0));
    assert!(!saves[1].1.exists());
    store.read(|tx| Ok(delivery.refresh(tx, &jobs)?))?;
    assert!(!store.write(|tx| Ok(delivery.verify(tx, &jobs)?))?);
    fs::rename(&missing, &saves[0].0)?;
    assert!(saves[0].1.exists());
    let root = data.path().join(DETACHED).join(later_host.to_string());
    mount(&root, jobs[1].1.network, later_host)?;
    let dir = root.join(format!(
        "dev/instances/{}/data/world/stats",
        InstanceId::generate()
    ));
    fs::create_dir_all(&dir)?;
    let new_save = dir.join(format!("{PLAYER}.json"));
    fs::write(&new_save, br#"{"stats":{}}"#)?;
    let delivery = deliver(&store, limits, &jobs)?;
    assert!(delivery.deferred.is_empty() && delivery.pending.is_empty());
    assert!(new_save.exists());
    assert!(!saves[0].1.exists());
    Ok(())
}
