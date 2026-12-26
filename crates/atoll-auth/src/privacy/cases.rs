//! Map the report and case lifecycle to the installation's retention policy.
//! Preserved snapshots follow `policy.evidence`, counted from resolution.
//! The rest of the case record follows `policy.audit`.

use atoll_moderation::cases::privacy::{self as owner, Key, Protection};
use atoll_ops::{assist, privacy::Grounds};
use atoll_types::ApiError;
use serde_json::Value;

use super::{
    Disposition, Retention, Source, Target, handlers::project_rows, retention::days, unavailable,
};

pub(super) const NAME: &str = "cases";

fn subject(who: Target) -> owner::Subject {
    owner::Subject {
        network: who.subject.network,
        player: who.subject.player,
        reference: who.reference,
        account: who.account,
    }
}

fn protection(limits: &Retention, key: Key) -> Result<Protection, ApiError> {
    Ok(match limits.disposition(NAME, &key)? {
        Disposition::Ordinary => Protection::Ordinary,
        Disposition::Protected => Protection::Held,
        Disposition::Purge => Protection::Pending,
    })
}

pub(super) fn source() -> Source {
    Source {
        name: NAME,
        tables: owner::TABLES,
        discover: |tx, who| owner::discover(tx, subject(who)),
        export: |tx, who, limits| {
            let rows = owner::export(
                tx,
                subject(who),
                limits.cutoff(limits.policy.audit)?,
                |key| protection(limits, key),
            )?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| project_rows(rows, &["role", "at", "created_at", "status", "reason"]),
        erase: |tx, who, limits, _| {
            let outcome = owner::erase_with(
                tx,
                subject(who),
                limits.now,
                |key| protection(limits, key),
                |key, proposed| limits.action(NAME, &key, proposed),
            )?;
            // An unresolved case still needs its record. Review it monthly.
            for key in outcome.deferred {
                if limits.disposition(NAME, &key)? != Disposition::Ordinary {
                    continue;
                }
                let review = limits.now.checked_add(days(30)).ok_or_else(unavailable)?;
                limits.protect(tx, NAME, &key, Grounds::ActiveCase, review, None)?;
            }
            for key in outcome.removed {
                // A summary of the case may retell what the subject wrote.
                assist::erase_case(tx, key.0, key.1)?;
                limits.complete(tx, NAME, &key)?;
            }
            Ok(())
        },
        preview: |tx, limits| {
            owner::preview(
                tx,
                limits.now,
                limits.cutoff(limits.policy.evidence)?,
                limits.cutoff(limits.policy.audit)?,
                limits.cutoff(limits.policy.staff_notes)?,
                |key| protection(limits, key),
            )
        },
        retain: |tx, limits| {
            let swept = owner::retain(
                tx,
                limits.now,
                limits.cutoff(limits.policy.evidence)?,
                limits.cutoff(limits.policy.audit)?,
                limits.cutoff(limits.policy.staff_notes)?,
                |key| protection(limits, key),
            )?;
            for key in swept.cases_deleted.iter().chain(&swept.evidence_erased) {
                assist::erase_case(tx, key.0, key.1)?;
            }
            for key in &swept.cases_deleted {
                limits.complete(tx, NAME, key)?;
            }
            Ok(swept.len())
        },
    }
}

#[test]
fn releasing_an_open_case_preserves_the_pending_erasure_until_resolution() -> atoll_store::Result<()>
{
    use super::{Registry, retention};
    use atoll_moderation::cases::{self, Edit, Resolution};
    use atoll_ops::privacy::Change;
    use atoll_store::{Storage, Store};
    use atoll_types::{AccountId, NetworkId, Timestamp, players::PlayerRef};

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let staff = AccountId::generate();
    let now = Timestamp::now();
    let (key, id) = store.write(|tx| {
        let case = cases::open(
            tx,
            network,
            staff,
            PlayerRef::generate(),
            "Report".into(),
            &[],
            now,
        )?;
        let key = (network, case.case_id);
        let limits = Retention::load(tx, now)?;
        let review = now.checked_add(days(30)).unwrap();
        let id = limits.protect(tx, NAME, &key, Grounds::ActiveCase, review, None)?;
        Ok((key, id))
    })?;
    store.write(|tx| {
        Ok(retention::change(
            tx,
            Change::Release {
                id,
                expected_revision: 1,
            },
        )?)
    })?;
    let registry = Registry::default();
    registry.maintain(&store, now)?;
    let later = now.checked_add(days(1)).unwrap();
    store.write(|tx| {
        let limits = Retention::load(tx, later)?;
        assert!(limits.disposition(NAME, &key)? == Disposition::Purge);
        for change in [
            Edit::Claim,
            Edit::Resolve(Resolution::NoAction, "Done".into()),
        ] {
            let revision = cases::get(tx, network, key.1)?.revision;
            cases::edit(tx, network, key.1, revision, staff, change, later)?;
        }
        Ok(())
    })?;
    registry.maintain(&store, later)?;
    store.read(|tx| {
        assert!(cases::get(tx, network, key.1).is_err());
        let limits = Retention::load(tx, later)?;
        assert!(limits.disposition(NAME, &key)? == Disposition::Ordinary);
        Ok(())
    })
}
