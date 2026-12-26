//! Sessions and delegated credentials share storage but have different
//! inventories. In particular, historical staff sessions have no issuer index.

use std::collections::{BTreeMap, BTreeSet};

use atoll_ops::{Principal, PrincipalKind};
use atoll_store::{ReadTransaction, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, Timestamp, TokenId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{BY_HASH, CREDENTIALS, Credential, INVENTORY, denied, generation};

pub(crate) const CREDENTIAL_TABLE: &str = CREDENTIALS.name;
pub(crate) const BY_HASH_TABLE: &str = BY_HASH.name;

/// Non-secret reference to the original interactive authentication. Never
/// accept a staff account ID as a substitute for control of this credential.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct StaffSession {
    credential: TokenId,
    generation: String,
}

impl StaffSession {
    pub(crate) fn new(principal: &Principal) -> Result<Self, ApiError> {
        Ok(Self {
            credential: principal.credential().ok_or_else(denied)?,
            generation: principal.generation().ok_or_else(denied)?,
        })
    }

    pub(crate) fn check(&self, tx: &impl ReadTransaction, id: AccountId) -> Result<(), ApiError> {
        let session = tx
            .get(CREDENTIALS, &self.credential)?
            .ok_or_else(denied)?
            .value;
        if session.issuer != id
            || session.kind() != PrincipalKind::Staff
            || generation(&session.verifier) != self.generation
        {
            return Err(denied());
        }
        session.grants(tx, None, Timestamp::now(), false)?;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Sessions,
    Delegations,
}

impl Class {
    fn matches(self, credential: &Credential) -> bool {
        credential.delegation.is_some() == (self == Self::Delegations)
    }

    pub(crate) fn export(
        self,
        tx: &impl ReadTransaction,
        id: AccountId,
        now: Timestamp,
    ) -> Result<Vec<Value>, ApiError> {
        let mut values = Vec::new();
        tx.visit(CREDENTIALS, |_, row| {
            let c = row.value;
            if self.matches(&c) && c.issuer == id && c.expires_at > now && c.revoked_at.is_none() {
                // Free-text labels, infrastructure scopes and internal identifiers
                // can refer to other people. No bearer verifier ever leaves storage.
                let mut summary = json!({
                    "created_at": c.created_at,
                    "last_used": c.last_used,
                    "expires_at": c.expires_at,
                });
                if let Some(delegation) = c.delegation {
                    summary["kind"] = json!(delegation.kind);
                    summary["capabilities"] = json!(delegation.capabilities);
                }
                values.push(summary);
            }
            Ok(())
        })?;
        Ok(values)
    }

    // A login refresh changes last_used, which is not an access change.
    pub(crate) fn affected(
        self,
        tx: &impl ReadTransaction,
        issuer: AccountId,
    ) -> Result<Vec<Value>, ApiError> {
        let mut keys = Vec::new();
        tx.visit(CREDENTIALS, |id, row| {
            let c = row.value;
            if self.matches(&c) && c.issuer == issuer {
                keys.push(json!([
                    id,
                    generation(&c.verifier),
                    c.expires_at,
                    c.revoked_at
                ]));
            }
            Ok(())
        })?;
        Ok(keys)
    }

    fn candidates(
        self,
        tx: &impl ReadTransaction,
        select: impl Fn(&Credential) -> bool,
    ) -> Result<BTreeMap<TokenId, AccountId>, ApiError> {
        let mut ids = BTreeMap::new();
        tx.visit(CREDENTIALS, |id, row| {
            if self.matches(&row.value) && select(&row.value) {
                ids.insert(id, row.value.issuer);
            }
            Ok(())
        })?;
        Ok(ids)
    }

    fn remove(
        self,
        tx: &mut WriteTx,
        ids: BTreeMap<TokenId, AccountId>,
    ) -> Result<usize, ApiError> {
        if ids.is_empty() {
            return Ok(0);
        }
        // The lookup hash is intentionally independent of the verifier. A scan
        // also catches pre-existing sessions and records rotated before upgrade.
        let mut hashes = Vec::new();
        tx.visit(BY_HASH, |hash, row| {
            if ids.contains_key(&row.value) {
                hashes.push((hash, row.version));
            }
            Ok(())
        })?;
        for (hash, version) in hashes {
            tx.delete(BY_HASH, &hash, Some(version))?;
        }
        for id in ids.keys() {
            tx.delete(CREDENTIALS, id, None)?;
        }
        if self == Self::Delegations {
            for issuer in ids.values().collect::<BTreeSet<_>>() {
                if let Some(mut row) = tx.get(INVENTORY, issuer)? {
                    row.value.retain(|id| !ids.contains_key(id));
                    if row.value.is_empty() {
                        tx.delete(INVENTORY, issuer, Some(row.version))?;
                    } else {
                        tx.put(INVENTORY, issuer, &row.value, Some(row.version))?;
                    }
                }
            }
        }
        Ok(ids.len())
    }

    pub(crate) fn erase(self, tx: &mut WriteTx, id: AccountId) -> Result<(), ApiError> {
        let ids = self.candidates(tx, |credential| credential.issuer == id)?;
        self.remove(tx, ids)?;
        Ok(())
    }

