//! A restore is an instruction to the world owner, never a filesystem write
//! in a plan or a claim that the operator already copied the data.

use super::*;

pub(super) const HALTED: &str = "Wait for the upgraded writers to stop in instance.list. Plan and apply group.rollout.rollback with this network_id and group_id to restore the recorded checkpoints and start the previous template. All world changes since those checkpoints will be lost.";

/// Work the owning node must finish before launching this exact generation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorldChange {
    /// Check the stopped world against the previous writer's final save.
    Verify(Checkpoint),
    /// Also keep a separate copy that survives normal checkpoint rotation.
    Preserve(Checkpoint),
    /// Replace the world with this verified checkpoint before starting.
    Restore(Checkpoint),
}

impl Rollout {
    pub(super) fn needs_restore(&self) -> bool {
        self.strategy == Strategy::InPlace
            && self.settings.migration == Some(Migration::RestoreRequired)
            && self.slots.iter().any(|slot| slot.new.is_some())
    }

    pub(super) fn completed_irreversible(&self) -> bool {
        self.status == RolloutStatus::Completed && self.needs_restore()
    }

    pub(super) fn restoring(&self, a: &Assignment) -> bool {
        matches!(
            self.status,
            RolloutStatus::Halted | RolloutStatus::Restoring
        ) && self.slots.iter().any(|slot| {
            slot.state != SlotState::Restored && slot.restore.is_some_and(|r| r.matches(a))
        })
    }

    pub(crate) fn world_change(&self, a: &Assignment) -> Result<Option<WorldChange>, ApiError> {
        if self.strategy != Strategy::InPlace || a.intent != Intent::Run {
            return Ok(None);
        }
        let restore = self.restoring(a);
        if !restore && !self.replacement(a) {
            return Ok(None);
        }
        let slot = self
            .slots
            .iter()
            .find(|slot| slot.old.instance == a.id && slot.node_id == a.node_id)
            .ok_or_else(|| conflict("The world must start on its original host"))?;
        let checkpoint = slot
            .checkpoint
            .clone()
            .ok_or_else(|| conflict("Missing world checkpoint"))?;
        let change = if restore {
            WorldChange::Restore(checkpoint)
        } else if self.settings.migration == Some(Migration::RestoreRequired) {
            WorldChange::Preserve(checkpoint)
        } else {
            WorldChange::Verify(checkpoint)
        };
        Ok(Some(change))
    }
}

/// A completed rollout can still go back after ordinary restarts, provided
/// every world still has its original owner and a recorded way back.
pub(super) fn check_owners(
    s: &Snapshot,
    id: GroupId,
    rollout: &mut Rollout,
) -> Result<(), ApiError> {
    let changed = || {
        conflict(
            "The set of worlds changed after the rollout. Restore the backup taken before the upgrade",
        )
    };
    if s.desired
        .assignments
        .values()
        .filter(|a| a.group_id == id)
        .count()
        != rollout.slots.len()
    {
        return Err(changed());
    }
    for slot in &mut rollout.slots {
        let a = s
            .desired
            .assignments
            .get(&slot.old.instance)
            .ok_or_else(changed)?;
        if a.group_id != id
            || a.node_id != slot.node_id
            || a.revision != rollout.to
            || slot.checkpoint.is_none()
            || slot.new.is_none_or(|n| n.generation > a.generation)
        {
            return Err(changed());
        }
        slot.new = Some(Lifetime::of(a));
    }
    Ok(())
}

pub(super) fn restore(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    group: &Group,
    mut rollout: Rollout,
    effects: &mut Effects,
) -> Result<(), ApiError> {
    if !rollout.needs_restore() || group.revision != rollout.from {
        return Err(conflict("No matching rollback checkpoints for this group"));
    }
    let previous = s.desired.manifest(group.template_id, rollout.from)?;
    previous.validate_runtime(env.store, s.desired.network.id)?;
    for slot in &mut rollout.slots {
        let Some(new) = slot.new else { continue };
        if slot.state == SlotState::Restored {
            // A different world failed. Never roll back player writes on one
            // that has already resumed service.
            continue;
        }
        if !exited(s, slot.restore.unwrap_or(new)) {
            return Err(conflict(
                "Wait for all upgraded writers and earlier restore attempts to stop",
            ));
        }
        if slot.checkpoint.is_none() {
            return Err(conflict(
                "Missing checkpoint. Restore the backup taken before the upgrade",
            ));
        }
        restart_writer(s, env, rollout.from, slot, true, effects)?;
    }
    effects.reserve_maps(s, env)?;
    effects.impact.warnings.push(
        "This replaces the affected worlds. All changes since the listed checkpoints will be lost"
            .into(),
    );
    if effects.impact.approvals.is_empty() {
        effects.impact.approvals.push("ops.production".into());
    }
    rollout.status = RolloutStatus::Restoring;
    rollout.recovery = Some("Check instance.list for the previous template and group.get for rolled_back. If a restore fails, correct the reported problem and plan group.rollout.rollback again.".into());
    group_mut(s, group.id)?.rollout = Some(rollout);
    s.dirty = true;
    Ok(())
}

/// Releasing the scaling fence depends on authenticated readiness of the
/// assigned restore lifetimes. Failure leaves the recovery action available.
pub(super) fn check_restore(
    s: &mut Snapshot,
    a: &Assignment,
    phase: Phase,
) -> Result<Option<Value>, ApiError> {
    if phase != Phase::Ready && !phase.terminal() {
        return Ok(None);
    }
    let Some(rollout) = group_mut(s, a.group_id)?
        .rollout
        .as_mut()
        .filter(|r| r.restoring(a))
    else {
        return Ok(None);
    };
    if phase == Phase::Ready {
        if let Some(slot) = rollout
            .slots
            .iter_mut()
            .find(|slot| slot.restore.is_some_and(|r| r.matches(a)))
        {
            slot.state = SlotState::Restored;
        }
        if rollout
            .slots
            .iter()
            .all(|slot| slot.new.is_none() || slot.state == SlotState::Restored)
        {
            rollout.status = RolloutStatus::RolledBack;
            rollout.recovery = None;
        }
    } else {
        rollout.status = RolloutStatus::Halted;
        rollout.recovery = Some("Restore failed. Check the last transition in instance.list, correct the problem on the owning node and plan group.rollout.rollback again with this network_id and group_id. It retries only the worlds that did not start.".into());
    }
    let summary =
        json!({"status": rollout.status, "restore": Lifetime::of(a), "recovery": rollout.recovery});
    s.dirty = true;
    Ok(Some(summary))
}
