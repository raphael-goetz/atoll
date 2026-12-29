use atoll_kraken::{DraftStatus, Kraken};
use atoll_moderation::cases::{self, Edit, Resolution};
use atoll_ops::privacy::Grounds;
use atoll_types::{
    AccountId, InstanceId,
    players::{Destination, Profile},
};

use super::*;
use crate::{
    Account, AccountState, Authenticator,
    players::{PlayerSession, Subject},
};
use serde_json::json;

fn login(store: &Store, network: NetworkId, id: u128, name: &str) -> (Target, PlayerSession) {
    let subject = Subject {
        network,
        player: PlayerId(uuid::Uuid::from_u128(id)),
    };
    let auth = Authenticator::new(store.clone());
    let session = auth
        .player_login(
            subject,
            Profile {
                name: name.into(),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "lobby".into(),
            },
        )
        .unwrap();
    let principal = auth.player_context(&session).unwrap().principal;
    (
        Target {
            subject,
            reference: principal.id.parse().unwrap(),
            account: None,
        },
        session,
    )
}

fn snapshot(source: &Store, root: &tempfile::TempDir) -> Store {
    let mut dump = Vec::new();
    source.export_snapshot(&mut dump).unwrap();
    Store::import_snapshot(root.path().join("restored"), dump.as_slice())
        .unwrap()
        .0
}

// Exercise the real erasure callbacks in the source and feed their decision
// to an older snapshot, using the key that the restored host will read.
fn stage(source: &Store, restored: &Store, who: Target, at: Timestamp) -> JobId {
    let job = JobId::generate();
    let key = restored.erasure_key().unwrap();
    let mounts = super::super::world::prepare(source, who.subject.network).unwrap();
    let entry = source
        .write(|tx| {
            let mut limits = Retention::load(tx, at)?;
            limits.mounts = Some(mounts);
            limits.record_holds(&key);
            let registry = Registry::default();
            Ok(decision(
                &registry,
                &key,
                tx,
                who,
                job,
                &limits,
                Some(Reason::LegalObligation),
            )?)
        })
        .unwrap();
    let text = serde_json::to_string(&entry).unwrap();
    assert!(!text.contains(&who.reference.to_string()));
    assert!(!text.contains(&who.subject.player.to_string()));
    if let Some(account) = who.account {
        assert!(!text.contains(&account.to_string()));
    }
    restored
        .write(|tx| tx.put(REPLAY, &job.to_string(), &entry, Some(0)))
        .unwrap();
    job
}

