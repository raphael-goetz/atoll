//! Resolve a managed generation's scene cast from the same private registry
//! as the live actors. A mob contributes its model alone, with no simulation,
//! interaction hitboxes or loot.

use std::collections::{BTreeMap, btree_map::Entry};

use anyhow::{Context, Result, bail, ensure};
use atoll_content::{SceneActor, Track};
use atoll_ops::scene_live::{Command, PREFIX};
use atoll_pumpkin::{RunningEngine, SceneContent, SceneEvent, Sounds, actors::ActorSpec};
use atoll_types::ContentId;
use tokio::sync::mpsc::Sender;

use crate::{actors, hud, mobs::Content};

fn cast(content: &Content) -> Result<BTreeMap<ContentId, ActorSpec>> {
    let mut cast = BTreeMap::new();
    for (key, scene) in content.mobs.scenes.values() {
        for track in &scene.tracks {
            let Track::Actor { actor, .. } = track else {
                continue;
            };
            let (id, model) = match actor {
                SceneActor::Rig(id) => (*id, *id),
                SceneActor::Mob(id) => {
                    let (_, mob) =
                        content.mobs.mobs.get(id).with_context(|| {
                            format!("scene {key} needs a released mob with a rig")
                        })?;
                    (*id, mob.model)
                }
                SceneActor::Npc(_) => {
                    bail!("NPCs have no clips. Use a rig or a mob in scene {key}")
                }
            };
            if let Entry::Vacant(entry) = cast.entry(id) {
                entry.insert(
                    actors::resolve(content, content.release, content.digest, model, [0.; 3])
                        .with_context(|| format!("scene {key} needs a released rig"))?,
                );
            }
        }
    }
    Ok(cast)
}

pub(crate) fn install(
    engine: &RunningEngine,
    content: &Content,
    hud: &hud::Commands,
    sounds: Option<Sounds>,
    events: Option<Sender<SceneEvent>>,
) -> Result<()> {
    engine
        .install_scenes(SceneContent {
            release: Some(content.release),
            scenes: content.mobs.scenes.clone(),
            actors: cast(content)?,
            sounds,
            huds: hud.huds().cloned(),
            fonts: hud.fonts.clone(),
            events,
        })
        .context("installing scenes")
}

/// A disconnect after delivery was queued affects only that viewer.
/// Malformed reserved commands never reach Pumpkin's command dispatcher.
pub(crate) fn handle(engine: &RunningEngine, line: &str) -> Result<bool> {
    let Some(payload) = line.strip_prefix(PREFIX) else {
        ensure!(line != PREFIX.trim_end(), "missing scene command");
        return Ok(false);
    };
    let command = serde_json::from_str::<Command>(payload).context("invalid scene command")?;
    match command {
        Command::Play { scene, viewers } => {
            let mut first_error = None;
            for viewer in viewers {
                if let Err(error) = engine.play_scene(viewer.0, scene) {
                    first_error.get_or_insert(error);
                }
            }
            if let Some(error) = first_error {
                return Err(error.into());
            }
        }
        Command::Stop { viewers } => {
            for viewer in viewers {
                engine.stop_scene(viewer.0);
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
