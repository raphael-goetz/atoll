//! Synthetic exports exercised through the operator profile and public draft APIs.
#![cfg(test)]

use std::fs;

use atoll_import::octopus::{Action, Plan, Profiles, Report, Scan, provenance, report};
use atoll_kraken::{
    DraftStatus, Kraken, Schema, canonical_json, history::Attribution, operations::DraftBatch,
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId};
use serde_json::{Value, json};
use uuid::Uuid;

struct Site {
    dir: tempfile::TempDir,
    store: Store,
    cms: Kraken,
    network: NetworkId,
    who: Attribution,
}

impl Site {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        let mut schema = Schema::new(
            "news",
            1,
            json!({
                "type":"object", "required":["text"],"additionalProperties": false,
                "properties":{"text":{"type":"string"}, "next":{"type":"string"}}
            }),
        );
        schema.references.insert("/next".into(), "news".into());
        cms.register_schema(schema).unwrap();
        Self {
            dir,
            store,
            network,
            cms,
            who: Attribution::account(AccountId::generate()),
        }
    }

    async fn scan(&self, collections: Value, mappings: Value) -> Scan {
        let export = self.dir.path().join("input.json");
        fs::write(
            &export,
            json!({"api_version":1,"collections":collections}).to_string(),
        )
        .unwrap();
        let profiles: Profiles = serde_json::from_value(json!({"profiles":{"editorial":{
            "network":self.network, "source":{"export":export}, "mappings":mappings
        }}}))
        .unwrap();
        profiles.scan(self.network, "editorial").await.unwrap()
    }

    fn preview(&self, scan: &Scan) -> Plan {
        let atoll_kraken::history::Subject::Account(account) = self.who.actor else {
            panic!("test requires a staff account");
        };
        let actor = atoll_kraken::operations::Actor {
            account,
            agent: None,
            staff: true,
        };
        self.store
            .read(|tx| Ok(scan.plan(tx, &self.cms, actor)?))
            .unwrap()
    }

    fn apply(&self, scan: &Scan, plan: &Plan) -> Result<(BlobId, Report), ApiError> {
        let id = self
            .store
            .write(|tx| Ok(scan.apply(tx, &self.cms, self.who.clone(), &plan.summary)?))?;
        let report = self.store.read(|tx| Ok(report(tx, self.network, id)?))?;
        Ok((id, report))
    }
}

fn key(collection: &str, id: u128) -> String {
    format!("{collection}.{}", Uuid::from_u128(id))
}

fn row(collection: &str, id: u128, text: &str) -> Value {
    json!({"key":key(collection,id), "version":1,"revision":1,"data":{"text":text}})
}

#[tokio::test]
async fn editorial_mappings_cannot_certify_a_world_release() {
    use atoll_kraken::builtin::{BindingCatalog, MAP, Map};

    let site = Site::new();
    site.cms
        .register_builtins(&BindingCatalog::default())
        .unwrap();
    let projection = json!({
        "world":"map_01J00000000000000000000001",
        "release":"mrel_01J00000000000000000000001",
        "manifest":"a".repeat(64), "evidence":"b".repeat(64), "component":"c".repeat(64),
        "players":{"min":1,"max":1},
        "dimensions":{"minecraft:overworld":null},
        "spawns":{"start":{
            "position":{"dimension":"minecraft:overworld","xyz":[0.5,65,0.5]},
            "purpose":"start","safe_floor":true,"clear_headroom":true
        }}
    });
    serde_json::from_value::<Map>(projection.clone())
        .unwrap()
        .validate()
        .unwrap();
    let mut entry = row("arenas", 1, "");
    entry["data"] = projection;
    let scan = site
        .scan(
            json!({"arenas":[entry]}),
            json!([{"prefix":"arenas.","schema":MAP,"version":1,"target":"hub:arena"}]),
        )
        .await;
    let plan = site.preview(&scan);
    let receipt = site.apply(&scan, &plan).unwrap().1;
    assert_eq!(plan.decisions[0].action, Action::Quarantine);
    assert!(plan.decisions[0].target.is_none());
    assert!(receipt.draft_id.is_none());
}

