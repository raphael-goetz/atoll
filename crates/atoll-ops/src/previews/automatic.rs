//! An installation worker, independent of browser visits and credentials.
//! Only the candidate scan is speculative. Admission, the job lease and the
//! revision marker live in the same store as the normal render operation.

use std::collections::HashMap;

use atoll_control::{Boundary, ListInstances, ListNetworks, Query};
use atoll_types::Timestamp;
use atoll_world::chunk::ChunkKind;

use super::*;
use crate::{Call, Mode, Plan, Principal, PrincipalKind};

#[cfg(test)]
mod tests;

pub(crate) const SYSTEM: &str = "system:map-preview";
const MAX_CHUNKS: usize = 1_024;
// Keep the last attempt even after job history is pruned, as long as the map
// revision has a picture. These identifiers do not pin any blobs. A deliberate
// manual retry may replace a terminal job.
const ATTEMPTS: Table<Target, jobs::JobId> = Table::new("ops.map_preview_attempts", 1);

const ATTEMPTED_WITH: Table<Target, Stamp> = Table::new("ops.map_attempt_generation", 1);

pub(super) fn attempt(tx: &impl ReadTransaction, key: &Target) -> atoll_store::Result<Option<u64>> {
    Ok(tx
        .get(ATTEMPTED_WITH, key)?
        .and_then(|row| row.value.generation()))
}

struct Automatic;

pub(super) fn requested(ctx: &Context) -> bool {
    ctx.service::<Automatic>().is_ok()
}

pub(crate) fn is_automatic(operation: &str, owner: &jobs::JobOwner) -> bool {
    operation == Render::NAME
        && owner.subject == SYSTEM
        && owner.kind == PrincipalKind::Local
        && owner.credential.is_none()
        && owner.generation.is_none()
}

fn active(tx: &impl ReadTransaction, id: jobs::JobId) -> Result<bool, ApiError> {
    Ok(matches!(
        jobs::outcome(tx, id)?,
        Some((jobs::State::Queued | jobs::State::Running, _))
    ))
}

pub(super) fn admit(
    ctx: &Context,
    input: &RenderInput,
    id: jobs::JobId,
    tx: &mut WriteTx,
) -> Result<(), ApiError> {
    let key = (ctx.principal.scope.clone(), input.map, input.revision);
    let automatic = requested(ctx);
    let policy = settings::policy(tx)?;
    if jobs::has_staged_input(tx, Render::NAME, &key.0, |value| {
        serde_json::from_value::<RenderInput>(value.clone())
            .is_ok_and(|prior| prior.map == input.map && prior.revision == input.revision)
    })? {
        return Err(conflict());
    }
    if let Some(previous) = tx.get(ATTEMPTS, &key)?
        && ((automatic && attempt(tx, &key)? == Some(policy.round)) || active(tx, previous.value)?)
    {
        return Err(conflict());
    }
    if automatic
        && (RenderService::from_context(ctx)
            .pressure
            .load(Ordering::Acquire)
            || (tx.get(BUILDS, &key)?.is_some() && current(tx, &key, policy.generation)?)
            || jobs::unfinished(tx, SYSTEM, Render::NAME, Timestamp::now())? > 0
            || busy(tx)?)
    {
        return Err(conflict());
    }
    tx.put(ATTEMPTS, &key, &id, None)?;
    tx.put(ATTEMPTED_WITH, &key, &Stamp::new(policy.round), None)?;
    Ok(())
}

// The caller has checked that this is a readable head or retained build.
pub(super) fn state(
    tx: &impl ReadTransaction,
    key: &Target,
    maps: &MapStore,
) -> Result<&'static str, ApiError> {
    let policy = settings::policy(tx)?;
    let round = attempt(tx, key)?;
    let state = match tx.get(ATTEMPTS, key)? {
        Some(job) if round.is_some_and(|n| n >= policy.generation) && active(tx, job.value)? => {
            "working"
        }
        Some(_) if round == Some(policy.round) => "failed",
        _ if !small(maps, key.2)? => "large",
        _ if maps.is_archived(tx, &key.0, key.1)?
            || (policy.generation == 0 && MapStore::main_head(tx, &key.0, key.1)? != key.2) =>
        {
            "manual"
        }
        _ => "working",
    };
    Ok(state)
}

