//! A writable test runtime and the operator's recovery drill for it.

use std::{env, fs, io, path::Path, time::Duration};

use atoll_control::{Phase, RuntimeOutcome};
use atoll_node::Agent;
use atoll_store::{
    Storage, Store,
    backup::{checkpoint_digest, live_world_digest},
};
use atoll_types::{ErrorCode, NetworkId, Timestamp};
use serde_json::{Value, json};

use crate::{Host, Result, change};

const WORLD: &str = "../data/world";
const ROLLBACK: &str = "group.rollout.rollback";

fn read_v1(root: &Path) -> io::Result<Vec<u8>> {
    if fs::read(root.join("schema"))? != b"1" {
        return Err(io::Error::other("incompatible world version"));
    }
    fs::read(root.join("inventory"))
}

fn generation(root: &Path) -> io::Result<u64> {
    fs::read_to_string(root.join(".atoll/generation"))?
        .parse()
        .map_err(io::Error::other)
}

// Only the first assignment may create a world. A recovery that starts
// with an empty directory must fail instead of silently regenerating it.
pub(super) fn open(schema: Option<i64>, assignment: u64) -> io::Result<fs::File> {
    let root = Path::new(WORLD);
    fs::create_dir_all(root.join(".atoll"))?;
    let lease = fs::File::open(root)?;
    lease.try_lock().map_err(io::Error::other)?;
    if assignment == 1 {
        fs::write(root.join("schema"), "1")?;
        fs::write(root.join("inventory"), "13 emeralds")?;
        // The writer's generation is independent of the assignment.
        fs::write(root.join(".atoll/generation"), "40")?;
    }
    let inventory = read_v1(root)?;
    let writer = generation(root)? + 1;
    fs::write(root.join(".atoll/generation"), writer.to_string())?;
    match schema {
        Some(1) => Ok(lease),
        Some(2) => {
            fs::write(root.join("schema"), "2")?;
            fs::rename(root.join("inventory"), root.join("items-v2"))?;
            fs::write(root.join("items-v2"), inventory.repeat(2))?;
            // Simulate ordinary checkpoint rotation on the new revision. A
            // rollback must survive losing the old copy under .atoll.
            fs::remove_dir_all(root.join(".atoll/checkpoints"))?;
            save()?;
            Err(io::Error::other("new runtime failed after migration"))
        }
        _ => Err(io::Error::other("missing fixture version")),
    }
}

/// Save from inside the world folder. The safe checkpoint reader refuses `..`
/// and opens every folder of an absolute path from `/` on, which a confined
/// development server may not. The fixture runs on one thread, so nothing else
/// sees the other working directory.
pub(super) fn save() -> io::Result<RuntimeOutcome> {
    let generation_folder = env::current_dir()?;
    env::set_current_dir(WORLD)?;
    let saved = save_here();
    env::set_current_dir(generation_folder)?;
    saved
}

fn save_here() -> io::Result<RuntimeOutcome> {
    let root = Path::new(".");
    let generation = generation(root)?;
    let digest = live_world_digest(root).map_err(io::Error::other)?;
    let snapshot = root.join(".atoll/checkpoints").join(&digest);
    if !snapshot.try_exists()? {
        fs::create_dir_all(&snapshot)?;
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if entry.file_name() != ".atoll" {
                fs::copy(entry.path(), snapshot.join(entry.file_name()))?;
            }
        }
    }
    if checkpoint_digest(&snapshot).map_err(io::Error::other)? != digest {
        return Err(io::Error::other("checkpoint changed"));
    }
    fs::write(
        root.join(".atoll/CURRENT"),
        format!("generation = {generation}\ndigest = \"{digest}\"\n"),
    )?;
    Ok(RuntimeOutcome::Saved { generation, digest })
}