    fn expired(
        self,
        tx: &impl ReadTransaction,
        now: Timestamp,
    ) -> Result<BTreeMap<TokenId, AccountId>, ApiError> {
        self.candidates(tx, |c| {
            c.expires_at <= now || c.revoked_at.is_some_and(|t| t <= now)
        })
    }

    pub(crate) fn preview(
        self,
        tx: &impl ReadTransaction,
        now: Timestamp,
    ) -> Result<usize, ApiError> {
        Ok(self.expired(tx, now)?.len())
    }

    pub(crate) fn retain(self, tx: &mut WriteTx, now: Timestamp) -> Result<usize, ApiError> {
        let ids = self.expired(tx, now)?;
        self.remove(tx, ids)
    }
}

pub(crate) mod delegations {
    use super::{
        AccountId, ApiError, Class::Delegations, INVENTORY, ReadTransaction, Timestamp, Value,
        WriteTx,
    };

    pub(crate) const TABLES: &[&str] = &[INVENTORY.name];

    pub(crate) fn discover(tx: &impl ReadTransaction, id: AccountId) -> Result<bool, ApiError> {
        Ok(tx
            .get(INVENTORY, &id)?
            .is_some_and(|row| !row.value.is_empty()))
    }

    pub(crate) fn export(
        tx: &impl ReadTransaction,
        id: AccountId,
        now: Timestamp,
    ) -> Result<Option<Value>, ApiError> {
        let values = Delegations.export(tx, id, now)?;
        Ok((!values.is_empty()).then_some(Value::Array(values)))
    }

    pub(crate) fn erase(tx: &mut WriteTx, id: AccountId) -> Result<(), ApiError> {
        Delegations.erase(tx, id)
    }

    pub(crate) fn preview(tx: &impl ReadTransaction, now: Timestamp) -> Result<usize, ApiError> {
        Delegations.preview(tx, now)
    }

    pub(crate) fn retain(tx: &mut WriteTx, now: Timestamp) -> Result<usize, ApiError> {
        Delegations.retain(tx, now)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_store::{Storage, Store};

    use super::*;
    use crate::{
        Issued, TokenKind,
        credentials::{Delegation, lookup},
    };

    fn issue(
        tx: &mut WriteTx,
        issuer: AccountId,
        expires_at: Timestamp,
        delegated: bool,
    ) -> Result<Issued, ApiError> {
        Credential {
            id: TokenId::generate(),
            issuer,
            verifier: [0; 32],
            created_at: expires_at.checked_sub(Duration::from_secs(120)).unwrap(),
            expires_at,
            last_used: None,
            revoked_at: None,
            delegation: delegated.then(|| Delegation {
                kind: TokenKind::Agent,
                label: "third-party-marker".into(),
                capabilities: BTreeSet::from(["system.read".into()]),
                scope: None,
            }),
        }
        .issue(tx, 0)
    }

    #[test]
    fn session_and_delegation_pruning_remove_only_the_matching_hashes_and_inventory_entries() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let id = AccountId::generate();
        let other = AccountId::generate();
        let now = Timestamp::now();
        let later = now.checked_add(Duration::from_secs(60)).unwrap();
        store
            .write(|tx| {
                let expired_session = issue(tx, id, now, false)?;
                let active_session = issue(tx, id, later, false)?;
                let expired_agent = issue(tx, id, now, true)?;
                let active_agent = issue(tx, id, later, true)?;
                let unrelated = issue(tx, other, later, false)?;
                tx.put(
                    INVENTORY,
                    &id,
                    &vec![expired_agent.id, active_agent.id],
                    Some(0),
                )?;
                assert!(delegations::discover(tx, id)?);
                assert_eq!(Class::Sessions.preview(tx, now)?, 1);
                assert_eq!(delegations::preview(tx, now)?, 1);
                let sessions = Class::Sessions.export(tx, id, now)?;
                assert_eq!(sessions.len(), 1);
                let delegated = delegations::export(tx, id, now)?.unwrap();
                assert_eq!(delegated.as_array().unwrap().len(), 1);
                let document = json!([sessions, delegated]).to_string();
                for marker in [
                    "third-party-marker",
                    "verifier",
                    &active_agent.token,
                    &active_session.token,
                    &active_agent.id.to_string(),
                    &unrelated.id.to_string(),
                ] {
                    assert!(!document.contains(marker));
                }
                assert_eq!(Class::Sessions.retain(tx, now)?, 1);
                assert_eq!(delegations::retain(tx, now)?, 1);
                assert_eq!(tx.get(INVENTORY, &id)?.unwrap().value, [active_agent.id]);
                for inactive in [expired_session, expired_agent] {
                    assert!(tx.get(CREDENTIALS, &inactive.id)?.is_none());
                    assert!(tx.get(BY_HASH, &lookup(&inactive.token))?.is_none());
                }
                Class::Sessions.erase(tx, id)?;
                delegations::erase(tx, id)?;
                assert!(!delegations::discover(tx, id)?);
                assert!(tx.get(INVENTORY, &id)?.is_none());
                assert_eq!(tx.scan(CREDENTIALS)?.len(), 1);
                assert_eq!(tx.scan(BY_HASH)?.len(), 1);
                assert_eq!(
                    tx.get(BY_HASH, &lookup(&unrelated.token))?.unwrap().value,
                    unrelated.id
                );
                Ok(())
            })
            .unwrap();
    }
}
