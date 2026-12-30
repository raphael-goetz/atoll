use super::*;

struct Sink;

impl crate::AuditSink for Sink {
    fn record(&self, _: &mut WriteTx, _: &crate::AuditEvent<'_>) -> Result<(), ApiError> {
        Ok(())
    }
}

#[test]
fn joined_asset_survives_sweep_before_commit() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let uploads = Uploads::new(UploadLimits {
        grace: Duration::ZERO,
        ..Default::default()
    });
    let mut principal = Principal::new("fixture", ["content.write"]);
    principal.scope = format!("network:{}", atoll_types::NetworkId::generate());
    let ctx = Context::new(principal)
        .with_service(WriteServices::new(store.clone(), Sink))
        .with_service(uploads.clone());
    let begin = BeginInput {
        kind: UploadKind::Asset,
        size: 2,
        name: None,
    };
    let upload = store
        .write(|tx| Ok(Begin.apply(&ctx, begin, tx)?.upload))
        .unwrap();
    for (offset, part) in [b"a", b"b"].into_iter().enumerate() {
        uploads
            .receive_part(&store, &ctx.principal, upload, offset as u64, &part[..])
            .unwrap();
    }
    let input = HandleInput { upload };
    let prepared = Finish.prepare(&ctx, &input).unwrap();
    uploads.sweep(&store).unwrap();
    store
        .write(|tx| Ok(Finish.apply(&prepared, input, tx)?))
        .unwrap();
    drop(prepared);
    uploads.sweep(&store).unwrap();
    assert_eq!(
        asset_bytes(&store, &ctx.principal, upload).unwrap().0,
        b"ab"
    );
}

#[test]
fn failed_world_release_keeps_its_retry_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let maps = MapStore::new(store.clone());
    let prepared = maps.stage_new(atoll_world::Generator::Void).unwrap();
    let expiry = StagedWorld {
        scope: "local".into(),
        expires: Timestamp::now(),
    };
    let id = maps
        .stage_upload_with("local", &prepared, |tx, id| {
            tx.put(STAGED, &id, &expiry, Some(0))?;
            Ok(())
        })
        .unwrap();
    // Simulate an unreadable batch index, then repair it and retry.
    let checks = Table::<UploadId, Value>::new("world.upload_checks", 1);
    let saved = store
        .write(|tx| {
            let saved = tx.get(checks, &id)?.unwrap().value;
            tx.put(checks, &id, &json!(false), None)?;
            Ok(saved)
        })
        .unwrap();
    let uploads = Uploads::default();
    uploads.sweep_inner(&store, true).unwrap();
    assert!(store.read(|tx| tx.get(STAGED, &id)).unwrap().is_some());
    store.write(|tx| tx.put(checks, &id, &saved, None)).unwrap();
    uploads.sweep(&store).unwrap();
    assert!(store.read(|tx| tx.get(STAGED, &id)).unwrap().is_none());
    assert!(matches!(
        maps.check_upload("local", id, None),
        Err(WorldError::NotFound)
    ));
}
