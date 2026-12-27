//! A late rollback can no longer just cancel the canary. Restore one
//! previous-revision replica at a time, using the same placement checks.

use super::*;

pub(super) fn advance(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    group: &Group,
    observed: &BTreeMap<InstanceId, Instance>,
    rollout: &mut Rollout,
    effects: &mut Effects,
) -> Result<(), ApiError> {
    let mut pending = false;
    for slot in &mut rollout.slots {
        let Some(new) = slot.new else { continue };
        let target = observed.get(&new.instance).filter(|i| {
            new.matches(&i.assignment) && !i.phase.terminal() && i.assignment.intent == Intent::Run
        });
        if target.is_none() {
            continue;
        }
        pending = true;
        if slot.state != SlotState::Retiring {
            continue;
        }
        if empty(env, s, group, target, new, effects)? {
            drain(s, group.id, new, Intent::Drain, env.now, effects)?;
            slot.state = SlotState::Draining;
        }
    }

    // Count actual lifetimes, since a surge can reuse a previous batch's
    // exited logical ID. Never double count a particular host or generation.
    let previous: Vec<_> = observed
        .values()
        .filter(|i| {
            !i.phase.terminal()
                && i.assignment.intent == Intent::Run
                && i.assignment.revision == rollout.from
        })
        .collect();
    let ready = previous
        .iter()
        .filter(|i| i.routing_replica(env.now).ready)
        .count();
    if ready < previous.len() {
        return Ok(());
    }
    if rollout.restoration.as_ref().is_some_and(|attempt| {
        previous
            .iter()
            .any(|i| attempt.lifetime.matches(&i.assignment))
    }) {
        rollout.restoration = None;
    }
    let retained = rollout
        .slots
        .iter()
        .filter(|slot| {
            slot.state == SlotState::Queued
                && slot.new.is_some_and(|new| {
                    observed.get(&new.instance).is_some_and(|i| {
                        new.matches(&i.assignment) && i.routing_replica(env.now).ready
                    })
                })
        })
        .count();
    if ready + retained > rollout.slots.len() || ready >= rollout.slots.len() {
        if let Some(slot) = rollout.slots.iter_mut().find(|slot| {
            slot.state == SlotState::Queued && slot.new.is_some_and(|new| !exited(s, new))
        }) {
            slot.state = SlotState::Retiring;
            effects.events.push(json!({"retiring": slot.new}));
        } else if !pending
            && (!s.desired.arena_launches.contains_key(&group.id)
                || arena::recovery_allowed(s, env, group, observed, rollout, effects)?)
        {
            rollout.status = RolloutStatus::RolledBack;
            effects.events.push(json!({"restored": rollout.from}));
        }
        return Ok(());
    }
    if s.desired.assignments.values().any(|a| {
        a.group_id == group.id && !a.phase(&s.observed).terminal() && a.intent != Intent::Run
    }) {
        return Ok(());
    }
    if !arena::recovery_allowed(s, env, group, observed, rollout, effects)? {
        return Ok(());
    }
    if let Some(slot) = rollout
        .slots
        .iter()
        .find(|slot| slot.new.is_some())
        .or_else(|| rollout.slots.first())
    {
        let mut restore = slot.clone();
        restore.old = slot.new.unwrap_or(slot.old);
        restore.new = None;
        start_replacement(s, env, (group.id, rollout.from), &mut restore, effects)?;
        if let Some(lifetime) = restore.new {
            let attempts = rollout
                .restoration
                .as_ref()
                .map_or(1, |r| r.attempts.saturating_add(1));
            rollout.restoration = Some(Restoration {
                lifetime,
                attempts,
                reason: None,
            });
        }
    }
    Ok(())
}
