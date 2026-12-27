//! A game launch changes one room. Other rooms and network queue settings can
//! change independently while replacement servers are being checked.

use super::*;
use crate::queues::{PendingSettings, RoomPolicy};
use atoll_kraken::{Kraken, distribution::ReleaseTrial};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ArenaLaunch {
    pub(crate) room: Option<RoomPolicy>,
    pub(super) policy: Option<crate::Policy>,
}

// Never infer a rollback target from the template revision number alone. A
// template can also contain failed launches or revisions nobody ever opened.
pub(super) fn remember(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    group: &Group,
) -> Result<(), ApiError> {
    let settings = crate::queues::settings(env.tx, s.desired.network.id)?;
    if let Some(room) = settings
        .policy
        .rooms
        .into_iter()
        .find(|r| r.group == group.id)
    {
        s.desired.arena_history.entry(group.id).or_default().insert(
            group.revision,
            ArenaLaunch {
                room: Some(room),
                policy: Some(group.policy),
            },
        );
    }
    Ok(())
}

fn earlier(
    s: &Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    group: &Group,
    rollout: &Rollout,
) -> Result<Option<(u64, ArenaLaunch)>, ApiError> {
    let Some(history) = s.desired.arena_history.get(&group.id) else {
        return Ok(None);
    };
    let network = s.desired.network.id;
    let settings = crate::queues::settings(env.tx, network)?;
    let Some(room) = settings.policy.rooms.iter().find(|r| r.group == group.id) else {
        return Ok(None);
    };
    let current = s.desired.manifest(group.template_id, group.revision)?;
    let failed = s.desired.manifest(group.template_id, rollout.to)?;
    let kraken = Kraken::new(env.store.clone(), network);
    for (&revision, launch) in history.range(..rollout.from).rev() {
        let candidate = s.desired.manifest(group.template_id, revision)?;
        let Some(release) = candidate.content_release else {
            continue;
        };
        // Never grant access to another secret, take a host from a different
        // route, or reintroduce the release that just failed its health gate.
        if candidate.content_release == failed.content_release
            || candidate.runtime_digest != current.runtime_digest
            || candidate.game.is_none()
            || candidate
                .secrets
                .iter()
                .any(|key| !current.secrets.contains(key))
            || launch.room.as_ref().is_none_or(|old| {
                old.host != room.host || crate::queues::MatchInputs::default().check(old).is_err()
            })
            || (group.counter.is_some() && launch.policy != Some(group.policy))
            || !matches!(
                compatible(group, current, candidate, rollout.settings),
                Ok(Strategy::Surge)
            )
            || kraken.release_trial(env.tx, release)? == ReleaseTrial::Withdrawn
        {
            continue;
        }
        match candidate.validate_runtime(env.store, network) {
            Ok(_) => return Ok(Some((revision, launch.clone()))),
            Err(error) if error.code == atoll_types::ErrorCode::InvalidInput => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

/// Check the exact release under the same writer that assigns its replica.
/// A withdrawal can arrive after the initial launch or between two retries.
pub(super) fn recovery_allowed(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    group: &Group,
    observed: &BTreeMap<InstanceId, Instance>,
    rollout: &mut Rollout,
    effects: &mut Effects,
) -> Result<bool, ApiError> {
    if group.kind != GroupKind::Arena || group.content.is_some() {
        return Ok(true);
    }
    let manifest = s.desired.manifest(group.template_id, rollout.from)?;
    let Some(release) = manifest.content_release else {
        return Ok(true);
    };
    let kraken = Kraken::new(env.store.clone(), s.desired.network.id);
    if kraken.release_trial(env.tx, release)? != ReleaseTrial::Withdrawn {
        return Ok(true);
    }
    rollout.restoration = None;
    s.desired.arena_launches.remove(&group.id);
    if let Some((revision, launch)) = earlier(s, env, group, rollout)? {
        // Both the withdrawn and the failed generation can still have
        // players. Reuse reverse surge to replace each exact survivor.
        let mut survivors = observed.values().filter(|i| {
            !i.phase.terminal()
                && i.assignment.intent == Intent::Run
                && i.assignment.revision != revision
        });
        for slot in &mut rollout.slots {
            slot.new = survivors.next().map(|i| Lifetime::of(&i.assignment));
            slot.state = SlotState::Queued;
        }
        if survivors.next().is_some() {
            return Err(conflict("Wait for the retiring arena to drain"));
        }
        rollout.from = revision;
        rollout.recovery = Some(format!(
            "Kraken withdrew release {release}. Restoring arena revision {revision}."
        ));
        s.desired.arena_launches.insert(group.id, launch);
    } else {
        rollout.status = RolloutStatus::Halted;
        rollout.recovery = Some(format!(
            "Kraken withdrew release {release}. No earlier eligible arena is available. Run game.launch with a different published release."
        ));
    }
    effects
        .events
        .push(json!({"withdrawn":release, "recovery":rollout.recovery}));
    s.dirty = true;
    Ok(false)
}

pub(super) fn activate(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    id: GroupId,
    effects: &mut Effects,
) -> Result<Option<Box<PendingSettings>>, ApiError> {
    let Some(launch) = s.desired.arena_launches.remove(&id) else {
        return Ok(None);
    };
    if let Some(policy) = launch.policy {
        group_mut(s, id)?.policy = policy;
    }
    effects
        .events
        .push(json!({"arena": id, "room": launch.room, "policy": launch.policy}));
    launch
        .room
        .map(|room| {
            PendingSettings::activate_room(env.tx, s.desired.network.id, room, env.now)
                .map(Box::new)
        })
        .transpose()
}
