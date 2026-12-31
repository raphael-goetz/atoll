//! A followed release can change the instruction without changing the
//! process. The durable assignment stays on the last **acknowledged** pin.
//! Only the owning node sees the target while the switch is outstanding.

use super::*;
use atoll_kraken::{
    Kraken, ReleaseManifest, RevisionMetadata,
    builtin::{
        BLOCK, FONT, FURNITURE, FURNITURE_VERSION, GAME, GAME_VERSION, HOLOGRAM, HOLOGRAM_VERSION,
        HUD, ITEM, KIT, MAP, MAP_VERSION, MENU, MESSAGE, MOB, NPC, REWARD, RIG, SOUND,
        SOUND_EMITTER, VERSION,
    },
    library_file,
};
use atoll_types::ReleaseId;

use crate::{Desired, RELOAD_CAPABILITY};

mod item;
mod presentations;

pub(super) struct Comparison {
    required: BTreeSet<String>,
    reason: Option<String>,
}

pub(super) fn compare(
    store: &Store,
    network: NetworkId,
    source: ReleaseId,
    target: ReleaseId,
    configuration: atoll_store::BlobId,
    same_blocks: impl FnOnce(ReleaseId, ReleaseId) -> Result<bool, ApiError>,
) -> Result<Comparison, ApiError> {
    let cms = Kraken::new(store.clone(), network);
    let (old, next) = (cms.release(source)?, cms.release(target)?);
    let requests = crate::ContentRequests::load(store, configuration)?;
    let mut reason = incompatible(&cms, &old, &next, &requests)?;
    // Identical definitions may have different predecessor reservations.
    if reason.is_none()
        && next.content.values().any(|entry| entry.schema == BLOCK)
        && !same_blocks(source, target)?
    {
        reason = Some(
            "The Java pack's block state allocation changed. Clients need to join again.".into(),
        );
    }
    Ok(Comparison {
        required: next.compatibility.required_capabilities,
        reason,
    })
}

/// Decide once, against both complete, retained inputs. A failed read is an error, never
/// permission to retire a working server.
pub(super) fn replacement_reason(
    env: &Env<'_, impl ReadTransaction>,
    group: &Group,
    request: &BeginRollout,
    before: &Manifest,
    after: &Manifest,
    instances: &BTreeMap<InstanceId, Instance>,
    comparison: Option<&Result<Comparison, ApiError>>,
) -> Result<Option<String>, ApiError> {
    let (Some(source), Some(target)) = (before.content_release, after.content_release) else {
        return Ok(Some(
            "Adding or removing the first content snapshot requires a new server.".into(),
        ));
    };
    if matches!(group.kind, GroupKind::Game | GroupKind::Arena)
        || before.game.is_some()
        || (group.kind == GroupKind::Dev && before.capacity.matches > 0)
    {
        return Ok(Some(
            "Each match keeps its starting release and resource pack.".into(),
        ));
    }
    if request.settings.max_disconnects.is_some() {
        return Ok(Some(
            "The disconnect limit needs a new server generation to count losses.".into(),
        ));
    }
    let mut repinned = before.clone();
    repinned.content_release = Some(target);
    if &repinned != after {
        return Ok(Some(
            "Server settings or launch files need a new server.".into(),
        ));
    }
    let comparison = comparison
        .ok_or_else(|| conflict("Prepare both releases again"))?
        .as_ref()
        .map_err(Clone::clone)?;
    if comparison.reason.is_some() {
        return Ok(comparison.reason.clone());
    }
    let running = instances
        .values()
        .filter(|i| !i.phase.terminal())
        .map(|i| &i.assignment);
    if !crate::maps::same_map(
        env.store,
        env.tx,
        request.network_id,
        group,
        request.revision,
        after,
        running,
    )? {
        return Ok(Some(
            "The map of these servers changed. A running server keeps the map it started with."
                .into(),
        ));
    }
    for instance in instances.values().filter(|i| !i.phase.terminal()) {
        if !instance.serving_runtime(env.now).is_some_and(|runtime| {
            runtime.release == Some(source)
                && runtime.capabilities.contains(RELOAD_CAPABILITY)
                && comparison.required.is_subset(&runtime.capabilities)
        }) {
            return Ok(Some(
                "A running server does not support live updates for this release.".into(),
            ));
        }
    }
    Ok(None)
}

