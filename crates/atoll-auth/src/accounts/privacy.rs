//! Directory and interactive sessions. The installation owner is a bootstrap
//! invariant, so account erasure cannot be used to bypass owner protections.

use super::{ACCOUNTS, DIRECTORY, HANDLES, OWNER, PASSWORDS, is_owner};
use crate::{
    credentials::privacy::{BY_HASH_TABLE, CREDENTIAL_TABLE, Class::Sessions},
    forbidden,
};
use atoll_store::{ReadTransaction, WriteTransaction, WriteTx, parts};
use atoll_types::{AccountId, ApiError, NetworkId, Timestamp};
use serde_json::{Value, json};

pub(crate) const TABLES: &[&str] = &[
    ACCOUNTS.name,
    HANDLES.name,
    PASSWORDS.name,
    DIRECTORY.name,
    super::recipients::TABLE,
    OWNER.name,
    CREDENTIAL_TABLE,
    BY_HASH_TABLE,
    parts::SETS.name,
];

/// Installation approvals are tied to the account, even after sign-out.
/// Pin their IDs and generations during review. Never expose other networks'
/// part names or their checked files to someone requesting an archive.
pub(crate) fn installations(
    tx: &impl ReadTransaction,
    id: AccountId,
) -> Result<Vec<(NetworkId, u64, String)>, ApiError> {
    let subject = id.to_string();
    let mut found = Vec::new();
    tx.visit(parts::SETS, |network, row| {
        for (name, part) in row.value.parts {
            if part.issuer == subject {
                found.push((network, row.value.generation, name));
            }
        }
        Ok(())
    })?;
    Ok(found)
}

fn revoke_installations(tx: &mut WriteTx, id: AccountId) -> Result<(), ApiError> {
    let mut networks = std::collections::BTreeSet::new();
    for (network, _, _) in installations(tx, id)? {
        networks.insert(network);
    }
    let subject = id.to_string();
    for network in networks {
        let mut row = tx.get(parts::SETS, &network)?.ok_or_else(forbidden)?;
        for part in row.value.parts.values_mut() {
            if part.issuer == subject {
                part.issuer.clear();
            }
        }
        row.value.generation = row
            .value
            .generation
            .checked_add(1)
            .ok_or(atoll_store::Error::Exhausted)?;
        parts::save(tx, network, &row.value, row.version)?;
    }
    Ok(())
}

pub(crate) fn export(
    tx: &impl ReadTransaction,
    id: AccountId,
    now: Timestamp,
) -> Result<Option<Value>, ApiError> {
    let Some(row) = tx.get(ACCOUNTS, &id)? else {
        return Ok(None);
    };
    // Whitelist the account's own profile. Never serialize the password,
    // role scopes or a credential record into the exported document.
    let account = row.value;
    Ok(Some(json!({
        "handle": account.handle,
        "display_name": account.display_name,
        "state": account.state,
        "created_at": account.created_at,
        "last_login": account.last_login,
        "password_expires_at": account.password_expires_at,
        "sessions": Sessions.export(tx, id, now)?,
        "part_approvals": installations(tx, id)?.len(),
    })))
}

pub(crate) fn erasable(tx: &impl ReadTransaction, id: AccountId) -> Result<(), ApiError> {
    if tx.get(OWNER, &())?.is_some_and(|row| row.value == id)
        || tx
            .get(ACCOUNTS, &id)?
            .is_some_and(|row| is_owner(&row.value))
    {
        return Err(forbidden());
    }
    Ok(())
}

pub(crate) fn erase(tx: &mut WriteTx, id: AccountId, replay: bool) -> Result<(), ApiError> {
    if replay {
        // The signed approval postdates this snapshot's role assignments.
        // The immutable bootstrap identity is never eligible for erasure.
        if tx.get(OWNER, &())?.is_some_and(|row| row.value == id) {
            return Err(forbidden());
        }
    } else {
        erasable(tx, id)?;
    }
    Sessions.erase(tx, id)?;
    revoke_installations(tx, id)?;
    crate::players::privacy::erase_account_challenges(tx, id)?;
    tx.delete(PASSWORDS, &id, None)?;
    if let Some(row) = tx.get(ACCOUNTS, &id)? {
        super::recipients::forget(tx, &row.value)?;
        let handle = row.value.handle;
        if tx
            .get(HANDLES, &handle)?
            .is_some_and(|owner| owner.value == id)
        {
            tx.delete(HANDLES, &handle, None)?;
        }
        tx.delete(ACCOUNTS, &id, Some(row.version))?;
    }
    // Keep the password temporary after its issuer is gone.
    let mut invitations = Vec::new();
    tx.visit(ACCOUNTS, |other, mut row| {
        if row.value.password_made_by == Some(id) {
            row.value.password_made_by = None;
            invitations.push((other, row));
        }
        Ok(())
    })?;
    for (other, row) in invitations {
        tx.put(ACCOUNTS, &other, &row.value, Some(row.version))?;
    }
    if let Some(mut directory) = tx.get(DIRECTORY, &())?
        && directory.value.contains(&id)
    {
        directory.value.retain(|account| *account != id);
        tx.put(DIRECTORY, &(), &directory.value, Some(directory.version))?;
    }
    Ok(())
}

