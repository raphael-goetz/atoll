//! Generation-local actor aliases and rigs of the installed release.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, Result, ensure};
use atoll_model::rig::Rig;
use atoll_ops::actors::{Command, PREFIX};
use atoll_pumpkin::actors::{ActorId, ActorSpec, Actors};
use atoll_store::BlobId;
use atoll_types::{ContentId, ReleaseId};

use crate::mobs::Content;

/// One managed generation owns both its actor aliases and its rigs.
pub(crate) struct Commands {
    content: Option<Arc<Content>>,
    aliases: BTreeMap<u32, ActorId>,
    /// HUDs of the same generation, driven by `hud.show` and `hud.clear`.
    pub(crate) hud: crate::hud::Commands,
    /// Menus of the same generation, driven by `menu.open` and `menu.close`.
    pub(crate) menu: crate::menus::Commands,
}

impl Commands {
    /// Once per prepared snapshot, before submitting the tick command.
    /// Texture bindings live in the pack. Every existing display selector,
    /// transform, bone and motion must still mean the same thing.
    pub(crate) fn verify_rigs(&self, next: Option<&Content>) -> Result<()> {
        let empty = BTreeMap::new();
        let active = self.content().map_or(&empty, |content| &content.mobs.rigs);
        let proposed = next.map_or(&empty, |content| &content.mobs.rigs);
        ensure!(
            active == proposed,
            "The actor rig or its animations changed."
        );
        Ok(())
    }

    /// Keep aliases of living actors. Subsequent commands must name the
    /// registry verified at the most recent content boundary.
    pub(crate) fn repin(&mut self, content: Option<Arc<Content>>) {
        self.content = content;
    }

    /// `content` is absent for a server without a content release.
    pub(crate) fn new(content: Option<Arc<Content>>) -> Self {
        Self {
            content,
            aliases: BTreeMap::new(),
            hud: crate::hud::Commands::default(),
            menu: crate::menus::Commands::default(),
        }
    }

    /// Rigs and mobs of the same generation.
    pub(crate) fn content(&self) -> Option<&Content> {
        self.content.as_deref()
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
                let content = self.content.as_ref().context("no active actor release")?;
                let spec = resolve(content, release, registry, rig, position)?;
                let id = actors.spawn(spec).context("actor spawn rejected")?;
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

pub(crate) fn resolve(
    content: &Content,
    release: ReleaseId,
    digest: BlobId,
    id: ContentId,
    position: [f64; 3],
) -> Result<ActorSpec> {
    ensure!(
        release == content.release,
        "actor release differs from assignment"
    );
    ensure!(digest == content.digest, "actor registry mismatch");
    let rig = content.mobs.rigs.get(&id).context("missing actor rig")?;
    let graph = Rig::new(rig.graph.clone()).context("invalid actor display graph")?;
    let mut spec = ActorSpec::new(Arc::new(graph), rig.motion.clips.clone(), position);
    spec.model = Some((id, 0.));
    spec.release = Some(release);
    Ok(spec)
}

#[cfg(test)]
pub(crate) mod tests;
