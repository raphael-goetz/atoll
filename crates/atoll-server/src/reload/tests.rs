//! Exercise the real staging reader and tick command. A local cache can be
//! damaged even when the publication itself passed every preflight check.

use std::{collections::BTreeMap, fs};

use atoll_node::ReloadSource;
use atoll_pack::compiler::{CompileOptions, Target, compile};
use atoll_pumpkin::{Engine, EngineConfig, WorldKind};
use atoll_store::{Storage, Store};
use atoll_types::{ContentId, InstanceId, NetworkId};
use serde_json::json;

use super::*;
use crate::{content::support, network::Network};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupted_staging_and_lost_capabilities_cannot_replace_the_live_snapshot() -> Result<()> {
    let root = tempfile::tempdir()?;
    let publisher = Store::open(root.path().join("publisher"))?;
    let instance = InstanceId::generate();
    let previous = root.path().join("previous");
    let data = root.path().join("next");
    let provision = async |directory: &std::path::Path| {
        support::provision_for(
            publisher.clone(),
            NetworkId::generate(),
            directory,
            &[],
            BTreeMap::new(),
            &instance.to_string(),
        )
        .await
    };
    let old = provision(&previous).await?;
    let next = provision(&data).await?;
    let config = serde_json::from_value(json!({
        "consumer": instance.to_string(), "environment":"dev", "projection":old.projection
    }))?;
    let active = content::load(Some(config), &previous, &BTreeSet::new(), Some(old.release))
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
    let menu = menus::install(
        &engine,
        Some(&pinned),
        None,
        None,
        Network::default(),
        menus::Site {
            template: None,
            map: None,
            furniture: None,
        },
    )?;
    let runtimes = Runtimes {
        hud: hud::install(&engine, Some(&pinned), None)?,
        sounds: sounds::install(&engine, Some(&pinned), None, None, None)?
            .context("missing sound runtime")?,
        template: None,
        mobs: engine.mobs(),
    };
    let item = ContentId::generate();
    let pack = compile(
        &serde_json::from_value(json!({"assets": {}, "entries": [{
            "id": item, "key": "port:coin", "schema_version": 1,
            "definition": {"kind":"item","data":{
                "display_name":[{"text":"Coin"}],"material":"minecraft:paper"
            }}
        }]}))?,
        publisher.blobs(),
        CompileOptions::new(Target::Java26_4_1),
    )?;
    let manifest = serde_json::to_vec(&pack.manifest)?;
    let capabilities = BTreeSet::from(["java".to_owned()]);
    let request = Reload {
        instance,
        generation: 1,
        expected: old.release,
        release: next.release,
        source: Ok(ReloadSource {
            projection: next.projection,
            environment: "dev".into(),
            manifest: Some(BlobId::digest(&manifest)),
            capabilities: capabilities.clone(),
        }),
    };
    let load = || {
        prepare(
            request.clone(),
            data.clone(),
            capabilities.clone(),
            "en".into(),
            None,
            runtimes.clone(),
        )
    };
    fs::create_dir(data.join("items"))?;
    fs::write(data.join("items/manifest.json"), manifest)?;
    fs::write(data.join("items/registry.json"), b"truncated")?;
    let error = load().await.err().context("corrupt registry accepted")?;
    assert!(error.to_string().contains("item build"), "{error:#}");
    assert!(engine.item_registry().is_none());
    fs::write(data.join("items/registry.json"), pack.registry)?;
    let candidate = Activation::new(&engine, request.clone(), load().await?, false);
    let stale = Activation::new(&engine, request.clone(), load().await?, false);
    let submit = |mut activation: Activation, caps| {
        let menu = menu.clone();
        engine.commands().try_enqueue_content(move |_| {
            let result = activation.install(&menu, &caps);
            (activation, result)
        })
    };
    let (_, (candidate, refused)) = submit(candidate, BTreeSet::new())?.wait().await?;
    assert!(refused.is_err());
    assert!(engine.item_registry().is_none());
    let (_, (_, installed)) = submit(candidate, capabilities.clone())?.wait().await?;
    assert!(installed?);
    let registry = engine.item_registry().context("no new item registry")?;
    assert!(registry.get(item).is_some());
    let (_, (_, refused)) = submit(stale, capabilities)?.wait().await?;
    assert!(refused.is_err());
    assert!(Arc::ptr_eq(
        &registry,
        &engine.item_registry().context("registry lost")?
    ));
    engine.shutdown().await?;
    Ok(())
}
