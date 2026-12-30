//! Network pickers must not scan the staff of unrelated networks. Index only
//! eligible account references. Names and current rights come from the same
//! snapshot as the read, and are checked again before releasing the answer.

use std::{collections::BTreeSet, sync::Arc};

use atoll_ops::{
    Context, PrincipalKind, ReadCheck,
    auth::{ModerationCandidates, Query, StaffChoice, SupportResponders},
};
use atoll_store::{
    ReadTransaction, Reversibility, Storage, StoreMigration, Table, WriteTransaction, WriteTx,
};
use atoll_types::{AccountId, ApiError, NetworkId};
use serde::{Deserialize, Serialize};

use super::{ACCOUNTS, DIRECTORY, account};
use crate::{Account, AccountState, Scope, Service, forbidden, roles};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Duty {
    /// Answer conversations.
    Support,
    /// Issue sanctions, which the limits narrow. Handling a case needs more.
    Sanctions,
}

impl Duty {
    fn held(self, grants: &BTreeSet<String>) -> bool {
        let needed: &[&str] = match self {
            Self::Support => &["support.read", "support.respond"],
            Self::Sanctions => &["moderation.sanction"],
        };
        needed.iter().all(|grant| grants.contains(*grant))
    }
}

type Key = ((Duty, Option<NetworkId>), AccountId);
const INDEX: Table<Key, ()> = Table::new("auth.staff_recipients", 1);
pub(super) const TABLE: &str = INDEX.name;
const DUTIES: [Duty; 2] = [Duty::Support, Duty::Sanctions];

fn boundaries(person: &Account) -> BTreeSet<Option<NetworkId>> {
    let mut keys = BTreeSet::from([None]);
    for assignment in &person.assignments {
        if let Some(Scope::Network(id)) = &assignment.scope {
            keys.insert(Some(*id));
        }
    }
    keys
}

pub(super) fn forget(tx: &mut WriteTx, person: &Account) -> Result<(), ApiError> {
    for network in boundaries(person) {
        for duty in DUTIES {
            tx.delete(INDEX, &((duty, network), person.id), None)?;
        }
    }
    Ok(())
}

fn active(person: &Account) -> bool {
    person.state == AccountState::Active && person.password_expires_at.is_none()
}

fn index(tx: &mut WriteTx, person: &Account) -> Result<(), ApiError> {
    if active(person) {
        for network in boundaries(person) {
            let scope = network.map(Scope::Network);
            let grants = roles::grants(tx, &person.assignments, scope.as_ref())?;
            for duty in DUTIES {
                if duty.held(&grants) {
                    tx.put(INDEX, &((duty, network), person.id), &(), None)?;
                }
            }
        }
    }
    Ok(())
}

/// Save any change to roles, password status or account state together with
/// its index entries. Recording a successful login changes none of these.
pub(super) fn save(tx: &mut WriteTx, person: &Account, version: u64) -> Result<(), ApiError> {
    if let Some(previous) = tx.get(ACCOUNTS, &person.id)? {
        forget(tx, &previous.value)?;
    }
    tx.put(ACCOUNTS, &person.id, person, Some(version))?;
    index(tx, person)
}

/// An older writer would leave entries behind after disabling or erasing an
/// account. The cursor and each group of additions commit together.
pub(crate) const FILL: StoreMigration = StoreMigration {
    id: "auth.staff-recipients-v1",
    summary: "Index staff who can answer conversations or issue sanctions in each network",
    reversibility: Reversibility::RequiresRestore,
    batch: |tx, cursor| {
        let start: usize = cursor
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let ids = tx
            .get(DIRECTORY, &())?
            .map(|row| row.value)
            .unwrap_or_default();
        let end = start.saturating_add(100).min(ids.len());
        for id in ids.iter().take(end).skip(start) {
            let person = account(tx, *id)?.value;
            index(tx, &person)?;
        }
        Ok((end < ids.len()).then(|| serde_json::json!(end)))
    },
};

fn caller(ctx: &Context) -> Result<(NetworkId, AccountId), ApiError> {
    if ctx.principal.kind() != PrincipalKind::Staff || ctx.agent_surface().is_some() {
        return Err(forbidden());
    }
    let network = ctx
        .principal
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
        .ok_or_else(forbidden)?;
    Ok((network, ctx.principal.id.parse().map_err(|_| forbidden())?))
}

/// The account, if it can take on this duty in the network now. Whoever still
/// has a temporary password can only choose another one. The pickers and the
/// operation behind them ask the same question.
pub(super) fn eligible(
    tx: &impl ReadTransaction,
    network: NetworkId,
    duty: Duty,
    id: AccountId,
) -> Result<Option<Account>, ApiError> {
    let Some(row) = tx.get(ACCOUNTS, &id)? else {
        return Ok(None);
    };
    let scope = Scope::Network(network);
    let grants = roles::grants(tx, &row.value.assignments, Some(&scope))?;
    Ok((active(&row.value) && duty.held(&grants)).then_some(row.value))
}

