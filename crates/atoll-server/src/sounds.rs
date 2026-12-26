//! Install the sounds and emitters of the pinned content release.

use std::{
    hash::{BuildHasher, RandomState},
    sync::Arc,
};

use anyhow::{Context, Result};
use atoll_kraken::client::View;
use atoll_node::ArenaMap;
use atoll_ops::actors::REGISTRY_ARTIFACT;
use atoll_pack::compiler::release_sound_registry;
use atoll_pumpkin::{RunningEngine, SoundClock, SoundContent, Sounds};
use atoll_types::{ReleaseId, TemplateId};

/// Load sounds from the release's private registry artifact, or from `staged`,
/// the verified registry of its Java build, and start its emitters. Viewers hear them only once the proxy reports the same release
/// applied. An empty schedule on a pinned server can receive sounds later.
pub(crate) fn install(
    engine: &RunningEngine,
    active: Option<&(View, ReleaseId)>,
    staged: Option<&[u8]>,
    template: Option<TemplateId>,
    map: Option<&ArenaMap>,
) -> Result<Option<Sounds>> {
    let Some(content) = load(active, staged, template)? else {
        return Ok(None);
    };
    if let Some(map) = map
        && map.id.is_none()
        && content.registry.emitters().next().is_some()
    {
        tracing::warn!(
            revision = %map.revision,
            "Permanent ID of the assigned map unknown. Sounds placed on a map ID do not play"
        );
    }
    engine
        .install_sounds(content)
        .context("installing sounds")
        .map(Some)
}

fn load(
    active: Option<&(View, ReleaseId)>,
    staged: Option<&[u8]>,
    template: Option<TemplateId>,
) -> Result<Option<SoundContent>> {
    let Some((view, release)) = active else {
        return Ok(None);
    };
    let registry = match view.artifact(REGISTRY_ARTIFACT).or(staged) {
        Some(bytes) => release_sound_registry(bytes)
            .map_err(|d| anyhow::anyhow!("{}", d.message))?
            .unwrap_or_else(|| {
                tracing::warn!(
                    %release,
                    "This release was built before sound lengths were measured. Build its pack again to play sounds from the server"
                );
                Default::default()
            }),
        None => Default::default(),
    };
    if template.is_none() && !registry.is_empty() {
        tracing::warn!("Server template unknown. Sounds placed on a server template do not play");
    }
    Ok(Some(SoundContent {
        registry: Arc::new(registry),
        release: Some(*release),
        direct_pack: false,
        template,
        seed: RandomState::new().hash_one(release),
        clock: SoundClock::Server,
    }))
}

/// Prepare the indexed schedule off the tick. The existing sound handle
/// keeps its template, hooks and clock through the switch.
pub(crate) fn reload(
    sounds: &Sounds,
    active: &(View, ReleaseId),
    staged: Option<&[u8]>,
    template: Option<TemplateId>,
) -> Result<impl FnOnce() + Send + 'static> {
    let content = load(Some(active), staged, template)?.context("missing sound release")?;
    let sounds = sounds.clone();
    let release = active.1;
    Ok(move || sounds.replace(release, content.registry, content.seed))
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, time::Duration};

    use atoll_kraken::builtin::MESSAGE;
    use atoll_pack::compiler::{CompileOptions, Target, compile};
    use atoll_pumpkin::{Engine, EngineConfig, WorldKind};
    use atoll_store::{Storage, Store};
    use atoll_testkit::{Bot, BotEvent, BotOptions};
    use atoll_types::{ContentId, NetworkId};
    use atoll_wire::sounds::{SoundPacket, SoundPlace};
    use serde_json::json;

    use super::*;
    use crate::content::{self, support};

    const OGG: &[u8] = include_bytes!("../../atoll-pack/tests/fixtures/short.ogg");
    const WAIT: Duration = Duration::from_secs(20);

    // Publish a placed sound through Kraken, restore the view through the SDK
    // and let the server's own ticks play it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn managed_release_plays_its_placed_sounds_on_the_server_clock() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("instance");
        let store = Store::open(root.path().join("publisher"))?;
        let blobs = store.blobs();
        let recording = blobs.put(OGG)?;
        let (sound, emitter) = (ContentId::generate(), ContentId::generate());
        let template = TemplateId::generate();
        let set = serde_json::from_value(json!({
            "assets":{"demo:waves.ogg":recording},
            "entries":[
                {"id":sound,"schema_version":1,"key":"demo:waves","definition":{"kind":"sound","data":{
                    "variants":[{"source":{"kind":"file",
                        "asset":{"path":"demo:waves.ogg","hash":recording}}}]}}},
                {"id":emitter,"schema_version":1,"key":"demo:shore","definition":{"kind":"sound_emitter","data":{
                    "sound":sound, "place":{"kind":"template","template":template},
                    "channel":"ambient", "area":{"kind":"everywhere"}}}}
            ]
        }))?;
        let pack = compile(&set, blobs, CompileOptions::new(Target::Java26_4_1))?;
        let artifacts =
            BTreeMap::from([(REGISTRY_ARTIFACT.to_owned(), blobs.put(&pack.registry)?)]);
        let pin =
            support::provision_with_artifacts(store, NetworkId::generate(), &data, &[], artifacts)
                .await?;
        let settings = serde_json::from_value(json!({
            "consumer":"hub", "environment":"dev", "projection":pin.projection,
            "required_entry":pin.entry, "schema":MESSAGE
        }))?;
        let active = content::load(
            Some(settings),
            &data,
            &Default::default(),
            Some(pin.release),
        )
        .await?
        .context("no verified release")?;
        let pinned = (active.view, active.release);
        let engine = Engine::start(EngineConfig {
            data_dir: root.path().join("engine"),
            port: 0,
            online_mode: false,
            view_distance: 2,
            world: WorldKind::Flat,
            ..Default::default()
        })
        .await?;
        assert!(install(&engine, None, None, Some(template), None)?.is_none());
        let mut content = load(Some(&pinned), None, Some(template))?.context("no sounds")?;
        assert_eq!(content.release, Some(pin.release));
        assert!(!content.direct_pack);
        // This bot joins without the proxy that would report its pack. The
        // report has its own test in atoll-testkit.
        content.direct_pack = true;
        let sounds = engine.install_sounds(content)?;

        let mut bot = Bot::connect(
            engine.local_addr(),
            BotOptions {
                observe_sounds: true,
                ..BotOptions::named("Viewer")
            },
        )
        .await?;
        // The second start shows that the schedule goes on.
        for _ in 0..2 {
            let event = bot
                .wait_for(
                    |e| {
                        matches!(e, BotEvent::Heard(SoundPacket::Play { name, .. })
                            if name == "demo:waves")
                    },
                    WAIT,
                )
                .await?;
            let BotEvent::Heard(SoundPacket::Play { channel, place, .. }) = event else {
                unreachable!()
            };
            assert_eq!(channel, "ambient");
            assert_eq!(place, SoundPlace::Entity(bot.entity_id()));
        }
        assert!(sounds.work().started >= 2);
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }
}
