//! Map moderation's decision lifecycle to the installation's review queue.
//! The sanction owns both ban-code indexes. Never export the nonce or hash.
//! Erasure revokes the code even if the sanction must stay in force. Sweep
//! unused and used codes after expiry or the one-day read-only lift receipt.

use atoll_moderation::appeals::web;
use atoll_moderation::privacy::{self as owner, Key, Protection};
use atoll_ops::privacy::Grounds;
use atoll_types::ApiError;
use serde_json::Value;

use super::{
    Disposition, Retention, Source, Target, handlers::project_rows, retention::days, unavailable,
};

pub(super) const NAME: &str = "sanctions";

fn subject(who: Target) -> owner::Subject {
    owner::Subject {
        network: who.subject.network,
        player: who.subject.player,
        reference: who.reference,
        account: who.account,
    }
}

// A case officer can preserve a decision independently of enforcement.
// Neither the end of a ban nor a review of the case may release both holds.
pub(super) fn enforcement(key: Key) -> (&'static str, Key) {
    ("enforcement", key)
}

fn protection(limits: &Retention, key: Key) -> Result<Protection, ApiError> {
    let case = limits.disposition(NAME, &key)?;
    let binding = enforcement(key);
    let restriction = limits.disposition(NAME, &binding)?;
    if case == Disposition::Protected {
        return Ok(Protection::Held);
    }
    Ok(match restriction {
        Disposition::Ordinary if case == Disposition::Ordinary => Protection::Ordinary,
        Disposition::Ordinary | Disposition::Purge => Protection::Pending,
        Disposition::Protected if limits.grounds(NAME, &binding)? == Some(Grounds::ActiveCase) => {
            Protection::Pending
        }
        Disposition::Protected => Protection::Held,
    })
}

#[test]
fn independent_case_preservation_outlives_the_enforcement_deadline() -> atoll_store::Result<()> {
    use atoll_store::{Storage, Store};
    use atoll_types::{NetworkId, Timestamp, moderation::SanctionId};

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let key = (NetworkId::generate(), SanctionId::generate());
    let now = Timestamp::now();
    let end = now.checked_add(days(1)).unwrap();
    let review = now.checked_add(days(2)).unwrap();
    store.write(|tx| {
        let limits = Retention::load(tx, now)?;
        limits.protect(
            tx,
            NAME,
            &enforcement(key),
            Grounds::ActiveCase,
            end,
            Some(end),
        )?;
        let limits = Retention::load(tx, now)?;
        assert!(protection(&limits, key)? == Protection::Pending);
        limits.protect(tx, NAME, &key, Grounds::ActiveCase, review, None)?;
        let limits = Retention::load(tx, end)?;
        assert!(protection(&limits, key)? == Protection::Held);
        Ok(())
    })
}