#[test]
fn a_backup_during_a_live_world_erasure_finishes_the_original_handoff_on_restore()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_ops::privacy::WORLD_ERASURES;
    use atoll_store::backup::{BackupOptions, RecoveryKey, Repository, checkpoint_digest};
    use std::fs;

    let root = tempfile::tempdir()?;
    let source = Store::open(root.path().join("source"))?;
    let network = NetworkId::generate();
    let (who, _) = login(&source, network, 1, "Fixture");
    let player = who.subject.player.to_string();
    let instance = format!("node/dev/instances/{}/data", InstanceId::generate());
    let data = source.data_dir().join(&instance);
    let world = data.join("world");
    let control = world.join(".atoll");
    let checkpoint = control.join("checkpoints/staging");
    fs::create_dir_all(&checkpoint)?;
    fs::write(
        source.data_dir().join("node/identity.json"),
        serde_json::to_vec(&("local", network, atoll_types::NodeId::generate(), "dev"))?,
    )?;
    let file = "atoll-furniture.json";
    let furniture = serde_json::to_vec(&json!({"format":"atoll:furniture-world/v1",
        "pieces":[{"owner":player, "cell":[1,2,3], "stage":{"kind":"ready"}}]}))?;
    fs::write(world.join(file), &furniture)?;
    fs::write(checkpoint.join(file), &furniture)?;
    let digest = checkpoint_digest(&checkpoint)?;
    fs::rename(&checkpoint, checkpoint.with_file_name(&digest))?;
    fs::write(
        control.join("CURRENT"),
        format!("generation = 1\ndigest = \"{digest}\"\n"),
    )?;
    fs::write(control.join("generation"), "1")?;
    let writer = fs::File::create(data.join(".atoll.lock"))?;
    writer.lock()?;

    let job = JobId::generate();
    let key = source.erasure_key()?;
    let registry = Registry::default();
    let now = Timestamp::now();
    let mounts = super::super::world::prepare(&source, network)?;
    source.write(|tx| {
        let mut limits = Retention::load(tx, now)?;
        limits.mounts = Some(mounts);
        limits.record_holds(&key);
        let entry = decision(&registry, &key, tx, who, job, &limits, None)?;
        files::schedule_backup_expiry(tx, job, &entry)?;
        Ok(())
    })?;
    super::super::world::finish_erasures(&source, now)?;
    assert!(source.read(|tx| tx.get(WORLD_ERASURES, &job))?.is_some());
    let recovery = RecoveryKey::generate()?;
    let repo = Repository::init(root.path().join("repo"), &recovery.recipient())?;
    let generation = source.backup(
        &repo,
        &BackupOptions {
            dedup_key: [7; 32].into(),
            max_bytes: None,
            created_at: None,
        },
    )?;
    let target = root.path().join("restored");
    let report = repo.restore(Some(&generation.id), &recovery, &target)?;
    assert_eq!(report.erasures_staged, 1);
    let restored = Store::open(&target)?;
    let save = target.join(instance).join("world").join(file);
    assert!(fs::read_to_string(&save)?.contains(&player));
    assert_eq!(registry.replay(&restored)?, 1);
    assert!(!fs::read_to_string(&save)?.contains(&player));
    assert!(restored.read(|tx| tx.get(WORLD_ERASURES, &job))?.is_none());
    assert_eq!(restored.read(|tx| tx.scan(files::BACKUPS))?.len(), 1);
    assert_eq!(registry.replay(&restored)?, 0);
    assert!(fs::read_to_string(world.join(file))?.contains(&player));
    drop(writer);
    Ok(())
}

#[test]
fn damaged_instructions_block_world_changes_and_cleanup_survives_the_final_commit() {
    let root = tempfile::tempdir().unwrap();
    let source = Store::open(root.path().join("source")).unwrap();
    let (who, session) = login(&source, NetworkId::generate(), 1, "Fixture");
    let restored = snapshot(&source, &root);
    let job = stage(&source, &restored, who, Timestamp::now()).to_string();
    let original = restored
        .write(|tx| {
            let row = tx.get(REPLAY, &job)?.unwrap();
            let mut damaged = row.value.clone();
            damaged.replay.as_mut().unwrap()["player"] = json!("0".repeat(64));
            tx.put(REPLAY, &job, &damaged, Some(row.version))?;
            Ok(row.value)
        })
        .unwrap();
    let registry = Registry::default();
    let error = registry.replay(&restored).unwrap_err();
    assert!(error.message.contains("the decision"));
    assert!(
        Authenticator::new(restored.clone())
            .player_context(&session)
            .is_ok()
    );
    restored
        .write(|tx| tx.put(REPLAY, &job, &original, None))
        .unwrap();

    let blocked = restored.data_dir().join("blobs/private-exports");
    std::fs::create_dir_all(blocked.parent().unwrap()).unwrap();
    std::fs::write(&blocked, b"blocked").unwrap();
    assert!(
        registry
            .replay(&restored)
            .unwrap_err()
            .message
            .contains("private exports")
    );
    std::fs::remove_file(blocked).unwrap();
    restored
        .read(|tx| {
            assert!(tx.get(REPLAY, &job)?.is_none());
            assert!(tx.get(CLEANUP, &())?.is_some());
            Ok(())
        })
        .unwrap();
    drop(restored);
    let restored = Store::open(root.path().join("restored")).unwrap();
    assert_eq!(registry.replay(&restored).unwrap(), 0);
    assert!(restored.read(|tx| tx.get(CLEANUP, &())).unwrap().is_none());
    assert!(
        Authenticator::new(restored)
            .player_context(&session)
            .is_err()
    );
}

