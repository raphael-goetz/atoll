//! Verify the private item artifacts before binding and install them before readiness.

use std::{fs::File, io::Read, path::Path, sync::Arc};

use anyhow::{Context, Result, bail, ensure};
use atoll_content::ItemRegistry;
use atoll_control::RuntimeReport;
use atoll_pack::compiler::{PackManifest, Target};
use atoll_pumpkin::RunningEngine;
use atoll_store::BlobId;
use atoll_types::ReleaseId;
use serde::Deserialize;

use crate::content::Active;

pub(super) const CAPABILITY: &str = "items";
const TARGET: Target = Target::Java26_4_1;

/// Trust the template's pin, never a digest read from the artifact directory.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    release: ReleaseId,
    manifest: BlobId,
    #[serde(default = "default_locale")]
    locale: String,
}

fn default_locale() -> String {
    "en".into()
}

pub(super) enum Source<'a> {
    Standalone,
    Managed(Option<&'a Active>),
}

pub(super) struct Prepared {
    release: ReleaseId,
    registry: Arc<ItemRegistry>,
    manifest: BlobId,
    locale: String,
    source: Arc<[u8]>,
}

impl Prepared {
    pub(super) fn manifest(&self) -> BlobId {
        self.manifest
    }

    pub(super) fn locale(&self) -> &str {
        &self.locale
    }

    /// The verified private registry artifact, which also holds the blocks.
    pub(super) fn source(&self) -> Arc<[u8]> {
        self.source.clone()
    }
}

/// Reuse the startup verification, including the binding between a Kraken
/// artifact, the assigned release and the private Java registry.
pub(super) async fn reload(
    active: &Active,
    data: &Path,
    manifest: Option<BlobId>,
    locale: &str,
) -> Result<Option<Prepared>> {
    let settings = manifest.map(|manifest| Settings {
        release: active.release,
        manifest,
        locale: locale.to_owned(),
    });
    load(settings, data, Source::Managed(Some(active))).await
}

pub(super) fn encode(
    release: ReleaseId,
    prepared: Option<Prepared>,
    locale: &str,
) -> Result<atoll_pumpkin::items::PreparedItems> {
    Ok(atoll_pumpkin::items::PreparedItems::prepare(
        Some(release),
        prepared.map(|items| items.registry),
        locale,
    )?)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let limit = TARGET.profile().max_bytes;
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "item artifact exceeds limit");
    Ok(bytes)
}

fn verify(pin: BlobId, manifest: &[u8], registry: &[u8]) -> Result<ItemRegistry> {
    ensure!(
        BlobId::digest(manifest) == pin,
        "item manifest pin mismatch"
    );
    let manifest: PackManifest = serde_json::from_slice(manifest)?;
    ensure!(manifest.target.target == TARGET, "wrong Java item profile");
    manifest
        .item_registry(registry)
        .context("invalid item registry")
}

pub(super) async fn load(
    settings: Option<Settings>,
    data: &Path,
    source: Source<'_>,
) -> Result<Option<Prepared>> {
    let Some(settings) = settings else {
        return Ok(None);
    };
    let pin = settings.manifest;
    let active = match source {
        Source::Standalone => None,
        Source::Managed(active) => {
            let active = active.context("managed items require a verified content release")?;
            ensure!(
                active.release == settings.release,
                "item release differs from assignment"
            );
            Some(active.clone())
        }
    };
    let path = data.join("items");
    let (registry, source) = tokio::task::spawn_blocking(move || {
        if let Some(active) = active {
            let artifact = |name| active.artifact(name);
            match (artifact("manifest"), artifact("registry")) {
                (Some(manifest), Some(registry)) => {
                    return Ok((verify(pin, manifest, registry)?, registry.into()));
                }
                (None, None) => {}
                _ => bail!("incomplete Kraken item artifacts"),
            }
        }
        let manifest = read(&path.join("manifest.json")).context("reading item manifest")?;
        let registry = read(&path.join("registry.json")).context("reading item registry")?;
        Ok::<_, anyhow::Error>((verify(pin, &manifest, &registry)?, registry.into()))
    })
    .await??;
    Ok(Some(Prepared {
        release: settings.release,
        registry: Arc::new(registry),
        manifest: pin,
        locale: settings.locale,
        source,
    }))
}