pub(super) fn source() -> Source {
    Source {
        name: NAME,
        tables: owner::TABLES.as_slice(),
        discover: |tx, who| owner::discover(tx, subject(who)),
        export: |tx, who, limits| {
            let rows = owner::export(
                tx,
                subject(who),
                limits.now,
                limits.cutoff(limits.policy.audit)?,
            )?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| {
            project_rows(
                rows,
                &["role", "kind", "starts_at", "expires_at", "decided_at"],
            )
        },
        erase: |tx, who, limits, _| {
            atoll_moderation::appeals::privacy::settle(tx, subject(who), limits.now)?;
            let outcome = owner::erase_with(
                tx,
                subject(who),
                limits.now,
                |key| protection(limits, key),
                |key, proposed| limits.action(NAME, &key, proposed),
            )?;
            for (key, until) in outcome.deferred {
                let binding = enforcement(key);
                if limits.disposition(NAME, &binding)? == Disposition::Protected {
                    continue;
                }
                let next = limits.now.checked_add(days(30)).ok_or_else(unavailable)?;
                let review = until.map_or(next, |end| end.min(next));
                limits.protect(tx, NAME, &binding, Grounds::ActiveCase, review, until)?;
            }
            for key in outcome.removed {
                limits.complete(tx, NAME, &key)?;
                limits.complete(tx, NAME, &enforcement(key))?;
            }
            Ok(())
        },
        preview: |tx, limits| {
            let codes = web::preview(tx, limits.now)?;
            let sanctions =
                owner::preview(tx, limits.now, limits.cutoff(limits.policy.audit)?, |key| {
                    protection(limits, key)
                })?;
            Ok(codes + sanctions)
        },
        retain: |tx, limits| {
            let codes = web::retain(tx, limits.now)?;
            let removed =
                owner::retain(tx, limits.now, limits.cutoff(limits.policy.audit)?, |key| {
                    protection(limits, key)
                })?;
            for key in &removed {
                limits.complete(tx, NAME, key)?;
                limits.complete(tx, NAME, &enforcement(*key))?;
            }
            Ok(codes + removed.len())
        },
    }
}

#[test]
fn a_held_ban_neither_exports_nor_preserves_a_players_erased_code() -> atoll_store::Result<()> {
    use crate::players::Subject;
    use atoll_moderation::decisions::{
        Change, Confirmation, NetworkPolicy, RoleLimits, commit, configure,
    };
    use atoll_ops::jobs::JobId;
    use atoll_store::{Storage, Store};
    use atoll_types::{
        AccountId, CaseId, NetworkId, PlayerId, Timestamp,
        moderation::{Explanation, SanctionKind, SanctionScope},
        players::PlayerRef,
        sanctions::Issue,
    };

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let now = Timestamp::now();
    let end = now.checked_add(days(1)).unwrap();
    let network = NetworkId::generate();
    let target = Target {
        subject: Subject {
            network,
            player: PlayerId(Default::default()),
        },
        reference: PlayerRef::generate(),
        account: None,
    };
    let staff = AccountId::generate();
    let ban = store.write(|tx| {
        let policy = NetworkPolicy {
            staff: [(staff, RoleLimits::network(2, 86400))].into(),
            bindings: Default::default(),
        };
        configure(tx, network, &policy, 0)?;
        let issue = Issue {
            case_id: CaseId::generate(),
            subject: target.reference,
            expected_revision: 0,
            reason: "Private".into(),
            explanation: Explanation::plain("Broken blocks"),
            kind: SanctionKind::Ban,
            scope: SanctionScope::Network,
            address: None,
            starts_at: now,
            expires_at: Some(end),
        };
        let confirmation = Confirmation {
            requester: staff,
            reviewer: staff,
            permanent: false,
        };
        let ban = commit(tx, network, confirmation, Change::Issue(&issue), now)?.id;
        Retention::load(tx, now)?.protect(
            tx,
            NAME,
            &(network, ban),
            Grounds::LegalObligation,
            now.checked_add(days(2)).unwrap(),
            None,
        )?;
        Ok(ban)
    })?;
    let issuer = web::Issuer::new(
        store.clone(),
        network,
        [13; 32],
        "https://play.example.org".into(),
    );
    let note = issuer.issue(target.reference, ban, now)?.unwrap();
    let (_, code) = note.split_once("Code: ").unwrap();
    let sanctions = source();
    store.read(|tx| {
        let limits = Retention::load(tx, now)?;
        let export = (sanctions.export)(tx, target, &limits)?.unwrap();
        assert_eq!(
            export,
            serde_json::json!([{
                "role": "subject", "kind": "ban", "starts_at": now, "expires_at": end
            }])
        );
        assert!(issuer.status(tx, code, "en", now)?.can_file);
        assert_eq!((sanctions.preview)(tx, &limits)?, 0);
        // Only the code would be swept at expiry, despite the legal hold.
        assert_eq!((sanctions.preview)(tx, &Retention::load(tx, end)?)?, 1);
        Ok(())
    })?;
    store.write(|tx| {
        let limits = Retention::load(tx, now)?;
        (sanctions.erase)(tx, target, &limits, JobId::generate())?;
        Ok(())
    })?;
    store.read(|tx| {
        assert!(issuer.status(tx, code, "en", now).is_err());
        assert_eq!(web::preview(tx, end)?, 0);
        assert!(owner::requires_enforcement(tx, now, |key| Ok(
            key == (network, ban)
        ))?);
        Ok(())
    })
}