#[tokio::test]
async fn a_matching_selector_cannot_import_persistent_cache_rows() {
    let site = Site::new();
    let scan = site
        .scan(
            json!({"caches":[row("caches", 1, "temporary")]}),
            json!([{"prefix":"caches.","schema":"news","version":1,"target":"hub:notice"}]),
        )
        .await;
    let plan = site.preview(&scan);
    let receipt = site.apply(&scan, &plan).unwrap().1;
    assert_eq!(plan.decisions[0].action, Action::Exclude);
    assert!(receipt.draft_id.is_none());
    assert!(
        !serde_json::to_string(&receipt)
            .unwrap()
            .contains(&key("caches", 1))
    );
}

#[tokio::test]
async fn retained_history_references_reconciliation_and_atomic_retry() {
    let site = Site::new();
    let mut input: Value = serde_json::from_str(include_str!("fixtures/versions.json")).unwrap();
    let scan = site.scan(input["collections"].clone(), json!([])).await;
    let before = site.cms.environments().unwrap();
    let audit = site.cms.mutation_history(20, None).unwrap();
    let tail = site.store.read(ReadTransaction::outbox_tail).unwrap();
    let plan = site.preview(&scan);
    input["collections"]["news"]
        .as_array_mut()
        .unwrap()
        .reverse();
    let reordered = site.scan(input["collections"].clone(), json!([])).await;
    assert_eq!(site.preview(&reordered), plan);
    assert_eq!((plan.summary.create, plan.summary.update), (2, 1));
    assert_eq!(plan.gaps.len(), 1);
    assert_eq!((plan.gaps[0].first, plan.gaps[0].last), (2, 3));
    assert_eq!(plan.mappings[0].source_count, 3);
    assert_eq!(plan.mappings[0].target_count, 3);
    assert_ne!(
        plan.mappings[0].source_digest,
        plan.mappings[0].mapped_digest
    );
    assert!(site.cms.retained_blobs().unwrap().is_empty());
    assert_eq!(site.store.read(ReadTransaction::outbox_tail).unwrap(), tail);
    assert_eq!(
        site.cms.mutation_history(20, None).unwrap().items,
        audit.items
    );

    let interrupted: atoll_store::Result<()> = site.store.write(|tx| {
        scan.apply(tx, &site.cms, site.who.clone(), &plan.summary)?;
        Err(ApiError::new(ErrorCode::Unavailable, "simulated worker loss").into())
    });
    assert!(interrupted.is_err());
    assert_eq!(site.preview(&scan), plan);
    assert_eq!(
        site.cms.mutation_history(20, None).unwrap().items,
        audit.items
    );
    let (id, receipt) = site.apply(&scan, &plan).unwrap();
    assert_eq!(receipt.plan, plan);
    let draft_id = receipt.draft_id.unwrap();
    let draft = site.cms.draft(draft_id).unwrap();
    assert_eq!(draft.environment, "dev");
    assert_eq!(draft.status, DraftStatus::Editing);
    assert_eq!(draft.changes.len(), 2);
    assert_eq!(site.cms.environments().unwrap(), before);
    let history = |number, version| {
        site.store
            .read(|tx| {
                Ok(provenance(
                    tx,
                    site.network,
                    "editorial",
                    &key("news", number),
                    version,
                )?)
            })
            .unwrap()
            .unwrap()
    };
    let old = history(1, 1);
    let now = history(1, 4);
    let next = history(2, 1);
    for version in [&old, &now, &next] {
        assert_eq!(version.profile, "editorial");
        assert_eq!(version.api_version, 1);
        assert_eq!(version.plan_digest, plan.summary.digest);
        assert_eq!(version.edit_version, draft.edit_version);
    }
    assert_eq!(old.revision.id, now.revision.id);
    assert_eq!(old.payload["text"], "Today");
    assert_eq!(
        now.payload,
        json!({"text":"Tomorrow", "next":next.revision.id})
    );
    assert_eq!(
        now.revision.digest,
        BlobId::digest(&canonical_json(&now.payload).unwrap())
    );
    assert_eq!(now.revision.dependencies[0].id, next.revision.id);
    assert_eq!(now.draft_id, draft_id);
    assert!(site.cms.get(now.revision.id, None).unwrap().is_none());
    site.store
        .read(|tx| {
            let batch = DraftBatch::load(tx, &site.cms, Some(draft_id))?;
            assert_eq!(batch.pending()[&now.revision.id], now.revision);
            Ok(())
        })
        .unwrap();

    let audit = site.cms.mutation_history(20, None).unwrap();
    let repeat = site.preview(&scan);
    assert_eq!(repeat.summary.unchanged, 3);
    assert_eq!(site.apply(&scan, &repeat).unwrap(), (id, receipt.clone()));
    assert_eq!(site.apply(&scan, &plan).unwrap(), (id, receipt));
    assert_eq!(site.cms.draft(draft_id).unwrap(), draft);
    assert_eq!(
        site.cms.mutation_history(20, None).unwrap().items,
        audit.items
    );
    let candidate = site.cms.submit_draft(draft_id, draft.edit_version).unwrap();
    assert_eq!(candidate.manifest.content[&now.revision.id], now.revision);
    assert_eq!(site.cms.environments().unwrap(), before);
}