fn incompatible(
    cms: &Kraken,
    old: &ReleaseManifest,
    next: &ReleaseManifest,
    requests: &crate::ContentRequests,
) -> Result<Option<String>, ApiError> {
    if old.compatibility.allocation != next.compatibility.allocation {
        return Ok(Some(
            "The block state allocation changed. Clients need to join again.".into(),
        ));
    }
    // The files of the asset library reach players in the pack, and an entry
    // names the ones that a server reads. Both have their own checks.
    let launch = |release: &ReleaseManifest| {
        let mut artifacts = release.artifacts.clone();
        artifacts.retain(|name, _| library_file(name).is_none());
        artifacts
    };
    if old.environment != next.environment
        || old.compatibility != next.compatibility
        || launch(old) != launch(next)
    {
        return Ok(Some(
            "The environment, runtime requirements or launch artifacts changed.".into(),
        ));
    }
    // Visit additions, removals and revisions. The server compiles the sealed
    // graph, so a change to even one unsupported family concerns the whole set.
    // A definition can enter or leave the selected graph in this rollout.
    // Unknown changes outside both graphs have no proven live reader.
    let compiler = requests.compiler()?;
    let grant = requests.grant(&compiler, "rollout", next);
    let mut selected = grant.graph_entries(old);
    selected.extend(grant.graph_entries(next));
    let ids = old
        .content
        .keys()
        .chain(next.content.keys())
        .collect::<BTreeSet<_>>();
    for id in ids {
        let (a, b) = (old.content.get(id), next.content.get(id));
        if a == b {
            continue;
        }
        let row = a.or(b).ok_or_else(|| missing("Missing release entry"))?;
        if let (Some(a), Some(b)) = (a, b)
            && (a.schema != b.schema || a.schema_version != b.schema_version)
        {
            return Ok(Some(format!("The schema of {} changed.", row.key)));
        }
        let payload = |pin: &RevisionMetadata| {
            cms.get(pin.id, Some(pin.revision))?
                .filter(|row| row.digest == pin.digest)
                .map(|row| row.payload)
                .ok_or_else(|| missing("Missing pinned content revision"))
        };
        let reason = match row.schema.as_str() {
            // Block effects keep event names in the generation's registry.
            SOUND if a.zip(b).is_some_and(|(a, b)| a.key != b.key) => {
                "A sound key changed. Block effects need the new name at startup."
            }
            MENU | MESSAGE | FONT | HUD | SOUND | SOUND_EMITTER => continue,
            _ if presentations::live(&row.schema, row.schema_version) => continue,
            // Only servers with matches host a game, and they never get here.
            // Any other server reads a game's name, kits and settings for its
            // menus and figures, which the switch compiles as a start does.
            // Nobody but the match host reads a game's program, map or rewards.
            GAME if row.schema_version == GAME_VERSION => continue,
            MAP if row.schema_version == MAP_VERSION => continue,
            GAME | MAP | KIT | REWARD if row.schema_version == VERSION => continue,
            ITEM => {
                if let (Some(a), Some(b)) = (a, b)
                    && let Some(reason) = item::replacement_reason(&payload(a)?, &payload(b)?)
                {
                    reason
                } else {
                    continue;
                }
            }
            BLOCK => "A custom block changed. Clients need its block states at join.",
            MOB | FURNITURE | NPC | HOLOGRAM | RIG => {
                if let (Some(a), Some(b)) = (a, b)
                    && a.key == b.key
                    && mutable_fields(&row.schema, row.schema_version, payload(a)?, payload(b)?)
                {
                    continue;
                }
                match row.schema.as_str() {
                    NPC => "Only text, dialogue and click actions can change on existing NPCs.",
                    HOLOGRAM => "Holograms must keep their placement and click area.",
                    MOB => "Only drops can change on existing mobs.",
                    RIG => "Only texture bindings can change on an existing rig.",
                    _ => "Only seat heights can change on existing furniture.",
                }
            }
            // JSON definitions have no engine-owned state. A schema change
            // still hits the version check above, like any native reader.
            family
                if selected.contains(id)
                    && atoll_kraken::builtin::validation::native_version(family).is_none() =>
            {
                continue;
            }
            _ => "This content type needs a new server.",
        };
        return Ok(Some(format!(
            "{reason} Changed entry {} ({})",
            row.key, row.schema
        )));
    }
    Ok(None)
}