#[test]
fn a_missing_reverse_index_cannot_hide_a_restored_profile() {
    const REFERENCES: Table<(NetworkId, atoll_types::players::PlayerRef), PlayerId> =
        Table::new("players.references", 1);

    let root = tempfile::tempdir().unwrap();
    let source = Store::open(root.path().join("source")).unwrap();
    let network = NetworkId::generate();
    let (who, session) = login(&source, network, 1, "Fixture");
    let restored = snapshot(&source, &root);
    let job = stage(&source, &restored, who, Timestamp::now()).to_string();
    let index = (network, who.reference);
    restored
        .write(|tx| tx.delete(REFERENCES, &index, None))
        .unwrap();
    let registry = Registry::default();
    let error = registry.replay(&restored).unwrap_err();
    assert!(error.message.contains("restored directory"));
    assert!(restored.read(|tx| tx.get(REPLAY, &job)).unwrap().is_some());
    restored
        .write(|tx| tx.put(REFERENCES, &index, &who.subject.player, Some(0)))
        .unwrap();
    assert_eq!(registry.replay(&restored).unwrap(), 1);
    assert!(
        Authenticator::new(restored)
            .player_context(&session)
            .is_err()
    );
}

#[test]
fn failed_owner_rolls_back_one_decision_and_restart_resumes_at_that_decision() {
    let root = tempfile::tempdir().unwrap();
    let source = Store::open(root.path().join("source")).unwrap();
    let network = NetworkId::generate();
    let (first, session_a) = login(&source, network, 1, "First");
    let (second, session_b) = login(&source, network, 2, "Second");
    let (_, elsewhere) = login(&source, NetworkId::generate(), 2, "Second");
    let restored = snapshot(&source, &root);
    let now = Timestamp::now();
    // A backwards clock must not reverse the committed decisions.
    let a = stage(&source, &restored, first, now);
    let b = stage(
        &source,
        &restored,
        second,
        now.checked_sub(days(1)).unwrap(),
    );
    let mut interrupted = Registry::default();
    // Fail after player and session deletion, just before publication.
    let last = interrupted
        .sources
        .iter_mut()
        .find(|s| s.name == "operations")
        .unwrap();
    last.erase = |tx, who, _, job| {
        atoll_ops::privacy::erase_derived(
            tx,
            (who.subject.network, who.subject.player),
            who.reference,
            who.account,
            job,
        )?;
        if who.subject.player.0.as_u128() == 2 {
            return Err(ApiError::new(
                ErrorCode::Internal,
                who.reference.to_string(),
            ));
        }
        Ok(())
    };
    let error = interrupted.replay(&restored).unwrap_err();
    assert!(error.message.contains("operations"));
    assert!(error.message.contains("1 of 2"));
    assert!(!error.message.contains(&second.reference.to_string()));
    restored
        .read(|tx| {
            assert!(tx.get(REPLAY, &a.to_string())?.is_none());
            assert!(tx.get(REPLAY, &b.to_string())?.is_some());
            assert!(tx.get(files::BACKUPS, &a)?.is_some());
            assert!(tx.get(files::BACKUPS, &b)?.is_none());
            assert!(tx.get(CLEANUP, &())?.is_some());
            Ok(())
        })
        .unwrap();
    drop(restored);

    let restored = Store::open(root.path().join("restored")).unwrap();
    let auth = Authenticator::new(restored.clone());
    assert!(auth.player_context(&session_a).is_err());
    assert!(auth.player_context(&session_b).is_ok());
    let registry = Registry::default();
    let count = registry.replay(&restored).unwrap();
    assert_eq!(count, 1);
    assert!(auth.player_context(&session_b).is_err());
    assert!(auth.player_context(&elsewhere).is_ok());
    let tail = restored
        .read(|tx| {
            assert!(tx.scan(REPLAY)?.is_empty());
            assert!(tx.get(CLEANUP, &())?.is_none());
            assert_eq!(tx.scan(files::BACKUPS)?.len(), 2);
            tx.outbox_tail()
        })
        .unwrap();
    assert_eq!(registry.replay(&restored).unwrap(), 0);
    assert_eq!(restored.read(|tx| tx.outbox_tail()).unwrap(), tail);
}

