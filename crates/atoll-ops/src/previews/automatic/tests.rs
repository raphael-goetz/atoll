use std::fs;

use super::*;
use crate::{AuditEvent, AuditSink, jobs::State};

struct Audit;

impl AuditSink for Audit {
    fn record(&self, _: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        assert_eq!(event.kind, PrincipalKind::Local);
        assert!(matches!(event.actor, SYSTEM | "builder"));
        Ok(())
    }
}

fn host() -> Registry {
    let mut registry = Registry::standard().unwrap();
    registry.enable_webhook_worker(Audit);
    registry
}

// Each slot is a real uncompressed region record with a uniform Y=0 section.
fn world(store: &Store, scope: &str, chunks: usize) -> Target {
    let source = tempfile::tempdir().unwrap();
    fs::write(
        source.path().join("level.dat"),
        b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\0",
    )
    .unwrap();
    let chunk = b"\x0a\0\0\x09\0\x08sections\x0a\0\0\0\x01\x01\0\x01Y\0\
        \x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x01\
        \x08\0\x04Name\0\x0fminecraft:stone\0\0\0\0";
    fs::create_dir(source.path().join("region")).unwrap();
    for x in 0..chunks.div_ceil(1024) {
        let mut region = vec![0; 8192];
        for i in 0..(chunks - x * 1024).min(1024) {
            let location = (((i as u32 + 2) << 8) | 1).to_be_bytes();
            region[i * 4..][..4].copy_from_slice(&location);
            region.extend((chunk.len() as u32 + 1).to_be_bytes());
            region.push(3);
            region.extend(chunk);
            region.resize((i + 3) * 4096, 0);
        }
        fs::write(source.path().join(format!("region/r.{x}.0.mca")), region).unwrap();
    }
    let maps = MapStore::new(store.clone());
    let prepared = maps.stage_directory(source.path()).unwrap();
    let map = store
        .write(|tx| Ok(maps.create(tx, scope, "Preview", None, &prepared)?))
        .unwrap();
    (scope.to_owned(), map.id, prepared.id())
}

