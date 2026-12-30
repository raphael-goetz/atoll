//! Restore an immutable, locally provisioned Kraken view before the first tick.

use std::{collections::BTreeSet, path::Path, sync::Arc};

use anyhow::{Context, Result, ensure};
use atoll_kraken::{
    builtin::BindingCatalog,
    client::{Cache, Client, Compiler, View},
    distribution::{ConsumerKind, Hello, VERSION},
};
use atoll_store::BlobId;
use atoll_types::{ContentId, ReleaseId, Timestamp};
use serde::Deserialize;

/// The trusted projection comes from the pinned configuration, never the cache.
/// A managed node writes a release-level section: the runtime link carries
/// the exact release, so no entry is needed to learn it. A template or a
/// standalone host can still name one required entry and its schema.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Content {
    consumer: String,
    environment: String,
    projection: BlobId,
    /// Additional families required by a standalone server. Managed
    /// projections also enforce the template declaration before staging.
    #[serde(default)]
    types: BTreeSet<String>,
    #[serde(default)]
    required_entry: Option<ContentId>,
    #[serde(default)]
    schema: Option<String>,
}

impl Content {
    pub(super) fn staged(
        instance: atoll_types::InstanceId,
        source: &atoll_node::ReloadSource,
        required: Option<(ContentId, String)>,
    ) -> Self {
        let (required_entry, schema) = required.unzip();
        Self {
            consumer: instance.to_string(),
            environment: source.environment.clone(),
            projection: source.projection,
            types: BTreeSet::new(),
            required_entry,
            schema,
        }
    }

    /// The entry that each release on this server must hold.
    pub(super) fn required(&self) -> Option<(ContentId, String)> {
        self.required_entry.zip(self.schema.clone())
    }

    async fn open(self, data_dir: &Path, capabilities: &BTreeSet<String>) -> Result<Client> {
        ensure!(
            !self.consumer.trim().is_empty() && !self.environment.trim().is_empty(),
            "missing Kraken consumer or environment"
        );
        let hello = Hello {
            version: VERSION,
            consumer: self.consumer,
            kind: ConsumerKind::Server,
            environment: self.environment,
            capabilities: capabilities.clone(),
            cursor: None,
        };
        let mut compiler = Compiler::server(&BindingCatalog::default())?;
        for family in &self.types {
            compiler.require_type(family)?;
        }
        match (self.required_entry, &self.schema) {
            (Some(entry), Some(schema)) => compiler.require_entry(entry, schema)?,
            (None, None) => {}
            _ => anyhow::bail!("set both a required Kraken entry and its schema, or neither"),
        }
        let root = data_dir.to_owned();
        let cache = tokio::task::spawn_blocking(move || Cache::open(root)).await??;
        Ok(Client::open(cache, hello, self.projection, Arc::new(compiler)).await?)
    }
}

/// A required entry determines which release owns its companion artifacts.
/// Without one, the restored view's own bundle is the release.
#[derive(Clone)]
pub(super) struct Active {
    pub(super) view: View,
    pub(super) entry: Option<ContentId>,
    pub(super) release: ReleaseId,
}

impl Active {
    /// Bytes of a named artifact from the active release.
    pub(super) fn artifact(&self, name: &str) -> Option<&[u8]> {
        match self.entry {
            Some(entry) => self.view.artifact_for(entry, name),
            None => self.view.artifact(name),
        }
    }
}

pub(super) async fn load(
    config: Option<Content>,
    data_dir: &Path,
    capabilities: &BTreeSet<String>,
    required: Option<ReleaseId>,
) -> Result<Option<Active>> {
    if config.is_none() && required.is_none() {
        return Ok(None);
    }
    let config = config.context("missing Kraken content settings")?;
    let required = required.context("missing content release pin")?;
    let entry = config.required_entry;
    let client = config.open(data_dir, capabilities).await?;
    // The SDK can recover an older compatible slot. A managed assignment
    // permits that fallback only when it still serves the exact release.
    ensure!(
        client.readiness(Timestamp::now(), None).ready,
        "no verified content release"
    );
    let view = client.view().context("missing active Kraken view")?;
    let active = match entry {
        Some(entry) => view
            .release_for(entry)
            .context("missing required content entry")?,
        None => view.release().context("missing active Kraken release")?,
    };
    ensure!(active == required, "cached release differs from assignment");
    Ok(Some(Active {
        view,
        entry,
        release: active,
    }))
}

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
pub(crate) mod support;

#[cfg(test)]
mod tests {
    use std::fs;

    use atoll_kraken::builtin::MESSAGE;
    use atoll_pack::compiler::{CompileOptions, Target, compile};
    use atoll_store::{Storage, Store};
    use atoll_types::NetworkId;

    use super::*;
    use crate::items;

