//! Install the custom blocks of the pinned content release before play.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use atoll_kraken::client::View;
use atoll_ops::actors::REGISTRY_ARTIFACT;
use atoll_pack::compiler::{Target, carrier_state, release_registries};
use atoll_pumpkin::{BlockContent, EngineError, RunningEngine};
use atoll_types::ReleaseId;
use tracing::warn;

/// Load the item and block registries from the release's private registry
/// artifact and install them for the overworld. `staged` is the verified
/// registry of a Java build that the node placed next to a release without
/// that artifact. Viewers see carriers only
/// once the proxy reports the same release applied. Returns whether blocks
/// were installed. Retired blocks still need protection without a release.
pub(crate) fn install(
    engine: &RunningEngine,
    active: Option<&(View, ReleaseId)>,
    staged: Option<&[u8]>,
) -> Result<bool> {
    let Some((view, release)) = active else {
        return Ok(engine.guard_saved_blocks()?);
    };
    let Some(bytes) = view.artifact(REGISTRY_ARTIFACT).or(staged) else {
        return Ok(engine.guard_saved_blocks()?);
    };
    let (target, items, blocks) =
        release_registries(bytes).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    ensure!(
        target == Target::Java26_4_1.profile(),
        "unexpected block target"
    );
    if blocks.iter().next().is_none() {
        return Ok(engine.guard_saved_blocks()?);
    }
    let content = BlockContent {
        registry: Arc::new(blocks),
        items: Arc::new(items),
        states: carrier_state,
        release: Some(*release),
        direct_pack: false,
        locale: "en".into(),
    };
    match engine.install_blocks(content) {
        Ok(()) => Ok(true),
        // Published snapshots stay vanilla until display-backed blocks exist.
        Err(EngineError::InvalidConfig("custom blocks need writable terrain")) => {
            warn!("Custom blocks skipped on read-only terrain");
            Ok(false)
        }
        Err(error) => Err(error).context("installing custom blocks"),
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, time::Duration};

    use atoll_content::LogicalBlockState;
    use atoll_kraken::builtin::MESSAGE;
    use atoll_pack::compiler::{CompileOptions, compile};
    use atoll_pumpkin::{Engine, EngineConfig, WorldKind};
    use atoll_store::{Storage, Store};
    use atoll_testkit::{Bot, BotEvent, BotOptions};
    use atoll_types::{ContentId, NetworkId};
    use atoll_wire::blocks::ChunkColumn;
    use serde_json::json;

    use super::*;
    use crate::content::{self, support};

    const WAIT: Duration = Duration::from_secs(20);

    // Publish a block and its item through Kraken, restore the view through
    // the SDK, then install it the way the managed runtime does.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn managed_release_installs_its_blocks_and_viewers_get_the_substitute() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("instance");
        let store = Store::open(root.path().join("publisher"))?;
        let blobs = store.blobs();
        let model = blobs.put(br#"{"parent":"minecraft:block/stone"}"#)?;
        let (item, block) = (ContentId::generate(), ContentId::generate());
        let set = serde_json::from_value(json!({
            "assets":{"demo:lamp.json":model},
            "entries":[
                {"id":item,"schema_version":1,"key":"demo:lamp_item","definition":{"kind":"item","data":{
                    "display_name":[{"text":"Lamp"}], "material":"minecraft:paper",
                    "model":{"path":"demo:lamp.json","hash":model},
                    "components":{"max_stack_size":64}}}},
                {"id":block,"schema_version":1,"key":"demo:lamp","definition":{"kind":"block","data":{
                    "model":{"path":"demo:lamp.json","hash":model}, "carrier":"note_block",
                    "collision":"full", "hardness":0.8, "fallback":"minecraft:stone", "item":item}}}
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
        let pinned = (active.view.clone(), active.release);

        let config = EngineConfig {
            data_dir: root.path().join("engine"),
            port: 0,
            online_mode: false,
            view_distance: 2,
            world: WorldKind::Flat,
            ..Default::default()
        };
        let engine = Engine::start(config.clone()).await?;
        assert!(!install(&engine, None, None)?);
        assert!(install(&engine, Some(&pinned), None)?);
        // One release per run.
        assert!(install(&engine, Some(&pinned), None).is_err());
        let at = [3, -60, 0];
        engine.load_chunk(0, 0, true).await?;
        let logical = LogicalBlockState {
            id: block,
            schema_version: 1,
            properties: BTreeMap::new(),
        };
        engine
            .set_custom_blocks(vec![(at, Some(logical))])
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let carrier = engine.loaded_block_state(at).context("unloaded")?;
        assert!(![0, 1].contains(&carrier));

        // Without a pack-aware proxy the managed server never assumes the
        // pack: the viewer gets the declared fallback, not the carrier.
        let mut bot = Bot::connect(
            engine.local_addr(),
            BotOptions {
                observe_chunks: true,
                ..BotOptions::named("Viewer")
            },
        )
        .await?;
        let BotEvent::Chunk { packet, .. } = bot
            .wait_for(
                |e| matches!(e, BotEvent::Chunk { position, .. } if *position == [0, 0]),
                WAIT,
            )
            .await?
        else {
            unreachable!()
        };
        let column = ChunkColumn::decode(&packet[1..])?;
        assert_eq!(column.get(3, -60, 0, -64), Some(1));
        bot.disconnect().await?;
        engine.shutdown().await?;

        if config.storage.mode == atoll_pumpkin::StorageMode::ReadOnly {
            return Ok(());
        }
        let engine = Engine::start(config.clone()).await?;
        assert!(install(&engine, None, None)?);
        let cells = engine.placed_blocks();
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].position, at);
        assert!(!cells[0].active);
        engine.shutdown().await?;

        let engine = Engine::start(config.clone()).await?;
        assert!(install(&engine, Some(&pinned), None)?);
        let restored = engine.placed_blocks();
        assert_eq!(restored.len(), 1);
        assert!(restored[0].active);
        assert_eq!(restored[0].logical, cells[0].logical);
        engine.load_chunk(0, 0, true).await?;
        engine
            .set_custom_blocks(vec![(at, None)])
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        engine.shutdown().await?;

        let engine = Engine::start(config).await?;
        assert!(!install(&engine, None, None)?);
        engine.shutdown().await?;
        Ok(())
    }
}
