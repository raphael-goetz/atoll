//! Generation-local actor aliases and resolution of immutable release artifacts.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, Result, ensure};
use atoll_content::{ContentSet, Definition};
use atoll_kraken::client::View;
use atoll_model::{RuntimeRig, import_bbmodel, rig::Rig};
use atoll_ops::actors::{Command, PREFIX, REGISTRY_ARTIFACT};
use atoll_pack::compiler::{Target, TargetProfile};
use atoll_pumpkin::actors::{ActorId, ActorSpec, Actors};
use atoll_store::BlobId;
use atoll_types::{ContentId, ReleaseId};
use serde::Deserialize;

/// One managed generation owns both its actor aliases and its pinned view.
pub(crate) struct Commands {
    active: Option<(View, ReleaseId)>,
    aliases: BTreeMap<u32, ActorId>,
    /// HUDs of the same generation, driven by `hud.show` and `hud.clear`.
    pub(crate) hud: crate::hud::Commands,
    /// Menus of the same generation, driven by `menu.open` and `menu.close`.
    pub(crate) menu: crate::menus::Commands,
    /// Emitters of the same generation. They play while this handle lives.
    pub(crate) sounds: Option<atoll_pumpkin::Sounds>,
}

impl Commands {
    pub(crate) fn new(active: Option<(View, ReleaseId)>) -> Self {
        Self {
            active,
            aliases: BTreeMap::new(),
            hud: crate::hud::Commands::default(),
            menu: crate::menus::Commands::default(),
            sounds: None,
        }
    }

    fn lookup(&self, alias: u32) -> Result<ActorId> {
        self.aliases
            .get(&alias)
            .copied()
            .context("unknown actor alias")
    }

    /// Only ordinary console commands return false. A malformed reserved line
    /// must never fall through to the privileged Pumpkin command dispatcher.
    pub(crate) async fn handle(&mut self, actors: &Actors, line: &str) -> Result<bool> {
        let Some(payload) = line.strip_prefix(PREFIX) else {
            ensure!(line != PREFIX.trim_end(), "missing actor command");
            return Ok(false);
        };
        let command = serde_json::from_str::<Command>(payload).context("invalid actor command")?;
        match command {
            Command::Spawn(actor, release, rig, registry, position) => {
                ensure!(!self.aliases.contains_key(&actor), "actor alias in use");
                let (view, active) = self.active.as_ref().context("no active actor release")?;
                ensure!(release == *active, "actor release differs from assignment");
                // Decode the registry and source outside the simulation and
                // without taking the actor lock. The SDK view owns both blobs.
                let view = view.clone();
                let actors = actors.clone();
                let id = tokio::task::spawn_blocking(move || {
                    let spec = resolve(&view, release, registry, rig, position)?;
                    actors.spawn(spec).context("actor spawn rejected")
                })
                .await
                .context("actor loader failed")??;
                self.aliases.insert(actor, id);
            }
            Command::Play { actor, clip } => {
                actors
                    .play(self.lookup(actor)?, &clip)
                    .context("actor clip rejected")?;
            }
            Command::Stop { actor } => {
                actors
                    .stop(self.lookup(actor)?)
                    .context("actor stop rejected")?;
            }
            Command::Remove { actor } => {
                let id = self.aliases.remove(&actor).context("unknown actor alias")?;
                ensure!(actors.remove(id), "actor already removed");
            }
        }
        Ok(true)
    }
}

// Only these fields of the compiler's private registry are needed. Never
// accept selectors, clip data, asset names or paths from the command.
#[derive(Deserialize)]
struct Registry {
    target: TargetProfile,
    content: ContentSet,
    rigs: BTreeMap<ContentId, RuntimeRig>,
}

fn resolve(
    view: &View,
    release: ReleaseId,
    digest: BlobId,
    id: ContentId,
    position: [f64; 3],
) -> Result<ActorSpec> {
    let bytes = view
        .artifact(REGISTRY_ARTIFACT)
        .context("missing actor registry")?;
    ensure!(BlobId::digest(bytes) == digest, "actor registry mismatch");
    let Registry {
        target,
        content,
        mut rigs,
    } = serde_json::from_slice(bytes).context("invalid actor registry")?;
    ensure!(
        target == Target::Java26_4_1.profile(),
        "unexpected actor target"
    );
    let entry = content.entry(id).context("missing or retired actor rig")?;
    let Definition::Rig(source) = &entry.definition else {
        anyhow::bail!("actor requires a rig definition");
    };
    let asset = &source.model;
    ensure!(
        content.assets.get(&asset.path) == Some(&asset.hash),
        "unbound actor model"
    );
    let bytes = view
        .artifact(asset.path.as_str())
        .context("missing actor model")?;
    ensure!(
        BlobId::digest(bytes) == asset.hash.to_string().parse::<BlobId>()?,
        "actor model mismatch"
    );
    let graph = rigs.remove(&id).context("missing actor display graph")?;
    let rig = Rig::new(graph).context("invalid actor display graph")?;
    // Textures have already been resolved by the pack compiler.
    let clips = import_bbmodel(bytes, |_| None)
        .context("invalid actor model")?
        .model
        .animations;
    let mut spec = ActorSpec::new(Arc::new(rig), clips, position);
    spec.release = Some(release);
    Ok(spec)
}

#[cfg(test)]
mod tests;
