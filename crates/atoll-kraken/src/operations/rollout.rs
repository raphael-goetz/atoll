use super::*;
use crate::{
    Environment, ReleaseManifest,
    distribution::{FinishEffect, Rollout, SettleReason, Settled, rollout::Policy, settle},
    history::Attribution,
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
    /// What happens at `completes_at` as things stand, or why the latest gate
    /// ended by itself.
    completion: Option<SettleReason>,
    /// The latest gate that ended by itself or was cancelled after its
    /// publication, until another is scheduled.
    completed: Option<Settled>,
    /// Drafts whose gate expired before their publication. Each one needs a
    /// new gate, or `drop_guard` in `kraken.release.publish`.
    expired: Vec<DraftId>,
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
            expired: policy.expired.iter().copied().collect(),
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
        cms.accept(&crate::publish::candidate(tx, scope.0, self.candidate)?)?;
        cms.verify(&baseline)?;
        Ok(prepare(scope.0, env, observed, policy, None))
    }
}

/// Cancel a gate before publication, widen a successful canary, or release
/// untouched groups onto the verified recovery generation. With the effect
/// `withdraw`, take back a published release before its start time.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FinishRollout {
    environment: String,
    generation: u64,
    /// Intended effect. Refused if the gate has moved on and only another one
    /// is possible. Without it an unpublished gate is cancelled and a started
    /// release delivered, but a release before its start is never withdrawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effect: Option<FinishEffect>,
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
        let before = policy.clone();
        let withdrawn = policy.finish(
            self.generation,
            env.generation,
            self.effect,
            Timestamp::now(),
        )?;
        // Reaching the start between the plan and its use changes the effect
        // from a withdrawal to a delivery. Such a plan must not apply.
        let observed = json!((&env, &before, withdrawn));
        let base = withdrawn
            .map(|id| release::release(tx, scope.0, id))
            .transpose()?;
        if let Some(base) = &base {
            cms.verify(base)?;
        }
        let withdraw = base.map(|base| (base, actor));
        Ok(prepare(scope.0, env, observed, policy, withdraw))
    }
}

fn prepare(
    n: NetworkId,
    env: Environment,
    observed: Value,
    policy: Policy,
    withdraw: Option<(ReleaseManifest, Actor)>,
) -> Prepared<RolloutState> {
    let mut after = policy.clone();
    if withdraw.is_some() {
        after.rollout = None;
    }
    let mut impact = impact(&env.name, json!(RolloutState::new(&env, &after)));
    impact.affected_players = None;
    impact.recovery = if withdraw.is_some() {
        impact.warnings.push(
            "The published release has not started. This withdraws it for every consumer and publishes its baseline again as a new generation."
                .into(),
        );
        vec!["Submit the withdrawn change again for review.".into()]
    } else if policy.rollout.is_some() {
        impact.warnings.push(format!(
            "After publication the gate waits {} minutes for a decision. It then delivers to everyone only if at least one consumer of its groups activated the release and none rejected it. Otherwise the release is withdrawn and the baseline published again. This happens after {} seconds if no proxy or other content consumer ever connected to this environment. Servers of groups that follow it do not count.",
            settle::DECISION_TIME.as_secs() / 60,
            settle::NO_CONSUMER_GRACE.as_secs(),
        ));
        vec!["The threshold restores the verified baseline as a new generation.".into()]
    } else {
        vec!["Review a forward restore if the expanded deployment fails.".into()]
    };
    if env.protected() {
        impact.approvals.push("ops.production".into());
    }
    let resource = super::history::Resource::Rollout(env.name.clone());
    Prepared::new(observed, impact, move |tx| {
        let scope = (n, env.name.clone());
        let Some((base, actor)) = &withdraw else {
            policy.save(tx, &scope)?;
            return Ok(RolloutState::new(&env, &policy));
        };
        let mut policy = policy.clone();
        settle::revert(
            tx,
            &scope,
            &mut policy,
            base,
            (SettleReason::Cancelled, Timestamp::now()),
            Attribution::account(actor.account),
        )?;
        policy.save(tx, &scope)?;
        let env = release::environment(tx, n, &scope.1)?;
        Ok(RolloutState::new(&env, &policy))
    })
    .tracking(resource)
}
