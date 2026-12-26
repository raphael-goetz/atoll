//! Saved game state, private sidecars and node queues. Only the commit that
//! revokes the subject may create a pending erasure. Delivery and the world
//! writer fence run outside the store writer.

use atoll_control::server_privacy::{self as files, Erasure, Limits, Mounts};
use atoll_ops::privacy::{WORLD_ERASURES as PENDING, world_erased};
use atoll_store::{BlobId, ReadTransaction, Snapshot, Storage, Store, WriteTransaction};
use atoll_types::{ApiError, ErrorCode, Timestamp};
use serde_json::Value;
use std::sync::Arc;

use super::{Retention, Source, Target, console::subject, handlers::project_rows, unavailable};
use crate::players;

pub(super) const TABLES: &[&str] = &[PENDING.name];
pub(super) const NAME: &str = "world";

pub(super) fn limits(policy: &Retention) -> Result<Limits, ApiError> {
    Ok(Limits {
        now: policy.now,
        results_after: policy.cutoff(policy.policy.game_results)?,
    })
}

pub(super) fn prepare(
    store: &Store,
    network: atoll_types::NetworkId,
) -> Result<Arc<Mounts>, ApiError> {
    store
        .read(|tx| Ok(Arc::new(Mounts::open(tx, network)?)))
        .map_err(|_| {
            ApiError::new(
                ErrorCode::Unavailable,
                "Check local node storage and mount every stopped remote node before this request.",
            )
        })
}

fn inspect(
    tx: &Snapshot,
    target: Target,
    policy: &Retention,
    export: bool,
) -> Result<(bool, Vec<Value>), ApiError> {
    let names = players::known_names(tx, target.subject)?;
    let who = subject(target, &names);
    files::inspect(tx, &who, limits(policy)?, export).map_err(|_| unavailable())
}

pub(super) fn queue(
    tx: &mut atoll_store::WriteTx,
    job: atoll_ops::jobs::JobId,
    mut request: Erasure,
    mounts: &Mounts,
) -> Result<(), ApiError> {
    if request.bind(tx, mounts).map_err(|_| unavailable())? {
        tx.put(PENDING, &job, &request, Some(0))?;
    }
    Ok(())
}