async fn provision(
    previous: &Host,
    store: &Store,
    network: NetworkId,
    local: bool,
) -> Result<Host> {
    let name = if local { "bundled-world" } else { "persistent" };
    let owner = &previous.owner;
    let template = change(
        owner,
        "template.create",
        json!({
            "network_id":network, "name":name
        }),
    )
    .await?;
    let runtime = if local {
        store.blobs().put(atoll_node::LOCAL_RUNTIME)?
    } else {
        store
            .blobs()
            .put_reader(fs::File::open(env::current_exe()?)?)?
    };
    let budget = json!({"cpu_millis":500,"memory_mib":512});
    let template_id = serde_json::from_value(template["id"].clone())?;
    for version in [1, 2] {
        let secret = format!("database_v{version}");
        change(
            owner,
            "secret.set",
            json!({
                "network_id":network, "environment":"dev", "service":name,
                "name":secret, "value":super::synthetic(template_id, version)
            }),
        )
        .await?;
        let configuration = store
            .blobs()
            .put(format!("[server]\nfixture_schema = {version}\n[server.forwarding]\ntrusted_proxies = ['localhost']\n").as_bytes())?;
        change(
            owner,
            "template.publish",
            json!({
                "network_id":network, "template_id":template["id"],
                "manifest":{"runtime_digest":runtime,"configuration":configuration,
                    "protocol":atoll_control::JAVA_PROTOCOL, "distro":"survival","world":"writable","secrets":[secret],
                    "capacity":{"players":10},"resources":{"steady":budget,"startup":budget}}
            }),
        )
        .await?;
    }
    let group = change(
        owner,
        "group.create",
        json!({
            "network_id":network,"name":name,"environment":"dev","kind":"survival",
            "template_id":template["id"],"revision":1,"policy":{"fixed":{"replicas":1}}
        }),
    )
    .await?;
    let host = Host {
        owner: owner.clone(),
        owner_origin: previous.owner_origin.clone(),
        group: json!({"network_id":network,"group_id":group["id"]}),
        root: previous.root.clone(),
    };
    host.expect_secrets().await?;
    Ok(host)
}

async fn halted(host: &Host) -> Result {
    let state = host
        .owner
        .read::<Value>("group.get", &host.group)
        .await?
        .output;
    assert_eq!(state["rollout"]["status"], "halted");
    assert!(
        state["rollout"]["recovery"]
            .as_str()
            .is_some_and(|s| s.contains(ROLLBACK))
    );
    assert!(
        matches!(host.owner.plan("group.reconcile", &host.group).await,
        Err(e) if e.code == ErrorCode::Conflict)
    );
    Ok(())
}

fn upgrade(host: &Host) -> Value {
    let mut begin = host.group.clone();
    begin["expected_revision"] = json!(1);
    begin["revision"] = json!(2);
    begin["settings"] = json!({
        "canary":1, "batch":1, "migration":"restore_required",
        "limits":{"max_startup_seconds":120, "max_tick_ns":50_000_000,
                  "max_rss_bytes":536_870_912, "min_tps_milli":18_000}
    });
    begin
}

