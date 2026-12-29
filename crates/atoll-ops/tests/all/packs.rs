//! Test pack publication through the same plans and transactions as management clients.
#![cfg(test)]

use atoll_content::ContentSet;
use atoll_ops::{
    AuditEvent, AuditSink, Call, Context, Mode, Plan, Principal, Registry, WriteServices,
};
use atoll_pack::{
    compiler::{CompileOptions, Target, compile},
    host::{Delivery, PackHost, PublicBaseUrl},
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, OperationId, ReleaseId};
use serde_json::json;

const LOG: Table<OperationId, String> = Table::new("test.pack_audit", 1);

struct Audit {
    fail: bool,
}

impl AuditSink for Audit {
    fn record(&self, tx: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        assert_eq!(event.operation, "pack.publish");
        tx.put(LOG, &event.request_id, &event.target, Some(0))?;
        if self.fail {
            return Err(ApiError::new(ErrorCode::Unavailable, "Audit failed"));
        }
        Ok(())
    }
}

#[tokio::test]
async fn only_scoped_verified_builds_can_be_published_and_audit_is_atomic() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = PackHost::new(store.clone());
    let release = ReleaseId::generate();
    let pack = compile(
        &ContentSet::default(),
        store.blobs(),
        CompileOptions::new(Target::Java26_4_1),
    )
    .unwrap();
    let manifest = host.stage("local", release, &pack).unwrap();
    let digest = pack.manifest.pack.blake3;
    let registry = Registry::standard().unwrap();
    let ctx = Context::new(Principal::new(
        "publisher",
        ["content.read", "content.publish"],
    ))
    .with_service(WriteServices::new(store.clone(), Audit { fail: false }))
    .with_service(
        "https://cdn.invalid/assets/"
            .parse::<PublicBaseUrl>()
            .unwrap(),
    );
    let mut other = ctx.fresh();
    other.principal.scope = "other".into();
    let mut reader = ctx.fresh();
    reader.principal = Principal::new("reader", ["content.read"]);
    let query = Call {
        input: json!({"release":release}),
        ..Call::default()
    };
    let publish = |ctx: Context, call: Call| {
        let registry = &registry;
        async move { registry.dispatch(&ctx, "pack.publish", call).await }
    };

    let unauthorized = publish(reader.fresh(), query.clone()).await.unwrap_err();
    assert_eq!(unauthorized.code, ErrorCode::Forbidden);
    let unknown = publish(other.fresh(), query.clone()).await.unwrap_err();
    assert_eq!(unknown.code, ErrorCode::NotFound);
    let raw = Call {
        input: json!({"release":release, "digest":digest}),
        ..Call::default()
    };
    assert_eq!(
        publish(ctx.fresh(), raw).await.unwrap_err().code,
        ErrorCode::InvalidInput
    );
    let preview = publish(ctx.fresh(), query.clone()).await.unwrap();
    assert_eq!(preview["changes"]["manifest"], json!(manifest));
    let plan_call = Call {
        mode: Mode::Plan,
        ..query.clone()
    };
    let plan = || publish(ctx.fresh(), plan_call.clone());
    let first: Plan = serde_json::from_value(plan().await.unwrap()).unwrap();
    let competing: Plan = serde_json::from_value(plan().await.unwrap()).unwrap();
    let apply = Call {
        mode: Mode::Apply,
        plan_id: Some(first.plan_id),
        ..query.clone()
    };
    assert!(host.open(digest).unwrap().is_none());
    assert_eq!(
        registry
            .dispatch(&reader, "pack.list", Call::default())
            .await
            .unwrap(),
        json!([])
    );
    let delivery = |ctx: Context| {
        let registry = &registry;
        let call = query.clone();
        async move { registry.dispatch(&ctx, "pack.delivery", call).await }
    };
    assert_eq!(
        delivery(reader.fresh()).await.unwrap_err().code,
        ErrorCode::NotFound
    );

    let request = ctx.fresh();
    let failing = request
        .clone()
        .with_service(WriteServices::new(store.clone(), Audit { fail: true }));
    assert_eq!(
        publish(failing, apply.clone()).await.unwrap_err().code,
        ErrorCode::Unavailable
    );
    assert!(host.open(digest).unwrap().is_none());
    assert!(
        store
            .read(|tx| tx.get(LOG, &request.request_id))
            .unwrap()
            .is_none()
    );
    let receipt = publish(request.clone(), apply.clone()).await.unwrap();
    assert_eq!(
        publish(request.clone(), apply.clone()).await.unwrap(),
        receipt
    );
    assert_eq!(receipt, preview["changes"]);
    assert_eq!(
        store
            .read(|tx| tx.get(LOG, &request.request_id))
            .unwrap()
            .unwrap()
            .value,
        release.to_string()
    );
    let stale = Call {
        plan_id: Some(competing.plan_id),
        ..apply
    };
    assert_eq!(
        publish(ctx.fresh(), stale).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        registry
            .dispatch(&reader.fresh(), "pack.list", Call::default())
            .await
            .unwrap(),
        json!([receipt])
    );
    assert_eq!(
        registry
            .dispatch(&other.fresh(), "pack.list", Call::default())
            .await
            .unwrap(),
        json!([])
    );
    assert_eq!(
        delivery(other.fresh()).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    let result: Delivery = serde_json::from_value(delivery(reader.fresh()).await.unwrap()).unwrap();
    let another: Delivery =
        serde_json::from_value(delivery(reader.fresh()).await.unwrap()).unwrap();
    assert_eq!(result.release, release);
    assert_eq!(result.manifest, manifest);
    let restricted = reader
        .fresh()
        .with_service(atoll_kraken::distribution::Grant::new(
            "translator",
            atoll_kraken::distribution::ConsumerKind::Studio,
            "dev",
        ));
    for (name, call) in [
        ("pack.list", Call::default()),
        ("pack.delivery", query.clone()),
    ] {
        assert_eq!(
            registry
                .dispatch(&restricted.fresh(), name, call)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Forbidden,
            "{name}"
        );
    }
    let base = &result.packs[0];
    // A client keeps the download under this ID, so every offer repeats it.
    assert!(!base.uuid.is_nil());
    assert_eq!(base.uuid, another.packs[0].uuid);
    assert_eq!(base.digest, digest);
    assert_eq!(base.sha1, pack.manifest.sha1);
    assert_eq!(base.order, 0);
    assert_eq!(
        base.url,
        format!("https://cdn.invalid/assets/packs/{digest}.zip")
    );
    assert_eq!(base.url, another.packs[0].url);
    assert!(host.open(digest).unwrap().is_some());
}