fn ban(
    source: &Store,
    who: Target,
    at: Timestamp,
) -> (atoll_types::moderation::SanctionId, AccountId) {
    use atoll_moderation::decisions::{self, Confirmation, NetworkPolicy, RoleLimits};
    use atoll_types::{
        CaseId,
        moderation::{Explanation, SanctionKind, SanctionScope},
        sanctions::Issue,
    };
    let issuer = AccountId::generate();
    let reviewer = AccountId::generate();
    let network = who.subject.network;
    let input = Issue {
        subject: who.reference,
        expected_revision: 0,
        case_id: CaseId::generate(),
        reason: "Private rationale".into(),
        address: None,
        kind: SanctionKind::Ban,
        scope: SanctionScope::Network,
        explanation: Explanation::plain("Private explanation"),
        starts_at: at,
        expires_at: Some(
            at.checked_add(std::time::Duration::from_secs(3600))
                .unwrap(),
        ),
    };
    source
        .write(|tx| {
            let policy = NetworkPolicy {
                staff: [issuer, reviewer]
                    .map(|id| (id, RoleLimits::network(2, 3600)))
                    .into(),
                bindings: Default::default(),
            };
            decisions::configure(tx, network, &policy, 0)?;
            let receipt = decisions::commit(
                tx,
                network,
                Confirmation {
                    requester: issuer,
                    reviewer: issuer,
                    permanent: false,
                },
                decisions::Change::Issue(&input),
                at,
            )?;
            Ok((receipt.id, reviewer))
        })
        .unwrap()
}