// Normalize only the explicitly replaceable fields, then require *all*
// remaining fields to match, including any introduced by a future schema.
fn mutable_fields(schema: &str, version: u32, mut old: Value, mut next: Value) -> bool {
    let allowed: &[&str] = match schema {
        MOB => &["drops"],
        // The pack reserves each display selector by rig and bone ID. The
        // unchanged model supplies every transform, hitbox anchor and clip.
        RIG => &["textures"],
        NPC => &["name", "locales", "on_click", "dialogue"],
        // A clickable hologram sizes its click area from the text. Replacing
        // either the box or its geometry needs a new figure.
        HOLOGRAM => match (old["on_click"].is_null(), next["on_click"].is_null()) {
            (true, true) => {
                if version == HOLOGRAM_VERSION {
                    for payload in [&mut old, &mut next] {
                        if let Some(empty) = payload.pointer_mut("/destination/empty") {
                            *empty = Value::Null;
                        }
                    }
                }
                &["lines", "locales", "on_click"]
            }
            (false, false) => &["on_click"],
            _ => return false,
        },
        FURNITURE if version == FURNITURE_VERSION => {
            for payload in [&mut old, &mut next] {
                if let Some(seats) = payload
                    .pointer_mut("/shape/seats")
                    .and_then(Value::as_array_mut)
                {
                    for seat in seats {
                        if let Some(height) = seat.pointer_mut("/position/1") {
                            *height = Value::Null;
                        }
                    }
                }
            }
            return old == next;
        }
        _ => return false,
    };
    for payload in [&mut old, &mut next] {
        let Some(object) = payload.as_object_mut() else {
            return false;
        };
        for field in allowed {
            object.remove(*field);
        }
    }
    old == next
}

/// Node instructions and artifact authorization follow the exact same pin.
pub(crate) fn instruction(desired: &Desired, a: &Assignment) -> Result<Assignment, ApiError> {
    let mut instruction = a.clone();
    if let Some(rollout) = desired.group(a.group_id)?.rollout.as_ref()
        && rollout.strategy == Strategy::Live
        && rollout.running()
        && rollout
            .slots
            .iter()
            .any(|slot| slot.new.is_some_and(|new| new.matches(a)))
    {
        instruction.revision = rollout.target();
    }
    Ok(instruction)
}

pub(crate) fn withdrawal(desired: &Desired, a: &Assignment) -> Result<Option<u64>, ApiError> {
    Ok(desired
        .group(a.group_id)?
        .rollout
        .as_ref()
        .filter(|r| {
            r.strategy == Strategy::Live
                && r.status == RolloutStatus::RollingBack
                && r.slots.iter().any(|slot| {
                    slot.state == SlotState::Replacing && slot.new.is_some_and(|n| n.matches(a))
                })
        })
        .and_then(|r| r.cursor))
}

impl Rollout {
    fn switch_expired(&self, now: Timestamp) -> bool {
        let limit = u64::from(self.settings.limits.max_startup_seconds);
        self.switching_since
            .and_then(|start| now.duration_since(start))
            .is_some_and(|elapsed| elapsed.as_secs() >= limit)
    }

    fn target(&self) -> u64 {
        if self.status == RolloutStatus::RollingBack {
            self.from
        } else {
            self.to
        }
    }

    // A prior heartbeat can still be in flight when an operator asks to roll
    // back. Keep both inputs authorized until the node has processed that
    // instruction and confirmed the original snapshot.
    fn accepts(&self, a: &Assignment, revision: u64, cursor: u64) -> bool {
        self.strategy == Strategy::Live
            && self.running()
            && self.slots.iter().any(|slot| {
                slot.state == SlotState::Replacing && slot.new.is_some_and(|new| new.matches(a))
            })
            && ((revision == self.target() && self.cursor.is_some_and(|start| cursor >= start))
                || (self.status == RolloutStatus::RollingBack && revision == self.to))
    }
}

/// Only two releases can be valid, and only while this lifetime has a live
/// instruction. Other runtime requirements stay those of the same process.
pub(crate) fn validate_pin(
    desired: &Desired,
    a: &Assignment,
    release: Option<ReleaseId>,
    cursor: u64,
) -> Result<Option<u64>, ApiError> {
    let Some(rollout) = desired.group(a.group_id)?.rollout.as_ref() else {
        return Ok(None);
    };
    for revision in [rollout.from, rollout.to] {
        if rollout.accepts(a, revision, cursor)
            && desired.manifest(a.template_id, revision)?.content_release == release
        {
            return Ok(Some(revision));
        }
    }
    Ok(None)
}