pub(crate) fn preview(tx: &impl ReadTransaction, now: Timestamp) -> Result<usize, ApiError> {
    Sessions.preview(tx, now)
}

pub(crate) fn retain(tx: &mut WriteTx, now: Timestamp) -> Result<usize, ApiError> {
    Sessions.retain(tx, now)
}

#[test]
fn erasure_revokes_only_the_installers_approvals_across_networks() -> atoll_store::Result<()> {
    use atoll_store::{BlobId, Storage, Store};

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let networks = [NetworkId::generate(), NetworkId::generate()];
    let release = BlobId::digest(b"release");
    let part = |id: AccountId| parts::InstalledPart {
        version: "1.0.0".into(),
        enabled: true,
        release,
        git: None,
        issuer: id.to_string(),
        grants: Default::default(),
        defines: Default::default(),
        listens: Default::default(),
        exports: Default::default(),
        requires: Default::default(),
        choices: Default::default(),
        offers: Default::default(),
        muted: Default::default(),
        recipes: Default::default(),
    };
    store.write(|tx| {
        let id = super::create(tx, "installer", "Installer", "", vec![], None)?;
        let other = super::create(tx, "second", "Second", "", vec![], None)?;
        for network in networks {
            let mut off = part(id);
            off.enabled = false;
            let set = parts::InstalledSet {
                generation: 1,
                parts: [
                    ("test.first".into(), part(id)),
                    ("test.second".into(), off),
                    ("test.third".into(), part(other)),
                ]
                .into(),
            };
            parts::save(tx, network, &set, 0)?;
        }
        let exported = export(tx, id, Timestamp::now())?.unwrap();
        assert_eq!(exported["part_approvals"], 4);
        assert!(!exported.to_string().contains("test.first"));
        erase(tx, id, false)?;
        assert!(installations(tx, id)?.is_empty());
        // Replaying the same erasure cannot revoke someone else's work.
        erase(tx, id, true)?;
        for network in networks {
            let set = tx.get(parts::SETS, &network)?.unwrap().value;
            assert_eq!(set.generation, 2);
            assert!(set.parts["test.first"].issuer.is_empty());
            assert!(set.parts["test.second"].issuer.is_empty());
            assert!(!set.parts["test.second"].enabled);
            assert_eq!(set.parts["test.first"].release, release);
            assert_eq!(set.parts["test.third"].issuer, other.to_string());
        }
        Ok(())
    })
}

#[test]
fn erasing_the_inviter_keeps_the_password_temporary() -> atoll_store::Result<()> {
    use super::{create, passwords};
    use atoll_store::{Storage, Store};

    for replay in [false, true] {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        store.write(|tx| {
            let maker = create(tx, "issuer", "Issuer", "", vec![], None)?;
            let now = Timestamp::now();
            let until = now
                .checked_add(std::time::Duration::from_secs(3600))
                .unwrap();
            let temp = passwords::Temporary { maker, until };
            let id = create(tx, "invitee", "Invitee", "", vec![], Some(temp))?;
            erase(tx, maker, replay)?;
            let row = tx.get(ACCOUNTS, &id)?.unwrap().value;
            assert_eq!(row.password_made_by, None);
            assert_eq!(row.password_expires_at, Some(until));
            assert!(passwords::usable(&row, now));
            assert!(!passwords::usable(&row, until));
            let role = crate::roles::role(tx, "viewer")?;
            assert!(passwords::check_maker(tx, &row, &role, None).is_err());
            Ok(())
        })?;
    }
    Ok(())
}