#[test]
fn replay_removes_a_lifted_ban_its_decided_appeal_and_the_closed_case() {
    use atoll_moderation::{
        appeals,
        decisions::{self, Confirmation},
        privacy::resume_reference,
    };
    use atoll_types::sanctions::Explain;

    let root = tempfile::tempdir().unwrap();
    let source = Store::open(root.path().join("source")).unwrap();
    let network = NetworkId::generate();
    let (who, _) = login(&source, network, 1, "Fixture");
    let at = Timestamp::now();
    let (id, reviewer) = ban(&source, who, at);
    let (appeal, case) = source
        .write(|tx| {
            let appeal = appeals::file(
                tx,
                network,
                who.reference,
                id,
                "Review",
                appeals::Via::Web,
                at,
            )?;
            let case = appeals::get(tx, network, appeal.id)?.case_id;
            Ok((appeal.id, case))
        })
        .unwrap();
    let restored = snapshot(&source, &root);
    source
        .write(|tx| {
            let revision = cases::get(tx, network, case)?.revision;
            let claimed = cases::edit(tx, network, case, revision, reviewer, Edit::Claim, at)?;
            appeals::decide(
                tx,
                network,
                Confirmation {
                    requester: reviewer,
                    reviewer,
                    permanent: false,
                },
                &appeals::Decide {
                    id: appeal,
                    expected_revision: claimed.revision,
                    outcome: appeals::Outcome::Lift,
                    reason: "Approved".into(),
                    response: "Lifted".into(),
                },
                at,
            )?;
            Ok(())
        })
        .unwrap();
    stage(&source, &restored, who, at);
    let registry = Registry::default();
    assert_eq!(registry.replay(&restored).unwrap(), 1);
    restored
        .write(|tx| {
            assert!(appeals::get(tx, network, appeal).is_err());
            assert!(cases::get(tx, network, case).is_err());
            assert!(decisions::explain(tx, network, Explain { id }).is_err());
            assert!(resume_reference(tx, network, who.subject.player, at)?.is_none());
            Ok(())
        })
        .unwrap();
    assert!(
        restored
            .read(|tx| Ok(registry.report(tx, at)?.protected))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn the_legal_hold_survives_replay_and_the_end_of_enforcement() {
    let root = tempfile::tempdir().unwrap();
    let source = Store::open(root.path().join("source")).unwrap();
    let network = NetworkId::generate();
    let (who, _) = login(&source, network, 1, "Fixture");
    let at = Timestamp::now();
    let (id, _) = ban(&source, who, at);
    let restored = snapshot(&source, &root);
    let review = at.checked_add(days(30)).unwrap();
    let independent = source
        .write(|tx| {
            let limits = Retention::load(tx, at)?;
            Ok(limits.protect(
                tx,
                "sanctions",
                &(network, id),
                Grounds::LegalObligation,
                review,
                None,
            )?)
        })
        .unwrap();
    stage(&source, &restored, who, at);
    let registry = Registry::default();
    assert_eq!(registry.replay(&restored).unwrap(), 1);
    let holds = |now| {
        restored
            .read(|tx| {
                Ok(registry
                    .report(tx, now)?
                    .protected
                    .into_iter()
                    .filter(|item| item.source == "sanctions")
                    .collect::<Vec<_>>())
            })
            .unwrap()
    };
    assert_eq!(holds(at).len(), 2);
    let later = at.checked_add(days(2)).unwrap();
    registry.maintain(&restored, later).unwrap();
    let surviving = holds(later);
    assert_eq!(surviving.len(), 1);
    assert_eq!(surviving[0].id, independent);
    assert_eq!(surviving[0].review_at, review);
}

#[test]
fn decisions_restore_only_matching_evidence_holds_with_their_original_deadlines() {
    let root = tempfile::tempdir().unwrap();
    let source = Store::open(root.path().join("source")).unwrap();
    let network = NetworkId::generate();
    let (who, _) = login(&source, network, 1, "Fixture");
    let staff = AccountId::generate();
    let now = Timestamp::now();
    let at = now.checked_sub(days(4)).unwrap();
    let resolved = || {
        source
            .write(|tx| {
                let id = cases::open(
                    tx,
                    network,
                    staff,
                    who.reference,
                    "Review".into(),
                    &["fixture evidence".into()],
                    at,
                )?
                .case_id;
                let revision = cases::get(tx, network, id)?.revision;
                let claimed = cases::edit(tx, network, id, revision, staff, Edit::Claim, at)?;
                cases::edit(
                    tx,
                    network,
                    id,
                    claimed.revision,
                    staff,
                    Edit::Resolve(Resolution::NoAction, "Reviewed".into()),
                    at,
                )?;
                Ok(id)
            })
            .unwrap()
    };
    let (kept, expired, renewed, removed) = (resolved(), resolved(), resolved(), resolved());
    let restored = snapshot(&source, &root);
    let later = resolved();
    let review = now.checked_add(days(2)).unwrap();
    let end = now.checked_sub(days(1)).unwrap();
    let (held, renew) = source
        .write(|tx| {
            let limits = Retention::load(tx, at)?;
            let hold = |tx: &mut WriteTx, id, review, until| {
                limits.protect(
                    tx,
                    "cases",
                    &(network, id),
                    Grounds::LegalObligation,
                    review,
                    until,
                )
            };
            hold(tx, expired, end, Some(end))?;
            hold(tx, later, review, None)?;
            Ok((
                hold(tx, kept, review, None)?,
                hold(tx, renewed, end, Some(end))?,
            ))
        })
        .unwrap();
    let erased = now.checked_sub(days(2)).unwrap();
    let job = stage(&source, &restored, who, erased);
    let registry = Registry::default();
    assert_eq!(registry.replay(&restored).unwrap(), 1);
    restored
        .read(|tx| {
            assert!(cases::get(tx, network, kept)?.has_evidence());
            for pending in [expired, renewed] {
                assert!(cases::get(tx, network, pending)?.has_evidence());
            }
            for gone in [removed, later] {
                assert!(cases::get(tx, network, gone).is_err());
            }
            let report = registry.report(tx, now)?;
            let cases: Vec<_> = report
                .protected
                .iter()
                .filter(|h| h.source == "cases")
                .collect();
            assert_eq!(cases.len(), 3);
            let kept = cases.iter().find(|h| h.id == held).unwrap();
            assert!(kept.reason == Grounds::LegalObligation);
            assert_eq!(kept.review_at, review);
            assert!(cases.iter().any(|h| h.id == renew && h.until == Some(end)));
            let expiry = tx.get(files::BACKUPS, &job)?.unwrap().value;
            assert_eq!(expiry.erased_at, erased);
            assert_eq!(expiry.expire_at, erased.checked_add(days(30)).unwrap());
            Ok(())
        })
        .unwrap();
    let deadline = restored
        .read(super::super::restore_review_until)
        .unwrap()
        .unwrap();
    assert!(deadline >= now.checked_add(days(1)).unwrap());
    restored
        .write(|tx| {
            Ok(super::super::retention::change(
                tx,
                atoll_ops::privacy::Change::Renew {
                    id: renew,
                    reason: Grounds::LegalObligation,
                    review_at: review,
                },
            )?)
        })
        .unwrap();
    registry
        .maintain(
            &restored,
            deadline
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap(),
        )
        .unwrap();
    restored
        .read(|tx| {
            assert!(cases::get(tx, network, expired)?.has_evidence());
            Ok(())
        })
        .unwrap();
    registry.maintain(&restored, deadline).unwrap();
    restored
        .read(|tx| {
            assert!(cases::get(tx, network, expired).is_err());
            assert!(cases::get(tx, network, renewed)?.has_evidence());
            Ok(())
        })
        .unwrap();
}

#[test]
fn even_an_empty_replay_starts_one_durable_review_period() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .write(|tx| tx.put(REVIEW_PENDING, &(), &(), None))
        .unwrap();
    let mut registry = Registry::default();
    registry.sources[0].retain = |_, _| Err(unavailable());
    assert_eq!(registry.replay(&store).unwrap(), 0);
    let until = store
        .read(super::super::restore_review_until)
        .unwrap()
        .unwrap();
    drop(store);
    let store = Store::open(root.path()).unwrap();
    assert_eq!(registry.replay(&store).unwrap(), 0);
    assert_eq!(
        store.read(super::super::restore_review_until).unwrap(),
        Some(until)
    );
    registry.maintain(&store, Timestamp::now()).unwrap();
    assert!(registry.maintain(&store, until).is_err());
}

#[test]
fn a_restored_backup_revives_no_staff_session() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let password = atoll_types::OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = auth.login("owner", &password, "test").unwrap();
    let signed_in = || auth.authenticate(&session.token, atoll_ops::PrincipalKind::Staff, None);
    let registry = Registry::default();
    registry.replay(&store).unwrap();
    signed_in().unwrap();
    store
        .write(|tx| tx.put(REVIEW_PENDING, &(), &(), None))
        .unwrap();
    registry.replay(&store).unwrap();
    assert!(signed_in().is_err());
    // The password is the one of the backup, and later starts end nothing.
    let session = auth.login("owner", &password, "test").unwrap();
    registry.replay(&store).unwrap();
    auth.authenticate(&session.token, atoll_ops::PrincipalKind::Staff, None)
        .unwrap();
}

