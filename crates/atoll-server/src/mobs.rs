//! Load the rigs and mobs of the pinned content release, install the mobs
//! before play and apply the reserved `mob.spawn` and `mob.clear` console
//! lines (`atoll:mob `).

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, Result, ensure};
use atoll_control::{MAX_MOB_KINDS, MobTally};
use atoll_kraken::client::View;
use atoll_ops::{
    actors::REGISTRY_ARTIFACT,
    mob_live::{Command, PREFIX},
};
use atoll_pack::compiler::{ReleaseMobs, release_mobs};
use atoll_pumpkin::{
    RunningEngine,
    mobs::{MobContent, MobCount, MobKind, Mobs},
};
use atoll_store::BlobId;
use atoll_types::{ContentId, ReleaseId};
use tracing::info;

/// Rigs and mobs of one release with the pins a command has to name.
pub(crate) struct Content {
    pub(crate) release: ReleaseId,
    /// Digest of the registry they were read from.
    pub(crate) digest: BlobId,
    pub(crate) mobs: ReleaseMobs,
}

/// Read the release's private registry artifact, or `staged`, the verified
/// registry of its Java build. Absent without a release or a registry.
pub(crate) fn load(
    active: Option<&(View, ReleaseId)>,
    staged: Option<&[u8]>,
) -> Result<Option<Arc<Content>>> {
    let Some((view, release)) = active else {
        return Ok(None);
    };
    let Some(bytes) = view.artifact(REGISTRY_ARTIFACT).or(staged) else {
        return Ok(None);
    };
    let mobs = release_mobs(bytes).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    Ok(Some(Arc::new(Content {
        release: *release,
        digest: BlobId::digest(bytes),
        mobs,
    })))
}

/// Install the mobs and bring back those saved in the world. Without mobs in
/// the release and in the world there is nothing to install. Saved mobs of
/// missing kinds stay in their file until `mob.clear` removes them.
pub(crate) fn install(engine: &RunningEngine, content: Option<&Content>) -> Result<()> {
    let content = content.filter(|content| !content.mobs.mobs.is_empty());
    if content.is_none() && !engine.has_saved_mobs().context("looking for saved mobs")? {
        return Ok(());
    }
    let mut kinds = Vec::new();
    for (&id, (key, mob), rigs) in content.iter().flat_map(|content| {
        content
            .mobs
            .mobs
            .iter()
            .map(|(id, mob)| (id, mob, &content.mobs.rigs))
    }) {
        let rig = rigs
            .get(&mob.model)
            .with_context(|| format!("mob {key} without its rig"))?;
        let kind = MobKind::new(
            id,
            key.clone(),
            mob.clone(),
            rig.graph.clone(),
            rig.motion.clips.clone(),
            &rig.motion.bones,
        )
        .with_context(|| format!("invalid mob {key}"))?;
        kinds.push(kind);
    }
    let count = kinds.len();
    let mobs = engine
        .install_mobs(MobContent {
            release: content.map(|content| content.release),
            kinds,
        })
        .context("installing mobs")?;
    info!(
        kinds = count,
        restored = mobs.totals().restored,
        "mobs installed"
    );
    Ok(())
}

/// Prepare the replacement drop tables beside the simulation. A server with
/// no mob hooks cannot acquire a new mob kind in place.
pub(crate) fn reload(
    mobs: Option<Mobs>,
    content: Option<&Content>,
) -> Result<impl FnOnce() + Send + 'static + use<>> {
    let empty = BTreeMap::new();
    let definitions = content.map_or(&empty, |content| &content.mobs.mobs);
    ensure!(
        mobs.is_some() || definitions.is_empty(),
        "no mob runtime installed"
    );
    let switch = mobs
        .map(|mobs| mobs.reload_drops(content.map(|content| content.release), definitions))
        .transpose()?;
    Ok(move || {
        if let Some(switch) = switch {
            switch();
        }
    })
}

/// Mobs by kind for the runtime report. Absent without mobs in the release and
/// in the world, or with too many kinds for a report.
pub(crate) fn tally(engine: &RunningEngine) -> Option<BTreeMap<ContentId, MobTally>> {
    let counts = engine.mobs()?.counts();
    (counts.len() <= MAX_MOB_KINDS).then(|| {
        counts
            .into_iter()
            .map(|(kind, MobCount { live, saved })| (kind, MobTally { live, saved }))
            .collect()
    })
}

/// Only lines outside the reserved prefix return false. A malformed reserved
/// line never reaches the game command dispatcher.
pub(crate) fn handle(
    engine: &RunningEngine,
    content: Option<&Content>,
    line: &str,
) -> Result<bool> {
    let Some(payload) = line.strip_prefix(PREFIX) else {
        ensure!(line != PREFIX.trim_end(), "missing mob command");
        return Ok(false);
    };
    let command = serde_json::from_str::<Command>(payload).context("invalid mob command")?;
    let mobs = engine
        .mobs()
        .context("no mobs in the active release or in the world")?;
    match command {
        Command::Spawn(release, mob, registry, position, yaw) => {
            let content = content.context("no active release")?;
            ensure!(
                release == content.release,
                "mob release differs from assignment"
            );
            ensure!(registry == content.digest, "mob registry mismatch");
            let id = mobs
                .spawn(mob, position, f64::from(yaw))
                .context("mob spawn rejected")?;
            info!(mob = %mob, id = %id.0, "mob spawned by operator");
        }
        Command::Clear(kind) => {
            let removed = mobs.clear(kind);
            info!(
                live = removed.live,
                saved = removed.saved,
                "mobs cleared by operator"
            );
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
