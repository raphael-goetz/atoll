//! Resolve a frozen block through the scoped operation catalog.
#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{CarrierFamily, CarrierPools, SCHEMA_VERSION};
use atoll_kraken::{
    BuildOutput, Compatibility, DraftEdit, Kraken,
    builtin::BLOCK,
    distribution::{ConsumerKind, Grant},
};
use atoll_ops::{AuditEvent, AuditSink, Call, Context, Principal, Registry, Risk, WriteServices};
use atoll_pack::{
    compiler::{CompileOptions, Target, compile},
    host::PackHost,
};
use atoll_store::{Storage, Store, WriteTx};
use atoll_types::{AccountId, ApiError, ContentId, ErrorCode, NetworkId, ReleaseId};
use serde_json::{Value, json};

const WORLD: &str = "demo:harbor";
const TARGET: Target = Target::Java26_4_1;

struct ReadOnly;

impl AuditSink for ReadOnly {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        panic!("block inspection must not commit a mutation")
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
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
        let cms = Kraken::new(store.clone(), NetworkId::generate());
        cms.register_blocks().unwrap();
        let hash = store
            .blobs()
            .put(br#"{"parent":"minecraft:block/stone"}"#)
            .unwrap();
        let payload = json!({
            "model":{"path":"demo:stone.json","hash":hash},
            "carrier":"note_block","collision":"full","hardness":1.0,
            "properties":{"lit":["off","on"]},
            "variants":[{"when":{"lit":"off"}},{"when":{"lit":"on"},"rotation":{"y":90}}]
        });
        let row = cms
            .create("demo:lamp".parse().unwrap(), BLOCK, SCHEMA_VERSION, payload)
            .unwrap();
        let author = AccountId::generate();
        let draft = cms.create_draft("dev", "Lamp", author).unwrap();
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
                let assets = serde_json::from_value(json!({"demo:stone.json":hash})).unwrap();
                let content = cms.block_content(graph, assets)?;
                let world = WORLD.parse().unwrap();
                let pools = CarrierPools {
                    slots: BTreeMap::from([(CarrierFamily::NoteBlock, BTreeSet::from([5, 6, 8]))]),
                };
                let options = CompileOptions {
                    world: Some(&world),
                    pools: Some(&pools),
                    ..CompileOptions::new(TARGET)
                };
                let pack = compile(&content, store.blobs(), options).unwrap();
                let mut allocations = json!(pack.manifest.allocations);
                allocations.sort_all_objects();
                let allocation = store
                    .blobs()
                    .put(&serde_json::to_vec(&allocations).unwrap())
                    .unwrap();
                assert_eq!(allocation, pack.manifest.allocation_revision);
                let output = BuildOutput {
                    artifacts: BTreeMap::from([
                        ("pack".into(), store.blobs().put(&pack.zip).unwrap()),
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
        let release = cms
            .publish(draft.id, candidate.digest, author)
            .unwrap()
            .release;
        host.stage("local", release, &compiled.unwrap()).unwrap();
        // A later rename in the editor must not leak into this release.
        cms.rename(row.id, row.revision, "demo:lantern".parse().unwrap())
            .unwrap();
        Self {
            _dir: dir,
            host,
            ops: Registry::standard().unwrap(),
            ctx: Context::new(Principal::new("reader", ["content.read"]))
                .with_service(WriteServices::new(store, ReadOnly)),
            release,
            id: row.id,
        }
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
}

#[tokio::test]
async fn block_reads_require_scope_publication_and_unprojected_content_access() {
    let f = Fixture::stage();
    assert_eq!(
        f.call(&f.ctx, "block.list", json!({}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    f.host.publish("local", f.release, TARGET).unwrap();
    let mut other = f.ctx.fresh();
    other.principal.scope = "other".into();
    let limited = f
        .ctx
        .fresh()
        .with_service(Grant::new("preview", ConsumerKind::Studio, "dev"));
    let guest = Context::local();
    for (name, input) in [
        ("block.list", json!({})),
        ("block.get", json!({"id":f.id})),
        (
            "block.preview",
            json!({"id":f.id,"properties":{"lit":"on"}}),
        ),
        ("block.pool_status", json!({"world":WORLD})),
        ("block.allocations", json!({})),
    ] {
        let descriptor = f.ops.descriptor(name).unwrap();
        assert_eq!(descriptor.capability, "content.read");
        assert_eq!(descriptor.risk, Risk::Read);
        assert!(!descriptor.supports_plan);
        for (ctx, reason) in [
            (&other, ErrorCode::NotFound),
            (&limited, ErrorCode::Forbidden),
            (&guest, ErrorCode::Forbidden),
        ] {
            assert_eq!(
                f.call(ctx, name, input.clone()).await.unwrap_err().code,
                reason
            );
        }
    }
}

#[tokio::test]
async fn preview_and_pool_status_match_the_frozen_world_and_definition() {
    let f = Fixture::stage();
    f.host.publish("local", f.release, TARGET).unwrap();
    let list = f.call(&f.ctx, "block.list", json!({})).await.unwrap();
    assert_eq!(
        list,
        json!([{
            "id":f.id,"key":"demo:lamp","carrier":"note_block","collision":"full"
        }])
    );
    let block = f
        .call(&f.ctx, "block.get", json!({"id":f.id}))
        .await
        .unwrap();
    assert_eq!(block["key"], "demo:lamp");
    for (lit, index, angle) in [("off", 0, 0), ("on", 1, 90)] {
        let input = json!({"id":f.id, "properties":{"lit":lit}});
        let preview = f.call(&f.ctx, "block.preview", input).await.unwrap();
        assert_eq!(preview["model"], block["block"]["model"]);
        assert_eq!(preview["rotation"]["y"], angle);
        assert_eq!(
            preview["carrier"]["slot"],
            block["assignments"][index]["slot"]
        );
        assert_eq!(preview["carrier"]["family"], "note_block");
    }
    let status = f
        .call(&f.ctx, "block.pool_status", json!({"world":WORLD}))
        .await
        .unwrap();
    assert_eq!(status["world"], WORLD);
    assert!(status["pools"].as_array().unwrap().contains(&json!({
        "family":"note_block","capacity":3,"active":2,"retired":0,"free":1
    })));
    // Both appearances map onto reserved note block states of the pools.
    let table = f
        .call(&f.ctx, "block.allocations", json!({}))
        .await
        .unwrap();
    assert_eq!(table["world"], WORLD);
    assert_eq!(table["pools"], status["pools"]);
    let rows = table["allocations"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (row, assignment) in rows.iter().zip(block["assignments"].as_array().unwrap()) {
        assert_eq!(row["id"], json!(f.id));
        assert_eq!(row["key"], "demo:lamp");
        assert_eq!(row["carrier"]["slot"], assignment["slot"]);
        assert!([5, 6, 8].contains(&row["carrier"]["slot"].as_u64().unwrap()));
        assert_eq!(row["state"]["block"], "minecraft:note_block");
        assert!(
            row["state"]["properties"]
                .as_str()
                .unwrap()
                .starts_with("instrument=")
        );
        // A custom note slot shows genuine note blocks as the first reserved state.
        assert_eq!(
            row["vanilla_shown_as"]["properties"],
            "instrument=harp,note=0,powered=false"
        );
    }
    assert_eq!(rows[0]["when"], json!({}));
    assert_eq!(
        f.call(&f.ctx, "block.allocations", json!({"world":WORLD}))
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let unknown = ContentId::generate();
    for (name, input, reason) in [
        ("block.get", json!({"id":unknown}), ErrorCode::NotFound),
        ("block.preview", json!({"id":unknown}), ErrorCode::NotFound),
        ("block.preview", json!({"id":f.id}), ErrorCode::InvalidInput),
        (
            "block.preview",
            json!({"id":f.id,"properties":{"lit":"invalid"}}),
            ErrorCode::InvalidInput,
        ),
        ("block.pool_status", json!({}), ErrorCode::InvalidInput),
        (
            "block.pool_status",
            json!({"world":"demo:other"}),
            ErrorCode::NotFound,
        ),
    ] {
        assert_eq!(f.call(&f.ctx, name, input).await.unwrap_err().code, reason);
    }
}
