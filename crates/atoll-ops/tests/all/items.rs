//! Exercise item discovery and give planning through the scoped operation catalog.
#![cfg(test)]

use std::collections::BTreeMap;

use atoll_content::SCHEMA_VERSION;
use atoll_kraken::{
    BuildOutput, Compatibility, DraftEdit, Kraken,
    builtin::ITEM,
    distribution::{ConsumerKind, Grant},
};
use atoll_ops::{AuditEvent, AuditSink, Call, Context, Principal, Registry, Risk, WriteServices};
use atoll_pack::{
    compiler::{CompileOptions, PackManifest, Target, compile},
    host::PackHost,
};
use atoll_store::{Storage, Store, WriteTx};
use atoll_types::{
    AccountId, ApiError, ContentId, ErrorCode, GroupId, InstanceId, NetworkId, ReleaseId,
};
use serde_json::{Value, json};

struct ReadOnly;

impl AuditSink for ReadOnly {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        panic!("item planning must not commit a mutation")
    }
}

const PLAYER: &str = "00000000-0000-4000-8000-000000000001";

struct Fixture {
    _dir: tempfile::TempDir,
    network: NetworkId,
    cms: Kraken,
    host: PackHost,
    ops: Registry,
    ctx: Context,
    release: ReleaseId,
    id: ContentId,
}

impl Fixture {
    fn stage() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let host = PackHost::new(store.clone());
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        cms.register_items().unwrap();
        let hash = store
            .blobs()
            .put(br#"{"parent":"minecraft:item/paper"}"#)
            .unwrap();
        let payload = json!({
            "material":"minecraft:paper",
            "model":{"path":"demo:coin.json","hash":hash},
            "display_name":[{"text":"Coin"}],
            "lore":[[{"text":"Treasure"}]],
            "translations":{"de":{"display_name":[{"text":"Münze"}],"lore":[[{"text":"Schatz"}]]}},
            "components":{"max_stack_size":8}
        });
        let row = cms
            .create("demo:coin".parse().unwrap(), ITEM, SCHEMA_VERSION, payload)
            .unwrap();
        let author = AccountId::generate();
        let draft = cms.create_draft("dev", "Coin", author).unwrap();
        let draft = cms
            .save_draft(
                draft.id,
                draft.edit_version,
                &[DraftEdit::Pin(row.reference())],
            )
            .unwrap();
        let mut compiled = None;
        let candidate = cms
            .submit_with(draft.id, draft.edit_version, |graph| {
                let assets = serde_json::from_value(json!({"demo:coin.json":hash})).unwrap();
                let set = cms.item_content(graph, assets)?;
                let pack =
                    compile(&set, store.blobs(), CompileOptions::new(Target::Java26_4_1)).unwrap();
                pack.verify().unwrap();
                let put_json = |mut value: Value| {
                    value.sort_all_objects();
                    store
                        .blobs()
                        .put(&serde_json::to_vec(&value).unwrap())
                        .unwrap()
                };
                let allocation = put_json(json!(pack.manifest.allocations));
                assert_eq!(allocation, pack.manifest.allocation_revision);
                let output = BuildOutput {
                    artifacts: BTreeMap::from([
                        ("pack".into(), store.blobs().put(&pack.zip).unwrap()),
                        ("manifest".into(), put_json(json!(pack.manifest))),
                        (
                            "registry".into(),
                            store.blobs().put(&pack.registry).unwrap(),
                        ),
                        ("model".into(), hash),
                    ]),
                    compatibility: Compatibility {
                        compiler: format!("atoll-pack-{}", pack.manifest.compiler_revision),
                        allocation: Some(allocation),
                        ..Compatibility::default()
                    },
                };
                compiled = Some(pack);
                Ok(output)
            })
            .unwrap();
        let live = cms.publish(draft.id, candidate.digest, author).unwrap();
        let release = live.release;
        let pack = compiled.unwrap();
        assert_eq!(live.artifacts["registry"], pack.manifest.registry.blake3);
        assert_eq!(
            host.stage("local", release, &pack).unwrap(),
            live.artifacts["manifest"]
        );
        Self {
            _dir: dir,
            network,
            cms,
            host,
            ops: Registry::standard().unwrap(),
            ctx: Context::new(Principal::new("editor", ["content.read", "content.write"]))
                .with_service(WriteServices::new(store, ReadOnly)),
            release,
            id: row.id,
        }
    }