fn finish(registry: &Registry, store: &Store, job: JobRef) -> State {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let state = store
            .read(|tx| Ok(jobs::outcome(tx, job.job_id)?.unwrap().0))
            .unwrap();
        if !matches!(state, State::Queued | State::Running) {
            return state;
        }
        assert!(std::time::Instant::now() < deadline);
        if !registry
            .run_job_step(store, |_| panic!("unexpected staff job"))
            .unwrap()
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

async fn preview_error(registry: &Registry, store: &Store, key: &Target) -> ApiError {
    preview_as(
        registry,
        store,
        key,
        Principal::new("reader", ["maps.read"]),
    )
    .await
}

async fn preview_as(
    registry: &Registry,
    store: &Store,
    key: &Target,
    mut actor: Principal,
) -> ApiError {
    actor.scope.clone_from(&key.0);
    let ctx = Context::new(actor).with_service(WriteServices::new(store.clone(), Audit));
    registry
        .dispatch(
            &ctx,
            "tiles.status",
            Call {
                input: serde_json::json!({"map": key.1, "revision": key.2}),
                ..Call::default()
            },
        )
        .await
        .unwrap_err()
}

#[tokio::test]
async fn pressure_concurrent_scans_and_restart_publish_once() {
    let dir = tempfile::tempdir().unwrap();
    let (key, job) = {
        let store = Store::open(dir.path()).unwrap();
        let key = world(&store, "local", 1);
        let registry = host();
        let mut first = HashSet::new();
        let mut second = HashSet::new();
        registry.render_service().set_pressure(true);
        assert!(
            registry
                .queue_preview(&store, &mut first)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            preview_error(&registry, &store, &key).await.details["preview"],
            "working"
        );
        registry.render_service().set_pressure(false);
        let (one, two) = tokio::join!(
            registry.queue_preview(&store, &mut first),
            registry.queue_preview(&store, &mut second)
        );
        let jobs: Vec<_> = [one, two]
            .into_iter()
            .filter_map(|result| match result {
                Ok(job) => job,
                Err(error) if error.code == ErrorCode::Conflict => None,
                Err(error) => panic!("{error:?}"),
            })
            .collect();
        assert_eq!(jobs.len(), 1);
        // Pressure can begin after admission. The host should checkpoint a
        // yield, leaving the same job for the next process to finish.
        registry.render_service().set_pressure(true);
        assert!(
            registry
                .run_job_step(&store, |_| panic!("unexpected staff job"))
                .unwrap()
        );
        assert!(store.read(|tx| tx.get(BUILDS, &key)).unwrap().is_none());
        assert!(store.read(|tx| Ok(active(tx, jobs[0].job_id)?)).unwrap());
        (key, jobs[0])
    };
    let store = Store::open(dir.path()).unwrap();
    let registry = host();
    let mut cache = HashSet::new();
    assert!(
        registry
            .queue_preview(&store, &mut cache)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(finish(&registry, &store, job), State::Committed);
    assert_eq!(
        store
            .read(|tx| tx.get(BUILDS, &key))
            .unwrap()
            .unwrap()
            .value
            .len(),
        1
    );
    assert!(
        registry
            .queue_preview(&store, &mut cache)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_refused_audit_write_rolls_back_both_job_and_attempt() {
    struct Reject;
    impl AuditSink for Reject {
        fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
            Err(ApiError::new(ErrorCode::Unavailable, "Audit unavailable"))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let target = world(&store, "local", 1);
    let mut registry = host();
    registry.enable_webhook_worker(Reject);
    let mut cache = HashSet::new();
    assert!(registry.queue_preview(&store, &mut cache).await.is_err());
    assert!(
        store
            .read(|tx| tx.get(ATTEMPTS, &target))
            .unwrap()
            .is_none()
    );
    assert_eq!(candidate(&store, &mut cache).unwrap(), Some(target));
    registry.enable_webhook_worker(Audit);
    assert!(
        registry
            .queue_preview(&store, &mut cache)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn a_failed_head_is_skipped_until_the_map_changes() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let key = world(&store, "local", 1);
    let mut registry = host();
    registry.render_service = RenderService::new(RenderConfig {
        memory_bytes: 1,
        ..RenderConfig::default()
    });
    let mut cache = HashSet::new();
    let job = registry
        .queue_preview(&store, &mut cache)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finish(&registry, &store, job), State::Failed);
    let registry = host();
    assert_eq!(
        preview_error(&registry, &store, &key).await.details["preview"],
        "failed"
    );
    assert!(
        registry
            .queue_preview(&store, &mut cache)
            .await
            .unwrap()
            .is_none()
    );
    let maps = MapStore::new(store.clone());
    let mut metadata = maps.metadata(key.2).unwrap();
    metadata.players.max += 1;
    maps.update_metadata("local", key.1, "main", key.2, &metadata)
        .unwrap();
    assert!(
        registry
            .queue_preview(&store, &mut cache)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn cap_includes_one_full_region_and_excludes_the_next_chunk() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = host();
    let mut cache = HashSet::new();
    let large = world(&store, "local", 1025);
    assert!(
        registry
            .queue_preview(&store, &mut cache)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        preview_error(&registry, &store, &large).await.details["preview"],
        "large"
    );
    let small = world(&store, "other", 1024);
    let job = registry
        .queue_preview(&store, &mut cache)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store
            .read(|tx| tx.get(ATTEMPTS, &small))
            .unwrap()
            .unwrap()
            .value,
        job.job_id
    );
    world(&store, "third", 1);
    assert!(
        registry
            .queue_preview(&store, &mut cache)
            .await
            .unwrap()
            .is_none()
    );
}

async fn manual(registry: &Registry, store: &Store, key: &Target) -> Context {
    let ctx = Context::new(Principal::new("builder", [Render::CAPABILITY]))
        .with_service(WriteServices::new(store.clone(), Audit));
    let input = serde_json::json!({"map": key.1, "revision": key.2, "branch": "main"});
    let plan = registry
        .dispatch(
            &ctx,
            Render::NAME,
            Call {
                input: input.clone(),
                mode: Mode::Plan,
                plan_id: None,
            },
        )
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(plan).unwrap();
    registry
        .dispatch(
            &ctx.fresh(),
            Render::NAME,
            Call {
                input,
                mode: Mode::Apply,
                plan_id: Some(plan.plan_id),
            },
        )
        .await
        .unwrap();
    ctx
}

#[tokio::test]
async fn picture_for_an_archived_head_is_manual_until_somebody_starts_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = host();
    let key = world(&store, "local", 1);
    let maps = MapStore::new(store.clone());
    let archive = atoll_world::MapEdit::Archive {
        map: key.1,
        archived: true,
    }
    .prepare(&maps, &key.0)
    .unwrap();
    store.write(|tx| Ok(archive.commit(&maps, tx)?)).unwrap();
    assert!(candidate(&store, &mut HashSet::new()).unwrap().is_none());
    let reader = preview_error(&registry, &store, &key).await;
    assert_eq!(reader.details["preview"], "manual");
    assert_eq!(reader.details["can_render"], false);
    let editor = Principal::new("builder", ["maps.read", "maps.write"]);
    assert_eq!(
        preview_as(&registry, &store, &key, editor).await.details["can_render"],
        true
    );
    manual(&registry, &store, &key).await;
    assert_eq!(
        preview_error(&registry, &store, &key).await.details["preview"],
        "working"
    );
}

#[tokio::test]
async fn picture_for_a_retained_large_revision_can_be_rebuilt_after_the_head_moves() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = host();
    let key = world(&store, "local", 1025);
    let maps = MapStore::new(store.clone());
    let mut metadata = maps.metadata(key.2).unwrap();
    metadata.players.max += 1;
    maps.update_metadata("local", key.1, "main", key.2, &metadata)
        .unwrap();
    let ctx = Context::new(Principal::new("builder", [Render::CAPABILITY]))
        .with_service(WriteServices::new(store.clone(), Audit));
    let unkept = Call {
        input: serde_json::json!({"map":key.1,"revision":key.2,"branch":"main"}),
        mode: Mode::Plan,
        plan_id: None,
    };
    assert_eq!(
        registry
            .dispatch(&ctx, Render::NAME, unkept)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    store
        .write(|tx| {
            tx.put(BUILDS, &key, &vec![BlobId::digest(b"retained")], None)?;
            settings::set_policy(tx, VanillaSource::Disabled, 1)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        preview_error(&registry, &store, &key).await.details["preview"],
        "large"
    );
    manual(&registry, &store, &key).await;
    assert_eq!(
        preview_error(&registry, &store, &key).await.details["preview"],
        "working"
    );
}

#[tokio::test]
async fn picture_retry_requeues_only_missing_pictures_and_versions_stamp_both_products_and_attempts()
 {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = host();
    let failed = world(&store, "failed", 1);
    let ready = world(&store, "ready", 1);
    let next = || candidate(&store, &mut HashSet::new()).unwrap();
    store
        .write(|tx| {
            settings::set_policy(
                tx,
                VanillaSource::Mojang {
                    accept_minecraft_eula: true,
                },
                1,
            )?;
            // A terminal attempt whose job history has been pruned.
            tx.put(ATTEMPTS, &failed, &jobs::JobId::generate(), None)?;
            tx.put(ATTEMPTED_WITH, &failed, &Stamp::new(1), None)?;
            tx.put(BUILDS, &ready, &vec![BlobId::digest(b"ready")], None)?;
            tx.put(BUILT_WITH, &ready, &Stamp::new(1), None)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(next(), None);
    settings::tests::check_again(&registry, &store).await;
    assert_eq!(next(), Some(failed.clone()));
    let old = Stamp::Versioned {
        game: "previous".into(),
        generation: 1,
    };
    store
        .write(|tx| {
            tx.put(ATTEMPTED_WITH, &failed, &Stamp::new(2), None)?;
            tx.put(BUILT_WITH, &ready, &old, None)?;
            tx.put(ATTEMPTS, &ready, &jobs::JobId::generate(), None)?;
            tx.put(
                ATTEMPTED_WITH,
                &ready,
                &Stamp::Versioned {
                    game: "previous".into(),
                    generation: 2,
                },
                None,
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(next(), Some(ready));
}

#[tokio::test]
async fn refreshing_skips_a_map_still_held_by_a_manual_job() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = host();
    let held = world(&store, "local", 1);
    manual(&registry, &store, &held).await;
    store
        .write(|tx| {
            settings::set_policy(tx, VanillaSource::Disabled, 1)?;
            Ok(())
        })
        .unwrap();
    let mut skipped = HashSet::new();
    assert!(candidate(&store, &mut skipped).unwrap().is_none());
    let free = world(&store, "other", 1);
    assert_eq!(candidate(&store, &mut skipped).unwrap(), Some(free));
}

#[tokio::test]
async fn an_ordinary_job_overtakes_an_earlier_preview() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = host();
    world(&store, "other", 1);
    registry
        .queue_preview(&store, &mut HashSet::new())
        .await
        .unwrap()
        .unwrap();
    let key = world(&store, "local", 1);
    let ctx = manual(&registry, &store, &key).await;
    let mut foreground = false;
    registry
        .run_job_step(&store, |owner| {
            foreground = owner.subject == "builder";
            Ok(ctx.fresh())
        })
        .unwrap();
    assert!(foreground);
}

#[test]
fn a_map_that_cannot_be_read_is_skipped_until_its_next_revision() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let key = world(&store, "local", 1);
    store.blobs().gc(&HashSet::new(), Duration::ZERO).unwrap();
    // The same content would bring the lost bytes back.
    let healthy = world(&store, "other", 2);
    let mut cache = HashSet::new();
    assert_eq!(candidate(&store, &mut cache).unwrap(), Some(healthy));
    assert!(cache.contains(&key.2));
}

#[test]
fn maintenance_forgets_the_pictures_of_old_states_and_keeps_the_current_one() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = host();
    let (scope, map, head) = world(&store, "local", 1);
    let state = |index: usize| BlobId::digest(format!("state {index}").as_bytes());
    let report = |index: usize| BlobId::digest(format!("report {index}").as_bytes());
    let shared = BlobId::digest(b"shared report");
    let total = SUPERSEDED + 5;
    store
        .write(|tx| {
            let mut roots = vec![shared];
            // The current state is the oldest picture. It stays all the same.
            tx.put(BUILDS, &(scope.clone(), map, head), &vec![shared], None)?;
            for index in 1..=total {
                let key = (scope.clone(), map, state(index));
                let job = jobs::JobId::from_ulid((index as u128).into());
                tx.put(ATTEMPTS, &key, &job, None)?;
                tx.put(BUILDS, &key, &vec![report(index), shared], None)?;
                roots.push(report(index));
            }
            tx.put(ROOTS, &(), &roots, None)?;
            Ok(())
        })
        .unwrap();
    for _ in 0..2 {
        registry.run_maintenance(&store, Timestamp::now()).unwrap();
        store
            .read(|tx| {
                let kept = |revision| tx.get(BUILDS, &(scope.clone(), map, revision));
                assert!(kept(head)?.is_some());
                let roots = tx.get(ROOTS, &())?.unwrap().value;
                assert_eq!(roots.len(), SUPERSEDED + 1);
                assert!(roots.contains(&shared));
                for index in 1..=total {
                    let stays = index > total - SUPERSEDED;
                    let key = (scope.clone(), map, state(index));
                    assert_eq!(kept(state(index))?.is_some(), stays);
                    assert_eq!(tx.get(ATTEMPTS, &key)?.is_some(), stays);
                    assert_eq!(roots.contains(&report(index)), stays);
                }
                Ok(())
            })
            .unwrap();
    }
}

/// The templates lay their floor at y = 63, the last block of a section. Their
/// maps store no light for the open sky above it.
#[test]
fn the_floor_of_a_template_map_is_drawn_in_full_daylight() {
    use crate::games::{Template, starter};
    use atoll_mapgen::wire::Detail;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let world = starter(&store, Template::Ring).unwrap().world;
    let report = atoll_mapgen::render(&store, world, &RenderConfig::default()).unwrap();
    let mut seen = 0;
    for tile in report.tiles.iter().filter(|tile| tile.tile.level == 0) {
        let detail = Detail::decode(&store.blobs().get(tile.blob).unwrap()).unwrap();
        // Nothing stands on the ring. The top of a floor block and its four
        // sides end at y = 64.
        for face in detail.passes.iter().flatten() {
            if face.vertices.iter().any(|v| v.position[1] == 64.) {
                seen += 1;
                assert_eq!(face.vertices[0].light >> 4, 15, "{face:?}");
            }
        }
    }
    assert!(seen > 22 * 22, "{seen} faces");
}

#[tokio::test]
async fn a_source_change_refreshes_current_cards_then_comparisons_and_fences_old_work() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let old = world(&store, "local", 1);
    let registry = host();
    let mut skipped = HashSet::new();
    let queue = async |skipped: &mut HashSet<BlobId>| {
        registry
            .queue_preview(&store, skipped)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        finish(&registry, &store, queue(&mut skipped).await),
        State::Committed
    );
    let old_report = store
        .read(|tx| Ok(tx.get(BUILDS, &old)?.unwrap().value[0]))
        .unwrap();
    let maps = MapStore::new(store.clone());
    let mut metadata = maps.metadata(old.2).unwrap();
    metadata.players.max += 1;
    maps.update_metadata("local", old.1, "main", old.2, &metadata)
        .unwrap();
    let revision = store
        .read(|tx| Ok(MapStore::main_head(tx, "local", old.1)?))
        .unwrap();
    let head = ("local".to_owned(), old.1, revision);
    let stale = queue(&mut skipped).await;
    store
        .write(|tx| {
            settings::set_policy(
                tx,
                VanillaSource::Local {
                    path: dir.path().join("missing.jar"),
                },
                1,
            )?;
            Ok(())
        })
        .unwrap();
    let ctx = Context::new(Principal::new("reader", ["maps.read"]))
        .with_service(WriteServices::new(store.clone(), Audit));
    let pinned = serde_json::json!({"map":old.1,"revision":old.2,"report":old_report});
    let error = registry
        .dispatch(
            &ctx,
            "tiles.thumbnail",
            Call {
                input: pinned,
                ..Call::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(finish(&registry, &store, stale), State::Failed);
    assert_eq!(candidate(&store, &mut skipped).unwrap(), Some(head.clone()));
    let failed = queue(&mut skipped).await;
    assert!(
        registry
            .queue_preview(&store, &mut skipped)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(finish(&registry, &store, failed), State::Failed);
    assert_eq!(candidate(&store, &mut skipped).unwrap(), Some(old.clone()));
    // Turning it back off lets the next generation retry both targets. The
    // earlier failed attempts must not cause a second job for either target.
    store
        .write(|tx| {
            settings::set_policy(tx, VanillaSource::Disabled, 2)?;
            Ok(())
        })
        .unwrap();
    for key in [head, old] {
        assert_eq!(candidate(&store, &mut skipped).unwrap(), Some(key.clone()));
        let job = queue(&mut skipped).await;
        assert_eq!(finish(&registry, &store, job), State::Committed);
        assert!(store.read(|tx| current(tx, &key, 2)).unwrap());
    }
    assert!(candidate(&store, &mut skipped).unwrap().is_none());
}