pub(super) async fn install(
    engine: RunningEngine,
    items: Option<Prepared>,
    report: Option<&mut RuntimeReport>,
) -> Result<RunningEngine> {
    let release = items
        .as_ref()
        .map(|i| i.release)
        .or_else(|| report.as_ref()?.release);
    let Some(release) = release else {
        return Ok(engine);
    };
    let locale = items.as_ref().map_or("en", Prepared::locale);
    let registry = items.as_ref().map(|i| Arc::clone(&i.registry));
    if let Err(error) = engine
        .install_item_release(Some(release), registry, locale)
        .await
    {
        engine.close_admission();
        if engine.shutdown().await.is_err() {
            tracing::warn!("Engine did not confirm shutdown after item installation failed");
        }
        return Err(error).context("installing item registry");
    }
    if let (Some(report), Some(items)) = (report, items) {
        report.capabilities.insert(CAPABILITY.into());
        report.capabilities.insert(items.manifest.to_string());
    }
    Ok(engine)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use atoll_content::{ContentId, ContentSet};
    use atoll_pack::compiler::{CompileOptions, CompiledPack, compile};
    use serde_json::json;

    use super::*;

    fn pack(target: Target, id: ContentId) -> Result<CompiledPack> {
        let model = br#"{"parent":"minecraft:item/paper"}"#;
        let hash = BlobId::digest(model);
        let set: ContentSet = serde_json::from_value(json!({
            "assets": {"demo:source.json":hash},
            "entries": [{
                "id":id, "key":"demo:ticket", "schema_version":1,
                "definition":{"kind":"item","data":{
                    "model":{"path":"demo:source.json","hash":hash},
                    "display_name":[{"text":"Ticket"}], "material":"minecraft:paper"
                }}
            }]
        }))?;
        let assets = HashMap::from([(hash, model.to_vec())]);
        Ok(compile(&set, &assets, CompileOptions::new(target))?)
    }

    #[test]
    fn requires_both_trusted_artifacts_for_the_playable_profile() -> Result<()> {
        let id = ContentId::generate();
        let current = pack(TARGET, id)?;
        let manifest = serde_json::to_vec(&current.manifest)?;
        let pin = BlobId::digest(&manifest);
        assert!(verify(pin, &manifest, &current.registry)?.get(id).is_some());
        assert!(verify(BlobId::digest(b"wrong"), &manifest, &current.registry).is_err());
        assert!(verify(pin, &manifest, b"wrong").is_err());
        let fixture = pack(Target::Java1_21_4, id)?;
        let bytes = serde_json::to_vec(&fixture.manifest)?;
        assert!(verify(BlobId::digest(&bytes), &bytes, &fixture.registry).is_err());
        Ok(())
    }

    #[cfg(feature = "lobby")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_managed_release_without_a_build_retires_saved_items_at_startup() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut server = atoll_pumpkin::Distro::Lobby.settings();
        server.data_dir = root.path().into();
        server.online_mode = false;
        server.port = 0;
        let engine = atoll_pumpkin::Engine::start(server).await?;
        let engine = install(engine, None, None).await?;
        assert!(engine.item_registry().is_none());
        let mut report = RuntimeReport {
            release: Some(ReleaseId::generate()),
            ..Default::default()
        };
        let engine = install(engine, None, Some(&mut report)).await?;
        assert_eq!(
            engine
                .item_registry()
                .context("missing empty registry")?
                .iter()
                .count(),
            0
        );
        assert!(!report.capabilities.contains(CAPABILITY));
        engine.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "lobby")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn private_files_install_at_a_tick_and_only_then_advertise_the_pin() -> Result<()> {
        use std::fs;

        let root = tempfile::tempdir()?;
        let data = root.path();
        let id = ContentId::generate();
        let pack = pack(TARGET, id)?;
        let manifest = serde_json::to_vec(&pack.manifest)?;
        let digest = BlobId::digest(&manifest);
        let release = ReleaseId::generate();
        let config = format!("[server]\n[items]\nrelease = '{release}'\nmanifest = '{digest}'");
        let settings = || toml::from_str::<crate::Config>(&config).map(|config| config.items);
        fs::create_dir(data.join("items"))?;
        fs::write(data.join("items/manifest.json"), manifest)?;
        fs::write(data.join("items/registry.json"), &pack.registry)?;
        assert!(
            load(settings()?, data, Source::Managed(None))
                .await
                .is_err()
        );
        let prepared = load(settings()?, data, Source::Standalone)
            .await?
            .context("items")?;
        assert_eq!(prepared.locale, "en");
        let mut server = atoll_pumpkin::Distro::Lobby.settings();
        server.data_dir = data.into();
        server.online_mode = false;
        server.port = 0;
        let engine = atoll_pumpkin::Engine::start(server).await?;
        let mut report = RuntimeReport::default();
        assert!(engine.item_registry().is_none());
        let engine = install(engine, Some(prepared), Some(&mut report)).await?;
        let stack = engine.describe_item(id, 1)?;
        assert_eq!(stack.material, "minecraft:paper");
        assert!(report.capabilities.contains(CAPABILITY));
        assert!(report.capabilities.contains(&digest.to_string()));
        report.validate(&atoll_control::RuntimeRequirements::default())?;
        engine.shutdown().await?;
        Ok(())
    }
}