pub(super) fn source() -> Source {
    Source {
        name: NAME,
        tables: TABLES,
        discover: |tx, who| Ok(inspect(tx, who, &Retention::current(tx)?, false)?.0),
        export: |tx, who, policy| {
            let (_, rows) = inspect(tx, who, policy, true)?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| {
            project_rows(
                rows,
                &[
                    "save",
                    "statistics",
                    "advancements",
                    "entity_links",
                    "furniture",
                    "owned",
                    "pending",
                    "membership",
                    "console_pending",
                    "click_at",
                    "slot",
                    "queue_position",
                    "round",
                ],
            )
        },
        erase: |tx, who, limits, job| {
            if limits.account_only() {
                return Ok(());
            }
            let names = players::known_names(tx, who.subject)?;
            let mounts = limits.mounts.as_deref().ok_or_else(unavailable)?;
            queue(tx, job, Erasure::for_profile(&subject(who, &names)), mounts)
        },
        preview: |tx, policy| {
            let expired = files::preview(tx, limits(policy)?).map_err(|_| unavailable())?;
            Ok(tx.scan(PENDING)?.len() + expired)
        },
        // Collect the committed rows only after the retention transaction.
        retain: |tx, _| Ok(tx.scan(PENDING)?.len()),
    }
}

pub(super) fn collect(store: &Store, now: Timestamp) -> Result<(), ApiError> {
    deliver(store, now, true)
}

pub(super) fn finish_erasures(store: &Store, now: Timestamp) -> Result<(), ApiError> {
    deliver(store, now, false)
}

fn deliver(store: &Store, now: Timestamp, sweep: bool) -> Result<(), ApiError> {
    // The store has one process owner. Serialize manual and scheduled sweeps
    // so an old snapshot can never re-deliver an acknowledged job.
    static SWEEP: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = SWEEP.lock().map_err(|_| unavailable())?;
    let (requests, policy) =
        store.read(|tx| Ok((tx.scan(PENDING)?, limits(&Retention::load(tx, now)?)?)))?;
    if !sweep && requests.is_empty() {
        return Ok(());
    }
    let mut keys = Vec::new();
    let mut jobs = Vec::new();
    for (job, row) in requests {
        keys.push((job, row.version));
        jobs.push((BlobId::digest(job.to_string().as_bytes()), row.value));
    }
    let inaccessible = |_| ApiError::new(ErrorCode::Unavailable, "Saved player data needs review");
    let mut delivery = if sweep {
        files::deliver(store, policy, &jobs)
    } else {
        files::deliver_erasures(store, policy, &jobs)
    }
    .map_err(inaccessible)?;
    store.read(|tx| Ok(delivery.refresh(tx, &jobs).map_err(inaccessible)?))?;
    store.write(|tx| {
        let complete = delivery.verify(tx, &jobs).map_err(inaccessible)?;
        // Only a full sweep surveys native bans. The delivery of erasures
        // alone must not end a hold it did not look for.
        let surveyed = if sweep {
            std::mem::take(&mut delivery.surveyed)
        } else {
            Default::default()
        };
        Retention::load(tx, now)?.reconcile_world_holds(
            tx,
            &delivery.active,
            &surveyed,
            sweep && complete,
        )?;
        for ((key, version), (id, mut request)) in keys.into_iter().zip(jobs) {
            if delivery.deferred.contains(&id) {
                continue;
            }
            if !delivery.pending.contains(&id) {
                world_erased(tx, key, version)?;
                super::retention::acknowledge(tx, key, format!("network:{}", request.network()))?;
            } else if request.mark_staged() {
                tx.put(PENDING, &key, &request, Some(version))?;
            }
        }
        Ok(())
    })?;
    if delivery.interrupted() {
        return Err(ApiError::new(
            ErrorCode::Unavailable,
            "Check the affected node storage and saved game reports.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_control::privacy::Subject;
    use atoll_ops::jobs::JobId;
    use atoll_types::{InstanceId, NetworkId, NodeId, players::PlayerRef};
    use serde_json::json;
    use std::{fs, time::Duration};

    const PLAYER: &str = "00000000-0000-0000-0000-000000000001";
    const PEER: &str = "00000000-0000-0000-0000-000000000002";

    fn target(network: NetworkId) -> Target {
        Target {
            reference: PlayerRef::generate(),
            account: None,
            subject: players::Subject {
                network,
                player: PLAYER.parse().unwrap(),
            },
        }
    }

    #[test]
    fn only_a_committed_erasure_reaches_the_final_save_of_this_network()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let data = temp.path();
        let store = Store::open(data)?;
        let network = NetworkId::generate();
        let who = target(network);
        let id = InstanceId::generate();
        let instance = data.join(format!("node/dev/instances/{id}/data"));
        let world = instance.join("world");
        fs::create_dir_all(&world)?;
        fs::write(
            data.join("node/identity.json"),
            serde_json::to_vec(&("local", network, NodeId::generate(), "dev"))?,
        )?;
        let save = world.join("atoll-furniture.json");
        let body = json!({"format":"atoll:furniture-world/v1", "pieces":[
            {"owner":PLAYER, "cell":[1,2,3], "stage":{"kind":"ready"}},
            {"owner":PEER, "cell":[4,5,6], "stage":{"kind":"ready"}}
        ]});
        fs::write(&save, serde_json::to_vec(&body)?)?;
        let source = source();
        let now = Timestamp::now();
        store.read(|tx| {
            assert!(!(source.discover)(tx, target(NetworkId::generate()))?);
            assert!((source.discover)(tx, who)?);
            let section = (source.export)(tx, who, &Retention::load(tx, now)?)?.unwrap();
            let rows = (source.redact)(who, section)?;
            assert_eq!(
                rows,
                json!([{"furniture":[1,2,3], "owned":true,"pending":false}])
            );
            Ok(())
        })?;
        let job = JobId::generate();
        let mounts = prepare(&store, network)?;
        let issue = |tx: &mut atoll_store::WriteTx| -> atoll_store::Result<()> {
            let mut limits = Retention::load(tx, now)?;
            limits.mounts = Some(mounts.clone());
            (source.erase)(tx, who, &limits, job)?;
            Ok(())
        };
        let rollback: atoll_store::Result<()> = store.write(|tx| {
            issue(tx)?;
            Err(atoll_store::Error::Exhausted)
        });
        assert!(rollback.is_err());
        collect(&store, now)?;
        assert!(fs::read_to_string(&save)?.contains(PLAYER));
        let writer = fs::File::create(instance.join(".atoll.lock"))?;
        writer.lock()?;
        store.write(issue)?;
        drop(store);
        let store = Store::open(data)?;
        collect(&store, now)?;
        assert_eq!(store.read(|tx| tx.scan(PENDING))?.len(), 1);
        assert!(!files::before_start(&instance, now)?);
        assert!(fs::read_to_string(&save)?.contains(PLAYER));
        // Last save by the engine before handing off to its replacement.
        fs::write(&save, serde_json::to_vec(&body)?)?;
        drop(writer);
        assert!(files::before_start(&instance, now)?);
        assert!(!fs::read_to_string(&save)?.contains(PLAYER));
        assert!(fs::read_to_string(&save)?.contains(PEER));
        // No stale task left to delete progress after the player rejoins.
        fs::write(&save, serde_json::to_vec(&body)?)?;
        collect(&store, now)?;
        assert!(store.read(|tx| tx.scan(PENDING))?.is_empty());
        assert!(fs::read_to_string(&save)?.contains(PLAYER));

        // A missing file is not a null receipt. Recover the committed work
        // when a journal entry is lost before the writer releases its lease.
        let writer = fs::File::open(instance.join(".atoll.lock"))?;
        writer.lock()?;
        let next = JobId::generate();
        let mounts = prepare(&store, network)?;
        store.write(|tx| {
            let mut limits = Retention::load(tx, now)?;
            limits.mounts = Some(mounts);
            (source.erase)(tx, who, &limits, next)?;
            Ok(())
        })?;
        collect(&store, now)?;
        let id = BlobId::digest(next.to_string().as_bytes());
        fs::remove_file(instance.join(format!(".atoll-privacy/{id}.json")))?;
        drop(writer);
        collect(&store, now)?;
        assert!(store.read(|tx| tx.scan(PENDING))?.is_empty());
        assert!(!fs::read_to_string(&save)?.contains(PLAYER));
        assert!(fs::read_to_string(&save)?.contains(PEER));
        Ok(())
    }

    #[test]
    fn native_enforcement_is_reviewed_until_the_server_removes_the_ban()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::privacy::{Registry, retention};
        use atoll_ops::privacy::{Change, Grounds};
        let temp = tempfile::tempdir()?;
        let data = temp.path();
        let store = Store::open(data)?;
        let network = NetworkId::generate();
        let who = target(network);
        let id = InstanceId::generate();
        let config = data.join(format!("node/dev/instances/{id}/data/data"));
        fs::create_dir_all(&config)?;
        fs::write(
            data.join("node/identity.json"),
            serde_json::to_vec(&("local", network, NodeId::generate(), "dev"))?,
        )?;
        let bans = config.join("banned-players.json");
        fs::write(
            &bans,
            serde_json::to_vec(&json!([
                {"uuid":PLAYER,"name":"private","reason":"private","source":PEER,"expires":"forever"}
            ]))?,
        )?;
        let now = Timestamp::now();
        let mounts = prepare(&store, network)?;
        store.write(|tx| {
            let mut limits = Retention::load(tx, now)?;
            limits.mounts = Some(mounts);
            (source().erase)(tx, who, &limits, JobId::generate())?;
            Ok(())
        })?;
        collect(&store, now)?;
        let registry = Registry::default();
        let hold = store.read(|tx| {
            let mut active = registry.report(tx, now)?.protected;
            assert_eq!(active.len(), 1);
            let hold = active.remove(0);
            assert_eq!(hold.source, NAME);
            assert!(hold.reason == Grounds::ActiveCase);
            assert_eq!(
                hold.review_at,
                now.checked_add(retention::days(30)).unwrap()
            );
            assert!(
                retention::review(
                    tx,
                    &Change::Release {
                        id: hold.id,
                        expected_revision: hold.revision
                    },
                    now
                )
                .is_err()
            );
            Ok(hold.id)
        })?;
        let next = now.checked_add(retention::days(1)).unwrap();
        collect(&store, next)?;
        assert!(store.read(|tx| Ok(registry.report(tx, next)?.protected[0].id == hold))?);
        assert!(fs::read_to_string(&bans)?.contains(PLAYER));
        fs::write(&bans, b"[]")?;
        collect(&store, next)?;
        assert!(store.read(|tx| Ok(registry.report(tx, next)?.protected.is_empty()))?);
        Ok(())
    }

    #[test]
    fn damaged_reports_block_privacy_only_until_their_expiry_and_partials_never_export()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let data = temp.path();
        let store = Store::open(data)?;
        let network = NetworkId::generate();
        let who = target(network);
        let id = InstanceId::generate();
        let root = data.join(format!("node/dev/instances/{id}/data"));
        let results = root.join("results");
        fs::create_dir_all(&results)?;
        fs::write(
            data.join("node/identity.json"),
            serde_json::to_vec(&("local", network, NodeId::generate(), "dev"))?,
        )?;
        let raw = results.join("round.json");
        let pending = results.join("round.partial");
        let temporary = results.join(".tmpAbc345");
        let now = Timestamp::now();
        for path in [&pending, &temporary] {
            fs::write(path, PLAYER)?;
        }
        store.read(|tx| {
            assert!((source().export)(tx, who, &Retention::load(tx, now)?)?.is_none());
            Ok(())
        })?;
        let job = JobId::generate();
        let mounts = prepare(&store, network)?;
        store.write(|tx| {
            let mut limits = Retention::load(tx, now)?;
            limits.mounts = Some(mounts);
            (source().erase)(tx, who, &limits, job)?;
            Ok(())
        })?;
        let refused = root.join("refused");
        fs::create_dir_all(&refused)?;
        fs::write(refused.join("bad.json"), b"{")?;
        fs::File::create(refused.join("huge.json"))?.set_len(1 << 32)?;
        // A corrupt report can arrive after discovery and publication.
        fs::write(&raw, b"{")?;
        let next = now.checked_add(Duration::from_secs(120)).unwrap();
        assert!(collect(&store, next).is_err());
        assert!(!pending.exists() && !temporary.exists());
        assert!(raw.exists());
        let quarantined = fs::read_dir(&refused)?.collect::<Result<Vec<_>, _>>()?;
        assert_eq!(quarantined.len(), 2);
        assert!(
            quarantined
                .iter()
                .all(|entry| entry.path().extension().unwrap() == "invalid")
        );
        store.read(|tx| {
            assert!(tx.get(PENDING, &job)?.is_some());
            assert!((source().discover)(tx, who).is_err());
            Ok(())
        })?;
        let expired = store.read(|tx| Ok(limits(&Retention::load(tx, next)?)?.results_after))?;
        fs::File::options()
            .write(true)
            .open(&raw)?
            .set_modified(std::time::SystemTime::try_from(expired.into_jiff())?)?;
        collect(&store, next)?;
        assert!(!raw.exists());
        assert!(store.read(|tx| tx.scan(PENDING))?.is_empty());
        Ok(())
    }

    #[test]
    fn queue_click_and_unsent_round_follow_their_own_cutoffs()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let data = temp.path();
        let store = Store::open(data)?;
        let network = NetworkId::generate();
        let who = target(network);
        let id = InstanceId::generate();
        let root = data.join(format!("node/dev/instances/{id}/data"));
        for dir in ["clicks", "results", "refused"] {
            fs::create_dir_all(root.join(dir))?;
        }
        fs::write(
            data.join("node/identity.json"),
            serde_json::to_vec(&("local", network, NodeId::generate(), "dev"))?,
        )?;
        let now = Timestamp::now();
        let old = store.read(|tx| Ok(limits(&Retention::load(tx, now)?)?.results_after))?;
        let click = root.join("clicks/1.json");
        fs::write(
            &click,
            serde_json::to_vec(&json!({
                "instance_id":id,"generation":1,"sequence":1,"player":PLAYER,
                "menu":atoll_types::ContentId::generate(),"page":2,"slot":4,"at":now
            }))?,
        )?;
        let live = root.join("live.json");
        fs::write(
            &live,
            serde_json::to_vec(&json!({"at":now,"values":{
                "instance_id":id,"generation":1,"server":"arena","group":"game",
                "online":2,"group_online":2,"queue":{(PLAYER):2,(PEER):1},"answers":[]
            }}))?,
        )?;
        let round = root.join("results/round.json");
        let refused = root.join("refused/round.json");
        let mut record = json!({
            "key":"round","match_id":1,"game":"game","version":"1",
            "digest":"a".repeat(64),"round":2,"outcome":"finished",
            "sealed_at":now,"winner_player":PLAYER,"winner":"winner",
            "summary":"private","placements":[
                {"player":PLAYER,"rank":1,"score":15},{"player":PEER,"rank":2,"score":3}
            ],"stats":[]
        });
        fs::write(&round, serde_json::to_vec(&record)?)?;
        record["sealed_at"] = json!(old);
        fs::write(&refused, serde_json::to_vec(&record)?)?;
        store.read(|tx| {
            let limits = Retention::load(tx, now)?;
            let (_, rows) = inspect(tx, who, &limits, true)?;
            assert_eq!(rows.len(), 3);
            assert!(rows.iter().any(|r| r["queue_position"] == 2));
            assert!(rows.iter().any(|r| r["round"]["score"] == 15));
            for marker in [PEER, "private"] {
                assert!(!json!(rows).to_string().contains(marker));
            }
            assert_eq!((source().preview)(tx, &limits)?, 1);
            Ok(())
        })?;
        let next = now.checked_add(Duration::from_secs(10)).unwrap();
        collect(&store, next)?;
        assert!(!click.exists() && !refused.exists());
        assert!(live.exists() && round.exists());
        let mounts = prepare(&store, network)?;
        store.write(|tx| {
            let mut limits = Retention::load(tx, next)?;
            limits.mounts = Some(mounts);
            atoll_control::privacy::erase(
                tx,
                &Subject {
                    network,
                    player: who.subject.player,
                    names: &[],
                },
                next,
            )?;
            (source().erase)(tx, who, &limits, JobId::generate())?;
            Ok(())
        })?;
        collect(&store, next)?;
        assert!(!live.exists());
        let text = fs::read_to_string(round)?;
        assert!(!text.contains(PLAYER) && !text.contains("private"));
        assert!(text.contains(PEER));
        Ok(())
    }
}
