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
    assert_eq!(asset_bytes(&store, &ctx.principal, upload).unwrap().0, b"ab");
}
