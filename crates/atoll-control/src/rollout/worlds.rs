//! A restore is an instruction to the world owner, never a filesystem write
//! in a plan or a claim that the operator already copied the data.

use super::*;

pub(super) const HALTED: &str = "Wait for the writers to stop in instance.list. Plan and apply group.rollout.rollback with this network_id and group_id to restore the recorded checkpoints and start the previous template. A writer that failed its final save uses its last verified local checkpoint. Later world changes will be lost.";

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
    /// The original writer stopped without a final save. Verify and restore
    /// its last published checkpoint. No upgraded writer has started.
    RestoreLatest,
}

impl Slot {
    fn needs_restore(
        &self,
        migration: Option<Migration>,
        failure: Option<&RolloutFailure>,
    ) -> bool {
        if let Some(new) = self.new {
            // A failed preflight never opened this world. Other writers in
            // the same rollout may still need their saved checkpoints.
            migration == Some(Migration::RestoreRequired)
                && !failure
                    .is_some_and(|f| f.gate == GateFailure::NotStarted && f.lifetime == Some(new))
        } else {
            // Once the drain is issued, even cancelling mid-save must wait
            // for the original writer and account for its exit.
            self.state != SlotState::Queued
        }
    }
}

impl Rollout {
    pub(super) fn needs_restore(&self) -> bool {
        self.strategy == Strategy::InPlace
            && self
                .slots
                .iter()
                .any(|slot| slot.needs_restore(self.settings.migration, self.failure.as_ref()))
    }

    pub(super) fn completed_irreversible(&self) -> bool {
        self.status == RolloutStatus::Completed && self.needs_restore()
    }

    pub(super) fn restoring(&self, a: &Assignment) -> bool {
        matches!(
            self.status,
            RolloutStatus::Halted | RolloutStatus::Restoring
        ) && self.slots.iter().any(|slot| {
            slot.state == SlotState::Restoring && slot.restore.is_some_and(|r| r.matches(a))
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
        if restore && slot.new.is_none() && slot.checkpoint.is_none() {
            return Ok(Some(WorldChange::RestoreLatest));
        }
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
    // Scale-down retains the assignment for later reuse. A failed writer
    // may even retain Run intent if it exited before the count changed.
    let scaled_down = matches!(
        s.desired.group(id)?.policy,
        crate::Policy::Fixed { replicas } if (replicas as usize) < rollout.slots.len()
    );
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
        if scaled_down || a.intent != Intent::Run {
            return Err(conflict(
                "The group has withdrawn writers. Start every world on its original host before rolling back",
            ));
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
    require_writer_secrets(s, group.id, rollout.from)?;
    for slot in &mut rollout.slots {
        if !slot.needs_restore(rollout.settings.migration, rollout.failure.as_ref())
            || slot.state == SlotState::Restored
        {
            // A different world failed. Never roll back player writes on one
            // that has already resumed service.
            continue;
        }
        if !exited(s, slot.restore.or(slot.new).unwrap_or(slot.old)) {
            return Err(conflict(
                "Wait for all draining writers and earlier restore attempts to stop",
            ));
        }
        if slot.new.is_none() {
            // If rollback raced a successful exit, pin the exact save.
            if let Some(t) = s.observed.get(&slot.old.instance)
                && t.generation == slot.old.generation
                && t.phase == Phase::Stopped
                && let Some(RuntimeOutcome::Saved { generation, digest }) = &t.outcome
            {
                slot.checkpoint = Some(Checkpoint {
                    generation: *generation,
                    digest: digest.clone(),
                });
            }
            if slot.checkpoint.is_none() {
                effects.impact.warnings.push(format!(
                    "Writer {} has no confirmed final save. Restore its last verified local checkpoint. All later changes will be lost",
                    slot.old.instance
                ));
            }
        } else if slot.checkpoint.is_none() {
            return Err(conflict(
                "Missing checkpoint. Restore the backup taken before the upgrade",
            ));
        }
        restart_writer(s, env, rollout.from, slot, true, effects)?;
    }
    if effects.starts.is_empty() {
        return Err(conflict(
            "No writer can start on its original host. Check the node, port and startup budget before planning group.rollout.rollback again",
        ));
    }
    effects.reserve_maps(s, env)?;
    effects
        .impact
        .warnings
        .push("Each world marked restoring loses all changes since its checkpoint".into());
    let waiting = rollout
        .slots
        .iter()
        .filter(|s| s.state == SlotState::WaitingForCapacity)
        .count();
    if waiting > 0 {
        effects.impact.warnings.push(format!(
            "{waiting} writers still need capacity. After this batch starts, review group.rollout.rollback again for the remaining worlds"
        ));
    }
    if effects.impact.approvals.is_empty() {
        effects.impact.approvals.push("ops.production".into());
    }
    rollout.status = RolloutStatus::Restoring;
    rollout.recovery = Some("Check instance.list for the previous template and group.get for rolled_back. If the rollout halts again, follow rollout.recovery for the remaining worlds.".into());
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
    let slot = rollout
        .slots
        .iter_mut()
        .find(|slot| slot.restore.is_some_and(|r| r.matches(a)))
        .ok_or_else(|| conflict("Missing restore assignment"))?;
    slot.state = if phase == Phase::Ready {
        SlotState::Restored
    } else {
        SlotState::RestoreFailed
    };
    // Let every start in this reviewed batch settle before offering another
    // plan. Only failed and deferred writers can be selected by the next one.
    let has = |state| rollout.slots.iter().any(|slot| slot.state == state);
    if !has(SlotState::Restoring) {
        if has(SlotState::RestoreFailed) {
            rollout.status = RolloutStatus::Halted;
            rollout.recovery = Some("Restore failed. Check the last transition in instance.list, correct the problem on the owning node and plan group.rollout.rollback again with this network_id and group_id. It retries only the worlds that did not start. If the checkpoint is missing or damaged, recover it from the owning host's backup first.".into());
        } else if has(SlotState::WaitingForCapacity) {
            rollout.status = RolloutStatus::Halted;
            rollout.recovery = Some("Some writers still need capacity on their original hosts. Review group.rollout.rollback again with this network_id and group_id to restore the remaining worlds.".into());
        } else {
            rollout.status = RolloutStatus::RolledBack;
            rollout.recovery = None;
        }
    }
    let summary =
        json!({"status": rollout.status, "restore": Lifetime::of(a), "recovery": rollout.recovery});
    s.dirty = true;
    Ok(Some(summary))
}
