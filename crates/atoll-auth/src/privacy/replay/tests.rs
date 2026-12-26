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
    let entry = source
        .write(|tx| {
            let mut limits = Retention::load(tx, at)?;
            limits.record_holds();
            let registry = Registry::default();
            registry.erase(tx, who, &limits, job).unwrap();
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
    let mut ran = false;
    let error = registry
        .replay(&restored, |_, _| {
            ran = true;
            Ok(())
        })
        .unwrap_err();
    assert!(!ran);
    assert!(error.message.contains("the decision"));
    assert!(
        Authenticator::new(restored.clone())
            .player_context(&session)
            .is_ok()
    );
    restored
        .write(|tx| tx.put(REPLAY, &job, &original, None))
        .unwrap();

    let mut failing = Registry::default();
    failing.sources[0].retain = |_, _| Err(unavailable());
    assert!(failing.replay(&restored, |_, _| Ok(())).is_err());
    restored
        .read(|tx| {
            assert!(tx.get(REPLAY, &job)?.is_none());
            assert!(tx.get(CLEANUP, &())?.is_some());
            Ok(())
        })
        .unwrap();
    drop(restored);
    let restored = Store::open(root.path().join("restored")).unwrap();
    assert_eq!(
        registry
            .replay(&restored, |_, _| Err(unavailable()))
            .unwrap(),
        0
    );
    assert!(restored.read(|tx| tx.get(CLEANUP, &())).unwrap().is_none());
    assert!(
        Authenticator::new(restored)
            .player_context(&session)
            .is_err()
    );
}

#[test]
fn a_running_nodes_file_queue_only_keeps_the_scoped_player_selector() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    std::fs::create_dir_all(root.path().join("node/dev/instances")).unwrap();
    let network = NetworkId::generate();
    let (who, _) = login(&store, network, 1, "Fixture");
    let job = JobId::generate();
    let registry = Registry::default();
    store
        .write(|tx| {
            let mut limits = Retention::current(tx)?;
            limits.record_holds();
            record(
                &registry,
                &store,
                tx,
                who,
                job,
                &limits,
                Some(Reason::SubjectRequest),
            )?;
            let files = tx.get(FILE_ERASURES, &job.to_string())?.unwrap().value;
            let expiry = tx.get(files::BACKUPS, &job)?.unwrap().value;
            assert_eq!(files.erased_at, expiry.erased_at);
            assert_eq!(files.expire_at, expiry.expire_at);
            assert!(files.generations.is_none());
            let player = player_digest(&store.erasure_key()?, network, who.subject.player);
            let key = store.erasure_key()?;
            let winners = vec![key.digest("winner", &format!("{network}/fixture"))];
            let material = serde_json::to_string(&(1u8, network, &player, &winners)).unwrap();
            assert_eq!(
                files.replay,
                Some(json!({
                    "version":1, "network":network, "player":player,
                    "winners":winners, "key_check":key.digest("file-selector", &material)
                }))
            );
            Ok(())
        })
        .unwrap();
    let auth = Authenticator::new(store.clone());
    let back = || {
        auth.player_login(
            who.subject,
            Profile {
                name: "Fixture".into(),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "lobby".into(),
            },
        )
    };
    assert!(matches!(back(), Err(e) if e.code == ErrorCode::Unavailable));
    login(&store, NetworkId::generate(), 1, "Fixture");
    login(&store, network, 2, "Other");
    store
        .write(|tx| tx.delete(FILE_ERASURES, &job.to_string(), None))
        .unwrap();
    assert!(back().is_ok());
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
    let error = registry
        .replay(&restored, |_, _| unreachable!())
        .unwrap_err();
    assert!(error.message.contains("restored directory"));
    assert!(restored.read(|tx| tx.get(REPLAY, &job)).unwrap().is_some());
    restored
        .write(|tx| tx.put(REFERENCES, &index, &who.subject.player, Some(0)))
        .unwrap();
    assert_eq!(registry.replay(&restored, |_, _| Ok(())).unwrap(), 1);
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
    let a = stage(&source, &restored, first, now.checked_sub(days(1)).unwrap());
    let b = stage(&source, &restored, second, now);
    let mut interrupted = Registry::default();
    // Fail after player and session deletion, just before publication.
    let last = interrupted
        .sources
        .iter_mut()
        .find(|s| s.name == "operations")
        .unwrap();
    last.erase = |tx, who, _, job| {
        atoll_ops::privacy::erase_derived(tx, who.reference, who.account, job)?;
        if who.subject.player.0.as_u128() == 2 {
            return Err(ApiError::new(
                ErrorCode::Internal,
                who.reference.to_string(),
            ));
        }
        Ok(())
    };
    let error = interrupted.replay(&restored, |_, _| Ok(())).unwrap_err();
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
    let count = registry
        .replay(&restored, |matches, name| {
            assert!(matches(network, second.subject.player));
            assert!(!matches(network, first.subject.player));
            assert!(!matches(elsewhere.subject().network, second.subject.player));
            assert!(name(network, "second"));
            assert!(!name(elsewhere.subject().network, "Second"));
            Ok(())
        })
        .unwrap();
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
    assert_eq!(
        registry
            .replay(&restored, |_, _| Err(unavailable()))
            .unwrap(),
        0
    );
    assert_eq!(restored.read(|tx| tx.outbox_tail()).unwrap(), tail);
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
    let (kept, expired, removed) = (resolved(), resolved(), resolved());
    let restored = snapshot(&source, &root);
    let later = resolved();
    let review = now.checked_add(days(2)).unwrap();
    let end = now.checked_sub(days(1)).unwrap();
    let held = source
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
            Ok(hold(tx, kept, review, None)?)
        })
        .unwrap();
    let erased = now.checked_sub(days(2)).unwrap();
    let job = stage(&source, &restored, who, erased);
    let registry = Registry::default();
    assert_eq!(registry.replay(&restored, |_, _| Ok(())).unwrap(), 1);
    restored
        .read(|tx| {
            assert!(cases::get(tx, network, kept)?.has_evidence());
            for gone in [expired, removed, later] {
                assert!(cases::get(tx, network, gone).is_err());
            }
            let report = registry.report(tx, now)?;
            let cases: Vec<_> = report
                .protected
                .iter()
                .filter(|h| h.source == "cases")
                .collect();
            assert_eq!(cases.len(), 1);
            assert_eq!(cases[0].id, held);
            assert!(cases[0].reason == Grounds::LegalObligation);
            assert_eq!(cases[0].review_at, review);
            let expiry = tx.get(files::BACKUPS, &job)?.unwrap().value;
            assert_eq!(expiry.erased_at, erased);
            assert_eq!(expiry.expire_at, erased.checked_add(days(30)).unwrap());
            Ok(())
        })
        .unwrap();
}

#[test]
fn an_account_that_predates_the_player_is_erased_without_borrowing_another_profile() {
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
        assignments: vec![],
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
    let (mut who, _) = login(&source, network, 1, "Fixture");
    who.account = Some(id);
    stage(&source, &restored, who, Timestamp::now());
    let replayed = Registry::default()
        .replay(&restored, |matches, names| {
            assert!(matches(network, who.subject.player));
            assert!(!names(network, "Other"));
            Ok(())
        })
        .unwrap();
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
            atoll_ops::privacy::erase_derived(tx, who.reference, who.account, job)?;
            if who.subject.player.0.as_u128() == 2 {
                process::exit(EXIT);
            }
            Ok(())
        };
        registry.replay(&store, |_, _| Ok(())).unwrap();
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
    assert_eq!(registry.replay(&store, |_, _| Ok(())).unwrap(), 1);
    assert!(auth.player_context(&second).is_err());
    assert_eq!(registry.replay(&store, |_, _| unreachable!()).unwrap(), 0);
}