    #[tokio::test]
    async fn private_items_must_match_the_verified_managed_release() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("instance");
        let publisher = Store::open(root.path().join("publisher"))?;
        let pin = support::provision(publisher.clone(), NetworkId::generate(), &data, &[]).await?;
        let content = Content {
            consumer: "hub".into(),
            environment: "dev".into(),
            projection: pin.projection,
            types: BTreeSet::new(),
            required_entry: Some(pin.entry),
            schema: Some(MESSAGE.into()),
        };
        let active = load(Some(content), &data, &BTreeSet::new(), Some(pin.release)).await?;
        let pack = compile(
            &atoll_content::ContentSet::default(),
            publisher.blobs(),
            CompileOptions::new(Target::Java26_4_1),
        )?;
        let manifest = serde_json::to_vec(&pack.manifest)?;
        let digest = BlobId::digest(&manifest);
        fs::create_dir(data.join("items"))?;
        fs::write(data.join("items/manifest.json"), manifest)?;
        fs::write(data.join("items/registry.json"), pack.registry)?;
        let settings =
            |release| toml::from_str(&format!("release = '{release}'\nmanifest = '{digest}'"));
        let prepare = |settings| {
            items::load(
                Some(settings),
                &data,
                items::Source::Managed(active.as_ref()),
            )
        };
        assert!(prepare(settings(ReleaseId::generate())?).await.is_err());
        assert!(prepare(settings(pin.release)?).await?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn a_live_update_must_hold_the_entry_that_the_server_requires() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("instance");
        let publisher = Store::open(root.path().join("publisher"))?;
        let pin = support::provision(publisher, NetworkId::generate(), &data, &[]).await?;
        let source = atoll_node::ReloadSource {
            environment: "dev".into(),
            projection: pin.projection,
            manifest: None,
            capabilities: BTreeSet::new(),
        };
        let caps = BTreeSet::new();
        let update = |entry| {
            let required = Some((entry, MESSAGE.to_owned()));
            let staged = Content::staged(atoll_types::InstanceId::generate(), &source, required);
            load(Some(staged), &data, &caps, Some(pin.release))
        };
        assert!(update(ContentId::generate()).await.is_err());
        let active = update(pin.entry).await?.context("no release")?;
        assert_eq!(active.entry, Some(pin.entry));
        Ok(())
    }

    #[tokio::test]
    async fn only_a_verified_matching_release_can_boot() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("instance");
        let caps = BTreeSet::new();
        assert!(load(None, &data, &caps, None).await?.is_none());
        assert!(!data.exists());

        let support::Pin {
            entry,
            projection,
            release,
        } = support::provision(
            Store::open(root.path().join("publisher"))?,
            NetworkId::generate(),
            &data,
            &[],
        )
        .await?;
        let config = || Content {
            consumer: "hub".into(),
            environment: "dev".into(),
            projection,
            types: BTreeSet::new(),
            required_entry: Some(entry),
            schema: Some(MESSAGE.into()),
        };
        let restore = |settings, pin| load(settings, &data, &caps, pin);
        assert!(restore(None, Some(release)).await.is_err());
        assert!(restore(Some(config()), None).await.is_err());
        assert!(
            load(
                Some(config()),
                &root.path().join("empty"),
                &caps,
                Some(release)
            )
            .await
            .is_err()
        );
        let active = restore(Some(config()), Some(release))
            .await?
            .context("no release")?;
        assert_eq!(active.release, release);
        assert_eq!(
            active.view.message(entry, "en", &Default::default())?.plain,
            "Welcome"
        );
        assert!(
            restore(Some(config()), Some(ReleaseId::generate()))
                .await
                .is_err()
        );
        let foreign = Content {
            projection: BlobId::digest(b"foreign"),
            ..config()
        };
        assert!(restore(Some(foreign), Some(release)).await.is_err());
        // A managed node pins the release itself and names no entry.
        let managed = || Content {
            required_entry: None,
            schema: None,
            ..config()
        };
        let active = restore(Some(managed()), Some(release))
            .await?
            .context("no release")?;
        assert_eq!((active.release, active.entry), (release, None));
        assert!(
            restore(Some(managed()), Some(ReleaseId::generate()))
                .await
                .is_err()
        );
        let half = Content {
            schema: None,
            ..config()
        };
        assert!(restore(Some(half), Some(release)).await.is_err());
        let absent = Content {
            types: BTreeSet::from(["test.absent".into()]),
            ..managed()
        };
        assert!(restore(Some(absent), Some(release)).await.is_err());

        // With no binary artifacts, the only blob is the cached manifest.
        let mut shards = fs::read_dir(data.join("kraken-cache-v1/blobs"))?;
        let shard = shards.next().context("missing cache shard")??;
        let blob = fs::read_dir(shard.path())?
            .next()
            .context("missing cache manifest")??;
        fs::write(blob.path(), b"corrupt")?;
        assert!(restore(Some(config()), Some(release)).await.is_err());
        Ok(())
    }
}
