//! Resolve a managed generation's scene cast from the same private registry
//! as the live actors. A mob contributes its model alone, with no simulation,
//! interaction hitboxes or loot.

use std::collections::{BTreeMap, btree_map::Entry};

use anyhow::{Context, Result, bail, ensure};
use atoll_content::{HudRegistry, SceneActor, SoundRegistry, Track};
use atoll_ops::scene_live::{Command, PREFIX};
use atoll_pumpkin::{
    Huds, PreparedScenes, RunningEngine, SceneContent, SceneEvent, Sounds, actors::ActorSpec,
};
use atoll_types::ContentId;
use tokio::sync::mpsc::Sender;

use crate::{actors, mobs::Content};

/// Keep the same map for the whole generation, including content reloads.
/// The metadata reader owns the rules for polygon edges and fractional feet.
pub(crate) fn bind_map(
    engine: &RunningEngine,
    map: Option<&atoll_node::ArenaMap>,
    reviewed: Option<atoll_store::BlobId>,
) -> Result<()> {
    if let Some(map) = map {
        let regions = map.regions.clone();
        engine.bind_scene_map(
            reviewed
                .context("missing scene map identity")?
                .to_string()
                .parse()?,
            move |id, dimension, xyz| {
                regions.get(id).is_some_and(|region| {
                    region.contains(&atoll_world::Position {
                        dimension: dimension.to_owned(),
                        xyz,
                    })
                })
            },
        );
    }
    Ok(())
}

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
    huds: &Huds,
    sounds: Option<Sounds>,
    events: Option<Sender<SceneEvent>>,
) -> Result<()> {
    let mut scenes = resources(content, &huds.registry(), huds.clone(), sounds)?;
    scenes.events = events;
    engine.install_scenes(scenes).context("installing scenes")
}

fn resources(
    content: &Content,
    fonts: &HudRegistry,
    huds: Huds,
    sounds: Option<Sounds>,
) -> Result<SceneContent> {
    Ok(SceneContent {
        release: Some(content.release),
        scenes: content.mobs.scenes.clone(),
        actors: cast(content)?,
        sounds,
        huds: Some(huds),
        // Titles can name fonts even when this release has no HUD.
        fonts: fonts
            .fonts()
            .map(|font| (font.id, font.key.to_string()))
            .collect(),
        events: None,
    })
}

/// Check the timelines against the next release, away from the tick. The
/// handles stay the same, but the installed HUDs and sounds are still those
/// of the previous release. A server with games has no live switch, so no
/// game waits for a signal.
pub(crate) fn reload(
    content: Option<&Content>,
    fonts: &HudRegistry,
    heard: &SoundRegistry,
    huds: Huds,
    sounds: Sounds,
) -> Result<Option<PreparedScenes>> {
    content
        .filter(|content| !content.mobs.scenes.is_empty())
        .map(|content| {
            let scenes = resources(content, fonts, huds, Some(sounds))?;
            Ok(PreparedScenes::new(scenes, heard)?)
        })
        .transpose()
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
