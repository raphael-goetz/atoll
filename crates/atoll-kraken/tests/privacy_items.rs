//! Item saves share Kraken's mutation evidence and permanent content index.

use std::collections::BTreeMap;

use atoll_content::SCHEMA_VERSION;
use atoll_kraken::{
    DraftEdit, Kraken, ListFilter,
    builtin::ITEM,
    history::{Attribution, Subject},
    privacy::{discover, erase, export, preview, retain},
    retention::{HistoryArchive, RetentionPolicy},
};
use atoll_store::{Storage, Store};
use atoll_types::{AccountId, NetworkId, Timestamp, TokenId};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn coin(name: &str) -> Value {
    json!({
        "display_name": [{"text": name}],
        "material": "minecraft:paper",
        "model": {"path": "port:coin.json", "hash": "1".repeat(64)},
        "components": {"max_stack_size": 16},
    })
}

fn policy() -> RetentionPolicy {
    RetentionPolicy {
        keep_releases: 1,
        keep_revisions: 1,
        pinned: Default::default(),
    }
}

#[test]
fn erasing_item_editors_preserves_pins_tombstones_and_portable_history() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let cms = Kraken::new(store.clone(), network);
    cms.register_items()?;
    let actor = AccountId::generate();
    let approver = AccountId::generate();
    let other = AccountId::generate();
    let delegation = TokenId::generate();
    let mut who = Attribution::account(actor);
    who.delegation = Some(delegation);
    who.approvals = [approver, other].into();
    let editor = cms.clone().with_attribution(who);
    let first = editor.create("port:coin".parse()?, ITEM, SCHEMA_VERSION, coin("Coin"))?;

    // A separate publisher pins the initial item. Only mutation evidence
    // connects the editor and approvers to the content.
    let publisher = AccountId::generate();
    let draft = cms.create_draft("dev", "Shop", publisher)?;
    let draft = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(first.reference())])?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let live = cms.publish(draft.id, candidate.digest, publisher)?;
    let assets = BTreeMap::from([("port:coin.json".parse()?, "1".repeat(64).parse()?)]);
    let compiled = cms.item_content(&live.content, assets.clone())?;
    let second = editor.update(first.id, 1, SCHEMA_VERSION, coin("Ticket"))?;
    let retired = editor.delete(first.id, 2)?;
    let plan = cms.plan_retention(&policy())?;
    assert_eq!(plan.revisions, [second.reference()]);
    let roots = cms.retained_blobs()?;
    let mut evidence = cms.mutation_history(100, None)?.items;
    let cutoff: Timestamp = "2000-01-01T00:00:00Z".parse()?;
    for (account, role) in [(actor, "mutation_actor"), (approver, "mutation_approver")] {
        assert!(store.read(|tx| discover(tx, account))?);
        let rows = store.read(|tx| export(tx, account, cutoff))?;
        assert_eq!(rows.len(), 3);
        for row in rows {
            let value = serde_json::to_value(row)?;
            assert_eq!(value, json!({"role": role, "at": value["at"]}));
            assert!(evidence.iter().any(|entry| {
                entry.actor == Subject::Account(actor) && value["at"] == json!(entry.at)
            }));
        }
    }
    assert_eq!(store.write(|tx| erase(tx, approver))?, 3);
    for event in &mut evidence {
        event.approvals.remove(&approver);
    }
    assert_eq!(cms.mutation_history(100, None)?.items, evidence);
    assert_eq!(store.write(|tx| erase(tx, actor))?, 3);
    for event in &mut evidence {
        if event.actor == Subject::Account(actor) {
            assert_eq!(event.delegation, Some(delegation));
            assert_eq!(event.approvals, [other].into());
            event.actor = Subject::Redacted;
            event.delegation = None;
        }
    }
    assert_eq!(cms.mutation_history(100, None)?.items, evidence);
    for account in [approver, actor] {
        assert_eq!(store.write(|tx| erase(tx, account))?, 0);
        assert!(!store.read(|tx| discover(tx, account))?);
    }

    // The original collection consent still applies. Only content retention
    // may collect the superseded revision.
    assert_eq!(cms.retained_blobs()?, roots);
    assert_eq!(cms.get(first.id, Some(2))?, Some(second));
    assert_eq!(cms.apply_retention(&policy(), plan.digest)?, plan);
    let wire = serde_json::to_string(&cms.export_history()?)?;
    for marker in [
        actor.to_string(),
        approver.to_string(),
        delegation.to_string(),
    ] {
        assert!(!wire.contains(&marker));
    }
    let archive: HistoryArchive = serde_json::from_str(&wire)?;
    archive.verify(network)?;
    let recovery = tempfile::tempdir()?;
    let target = Store::open(recovery.path())?;
    let restored = Kraken::new(target.clone(), network);
    restored.import_history(&archive)?;
    for account in [actor, approver] {
        assert!(!target.read(|tx| discover(tx, account))?);
    }
    assert!(target.read(|tx| discover(tx, other))?);
    assert_eq!(
        restored.mutation_history(100, None)?.items[1..],
        cms.mutation_history(100, None)?.items
    );
    assert_eq!(restored.get(first.id, Some(1))?, Some(first.clone()));
    assert!(restored.get(first.id, Some(2))?.is_none());
    assert_eq!(restored.get_by_key(&first.key, None)?, Some(retired));
    assert!(
        restored
            .list(&ListFilter::Schema(ITEM.into()), 10, None)?
            .items
            .is_empty()
    );
    assert_eq!(
        restored.item_content(&restored.release(live.release)?.content, assets)?,
        compiled
    );
    assert_eq!(
        restored.plan_retention(&policy())?,
        cms.plan_retention(&policy())?
    );
    Ok(())
}

#[test]
fn mutation_expiry_after_content_collection_preserves_the_retired_item() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let cms = Kraken::new(store.clone(), network);
    cms.register_items()?;
    let actor = AccountId::generate();
    let approver = AccountId::generate();
    let mut who = Attribution::account(actor);
    who.delegation = Some(TokenId::generate());
    who.approvals.insert(approver);
    let editor = cms.clone().with_attribution(who);
    let item = editor.create("port:coin".parse()?, ITEM, SCHEMA_VERSION, coin("Coin"))?;
    let retired = editor.delete(item.id, 1)?;
    let cutoff = cms.mutation_history(1, None)?.items[0].at;
    let plan = cms.plan_retention(&policy())?;
    assert_eq!(plan.revisions, [item.reference()]);
    cms.apply_retention(&policy(), plan.digest)?;
    let roots = cms.retained_blobs()?;
    for account in [actor, approver] {
        assert!(store.read(|tx| discover(tx, account))?);
        assert!(store.read(|tx| export(tx, account, cutoff))?.is_empty());
    }
    assert_eq!(store.read(|tx| preview(tx, cutoff))?, 2);
    assert_eq!(store.write(|tx| retain(tx, cutoff))?, 2);
    assert_eq!(store.write(|tx| retain(tx, cutoff))?, 0);
    for account in [actor, approver] {
        assert!(!store.read(|tx| discover(tx, account))?);
    }
    let history = cms.mutation_history(10, None)?.items;
    assert_eq!(history.len(), 4);
    for event in &history[1..3] {
        assert_eq!(event.actor, Subject::Redacted);
        assert!(event.delegation.is_none());
        assert!(event.approvals.is_empty());
    }
    assert_eq!(cms.get_by_key(&item.key, None)?, Some(retired));
    assert_eq!(cms.retained_blobs()?, roots);
    cms.export_history()?.verify(network)?;
    Ok(())
}
