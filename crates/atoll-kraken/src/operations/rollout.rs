use super::*;
use crate::{
    Environment,
    distribution::{Rollout, SettleReason, Settled, rollout::Policy, settle},
};
use atoll_types::{ReleaseId, Timestamp};

/// Inspect rollout progress without disclosing consumer identities or messages.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetRollout {
    environment: String,
}

/// Delivery gate and recovery decision for one environment.
#[derive(Serialize, JsonSchema)]
pub struct RolloutState {
    environment: String,
    generation: u64,
    plan: Option<Rollout>,
    candidate: Option<String>,
    baseline: Option<ReleaseId>,
    rejections: usize,
    halted: bool,
    restored: Option<ReleaseId>,
    /// When the open gate ends without a decision. Absent without an open
    /// gate and in the preview of a change.
    completes_at: Option<Timestamp>,
    /// What happens at `completes_at`, or why the latest gate ended by itself.
    completion: Option<SettleReason>,
    /// The latest gate that ended by itself, until another is scheduled.
    completed: Option<Settled>,
}

impl RolloutState {
    fn new(env: &Environment, policy: &Policy) -> Self {
        let gate = policy.rollout.as_ref();
        let recovery = gate.and_then(|g| g.recovery.as_ref());
        Self {
            environment: env.name.clone(),
            generation: env.generation,
            plan: gate.map(|g| g.plan.clone()),
            candidate: recovery.map(|r| r.candidate.to_string()),
            baseline: recovery.map(|r| r.baseline),
            rejections: gate.map_or(0, |g| g.rejected.len()),
            halted: gate.is_some_and(|g| g.halted()),
            restored: recovery.and_then(|r| r.restored),
            completes_at: None,
            completion: policy.settled.map(|s| s.reason),
            completed: policy.settled,
        }
    }
}

impl Query for GetRollout {
    type Output = RolloutState;

    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<RolloutState> {
        authoring(grant)?;
        let env = release::environment(tx, cms.network, &self.environment)?;
        let scope = (cms.network, env.name.clone());
        let policy = Policy::load(tx, &scope)?;
        let mut state = RolloutState::new(&env, &policy);
        if let Some((at, reason)) = settle::deadline(tx, &scope, &policy)? {
            state.completes_at = Some(at);
            state.completion = Some(reason);
        }
        Ok(state)
    }
}

/// Reserve delivery of an approved candidate before its normal publication.
/// Authorizes restoring only its exact parent on distinct consumer rejections.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleRollout {
    environment: String,
    #[schemars(with = "String")]
    candidate: BlobId,
    plan: Rollout,
}

impl Change for ScheduleRollout {
    type Output = RolloutState;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<RolloutState>> {
        actor.require_staff()?;
        let scope = (cms.network, self.environment.clone());
        let env = release::environment(tx, scope.0, &scope.1)?;
        let mut policy = Policy::load(tx, &scope)?;
        let observed = json!((&env, &policy));
        let baseline =
            policy.guard(tx, &scope, self.plan.clone(), self.candidate, actor.account)?;
        cms.verify(&baseline)?;
        Ok(prepare(scope.0, env, observed, policy))
    }
}

/// Cancel a gate before publication, widen a successful canary, or release
/// untouched groups onto the verified recovery generation.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FinishRollout {
    environment: String,
    generation: u64,
}

impl Change for FinishRollout {
    type Output = RolloutState;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<RolloutState>> {
        actor.require_staff()?;
        let scope = (cms.network, self.environment.clone());
        let env = release::environment(tx, scope.0, &scope.1)?;
        let mut policy = Policy::load(tx, &scope)?;
        let observed = json!((&env, &policy));
        policy.finish(self.generation, env.generation)?;
        Ok(prepare(scope.0, env, observed, policy))
    }
}

fn prepare(
    n: NetworkId,
    env: Environment,
    observed: Value,
    policy: Policy,
) -> Prepared<RolloutState> {
    let mut impact = impact(&env.name, json!(RolloutState::new(&env, &policy)));
    impact.affected_players = None;
    impact.recovery = if policy.rollout.is_some() {
        vec!["The threshold restores the verified baseline as a new generation.".into()]
    } else {
        vec!["Review a forward restore if the expanded deployment fails.".into()]
    };
    if env.protected() {
        impact.approvals.push("ops.production".into());
    }
    let resource = super::history::Resource::Rollout(env.name.clone());
    Prepared::new(observed, impact, move |tx| {
        policy.save(tx, &(n, env.name.clone()))?;
        Ok(RolloutState::new(&env, &policy))
    })
    .tracking(resource)
}