    fn publish(&self) {
        self.host
            .publish("local", self.release, Target::Java26_4_1)
            .unwrap();
    }

    async fn call(&self, ctx: &Context, name: &str, mut input: Value) -> Result<Value, ApiError> {
        input["release"] = json!(self.release);
        self.ops
            .dispatch(
                &ctx.fresh(),
                name,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
    }

    fn give(&self) -> Value {
        json!({"player": PLAYER, "id": self.id, "count": 8, "locale": "de-DE"})
    }
}

#[test]
fn history_archive_recovers_the_compiled_item_without_the_original_host() {
    let f = Fixture::stage();
    f.publish();
    let original = f
        .host
        .item_registry("local", f.release, Target::Java26_4_1)
        .unwrap();
    let archive = f.cms.export_history().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let restored = Kraken::new(store.clone(), f.network);
    restored.import_history(&archive).unwrap();
    let live = restored.release(f.release).unwrap();
    let blobs = store.blobs();
    let artifact = |name: &str| blobs.get(live.artifacts[name]).unwrap();
    let manifest: PackManifest = serde_json::from_slice(&artifact("manifest")).unwrap();
    assert_eq!(
        live.compatibility.allocation,
        Some(manifest.allocation_revision)
    );
    blobs.verify(manifest.allocation_revision).unwrap();
    blobs.verify(live.artifacts["model"]).unwrap();
    let registry = artifact("registry");
    manifest.verify(&artifact("pack"), &registry).unwrap();
    let recovered = manifest.item_registry(&registry).unwrap();
    assert_eq!(
        recovered.stack(f.id, 8, "de-DE").unwrap(),
        original.stack(f.id, 8, "de-DE").unwrap(),
    );
}

#[tokio::test]
async fn item_access_requires_a_published_pin_matching_scope_and_grants() {
    let f = Fixture::stage();
    assert_eq!(
        f.call(&f.ctx, "item.list", json!({}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    f.publish();
    let mut other = f.ctx.fresh();
    other.principal.scope = "other".into();
    let limited = f
        .ctx
        .fresh()
        .with_service(Grant::new("preview", ConsumerKind::Studio, "dev"));
    let mut reader = f.ctx.fresh();
    reader.principal = Principal::new("reader", ["content.read"]);
    assert_eq!(
        f.ops
            .descriptors(&reader.principal)
            .filter(|op| op.name.starts_with("item."))
            .map(|op| op.name)
            .collect::<Vec<_>>(),
        [
            "item.engine.get",
            "item.engine.list",
            "item.get",
            "item.list",
            "item.lookup",
            "item.preview",
        ]
    );
    let op = f.ops.descriptor("item.give").unwrap();
    assert_eq!(op.capability, "content.write");
    assert_eq!(op.risk, Risk::Read);
    assert!(!op.supports_plan);
    for (ctx, expected) in [
        (&reader, ErrorCode::Forbidden),
        (&limited, ErrorCode::Forbidden),
        (&other, ErrorCode::NotFound),
    ] {
        assert_eq!(
            f.call(ctx, "item.give", f.give()).await.unwrap_err().code,
            expected
        );
    }
    assert_eq!(
        f.call(&limited, "item.list", json!({}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let list = f.call(&reader, "item.list", json!({})).await.unwrap();
    assert_eq!(
        list,
        json!([{
            "id":f.id,"key":"demo:coin","material":"minecraft:paper","item_model":"demo:coin"
        }])
    );
}

#[tokio::test]
async fn live_operations_reject_bad_targets_projected_views_and_untrusted_stack_fields() {
    let f = Fixture::stage();
    f.publish();
    let engine = json!({
        "network_id": f.network, "group_id": GroupId::generate(),
        "instance_id": InstanceId::generate(), "generation": 1,
    });
    let mut inspect = engine.clone();
    inspect["id"] = json!(f.id);
    let mut delivery = inspect.clone();
    delivery["count"] = json!(1);
    delivery["player"] = json!(PLAYER);
    let op = f.ops.descriptor("item.deliver").unwrap();
    assert_eq!(op.capability, "content.write");
    assert_eq!(op.risk, Risk::Write);
    assert!(op.supports_plan);
    assert!(!op.idempotent);
    let limited = f
        .ctx
        .fresh()
        .with_service(Grant::new("preview", ConsumerKind::Studio, "dev"));
    let mut foreign = f.ctx.fresh();
    foreign.principal.scope = format!("network:{}", NetworkId::generate());
    for (name, input) in [
        ("item.engine.list", &engine),
        ("item.engine.get", &inspect),
        ("item.deliver", &delivery),
    ] {
        for ctx in [&limited, &foreign] {
            assert_eq!(
                f.call(ctx, name, input.clone()).await.unwrap_err().code,
                ErrorCode::Forbidden,
                "{name}"
            );
        }
        assert_eq!(
            f.call(&f.ctx, name, input.clone()).await.unwrap_err().code,
            ErrorCode::NotFound,
            "{name}"
        );
    }
    let mut reader = f.ctx.fresh();
    reader.principal = Principal::new("reader", ["content.read"]);
    assert_eq!(
        f.call(&reader, "item.deliver", delivery.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    for (field, value) in [
        ("generation", json!(0)),
        ("count", json!(0)),
        ("count", json!(100)),
        ("player", json!("00000000-0000-0000-0000-000000000000")),
        ("patch", json!({"max_stack_size": 99})),
        ("command", json!("custom")),
    ] {
        let mut input = delivery.clone();
        input[field] = value;
        assert_eq!(
            f.call(&f.ctx, "item.deliver", input)
                .await
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput,
            "{field}"
        );
    }
}

#[tokio::test]
async fn preview_and_planning_use_the_same_localized_stack_and_lookup_validates_it() {
    let f = Fixture::stage();
    f.publish();
    let item = f
        .call(&f.ctx, "item.get", json!({"id":f.id}))
        .await
        .unwrap();
    let preview = f
        .call(&f.ctx, "item.preview", json!({"id":f.id,"locale":"de-DE"}))
        .await
        .unwrap();
    assert_eq!(preview["model"]["path"], "demo:coin.json");
    assert_eq!(preview["display_name"]["extra"][0]["text"], "Münze");
    assert_eq!(preview["lore"][0]["extra"][0]["text"], "Schatz");
    let plan = f.call(&f.ctx, "item.give", f.give()).await.unwrap();
    assert_eq!(plan["release"], json!(f.release));
    assert_eq!(plan["player"], PLAYER);
    assert_eq!(plan["stack"]["count"], 8);
    for field in ["display_name", "lore", "item_model"] {
        assert_eq!(plan["stack"][field], preview[field]);
    }
    let mut lookup = json!({"stack":plan["stack"],"locale":"de-DE"});
    assert_eq!(
        f.call(&f.ctx, "item.lookup", lookup.clone()).await.unwrap(),
        item
    );
    lookup["stack"]["item_model"] = json!("demo:forged");
    assert_eq!(
        f.call(&f.ctx, "item.lookup", lookup)
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    for (field, value) in [
        ("count", json!(0)),
        ("count", json!(9)),
        ("locale", json!("?")),
        ("player", json!("00000000-0000-0000-0000-000000000000")),
        ("patch", json!({"max_stack_size": 99})),
    ] {
        let mut input = f.give();
        input[field] = value;
        assert_eq!(
            f.call(&f.ctx, "item.give", input).await.unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
    let mut unknown = f.give();
    unknown["id"] = json!(ContentId::generate());
    assert_eq!(
        f.call(&f.ctx, "item.give", unknown).await.unwrap_err().code,
        ErrorCode::NotFound
    );
}