#[test]
fn a_demoted_owner_predating_the_player_is_erased_but_the_bootstrap_owner_is_protected() {
    let root = tempfile::tempdir().unwrap();
    let source = Store::open(root.path().join("source")).unwrap();
    let network = NetworkId::generate();
    let (_, other) = login(&source, network, 2, "Other");
    let id = AccountId::generate();
    let account = Account {
        id,
        handle: "fixture".into(),
        display_name: "Fixture".into(),
        state: AccountState::Active,
        created_at: Timestamp::now(),
        last_login: None,
        assignments: vec![crate::Assignment {
            role: "owner".into(),
            scope: None,
        }],
        password_expires_at: None,
        password_made_by: None,
    };
    source
        .write(|tx| {
            tx.put(accounts::ACCOUNTS, &id, &account, Some(0))?;
            tx.put(accounts::HANDLES, &account.handle, &id, Some(0))?;
            Ok(())
        })
        .unwrap();
    let draft = Kraken::new(source.clone(), network)
        .create_draft("dev", "Draft", id)
        .unwrap();
    let restored = snapshot(&source, &root);
    source
        .write(|tx| {
            assert!(accounts::privacy::erasable(tx, id).is_err());
            let mut demoted = account.clone();
            demoted.assignments.clear();
            tx.put(accounts::ACCOUNTS, &id, &demoted, None)?;
            Ok(())
        })
        .unwrap();
    let (mut who, _) = login(&source, network, 1, "Fixture");
    who.account = Some(id);
    stage(&source, &restored, who, Timestamp::now());
    const BOOTSTRAP: Table<(), AccountId> = Table::new("auth.bootstrap", 1);
    restored
        .write(|tx| tx.put(BOOTSTRAP, &(), &id, None))
        .unwrap();
    assert!(Registry::default().replay(&restored).is_err());
    restored
        .write(|tx| {
            assert!(tx.get(accounts::ACCOUNTS, &id)?.is_some());
            tx.delete(BOOTSTRAP, &(), None)
        })
        .unwrap();
    let replayed = Registry::default().replay(&restored).unwrap();
    assert_eq!(replayed, 1);
    assert!(
        Authenticator::new(restored.clone())
            .player_context(&other)
            .is_ok()
    );
    restored
        .read(|tx| {
            assert!(tx.get(accounts::ACCOUNTS, &id)?.is_none());
            assert!(tx.get(accounts::HANDLES, &account.handle)?.is_none());
            assert!(!atoll_kraken::privacy::discover(tx, id)?);
            assert!(atoll_chat::privacy::erased(tx, network)?.is_empty());
            Ok(())
        })
        .unwrap();
    assert_eq!(
        Kraken::new(restored, network)
            .draft(draft.id)
            .unwrap()
            .status,
        DraftStatus::Discarded
    );
}