#[tokio::test]
async fn a_content_collection_with_the_name_of_a_cache_can_be_mapped() {
    let site = Site::new();
    let source = key("treasure_caches", 1);
    let plan = async |content: Option<bool>| {
        let collections = json!({"treasure_caches": [row("treasure_caches", 1, "Gold")]});
        let mut rule =
            json!({"prefix":"treasure_caches.","schema":"news","version":1,"target":"hub:{uuid}"});
        if let Some(content) = content {
            rule["content"] = json!(content);
        }
        let scan = site.scan(collections, json!([rule])).await;
        site.preview(&scan)
    };
    for content in [None, Some(false)] {
        let plan = plan(content).await;
        let decision = &plan.decisions[0];
        assert_eq!(decision.action, Action::Exclude);
        assert!(!decision.key.contains(&source));
        let reason = decision.reason.as_deref().unwrap();
        assert!(reason.contains("treasure_caches") && reason.contains("\"content\": true"));
    }
    let plan = plan(Some(true)).await;
    assert_eq!(plan.decisions[0].action, Action::Create);
    assert_eq!(plan.decisions[0].key, source);
}

#[tokio::test]
async fn mixed_records_have_one_safe_disposition_per_version() {
    let site = Site::new();
    let mut collections = json!({});
    for name in [
        "presence",
        "playerProgress",
        "sessions",
        "counter",
        "locks",
        "user_cache",
        "leases",
        "accounts",
    ] {
        collections[name] = json!([row(name, 1, "operational")]);
    }
    let mut expired = row("news", 1, "old");
    expired["expired_at"] = json!({"seconds":5});
    let mut cached = row("news", 2, "short");
    cached["cached"] = json!(true);
    let mut broken = row("news", 3, "missing");
    broken["data"]["next"] = json!(key("news", 99));
    let mut cycle = row("news", 4, "cycle");
    cycle["data"]["next"] = cycle["key"].clone();
    let mut invalid = row("news", 5, "invalid");
    invalid["digest"] = json!("invalid");
    let mut superseded = row("news", 7, "deleted");
    superseded["revision"] = json!(2);
    superseded["version"] = json!(2);
    superseded["deleted_at"] = json!(true);
    let mut unknown = row("news", 8, "field");
    unknown["data"]["unmapped"] = json!("sensitive sample");
    let mut dependent = row("news", 9, "dependent");
    dependent["data"]["next"] = json!(key("news", 3));
    collections["news"] = json!([
        expired,
        cached,
        broken,
        cycle,
        invalid,
        row("news", 6, "copy"),
        row("news", 6, "copy"),
        row("news", 7, "earlier"),
        superseded,
        unknown,
        dependent,
        row("other", 10, "outside"),
        row("news", 11, "ambiguous"),
        row("news", 12, "accepted")
    ]);
    let rules = json!([
        {"prefix":"news.","schema":"news","version":1,"target":"hub:{uuid}", "fields":{"text":"text","next":"next"}},
        {"key":key("news",11),"schema":"news","version":1,"target":"hub:eleven"}
    ]);
    let scan = site.scan(collections, rules).await;
    let plan = site.preview(&scan);
    assert_eq!(plan.decisions.len(), 22);
    assert_eq!(plan.summary.excluded, 11);
    assert_eq!(plan.summary.quarantined, 10);
    assert_eq!(plan.summary.create, 1);
    for row in &plan.decisions {
        if row.action == Action::Create {
            assert_eq!(row.key, key("news", 12));
        } else {
            assert!(row.reason.is_some() && row.target.is_none());
        }
    }
    let receipt = site.apply(&scan, &plan).unwrap().1;
    assert_eq!(receipt.plan, plan);
    assert_eq!(
        site.cms
            .draft(receipt.draft_id.unwrap())
            .unwrap()
            .changes
            .len(),
        1
    );
    let public = serde_json::to_string(&receipt).unwrap();
    for secret in ["sensitive sample", &key("sessions", 1), &key("other", 10)] {
        assert!(!public.contains(secret));
    }
}

