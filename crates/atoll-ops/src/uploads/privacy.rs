//! Pending file transfers. Completed map stages have only scope, a random
//! handle and a deadline. The upload worker collects unreferenced bytes.

use atoll_store::{ReadTransaction, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, Timestamp};
use serde_json::{Value, json};

use super::{FILES, FileUploadId, Pending};

/// Tables with account and session bindings.
pub const TABLES: &[&str] = &[FILES.name];

fn selected(
    tx: &impl ReadTransaction,
    matches: impl Fn(&Pending) -> bool,
) -> Result<Vec<FileUploadId>, ApiError> {
    let mut ids = Vec::new();
    tx.visit(FILES, |id, row| {
        if matches(&row.value) {
            ids.push(id);
        }
        Ok(())
    })?;
    Ok(ids)
}

/// Include expired files awaiting garbage collection.
pub fn discover(tx: &impl ReadTransaction, account: AccountId) -> Result<bool, ApiError> {
    let owner = account.to_string();
    Ok(!selected(tx, |p| p.owner == owner)?.is_empty())
}

/// Only the subject's own transfer metadata. Never include a filename,
/// scope, session key, file contents or an address for the bytes.
pub fn export(
    tx: &impl ReadTransaction,
    account: AccountId,
    now: Timestamp,
) -> Result<Vec<Value>, ApiError> {
    let owner = account.to_string();
    let mut rows = Vec::new();
    tx.visit(FILES, |_, row| {
        let p = row.value;
        if p.owner == owner && p.expires > now {
            rows.push(json!({"kind":p.kind, "created":p.created, "expires":p.expires, "bytes":p.received}));
        }
        Ok(())
    })?;
    Ok(rows)
}

/// Release only this account's private upload pins.
pub fn erase(tx: &mut WriteTx, account: AccountId) -> Result<(), ApiError> {
    let owner = account.to_string();
    for id in selected(tx, |p| p.owner == owner)? {
        tx.delete(FILES, &id, None)?;
    }
    Ok(())
}

/// Count the expired transfer records.
pub fn expired(tx: &impl ReadTransaction, now: Timestamp) -> Result<usize, ApiError> {
    Ok(selected(tx, |p| p.expires <= now)?.len())
}

/// Unpin expired transfers, including on an installation without HTTP.
pub fn retain(tx: &mut WriteTx, now: Timestamp) -> Result<usize, ApiError> {
    let ids = selected(tx, |p| p.expires <= now)?;
    for id in &ids {
        tx.delete(FILES, id, None)?;
    }
    Ok(ids.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Authority, Principal, PrincipalKind,
        uploads::{UploadKind, UploadLimits, Uploads},
    };
    use atoll_store::{Storage, Store};
    use atoll_types::{ErrorCode, NetworkId, TokenId};

    struct Revoked;
    impl Authority for Revoked {
        fn check(&self, _: &Principal, _: &str, tx: Option<&WriteTx>) -> Result<(), ApiError> {
            if tx.is_some() {
                return Err(ApiError::new(ErrorCode::Forbidden, "Access revoked"));
            }
            Ok(())
        }
    }

    #[test]
    fn upload_authority_is_live_and_expiry_and_erasure_remove_only_the_right_pins() {
        let root = tempfile::tempdir().unwrap();
        let db = Store::open(root.path()).unwrap();
        let uploads = Uploads::new(UploadLimits::default());
        let network = NetworkId::generate();
        let identity = |id: AccountId| {
            let mut p = Principal::new(id.to_string(), ["content.write"]);
            p.scope = format!("network:{network}");
            p
        };
        let send = |p: &Principal| {
            uploads.receive(
                &db,
                p,
                UploadKind::Asset,
                Some("private.png".into()),
                &b"fixture"[..],
            )
        };
        let own = AccountId::generate();
        let other = AccountId::generate();
        let revoked =
            identity(own).authenticated(PrincipalKind::Staff, TokenId::generate(), Revoked);
        assert!(matches!(send(&revoked), Err(e) if e.code == ErrorCode::Forbidden));
        assert!(!db.read(|tx| Ok(discover(tx, own)?)).unwrap());
        send(&identity(own)).unwrap();
        let end = send(&identity(other)).unwrap().expires_at.unwrap();
        db.write(|tx| {
            let rows = export(tx, own, Timestamp::now())?;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["bytes"], 7);
            assert!(!json!(rows).to_string().contains("private"));
            erase(tx, own)?;
            assert!(!discover(tx, own)?);
            assert!(discover(tx, other)?);
            assert!(export(tx, other, end)?.is_empty());
            assert_eq!(expired(tx, end)?, 1);
            assert_eq!(retain(tx, end)?, 1);
            assert!(!discover(tx, other)?);
            Ok(())
        })
        .unwrap();
    }
}