pub(super) fn next_cursor(s: &Snapshot) -> Result<u64, ApiError> {
    s.generation()?
        .checked_add(1)
        .ok_or_else(|| conflict("Assignment cursor exhausted"))
}

/// Persist a successful boundary in the same transaction as the authenticated
/// heartbeat. A later sample gap must not temporarily route on the other pin.
pub(super) fn observe(
    tx: &impl ReadTransaction,
    s: &mut Snapshot,
    health: &crate::InstanceHealth,
    cursor: u64,
    now: Timestamp,
) -> Result<Option<Value>, ApiError> {
    let Some(report) = health.runtime.as_ref().filter(|_| health.ready) else {
        return Ok(None);
    };
    let Some(a) = s.desired.assignments.get(&health.instance_id) else {
        return Ok(None);
    };
    let id = a.group_id;
    let lifetime = Lifetime::of(a);
    let Some(rollout) = s
        .desired
        .group(id)?
        .rollout
        .as_ref()
        .filter(|r| r.strategy == Strategy::Live && r.running())
    else {
        return Ok(None);
    };
    let target = rollout.target();
    let current = rollout.cursor.is_some_and(|start| cursor >= start);
    let Some(index) = rollout
        .slots
        .iter()
        .position(|slot| slot.state == SlotState::Replacing && slot.new == Some(lifetime))
    else {
        return Ok(None);
    };
    let pin = s.desired.manifest(a.template_id, target)?.content_release;
    let rejecting = current
        && report
            .reload_failure
            .as_ref()
            .is_some_and(|failure| pin == Some(failure.release) && report.release != pin);
    let revision = validate_pin(&s.desired, a, report.release, cursor)?;
    let rollback = rollout.status == RolloutStatus::RollingBack;
    // Tick counts and the node's poll cursor can both advance while an
    // earlier monitor reply is still waiting for its activation receipt.
    let confirmed = !rollback || report.withdrawn == rollout.cursor;
    if let Some(revision) = revision
        && let Some(a) = s.desired.assignments.get_mut(&health.instance_id)
        && a.revision != revision
    {
        a.revision = revision;
        s.dirty = true;
    }
    let rollout = group_mut(s, id)?
        .rollout
        .as_mut()
        .ok_or_else(|| missing("Missing live rollout"))?;
    if rejecting && !rollback {
        // A temporary restore failure belongs to the individual runtime.
        // Keep the original reason for reversing the whole deployment.
        rollout.reason = report.reload_failure.as_ref().map(|f| f.message.clone());
        return roll_back(tx, s, id, GateFailure::Reload, Some(lifetime), now).map(Some);
    }
    if current && revision == Some(target) && report.reload_failure.is_none() && confirmed {
        if !rollback && rollout.switch_expired(now) {
            return roll_back(tx, s, id, GateFailure::Startup, Some(lifetime), now).map(Some);
        }
        rollout.slots[index].state = SlotState::Done;
        s.dirty = true;
    }
    Ok(None)
}

/// Reissue the previous immutable release to *every* started slot, including
/// one whose final success may still be on the wire. No process drains.
pub(super) fn reverse(
    s: &mut Snapshot,
    group_id: GroupId,
    mut rollout: Rollout,
    gate: GateFailure,
    lifetime: Option<Lifetime>,
    now: Timestamp,
) -> Result<Value, ApiError> {
    rollout.cursor = Some(next_cursor(s)?);
    rollout.switching_since = Some(now);
    rollout.failure = Some(RolloutFailure { gate, lifetime });
    if rollout.reason.is_none() {
        let waited = lifetime.is_some_and(|ended| {
            let mut slots = rollout.slots.iter();
            slots.any(|slot| slot.new.is_none() && slot.old == ended)
        });
        let reason = match gate {
            GateFailure::Interrupted if waited => {
                "A server stopped or restarted before its turn in the update."
            }
            GateFailure::Startup => "The server did not confirm the update before the deadline.",
            GateFailure::Memory => "The update exceeded the memory limit.",
            GateFailure::Tick => "A tick exceeded the time limit after the update.",
            GateFailure::Rate => "The tick rate fell below the limit after the update.",
            GateFailure::Exited => "The server exited during the update.",
            GateFailure::Interrupted => "The server was stopped during the update.",
            GateFailure::Requested => "An operator canceled the update.",
            _ => "The server could not apply the update.",
        };
        rollout.reason = Some(reason.into());
    }
    for slot in &mut rollout.slots {
        if slot.new.is_some() {
            slot.state = if exited(s, slot.old) {
                SlotState::Done
            } else {
                SlotState::Replacing
            };
        }
    }
    rollout.status = if rollout
        .slots
        .iter()
        .any(|slot| slot.state == SlotState::Replacing)
    {
        RolloutStatus::RollingBack
    } else {
        rollout.switching_since = None;
        rollout.cursor = None;
        RolloutStatus::RolledBack
    };
    let summary = json!({
        "status": rollout.status, "failure": rollout.failure, "reason": rollout.reason,
        "revision": rollout.from,
    });
    group_mut(s, group_id)?.rollout = Some(rollout);
    s.dirty = true;
    Ok(summary)
}

