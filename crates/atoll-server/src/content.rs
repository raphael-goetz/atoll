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
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Content {
    consumer: String,
    environment: String,
    projection: BlobId,
    required_entry: ContentId,
    schema: String,
}

impl Content {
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
        let mut compiler = Compiler::default();
        compiler.register_builtins(&BindingCatalog::default())?;
        compiler.require_entry(self.required_entry, &self.schema)?;
        let root = data_dir.to_owned();
        let cache = tokio::task::spawn_blocking(move || Cache::open(root)).await??;
        Ok(Client::open(cache, hello, self.projection, Arc::new(compiler)).await?)
    }
}

pub(super) async fn load(
    config: Option<Content>,
    data_dir: &Path,
    capabilities: &BTreeSet<String>,
    required: Option<ReleaseId>,
) -> Result<Option<(View, ReleaseId)>> {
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
        "no verified Kraken release"
    );
    let view = client.view().context("missing active Kraken view")?;
    let active = view
        .release_for(entry)
        .context("missing required content entry")?;
    ensure!(active == required, "cached release differs from assignment");
    Ok(Some((view, active)))
}

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
pub(crate) mod support;

#[cfg(test)]
mod tests {
    use std::fs;

    use atoll_kraken::builtin::MESSAGE;
    use atoll_store::Store;
    use atoll_types::NetworkId;

    use super::*;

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
            required_entry: entry,
            schema: MESSAGE.into(),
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
        let (view, active) = restore(Some(config()), Some(release))
            .await?
            .context("no release")?;
        assert_eq!(active, release);
        assert_eq!(
            view.message(entry, "en", &Default::default())?.plain,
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
