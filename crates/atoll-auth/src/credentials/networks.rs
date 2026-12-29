//! Network names are a projection of the credential's live read access.
//! Never promote network.read itself to the installation.

use super::{
    CREDENTIALS, Credential, account, denied, forbidden, generation, parse_scope, resolve, roles,
};
use crate::{Account, Authenticator, Scope, Service};
use atoll_control::{Boundary, ListNetworks, Query as _};
use atoll_ops::{
    Context, Principal, PrincipalKind,
    auth::{Contract, NetworkDirectory, NetworkName, Query},
};
use atoll_store::{ReadTransaction, Storage};
use atoll_types::{ApiError, NetworkId, OperationId, Timestamp};
use std::collections::BTreeSet;

fn assigned(tx: &impl ReadTransaction, issuer: &Account) -> Result<BTreeSet<NetworkId>, ApiError> {
    let mut ids = BTreeSet::new();
    for grant in &issuer.assignments {
        if let Some(Scope::Network(id)) = &grant.scope
            && roles::role_in_scope(tx, &grant.role, grant.scope.as_ref())?
                .capabilities
                .contains("network.read")
        {
            ids.insert(*id);
        }
    }
    Ok(ids)
}

/// Existing custom roles and API tokens can have network.read without
/// naming the directory separately. The reverse never grants a budget.
pub(super) fn discover(
    tx: &impl ReadTransaction,
    issuer: &Account,
    scope: Option<&Scope>,
    grants: &mut BTreeSet<String>,
) -> Result<(), ApiError> {
    if matches!(scope, None | Some(Scope::Network(_)))
        && (grants.contains("network.read")
            || (scope.is_none() && !assigned(tx, issuer)?.is_empty()))
    {
        grants.insert(NetworkDirectory::CAPABILITY.into());
    } else {
        grants.remove(NetworkDirectory::CAPABILITY);
    }
    Ok(())
}

fn live(tx: &impl ReadTransaction, principal: &Principal) -> Result<Credential, ApiError> {
    let id = principal.credential().ok_or_else(denied)?;
    let row = tx.get(CREDENTIALS, &id)?.ok_or_else(denied)?.value;
    if row.kind() != principal.kind()
        || row.issuer.to_string() != principal.id
        || principal.generation() != Some(generation(&row.verifier))
    {
        return Err(denied());
    }
    Ok(row)
}

impl Authenticator {
    /// Studio confirms a destructive change with the current session. A
    /// privacy role may plan an erasure for separate approval, but only
    /// offer the combined action to an owner of the selected network.
    pub fn session_can_erase(&self, principal: &Principal) -> Result<bool, ApiError> {
        if principal.kind() != PrincipalKind::Staff {
            return Ok(false);
        }
        let scope = parse_scope(&principal.scope)?;
        if !matches!(scope, Some(Scope::Network(_))) {
            return Ok(false);
        }
        self.store
            .read(|tx| {
                let credential = live(tx, principal)?;
                let (grants, _) = credential.grants(tx, scope.as_ref(), Timestamp::now(), false)?;
                Ok(grants.contains("privacy.erase")
                    && grants.contains("ops.production")
                    && account(tx, credential.issuer)?
                        .value
                        .assignments
                        .iter()
                        .any(|a| a.role == "owner" && (a.scope.is_none() || a.scope == scope)))
            })
            .map_err(Into::into)
    }

    /// Compatibility with Studio clients that ask for the original ID header.
    pub fn session_networks(&self, principal: &Principal) -> Result<BTreeSet<NetworkId>, ApiError> {
        if principal.kind() != PrincipalKind::Staff {
            return Ok(BTreeSet::new());
        }
        self.store
            .read(|tx| {
                let credential = live(tx, principal)?;
                let (grants, _) = credential.grants(tx, None, Timestamp::now(), false)?;
                if !grants.contains(NetworkDirectory::CAPABILITY) {
                    return Ok(BTreeSet::new());
                }
                Ok(assigned(tx, &account(tx, credential.issuer)?.value)?)
            })
            .map_err(Into::into)
    }

    /// Only for an API token asking for its own directory without a scope.
    /// Resolve the stored restriction, never an installation-wide substitute.
    pub fn authenticate_directory(
        &self,
        secret: &str,
        request_id: OperationId,
    ) -> Result<Principal, ApiError> {
        self.store
            .read(|tx| {
                let row = resolve(tx, secret, PrincipalKind::Api)?.value;
                let scope = row.delegation.as_ref().and_then(|d| d.scope.clone());
                Ok(row.principal(&self.store, tx, scope, Timestamp::now(), false)?)
            })
            .map_err(|error| {
                let error = ApiError::from(error);
                self.record_refusal(None, "auth.authenticate", request_id, error.code)
                    .err()
                    .unwrap_or(error)
            })
    }
}

enum Reach {
    Installation,
    Networks(BTreeSet<NetworkId>),
}

fn reach(tx: &impl ReadTransaction, ctx: &Context) -> Result<Reach, ApiError> {
    let principal = &ctx.principal;
    if !matches!(principal.kind(), PrincipalKind::Staff | PrincipalKind::Api)
        || ctx.agent_surface().is_some()
        || !principal.policy_revision().is_empty()
    {
        return Err(forbidden());
    }
    let scope = parse_scope(&principal.scope)?;
    let credential = live(tx, principal)?;
    let (grants, _) = credential.grants(tx, scope.as_ref(), Timestamp::now(), false)?;
    if !grants.contains(NetworkDirectory::CAPABILITY) {
        return Err(forbidden());
    }
    match scope {
        None if grants.contains("network.read") => Ok(Reach::Installation),
        None => Ok(Reach::Networks(assigned(
            tx,
            &account(tx, credential.issuer)?.value,
        )?)),
        Some(Scope::Network(id)) if grants.contains("network.read") => {
            Ok(Reach::Networks(BTreeSet::from([id])))
        }
        _ => Err(forbidden()),
    }
}

impl Query<NetworkDirectory> for Service {
    fn read_check(output: &Vec<NetworkName>) -> Option<atoll_ops::ReadCheck> {
        // Losing just one role can leave the directory itself accessible.
        let visible: BTreeSet<_> = output.iter().map(|n| n.id).collect();
        Some(std::sync::Arc::new(move |ctx, tx| {
            if let Reach::Networks(current) = reach(tx, ctx)?
                && !visible.is_subset(&current)
            {
                return Err(forbidden());
            }
            Ok(())
        }))
    }

    fn query(&self, ctx: &Context, _: NetworkDirectory) -> Result<Vec<NetworkName>, ApiError> {
        self.0
            .store
            .read(|tx| {
                let boundaries = match reach(tx, ctx)? {
                    Reach::Installation => vec![Boundary::Installation],
                    Reach::Networks(ids) => ids.into_iter().map(Boundary::Network).collect(),
                };
                let mut names = Vec::new();
                for boundary in boundaries {
                    let rows = (ListNetworks {}).query(tx, boundary)?;
                    names.extend(rows.into_iter().map(|n| NetworkName {
                        id: n.id,
                        name: n.name,
                    }));
                }
                Ok(names)
            })
            .map_err(Into::into)
    }
}