fn ready_for_batch(i: &Instance, old: Lifetime, from: u64, now: Timestamp) -> bool {
    old.matches(&i.assignment)
        && i.assignment.revision == from
        && i.serving_runtime(now).is_some_and(|r| {
            r.release.is_some()
                && r.release == i.content_release
                && r.capabilities.contains(RELOAD_CAPABILITY)
        })
}

/// A live batch is complete only after every participating generation has
/// confirmed the exact requested release. A timeout starts with this batch,
/// not with the process that may have been running for weeks.
pub(super) fn advance(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    group: &Group,
    observed: &BTreeMap<InstanceId, Instance>,
    rollout: &mut Rollout,
    effects: &mut Effects,
) -> Result<(), ApiError> {
    let rollback = rollout.status == RolloutStatus::RollingBack;
    if rollback && rollout.switching_since.is_none() {
        // Rollbacks started before restore deadlines were recorded.
        rollout.switching_since = Some(env.now);
    }
    let expired = rollout.switch_expired(env.now);
    let mut waiting = false;
    let mut withdrawn = Vec::new();
    for slot in &mut rollout.slots {
        let lifetime = slot.new.unwrap_or(slot.old);
        let active = observed
            .get(&lifetime.instance)
            .filter(|i| lifetime.matches(&i.assignment) && !i.phase.terminal());
        if rollback {
            if slot.new.is_some() && slot.state != SlotState::Done {
                match active {
                    None => slot.state = SlotState::Done,
                    Some(_) if !expired => waiting = true,
                    Some(i) => {
                        if i.assignment.intent == Intent::Run {
                            drain(s, group.id, lifetime, Intent::Drain, env.now, effects)?;
                        }
                        slot.state = SlotState::Draining;
                        withdrawn.push(lifetime);
                    }
                }
            }
            continue;
        }
        let gate = match active {
            // A server that only waited for its turn never saw the release, so
            // its end says nothing about it.
            None if slot.new.is_none() => Some(GateFailure::Interrupted),
            None => Some(GateFailure::Exited),
            // A replacement process never inherits the authorization of
            // the generation that passed the initial compatibility check.
            Some(i) if slot.new.is_none() => (!ready_for_batch(i, lifetime, rollout.from, env.now))
                .then_some(GateFailure::Interrupted),
            Some(i) if i.assignment.intent != Intent::Run => Some(GateFailure::Interrupted),
            Some(i)
                if slot.state != SlotState::Done
                    || !i.routing_replica(env.now).ready
                    || !i
                        .runtime
                        .as_ref()
                        .is_some_and(|r| r.metrics.rss_bytes > 0 && r.metrics.tick_ns > 0) =>
            {
                waiting = true;
                expired.then_some(GateFailure::Startup)
            }
            Some(_) => None,
        };
        if let Some(gate) = gate {
            let summary = roll_back(env.tx, s, group.id, gate, Some(lifetime), env.now)?;
            effects.events.push(json!({"rollback": summary}));
            *rollout = s
                .desired
                .group(group.id)?
                .rollout
                .clone()
                .ok_or_else(|| missing("Missing live rollout"))?;
            return Ok(());
        }
    }
    if waiting {
        return Ok(());
    }
    if !rollback {
        rollout.batch += 1;
        if (rollout.batch as usize) < rollout.batches.len() {
            return start_batch(s, env, group.id, rollout, effects);
        }
    }
    rollout.cursor = None;
    rollout.switching_since = None;
    rollout.status = if !withdrawn.is_empty() {
        let reason = "The restore deadline passed. Unconfirmed servers are draining. Run group.reconcile after they exit.";
        rollout.reason = Some(reason.into());
        effects.impact.recovery.push(reason.into());
        effects.events.push(json!({"restore_failed": withdrawn}));
        RolloutStatus::RestoreFailed
    } else if rollback {
        RolloutStatus::RolledBack
    } else {
        RolloutStatus::Completed
    };
    let revision = if rollback { rollout.from } else { rollout.to };
    group_mut(s, group.id)?.revision = revision;
    effects
        .events
        .push(json!({"status": rollout.status, "revision": revision}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_kraken::{BuildOutput, DraftEdit, builtin::BindingCatalog};
    use atoll_store::{BlobId, Storage as _};
    use atoll_types::{AccountId, ContentId};

    #[test]
    fn a_new_library_file_stays_live_and_a_new_launch_artifact_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let cms = Kraken::new(store.clone(), NetworkId::generate());
        cms.register_builtins(&BindingCatalog::default()).unwrap();
        let text = json!({
            "locales": {"network_default": "en", "required": ["en"]}, "placeholders": {},
            "text": {"translations": {"en": "Hello"}, "packaged": "Hello"}
        });
        let publish = |entry: &str, library: bool, name: &str, bytes: &[u8]| {
            let author = AccountId::generate();
            let row = cms
                .create(entry.parse().unwrap(), MESSAGE, 1, text.clone())
                .unwrap();
            let draft = cms.create_draft("dev", "Welcome", author).unwrap();
            let edits = [DraftEdit::Pin(row.reference())];
            let draft = cms
                .save_draft(draft.id, draft.edit_version, &edits)
                .unwrap();
            let artifacts = BTreeMap::from([(name.to_owned(), store.blobs().put(bytes).unwrap())]);
            let candidate = if library {
                cms.clone()
                    .with_release_check(move |_| Ok(Some(artifacts.clone())))
                    .submit_draft(draft.id, draft.edit_version)
            } else {
                cms.submit_with(draft.id, draft.edit_version, |_| {
                    Ok(BuildOutput {
                        artifacts,
                        ..BuildOutput::default()
                    })
                })
            }
            .unwrap();
            cms.publish(draft.id, candidate.digest, author).unwrap()
        };
        let red = publish("hub:first", true, "hub:textures/coin.png", b"red");
        let blue = publish("hub:second", true, "hub:textures/coin.png", b"blue");
        assert!(
            incompatible(&cms, &red, &blue, &Default::default())
                .unwrap()
                .is_none()
        );
        let map = publish("hub:third", false, "map", b"map");
        assert!(
            incompatible(&cms, &blue, &map, &Default::default())
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_queued_replica_must_still_serve_the_checked_pin_on_the_same_generation() {
        let now = Timestamp::now();
        let mut i: Instance = serde_json::from_value(json!({
            "id": InstanceId::generate(), "group_id": GroupId::generate(),
            "template_id": atoll_types::TemplateId::generate(), "node_id": NodeId::generate(),
            "generation": 1, "revision": 3, "intent": "run", "port": 23302,
            "phase": "ready", "runtime_at": now, "transitions": [],
            "content_release": ReleaseId::generate()
        }))
        .unwrap();
        let old = Lifetime::of(&i.assignment);
        let mut report = crate::RuntimeReport {
            phase: crate::RuntimePhase::Ready,
            release: i.content_release,
            ..Default::default()
        };
        report.metrics.tick_count = 2;
        report.capabilities.insert(RELOAD_CAPABILITY.into());
        i.runtime = Some(report);
        assert!(ready_for_batch(&i, old, 3, now));
        i.assignment.generation += 1;
        assert!(!ready_for_batch(&i, old, 3, now));
        let restarted = Lifetime::of(&i.assignment);
        i.runtime.as_mut().unwrap().capabilities.clear();
        assert!(!ready_for_batch(&i, restarted, 3, now));
        i.runtime
            .as_mut()
            .unwrap()
            .capabilities
            .insert(RELOAD_CAPABILITY.into());
        i.content_release = Some(ReleaseId::generate());
        assert!(!ready_for_batch(&i, restarted, 3, now));
    }

    #[test]
    fn a_new_recording_keeps_the_block_effect_name_but_a_rename_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let cms = Kraken::new(Store::open(dir.path()).unwrap(), NetworkId::generate());
        let id = ContentId::generate();
        let release = |key: &str, recording: &[u8]| {
            let digest = BlobId::digest(recording);
            let sound = RevisionMetadata {
                id,
                key: key.parse().unwrap(),
                revision: 1,
                schema: SOUND.into(),
                schema_version: 1,
                parent: None,
                payload: (),
                digest,
                tombstone: false,
                dependencies: Vec::new(),
            };
            ReleaseManifest {
                release: ReleaseId::generate(),
                environment: "dev".into(),
                generation: 1,
                parent: None,
                content: BTreeMap::from([(id, sound)]),
                artifacts: BTreeMap::new(),
                bound: false,
                compatibility: Default::default(),
                digest,
            }
        };
        let old = release("hub:pop", b"first");
        let changed = release("hub:pop", b"edited");
        let renamed = release("hub:puff", b"first");
        assert!(
            incompatible(&cms, &old, &changed, &Default::default())
                .unwrap()
                .is_none()
        );
        assert!(
            incompatible(&cms, &old, &renamed, &Default::default())
                .unwrap()
                .is_some()
        );
        let mut reallocated = changed;
        reallocated.compatibility.allocation = Some(BlobId::digest(b"states"));
        let reason = incompatible(&cms, &old, &reallocated, &Default::default())
            .unwrap()
            .unwrap();
        assert!(reason.contains("block state allocation"));
    }

    #[test]
    fn games_change_live_and_what_a_game_brings_for_the_world_does_not() {
        use atoll_kraken::builtin::{NETWORK_SETTINGS, SCENE};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let config = store
            .blobs()
            .put(b"[server]\n[content]\ntypes = ['test.steps']")
            .unwrap();
        let requests = crate::ContentRequests::load(&store, config).unwrap();
        let cms = Kraken::new(store, NetworkId::generate());
        let id = ContentId::generate();
        let release = |schema: &str, version: u32, revision: Option<u64>| {
            let digest = BlobId::digest(format!("{revision:?}").as_bytes());
            let row = revision.map(|revision| RevisionMetadata {
                id,
                key: "hub:hill".parse().unwrap(),
                revision,
                schema: schema.into(),
                schema_version: version,
                parent: None,
                payload: (),
                digest,
                tombstone: false,
                dependencies: Vec::new(),
            });
            ReleaseManifest {
                release: ReleaseId::generate(),
                environment: "dev".into(),
                generation: 1,
                parent: None,
                content: row.into_iter().map(|row| (id, row)).collect(),
                artifacts: BTreeMap::new(),
                bound: false,
                compatibility: Default::default(),
                digest,
            }
        };
        // A changed, a new and a removed entry.
        let reasons = |schema, version| {
            [(Some(1), Some(2)), (None, Some(1)), (Some(1), None)].map(|(old, next)| {
                let (old, next) = (
                    release(schema, version, old),
                    release(schema, version, next),
                );
                incompatible(&cms, &old, &next, &requests).unwrap()
            })
        };
        assert_eq!(reasons(GAME, GAME_VERSION), [None, None, None]);
        assert_eq!(reasons(MAP, MAP_VERSION), [None, None, None]);
        for schema in [GAME, MAP, KIT, REWARD] {
            assert_eq!(reasons(schema, VERSION), [None, None, None], "{schema}");
        }
        assert_eq!(reasons("test.steps", 4), [None, None, None]);
        // A selected row can refer to one place without subscribing to all
        // places. Only that place may follow the live path.
        let root = ContentId::generate();
        let route = |revision| {
            let mut manifest = release("test.place", 1, Some(revision));
            let mut steps = manifest.content[&id].clone();
            steps.id = root;
            steps.key = "hub:route".parse().unwrap();
            steps.schema = "test.steps".into();
            steps.dependencies.push(atoll_kraken::Dependency {
                path: "/steps/0/place".into(),
                id,
                schema: "test.place".into(),
            });
            manifest.content.insert(root, steps);
            manifest
        };
        let (old, next) = (route(1), route(2));
        assert!(
            incompatible(&cms, &old, &next, &requests)
                .unwrap()
                .is_none()
        );
        for reason in reasons("test.place", 1) {
            assert!(reason.unwrap().contains("hub:hill"));
        }
        // Nobody has checked what a server does with a later version.
        for (schema, version) in [
            ("test.unknown", 4),
            (GAME, GAME_VERSION + 1),
            (SCENE, 2),
            (NETWORK_SETTINGS, VERSION),
            (BLOCK, VERSION),
        ] {
            for reason in reasons(schema, version) {
                let reason = reason.unwrap();
                let named = format!("Changed entry hub:hill ({schema})");
                assert!(reason.ends_with(&named), "{reason}");
            }
        }
    }

    #[test]
    fn a_rig_can_rebind_its_textures_but_must_keep_the_exact_model() {
        let rig = |model, skin| {
            json!({
                "model":{"path":"demo:guide.bbmodel","hash":model},
                "textures":{"coat":{"path":"demo:coat.png","hash":skin}}
            })
        };
        let old = rig("first", "red");
        assert!(mutable_fields(RIG, 1, old.clone(), rig("first", "green")));
        assert!(!mutable_fields(RIG, 1, old, rig("edited", "green")));
    }

    #[test]
    fn npc_dialogue_can_change_but_the_figure_stays_in_place() {
        let old = json!({"name":"Guide","placements":[1],"dialogue":[1],"skin":"merchant"});
        let mut next = json!({
            "name":"Host", "placements":[1],"dialogue":[2],"skin":"merchant",
            "on_click":{"menu":"islands"}, "locales":{"network_default":"en"}
        });
        let change = |next| mutable_fields(NPC, 3, old.clone(), next);
        assert!(change(next.clone()));
        next["placements"] = json!([2]);
        assert!(!change(next.clone()));
        next["placements"] = json!([1]);
        next["skin"] = json!("sailor");
        assert!(!change(next));
    }

    #[test]
    fn holograms_keep_their_click_area() {
        let text = json!({"lines":["Welcome"]});
        let translated = json!({"lines":["Welcome","Home"],"on_click":null,"locales":{}});
        let click = json!({"lines":["Welcome"],"on_click":{"menu":"islands"}});
        let mut changed = json!({"lines":["Welcome"],"on_click":{"menu":"travel"}});
        let allowed = |a: &Value, b: &Value| mutable_fields(HOLOGRAM, 1, a.clone(), b.clone());
        assert!(allowed(&text, &translated));
        assert!(allowed(&click, &changed));
        assert!(!allowed(&text, &click));
        assert!(!allowed(&click, &text));
        changed["lines"] = json!(["Welcome", "Home"]);
        assert!(!allowed(&click, &changed));
    }

    #[test]
    fn destination_sign_can_change_its_empty_line_without_moving_a_click_area() {
        let sign = |route, text, click| {
            json!({
                "destination":{"route":route,"empty":{"packaged":text}}, "on_click":click
            })
        };
        let allowed = |click: Value, route| {
            mutable_fields(
                HOLOGRAM,
                HOLOGRAM_VERSION,
                sign("game", "Nobody here", click.clone()),
                sign(route, "Empty", click),
            )
        };
        assert!(allowed(Value::Null, "game"));
        assert!(!allowed(Value::Null, "other"));
        assert!(!allowed(json!({"menu":"islands"}), "game"));
    }

    #[test]
    fn a_seat_height_does_not_authorize_other_shape_edits() {
        let piece = |x, y| json!({"shape":{"seats":[{"position":[x,y,0.5],"yaw":0}]}});
        let change = |next| mutable_fields(FURNITURE, FURNITURE_VERSION, piece(0.5, 0.5), next);
        assert!(change(piece(0.5, 0.75)));
        assert!(!change(piece(0.75, 0.75)));
        assert!(!change(json!({"shape":{"seats":[]}})));
    }

    #[test]
    fn mob_drops_can_change_without_replacing_the_actor_or_spawn_rules() {
        let mob = |health, drops| json!({"stats":{"max_health":health},"drops":[{"max":drops}]});
        assert!(mutable_fields(MOB, 1, mob(20, 1), mob(20, 2)));
        assert!(!mutable_fields(MOB, 1, mob(20, 1), mob(30, 2)));
        let mut next = mob(20, 2);
        next["spawn_rules"] = json!([]);
        assert!(!mutable_fields(MOB, 1, mob(20, 1), next));
    }
}