pub(crate) async fn local_restore(
    previous: &Host,
    store: &Store,
    agent: &mut Agent,
    network: NetworkId,
) -> Result {
    let host = provision(previous, store, network, true).await?;
    let owner = &host.owner;
    let ready =
        |items: &[atoll_control::Instance]| items[0].routing_replica(Timestamp::now()).ready;
    host.until(agent, ready).await?;
    change(owner, "group.rollout.begin", upgrade(&host)).await?;
    host.until(agent, |items| items[0].phase == Phase::Stopped)
        .await?;
    change(owner, ROLLBACK, host.group.clone()).await?;
    change(owner, ROLLBACK, host.group.clone()).await?;
    host.until(agent, |items| items[0].phase == Phase::Starting)
        .await?;
    // The copy has been installed and a monitor started, but control has
    // not yet accepted Ready. A backup must still wait for that receipt.
    let backup = fs::File::open(&host.root)?;
    assert!(matches!(
        backup.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
    host.until(agent, ready).await?;
    agent.tick().await?;
    backup.try_lock()?;
    let state = owner.read::<Value>("group.get", &host.group).await?.output;
    assert_eq!(state["rollout"]["status"], "rolled_back");
    drop(backup);
    host.scale(0).await?;
    host.until(agent, |items| items[0].phase == Phase::Stopped)
        .await?;
    Ok(())
}

async fn rollback_waits_for_the_previous_revisions_secret(
    host: &Host,
    initial: &atoll_control::Assignment,
    saved: &Path,
    digest: &str,
) -> Result {
    let owner = &host.owner;
    let mut credential = json!({
        "network_id":host.group["network_id"], "environment":"dev",
        "service":"persistent", "name":"database_v1"
    });
    let plan = owner.plan(ROLLBACK, &host.group).await?;
    change(owner, "secret.delete", credential.clone()).await?;
    let Err(error) = owner
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(ROLLBACK, &host.group, plan.plan_id, None)
        .await
    else {
        return Err("restore accepted a deleted service secret".into());
    };
    assert_eq!(error.code, ErrorCode::NotFound);
    let Err(error) = owner.plan(ROLLBACK, &host.group).await else {
        return Err("restore planned with a missing service secret".into());
    };
    assert!(error.message.contains("database_v1") && error.message.contains("persistent"));
    halted(host).await?;
    assert_eq!(checkpoint_digest(saved)?, digest);
    credential["value"] = json!(super::synthetic(initial.template_id, 1));
    change(owner, "secret.set", credential).await?;
    Ok(())
}

pub(crate) async fn irreversible(
    previous: &Host,
    store: &Store,
    agent: &mut Agent,
    network: NetworkId,
) -> Result {
    let host = provision(previous, store, network, false).await?;
    let owner = &host.owner;
    let ready =
        |items: &[atoll_control::Instance]| items[0].routing_replica(Timestamp::now()).ready;
    let first = host.until(agent, ready).await?;
    let initial = &first[0].assignment;
    let data = host
        .dir(&first[0])
        .parent()
        .ok_or("instance root missing")?
        .join("data");
    let world = data.join("world");
    let before = read_v1(&world)?;
    let old_writer = generation(&world)?;
    let begin = upgrade(&host);
    change(owner, "group.rollout.begin", begin.clone()).await?;
    host.until(agent, |items| items[0].phase == Phase::Stopped)
        .await?;
    let step = change(owner, "group.rollout.advance", host.group.clone()).await?;
    let checkpoint = &step["rollout"]["slots"][0]["checkpoint"];
    assert_eq!(checkpoint["generation"], old_writer);
    let digest = checkpoint["digest"]
        .as_str()
        .ok_or("missing checkpoint digest")?;
    let failed = host
        .until(agent, |items| items[0].phase == Phase::Failed)
        .await?;
    assert_eq!(failed[0].assignment.revision, 2);
    assert_eq!(fs::read(world.join("schema"))?, b"2");
    assert!(read_v1(&world).is_err());
    let new_writer = generation(&world)?;
    assert!(new_writer > old_writer);
    assert!(!world.join(".atoll/checkpoints").join(digest).exists());
    halted(&host).await?;

    // Break the independent copy. Neither the old binary nor a partial
    // overlay may touch the upgraded world when verification fails.
    let saved = data
        .join("rollout-checkpoint")
        .join(format!("{old_writer}-{digest}"));
    assert_eq!(checkpoint_digest(&saved)?, digest);
    let migrated = live_world_digest(&world)?;
    rollback_waits_for_the_previous_revisions_secret(&host, initial, &saved, digest).await?;
    assert_eq!(live_world_digest(&world)?, migrated);
    fs::write(saved.join("inventory"), "damaged")?;
    let plan = owner.plan(ROLLBACK, &host.group).await?;
    assert!(plan.impact.approvals.iter().any(|a| a == "ops.production"));
    let restoring = owner
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(ROLLBACK, &host.group, plan.plan_id, None)
        .await?
        .output;
    assert_eq!(restoring["rollout"]["status"], "restoring");
    let blocked = host
        .until(agent, |items| items[0].phase == Phase::Failed)
        .await?;
    assert_eq!(
        blocked[0].transitions.last().map(|t| t.reason.as_str()),
        Some("world_checkpoint_invalid")
    );
    assert!(!host.dir(&blocked[0]).join("launch.json").exists());
    assert_eq!(live_world_digest(&world)?, migrated);
    assert_eq!(generation(&world)?, new_writer);
    halted(&host).await?;

    fs::write(saved.join("inventory"), &before)?;
    change(owner, ROLLBACK, host.group.clone()).await?;
    let recovered = host.until(agent, ready).await?;
    let replacement = &recovered[0].assignment;
    assert_eq!(replacement.id, initial.id);
    assert_eq!(replacement.node_id, initial.node_id);
    assert_eq!(replacement.revision, 1);
    assert!(replacement.generation > blocked[0].assignment.generation);
    assert!(generation(&world)? > new_writer);
    assert_eq!(read_v1(&world)?, before);
    assert!(!world.join("items-v2").exists());
    assert_eq!(live_world_digest(&world)?, digest);
    let state = owner.read::<Value>("group.get", &host.group).await?.output;
    assert_eq!(state["rollout"]["status"], "rolled_back");
    assert_eq!(state["revision"], 1);
    withdrawn_copy(&host, previous, agent, &data, begin.clone()).await?;

    // Crash the original runtime after announcing Saving. It never gives
    // the controller a final digest, and its live files are inconsistent.
    let old = &host.instances().await?[0];
    fs::write(host.dir(old).join("fail-save"), [])?;
    change(owner, "group.rollout.begin", begin).await?;
    host.until(agent, |items| {
        matches!(items[0].phase, Phase::Failed | Phase::Stopped)
    })
    .await?;
    assert_eq!(read_v1(&world)?, b"incomplete");
    change(owner, "group.rollout.advance", host.group.clone()).await?;
    halted(&host).await?;
    let plan = owner.plan(ROLLBACK, &host.group).await?;
    assert_eq!(plan.impact.approvals, ["ops.production"]);
    assert!(
        plan.impact
            .warnings
            .iter()
            .any(|w| w.contains("last verified"))
    );
    change(owner, ROLLBACK, host.group.clone()).await?;
    let recovered = host.until(agent, ready).await?;
    assert_eq!(recovered[0].assignment.revision, 1);
    assert_eq!(
        recovered[0].assignment.generation,
        old.assignment.generation + 1
    );
    assert_eq!(read_v1(&world)?, before);
    let state = owner.read::<Value>("group.get", &host.group).await?.output;
    assert_eq!(state["rollout"]["status"], "rolled_back");
    host.scale(0).await?;
    host.until(agent, |items| items[0].phase == Phase::Stopped)
        .await?;
    Ok(())
}

/// Hold an actual checkpoint read past withdrawal. A second writer must
/// wait, but the lobby must get a fresh routing heartbeat in the meantime.
async fn withdrawn_copy(
    host: &Host,
    lobby: &Host,
    agent: &mut Agent,
    data: &Path,
    begin: Value,
) -> Result {
    lobby.scale(1).await?;
    let serving = |i: &atoll_control::Instance| i.serving_runtime(Timestamp::now()).is_some();
    lobby
        .until(agent, |items| items.iter().any(serving))
        .await?;
    change(&host.owner, "group.rollout.begin", begin).await?;
    host.until(agent, |items| items[0].phase == Phase::Stopped)
        .await?;
    let next = change(&host.owner, "group.rollout.advance", host.group.clone()).await?;
    let checkpoint = &next["rollout"]["slots"][0]["checkpoint"];
    let digest = checkpoint["digest"].as_str().ok_or("checkpoint digest")?;
    let source = fs::File::open(data.join("world/.atoll/checkpoints").join(digest))?;
    source.try_lock()?;
    let staging = || {
        fs::read_dir(data).is_ok_and(|mut entries| {
            entries.any(|e| {
                e.is_ok_and(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(".tmp-rollout-v1-")
                })
            })
        })
    };
    host.until(agent, |items| {
        items[0].phase == Phase::Preparing && staging()
    })
    .await?;
    change(&host.owner, ROLLBACK, host.group.clone()).await?;
    let withdrawn = Timestamp::now();
    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            agent.tick().await?;
            assert!(staging());
            assert_eq!(host.instances().await?[0].phase, Phase::Preparing);
            let neighbours = lobby.instances().await?;
            let live = neighbours
                .iter()
                .find(|i| serving(i))
                .ok_or("lobby lost its route")?;
            if live.runtime_at.is_some_and(|at| at > withdrawn) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Result::Ok(())
    })
    .await??;
    assert!(
        matches!(host.owner.plan(ROLLBACK, &host.group).await, Err(e) if e.code == ErrorCode::Conflict)
    );
    drop(source);
    host.until(agent, |items| items[0].phase == Phase::Stopped)
        .await?;
    assert!(!staging());
    assert!(
        !data
            .join("rollout-checkpoint")
            .join(format!("{}-{digest}", checkpoint["generation"]))
            .exists()
    );
    change(&host.owner, ROLLBACK, host.group.clone()).await?;
    host.until(agent, |items| serving(&items[0])).await?;
    lobby.scale(0).await?;
    lobby
        .until(agent, |items| {
            items.iter().all(|i| i.phase == Phase::Stopped)
        })
        .await?;
    Ok(())
}