fn small(maps: &MapStore, revision: BlobId) -> Result<bool, ApiError> {
    let mut chunks = 0;
    for id in maps.manifest(revision)?.regions.values() {
        let index = maps.index(*id)?;
        if index.kind == ChunkKind::Terrain {
            chunks += index.slots.len();
            if chunks > MAX_CHUNKS {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

// In addition to the explicit host pressure signal, yield to an occupied
// server missing its 50 ms tick budget. Ignore stale samples from old leases.
pub(super) fn busy(tx: &impl ReadTransaction) -> Result<bool, ApiError> {
    for network in (ListNetworks {}).query(tx, Boundary::Installation)? {
        let instances = ListInstances {
            network_id: network.id,
            group_id: None,
        }
        .query(tx, Boundary::Installation)?;
        for instance in instances {
            if instance.runtime_at.is_some()
                && let Some(runtime) = instance.runtime
            {
                let metrics = runtime.metrics;
                if (metrics.players > 0 || runtime.connections.unwrap_or(0) > 0)
                    && (metrics.tps_milli < 19_000
                        || metrics.tick_ns.saturating_add(metrics.scheduling_delay_ns)
                            >= 50_000_000)
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

// Skip maps that are too large or cannot be read until their next revision.
fn candidate(store: &Store, skipped: &mut HashSet<BlobId>) -> Result<Option<Target>, ApiError> {
    let targets = store.read(|tx| {
        let mut targets = Vec::new();
        if jobs::unfinished(tx, SYSTEM, Render::NAME, Timestamp::now())? == 0 {
            let policy = settings::policy(tx)?;
            let generation = policy.generation;
            let mut heads = HashMap::new();
            let ready = |key: &Target| -> atoll_store::Result<bool> {
                if skipped.contains(&key.2) {
                    return Ok(false);
                }
                let Some(previous) = tx.get(ATTEMPTS, key)? else {
                    return Ok(true);
                };
                // A manual render may still hold this target under the old
                // setting. Give the next map a turn until that job releases it.
                Ok(attempt(tx, key)? != Some(policy.round) && !active(tx, previous.value)?)
            };
            MapStore::visit_main_heads(tx, |scope, map, revision| {
                if generation > 0 {
                    heads.insert((scope.clone(), map), revision);
                }
                let key = (scope, map, revision);
                if ready(&key)?
                    && (tx.get(BUILDS, &key)?.is_none() || !current(tx, &key, generation)?)
                {
                    targets.push(key);
                }
                Ok(())
            })?;
            // Current cards take priority. Refresh retained comparisons only
            // for maps which still have an active main branch.
            if generation > 0 {
                tx.visit(BUILDS, |key, _| {
                    if heads
                        .get(&(key.0.clone(), key.1))
                        .is_some_and(|head| *head != key.2)
                        && !current(tx, &key, generation)?
                        && ready(&key)?
                    {
                        targets.push(key);
                    }
                    Ok(())
                })?;
            }
        }
        if !targets.is_empty() && busy(tx)? {
            targets.clear();
        }
        Ok(targets)
    })?;
    // Decode immutable indices outside the transaction. A damaged world
    // must not prevent the next world from getting its preview.
    let maps = MapStore::new(store.clone());
    for key in targets {
        match small(&maps, key.2) {
            Ok(true) => return Ok(Some(key)),
            Ok(false) => {}
            // Another try reads the same bytes, so one warning says it all.
            Err(error) => tracing::warn!(
                code = %error.code,
                map = %key.1,
                "Cannot read a map, so it gets no preview"
            ),
        }
        if skipped.len() >= 4096 {
            skipped.clear();
        }
        skipped.insert(key.2);
    }
    Ok(None)
}

/// Pictures of earlier states that stay readable for each map.
const SUPERSEDED: usize = 20;

/// Forget the pictures of old map states. Every edit of a map leaves one, even
/// a new name. The shared sweep reclaims their bytes, see [mark_render_roots].
pub(super) fn maintain(store: &Store, _: Timestamp) -> Result<(), ApiError> {
    // A damaged world must not stop the other maintenance tasks.
    let result = store.read(|tx| Ok(superseded(store, tx)?)).and_then(|old| {
        if old.is_empty() {
            return Ok(());
        }
        store.write(|tx| {
            // A map can have gone back to one of these states since.
            let mut dropped = HashSet::new();
            for key in superseded(store, tx)? {
                if let Some(builds) = tx.get(BUILDS, &key)? {
                    dropped.extend(builds.value);
                    tx.delete(BUILDS, &key, None)?;
                }
                tx.delete(ATTEMPTS, &key, None)?;
                tx.delete(ATTEMPTED_WITH, &key, None)?;
                tx.delete(BUILT_WITH, &key, None)?;
            }
            tx.visit(BUILDS, |_, row| {
                for report in &row.value {
                    dropped.remove(report);
                }
                Ok(())
            })?;
            if let Some(row) = tx.get(ROOTS, &())? {
                let mut roots = row.value;
                roots.retain(|report| !dropped.contains(report));
                tx.put(ROOTS, &(), &roots, Some(row.version))?;
            }
            Ok(())
        })
    });
    if let Err(error) = result {
        let error = ApiError::from(error);
        tracing::warn!(code = %error.code, "Could not clean up old map previews");
    }
    Ok(())
}

fn superseded(store: &Store, tx: &impl ReadTransaction) -> Result<Vec<Target>, ApiError> {
    let mut rows: HashMap<Target, Option<jobs::JobId>> = HashMap::new();
    tx.visit(BUILDS, |key, _| {
        rows.insert(key, None);
        Ok(())
    })?;
    tx.visit(ATTEMPTS, |key, row| {
        rows.insert(key, Some(row.value));
        Ok(())
    })?;
    // Job IDs are in the order of their creation. A picture without one is
    // older than all of them.
    let mut maps: HashMap<(String, MapId), Vec<_>> = HashMap::new();
    for ((scope, map, revision), job) in rows {
        maps.entry((scope, map)).or_default().push((job, revision));
    }
    maps.retain(|_, states| states.len() > SUPERSEDED);
    if maps.is_empty() {
        return Ok(Vec::new());
    }
    let named = MapStore::new(store.clone()).named_revisions(tx)?;
    let mut old = Vec::new();
    for ((scope, map), mut states) in maps {
        states.retain(|(_, revision)| !named.contains(revision));
        states.sort_by_key(|(job, _)| std::cmp::Reverse(*job));
        for (job, revision) in states.into_iter().skip(SUPERSEDED) {
            if job.map_or(Ok(false), |job| active(tx, job))? {
                continue;
            }
            old.push((scope.clone(), map, revision));
        }
    }
    Ok(old)
}

impl Registry {
    /// Pressure signal for the host's automatic preview worker.
    pub fn render_service(&self) -> &RenderService {
        &self.render_service
    }

    pub(crate) fn preview_context(
        &self,
        store: &Store,
        scope: String,
    ) -> Result<Context, ApiError> {
        let mut principal = Principal::new(SYSTEM, [Render::CAPABILITY]);
        principal.scope = scope;
        Ok(Context::new(principal)
            .with_service(Automatic)
            .with_service(self.render_service.clone())
            .with_service(WriteServices {
                store: store.clone(),
                audit: self.worker_audit.clone().ok_or_else(unavailable)?,
                plan_ttl: Duration::from_secs(300),
                recent: None,
            }))
    }

    async fn queue_preview(
        &self,
        store: &Store,
        skipped: &mut HashSet<BlobId>,
    ) -> Result<Option<JobRef>, ApiError> {
        if self.render_service.pressure.load(Ordering::Acquire) {
            return Ok(None);
        }
        let source = store.clone();
        let mut cache = std::mem::take(skipped);
        let (target, cache) =
            tokio::task::spawn_blocking(move || (candidate(&source, &mut cache), cache))
                .await
                .map_err(|_| unavailable())?;
        *skipped = cache;
        let Some((scope, map, revision)) = target? else {
            return Ok(None);
        };
        let ctx = self.preview_context(store, scope)?;
        let input = encode(RenderInput {
            map,
            revision,
            branch: "main".into(),
        })?;
        let plan = self
            .dispatch(
                &ctx,
                Render::NAME,
                Call {
                    input: input.clone(),
                    mode: Mode::Plan,
                    plan_id: None,
                },
            )
            .await?;
        let plan: Plan = serde_json::from_value(plan).map_err(|_| unavailable())?;
        let receipt = self
            .dispatch(
                &ctx.fresh(),
                Render::NAME,
                Call {
                    input,
                    mode: Mode::Apply,
                    plan_id: Some(plan.plan_id),
                },
            )
            .await?;
        serde_json::from_value(receipt)
            .map(Some)
            .map_err(|_| unavailable())
    }

    pub(crate) async fn preview_loop(self: Arc<Self>, store: Store) -> Result<(), ApiError> {
        if !self.workers.contains_key(Render::NAME) {
            return Ok(());
        }
        let mut skipped = HashSet::new();
        loop {
            let delay = match self.queue_preview(&store, &mut skipped).await {
                Ok(Some(_)) => 2,
                Ok(None) => 10,
                Err(error) => {
                    if error.code != ErrorCode::Conflict {
                        tracing::warn!(code = %error.code, "Could not queue a map preview");
                    }
                    10
                }
            };
            tokio::time::sleep(Duration::from_secs(delay)).await;
        }
    }
}
