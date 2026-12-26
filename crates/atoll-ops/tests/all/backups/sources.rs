//! Check the file references produced by the real domain writers.

use std::{fs, path::PathBuf};

use atoll_kraken::{BuildOutput, Compatibility, ContentRevision, DraftEdit, Kraken, Schema};
use atoll_store::BlobId;
use atoll_types::{AccountId, NetworkId};

use super::{BackupError, BackupOptions, Host, RecoveryKey, Repository, Storage, json};

fn blob(host: &Host, pin: BlobId) -> PathBuf {
    let id = pin.to_string();
    host.store
        .data_dir()
        .join("blobs")
        .join(&id[..2])
        .join(&id[2..])
}

fn removal_breaks_backup(host: &Host, file: PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let repo = Repository::init(dir.path(), &key.recipient()).unwrap();
    let options = BackupOptions {
        dedup_key: zeroize::Zeroizing::new([7; 32]),
        max_bytes: None,
        created_at: Some(1_000),
    };
    let good = host.store.backup(&repo, &options).unwrap();
    fs::remove_file(file).unwrap();
    assert!(matches!(
        host.store.backup(&repo, &options),
        Err(BackupError::DamagedSource(_))
    ));
    assert!(
        repo.verify(&good.id, Some(&key))
            .unwrap()
            .problems
            .is_empty()
    );
    assert_eq!(repo.generations().unwrap(), [good]);
}

fn content(host: &Host) -> (Kraken, ContentRevision) {
    let cms = Kraken::new(host.store.clone(), NetworkId::generate());
    cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))
        .unwrap();
    let saved = cms
        .create("hub:news".parse().unwrap(), "card", 1, json!("welcome"))
        .unwrap();
    (cms, saved)
}

#[test]
fn a_missing_kraken_payload_prevents_publication() {
    let host = Host::new();
    let (_, saved) = content(&host);
    removal_breaks_backup(&host, blob(&host, saved.digest));
}

#[test]
fn a_missing_release_artifact_prevents_publication() {
    let host = Host::new();
    let (cms, saved) = content(&host);
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "First release", author).unwrap();
    let draft = cms
        .save_draft(
            draft.id,
            draft.edit_version,
            &[DraftEdit::Pin(saved.reference())],
        )
        .unwrap();
    let pack = host.store.blobs().put(b"pack").unwrap();
    let allocation = host.store.blobs().put(b"allocation").unwrap();
    let candidate = cms
        .submit_with(draft.id, draft.edit_version, |_| {
            Ok(BuildOutput {
                artifacts: [("pack".into(), pack)].into(),
                compatibility: Compatibility {
                    allocation: Some(allocation),
                    ..Compatibility::default()
                },
            })
        })
        .unwrap();
    cms.publish(draft.id, candidate.digest, author).unwrap();
    removal_breaks_backup(&host, blob(&host, pack));
    host.store.blobs().put(b"pack").unwrap();
    removal_breaks_backup(&host, blob(&host, allocation));
}

#[tokio::test]
async fn a_missing_template_pin_prevents_publication() {
    let host = Host::new();
    let person = host.client(&["network.read", "network.write", "ops.production"]);
    let network = host
        .change(
            &person,
            "network.create",
            json!({
                "name":"main","budget":{"cpu_millis":8000,"memory_mib":8192}
            }),
        )
        .await
        .unwrap();
    let template = host
        .change(
            &person,
            "template.create",
            json!({
                "network_id":network["id"], "name":"hub"
            }),
        )
        .await
        .unwrap();
    let runtime = host.store.blobs().put(b"runtime").unwrap();
    host.change(
        &person,
        "template.publish",
        json!({
            "network_id":network["id"], "template_id":template["id"],
            "manifest":{
                "runtime_digest":runtime,
                "configuration":host.store.blobs().put(b"config").unwrap(),
                "protocol":779, "distro":"lobby", "capacity":{"players":20},
                "resources":{
                    "steady":{"cpu_millis":200,"memory_mib":256},
                    "startup":{"cpu_millis":300,"memory_mib":512}
                }
            }
        }),
    )
    .await
    .unwrap();
    removal_breaks_backup(&host, blob(&host, runtime));
}

#[tokio::test]
async fn a_missing_service_key_prevents_publication() {
    let host = Host::new();
    let person = host.client(&["secrets.manage", "ops.production"]);
    host.change(
        &person,
        "secret.set",
        json!({
            "environment":"dev", "service":"lobby", "name":"database", "value":"synthetic"
        }),
    )
    .await
    .unwrap();
    removal_breaks_backup(&host, host.store.data_dir().join("secrets.key"));
}

#[tokio::test]
async fn both_keys_of_a_webhook_are_required() {
    for file in ["webhooks.key", "webhook-urls.key"] {
        let host = Host::new();
        let person = host.client(&["webhooks.manage", "ops.production"]);
        host.change(
            &person,
            "webhook.create",
            json!({
                "url":"https://receiver.invalid/events", "description":"Releases",
                "events":["map.release.published"]
            }),
        )
        .await
        .unwrap();
        removal_breaks_backup(&host, host.store.data_dir().join(file));
    }
}