// Bypass destructors with an open redb write transaction. The first
// decision is durable, the second has already run the player owner, and
// neither the runner nor the store gets to perform an orderly shutdown.
#[test]
fn abrupt_exit_during_replay_preserves_only_complete_decisions() {
    use std::process::{self, Command};

    const CHILD: &str = "ATOLL_TEST_ERASURE_REPLAY_CHILD";
    const EXIT: i32 = 62;
    if std::env::var_os(CHILD).is_some() {
        let store = Store::open(".").unwrap();
        let mut registry = Registry::default();
        let operations = registry
            .sources
            .iter_mut()
            .find(|s| s.name == "operations")
            .unwrap();
        operations.erase = |tx, who, _, job| {
            atoll_ops::privacy::erase_derived(
                tx,
                (who.subject.network, who.subject.player),
                who.reference,
                who.account,
                job,
            )?;
            if who.subject.player.0.as_u128() == 2 {
                process::exit(EXIT);
            }
            Ok(())
        };
        registry.replay(&store).unwrap();
        panic!("replay never reached the interruption point");
    }

    let root = tempfile::tempdir().unwrap();
    let source = Store::open(root.path().join("source")).unwrap();
    let network = NetworkId::generate();
    let (a, first) = login(&source, network, 1, "First");
    let (b, second) = login(&source, network, 2, "Second");
    let restored = snapshot(&source, &root);
    let at = Timestamp::now();
    stage(&source, &restored, a, at.checked_sub(days(1)).unwrap());
    let pending = stage(&source, &restored, b, at);
    drop(restored);

    let path = root.path().join("restored");
    let child = Command::new(std::env::current_exe().unwrap())
        .current_dir(&path)
        .args([
            "--exact",
            "privacy::replay::tests::abrupt_exit_during_replay_preserves_only_complete_decisions",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert_eq!(child.status.code(), Some(EXIT), "{child:?}");

    let store = Store::open(path).unwrap();
    let auth = Authenticator::new(store.clone());
    assert!(auth.player_context(&first).is_err());
    assert!(auth.player_context(&second).is_ok());
    let rows = store.read(|tx| tx.scan(REPLAY)).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, pending.to_string());
    let registry = Registry::default();
    assert_eq!(registry.replay(&store).unwrap(), 1);
    assert!(auth.player_context(&second).is_err());
    assert_eq!(registry.replay(&store).unwrap(), 0);
}