#[tokio::test]
async fn new_versions_keep_ids_and_changed_sources_or_heads_invalidate_approval() {
    let site = Site::new();
    let original = site
        .cms
        .create(
            "hub:notice".parse().unwrap(),
            "news",
            1,
            json!({"text":"Before"}),
        )
        .unwrap();
    let rules = json!([{"key":key("copy",1),"schema":"news","version":1,"target":"hub:notice","fields":{"body":"text"}}]);
    let export = |version, text| json!({"copy":[{"key":key("copy",1),"version":version,"revision":1,"data":{"body":text}}]});
    let first = site.scan(export(1, "New"), rules.clone()).await;
    let plan = site.preview(&first);
    assert_eq!(plan.summary.update, 1);
    let second = site.scan(export(2, "Next"), rules.clone()).await;
    assert_eq!(
        site.apply(&second, &plan).unwrap_err().code,
        ErrorCode::Conflict
    );
    site.cms
        .update(original.id, 1, 1, json!({"text":"Local edit"}))
        .unwrap();
    assert_eq!(
        site.apply(&first, &plan).unwrap_err().code,
        ErrorCode::Conflict
    );
    let report = site.apply(&first, &site.preview(&first)).unwrap().1;
    let second_plan = site.preview(&second);
    assert_eq!(second_plan.summary.update, 1);
    let next = site.apply(&second, &second_plan).unwrap().1;
    assert_eq!(next.draft_id, report.draft_id);
    let draft = site.cms.draft(next.draft_id.unwrap()).unwrap();
    assert_eq!(draft.edit_version, 2);
    let pin = draft.changes[&original.id].unwrap();
    assert_eq!(pin.revision, 3);
    assert_eq!(
        site.cms.get(original.id, None).unwrap().unwrap().payload["text"],
        "Local edit"
    );
    let forged = site.scan(export(2, "Altered"), rules).await;
    assert_eq!(site.preview(&forged).summary.quarantined, 1);
    assert_eq!(
        site.apply(&forged, &second_plan).unwrap_err().code,
        ErrorCode::Conflict
    );
}

#[tokio::test]
async fn colliding_targets_and_regressing_history_cannot_replace_the_draft() {
    let site = Site::new();
    let rules = json!([{"prefix":"news.","schema":"news","version":1,"target":"hub:notice"}]);
    let mut head = row("news", 1, "First");
    head["revision"] = json!(2);
    head["version"] = json!(2);
    let collision = site
        .scan(
            json!({"news":[head, row("news", 2, "Other")]}),
            rules.clone(),
        )
        .await;
    let plan = site.preview(&collision);
    assert_eq!(plan.summary.quarantined, 2);
    assert!(site.apply(&collision, &plan).unwrap().1.draft_id.is_none());

    let first = site.scan(json!({"news":[head]}), rules.clone()).await;
    let receipt = site.apply(&first, &site.preview(&first)).unwrap().1;
    let draft = site.cms.draft(receipt.draft_id.unwrap()).unwrap();
    head["version"] = json!(3);
    head["data"]["text"] = json!("Next");
    for revision in [1, 4] {
        head["revision"] = json!(revision);
        let invalid = site.scan(json!({"news":[head]}), rules.clone()).await;
        assert_eq!(site.preview(&invalid).summary.quarantined, 1);
    }
    head["revision"] = json!(3);
    let next = site.scan(json!({"news":[head]}), rules).await;
    let other = atoll_kraken::operations::Actor {
        account: AccountId::generate(),
        agent: None,
        staff: true,
    };
    let denied = site.store.read(|tx| Ok(next.plan(tx, &site.cms, other)?));
    assert_eq!(
        ApiError::from(denied.unwrap_err()).code,
        ErrorCode::Forbidden
    );
    assert_eq!(site.preview(&next).summary.update, 1);
    assert_eq!(site.cms.draft(draft.id).unwrap(), draft);
}
