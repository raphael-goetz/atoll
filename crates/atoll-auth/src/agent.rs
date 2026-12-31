//! Agent policy is a ceiling on independently granted and delegated capabilities.
//! Keep explicit inheritance as a versioned row, so resetting a rule can never
//! resurrect an old plan or a suspended credential proof.

use std::collections::BTreeSet;

use atoll_ops::{
    Context, Preview,
    auth::{AgentPolicy, AgentRules, Change, GetAgentPolicy, Query},
};
use atoll_store::{ReadTransaction, Storage, Table, WriteTransaction, WriteTx, parts::RIGHTS};
use atoll_types::{ApiError, NetworkId};
use serde_json::json;

pub(crate) use crate::credentials::privacy::delegations as privacy;

use crate::{
    Scope, Service, accounts::validate_scope, credentials::scope_key, global_staff, invalid,
    preview, roles,
};

const POLICY: Table<Option<Scope>, AgentRules> = Table::new("auth.agent_policy", 1);

pub(super) use atoll_ops::auth::credential_delegable as delegable;

fn rule(tx: &impl ReadTransaction, scope: Option<&Scope>) -> Result<(u64, AgentRules), ApiError> {
    Ok(tx
        .get(POLICY, &scope.cloned())?
        .map(|r| (r.version, r.value))
        .unwrap_or_default())
}

/// Both revisions are part of the authority used to create and apply a plan.
pub(super) fn restrict(
    tx: &impl ReadTransaction,
    scope: Option<&Scope>,
    grants: &mut BTreeSet<String>,
) -> Result<String, ApiError> {
    let mut intersect = |(version, rule): (u64, AgentRules)| {
        if let AgentRules::Allow(allowed) = rule {
            grants.retain(|grant| allowed.contains(grant));
        }
        version
    };
    let global = intersect(rule(tx, None)?);
    let local = match scope {
        Some(scope) => intersect(rule(tx, Some(scope))?),
        None => 0,
    };
    Ok(format!("agent-v1/{global}/{local}"))
}

/// Take rights that ended in this network out of the rules, so that they
/// cannot admit a namesake. The installation's rules cover every network and
/// keep a name that is still in use in another one.
pub(super) fn withdraw(
    tx: &mut WriteTx,
    network: NetworkId,
    ended: &BTreeSet<String>,
) -> Result<(), ApiError> {
    let networks = tx.scan(RIGHTS)?;
    let elsewhere = |grant: &String| {
        networks
            .iter()
            .any(|(id, rights)| *id != network && rights.value.contains_key(grant))
    };
    for scope in [Some(Scope::Network(network)), None] {
        let (version, AgentRules::Allow(mut allowed)) = rule(tx, scope.as_ref())? else {
            continue;
        };
        let before = allowed.len();
        allowed.retain(|grant| !ended.contains(grant) || (scope.is_none() && elsewhere(grant)));
        if allowed.len() != before {
            tx.put(POLICY, &scope, &AgentRules::Allow(allowed), Some(version))?;
        }
    }
    Ok(())
}

impl Query<GetAgentPolicy> for Service {
    fn query(&self, ctx: &Context, input: GetAgentPolicy) -> Result<AgentPolicy, ApiError> {
        global_staff(ctx)?;
        validate_scope(input.scope.as_ref())?;
        let (_, rules) = self
            .0
            .store
            .read(|tx| Ok(rule(tx, input.scope.as_ref())?))?;
        Ok(AgentPolicy {
            scope: input.scope,
            rules,
        })
    }
}

impl Change<AgentPolicy> for Service {
    fn preview(
        &self,
        ctx: &Context,
        input: &AgentPolicy,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        global_staff(ctx)?;
        validate_scope(input.scope.as_ref())?;
        if let AgentRules::Allow(allowed) = &input.rules
            && (allowed.len() > 256
                || allowed
                    .iter()
                    .any(|g| !roles::valid_grant(g) || !delegable(g)))
        {
            return Err(invalid("Supply at most 256 delegable capabilities"));
        }
        let (version, before) = rule(tx, input.scope.as_ref())?;
        let mut result = preview(
            scope_key(input.scope.as_ref()),
            version,
            json!({"before":before, "after":input.rules}),
        );
        result
            .impact
            .warnings
            .push("Affected agents must reconnect and replan.".into());
        result
            .impact
            .recovery
            .push("Restore the previous rules through a new review.".into());
        Ok(result)
    }

    fn apply(
        &self,
        _: &Context,
        input: AgentPolicy,
        tx: &mut WriteTx,
    ) -> Result<AgentPolicy, ApiError> {
        tx.put(POLICY, &input.scope, &input.rules, None)?;
        Ok(input)
    }

    fn target(output: &AgentPolicy) -> String {
        blake3::hash(scope_key(output.scope.as_ref()).as_bytes())
            .to_hex()
            .to_string()
    }
}