fn candidate(
    tx: &impl ReadTransaction,
    network: NetworkId,
    duty: Duty,
    actor: AccountId,
    id: AccountId,
) -> Result<Option<StaffChoice>, ApiError> {
    // Staff may take over a conversation but cannot set their own limits.
    if actor == id && matches!(duty, Duty::Sanctions) {
        return Ok(None);
    }
    let Some(person) = eligible(tx, network, duty, id)? else {
        return Ok(None);
    };
    // Never fall back to a login handle, even for an unusable display name.
    let display_name = if actor == id {
        "You".into()
    } else if person.display_name.contains('@')
        || person.display_name.trim().eq_ignore_ascii_case("You")
        || person
            .display_name
            .trim()
            .eq_ignore_ascii_case(&person.handle)
    {
        "Staff member".into()
    } else {
        person.display_name
    };
    Ok(Some(StaffChoice { id, display_name }))
}

fn choices(service: &Service, ctx: &Context, duty: Duty) -> Result<Vec<StaffChoice>, ApiError> {
    let (network, actor) = caller(ctx)?;
    service
        .0
        .store
        .read(|tx| {
            let mut ids = BTreeSet::new();
            for scope in [None, Some(network)] {
                tx.visit_group(INDEX, &(duty, scope), |id, _| {
                    ids.insert(id);
                    Ok(())
                })?;
            }
            let mut rows = Vec::new();
            for id in ids {
                if let Some(person) = candidate(tx, network, duty, actor, id)? {
                    rows.push(person);
                }
            }
            Ok(rows)
        })
        .map_err(Into::into)
}

fn checked(rows: &[StaffChoice], duty: Duty) -> ReadCheck {
    let shown: Vec<_> = rows
        .iter()
        .map(|r| (r.id, r.display_name.clone()))
        .collect();
    Arc::new(move |ctx, tx| {
        let (network, actor) = caller(ctx)?;
        for (id, name) in &shown {
            if candidate(tx, network, duty, actor, *id)?.is_none_or(|r| r.display_name != *name) {
                return Err(forbidden());
            }
        }
        Ok(())
    })
}

impl Query<SupportResponders> for Service {
    fn query(&self, ctx: &Context, _: SupportResponders) -> Result<Vec<StaffChoice>, ApiError> {
        choices(self, ctx, Duty::Support)
    }

    fn read_check(rows: &Vec<StaffChoice>) -> Option<ReadCheck> {
        Some(checked(rows, Duty::Support))
    }
}

impl Query<ModerationCandidates> for Service {
    fn query(&self, ctx: &Context, _: ModerationCandidates) -> Result<Vec<StaffChoice>, ApiError> {
        choices(self, ctx, Duty::Sanctions)
    }

    fn read_check(rows: &Vec<StaffChoice>) -> Option<ReadCheck> {
        Some(checked(rows, Duty::Sanctions))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_store::Store;
    use atoll_types::Timestamp;

    #[test]
    fn existing_staff_are_indexed_in_batches_and_erasure_removes_the_reference()
    -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let plan = crate::STORE_MIGRATIONS;
        let before = plan.iter().position(|m| m.id == FILL.id).unwrap();
        store.run_migrations(&plan[..before])?;
        let network = NetworkId::generate();
        let ids = store.write(|tx| {
            let mut ids = Vec::new();
            for n in 0..101 {
                let id = AccountId::generate();
                let person = Account {
                    id,
                    handle: format!("helper{n}"),
                    display_name: format!("Staff {n}"),
                    state: AccountState::Active,
                    created_at: Timestamp::now(),
                    last_login: None,
                    assignments: vec![crate::Assignment {
                        role: "supporter".into(),
                        scope: Some(Scope::Network(network)),
                    }],
                    password_expires_at: None,
                    password_made_by: None,
                };
                tx.put(ACCOUNTS, &id, &person, Some(0))?;
                ids.push(id);
            }
            tx.put(DIRECTORY, &(), &ids, Some(0))?;
            Ok(ids)
        })?;
        store.run_migrations(plan)?;
        assert!(store.run_migrations(&plan[..before]).is_err());
        let listed = || {
            store.read(|tx| {
                let mut found = BTreeSet::new();
                tx.visit_group(INDEX, &(Duty::Support, Some(network)), |id, _| {
                    found.insert(id);
                    Ok(())
                })?;
                Ok(found)
            })
        };
        assert_eq!(listed()?, ids.iter().copied().collect::<BTreeSet<_>>());
        let id = ids[100];
        let cancelled = store.write(|tx| {
            let mut row = account(tx, id)?;
            row.value.state = AccountState::Disabled;
            save(tx, &row.value, row.version)?;
            Err::<(), _>(forbidden().into())
        });
        assert!(cancelled.is_err());
        assert!(listed()?.contains(&id));
        store.write(|tx| Ok(crate::accounts::privacy::erase(tx, id, false)?))?;
        assert!(!listed()?.contains(&id));
        Ok(())
    }
}
