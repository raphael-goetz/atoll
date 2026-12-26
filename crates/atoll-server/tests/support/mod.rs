//! Publish through Kraken and provision a server cache through the real SDK.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use anyhow::Result;
use atoll_kraken::{
    BuildOutput, DraftEdit, Kraken,
    builtin::{BindingCatalog, MESSAGE, VERSION},
    client::{Cache, Client, Compiler},
    distribution::{ConsumerKind, Grant, Hub},
};
use atoll_store::{BlobId, Store};
use atoll_types::{AccountId, ContentId, NetworkId, ReleaseId};
use serde_json::json;

pub(crate) struct Pin {
    pub(crate) entry: ContentId,
    pub(crate) projection: BlobId,
    pub(crate) release: ReleaseId,
}

pub(crate) async fn provision(
    store: Store,
    network: NetworkId,
    data: &Path,
    capabilities: &[&str],
) -> Result<Pin> {
    provision_with_artifacts(store, network, data, capabilities, BTreeMap::new()).await
}

pub(crate) async fn provision_with_artifacts(
    store: Store,
    network: NetworkId,
    data: &Path,
    capabilities: &[&str],
    artifacts: BTreeMap<String, BlobId>,
) -> Result<Pin> {
    provision_for(store, network, data, capabilities, artifacts, "hub").await
}

pub(crate) async fn provision_for(
    store: Store,
    network: NetworkId,
    data: &Path,
    capabilities: &[&str],
    artifacts: BTreeMap<String, BlobId>,
    consumer: &str,
) -> Result<Pin> {
    let cms = Kraken::new(store, network);
    cms.register_builtins(&BindingCatalog::default())?;
    let entry = cms.create(
        "hub:greeting".parse()?,
        MESSAGE,
        VERSION,
        json!({
            "locales":{"network_default":"en","required":["en"]},
            "placeholders":{},
            "text":{"translations":{"en":"Welcome"},"packaged":"Welcome"}
        }),
    )?;
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Greeting", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(entry.reference())],
    )?;
    let mut grant = Grant::new(consumer, ConsumerKind::Server, "dev").allow_schema(MESSAGE);
    for name in artifacts.keys() {
        grant = grant.allow_artifact(name);
    }
    let candidate = cms.submit_with(draft.id, draft.edit_version, |_| {
        Ok(BuildOutput {
            artifacts,
            ..Default::default()
        })
    })?;
    let release = cms.publish(draft.id, candidate.digest, author)?.release;
    for capability in capabilities {
        grant = grant.capability(capability);
    }
    let projection = grant.projection(network, &grant.hello())?;
    let mut compiler = Compiler::default();
    compiler.register_builtins(&BindingCatalog::default())?;
    compiler.require_entry(entry.id, MESSAGE)?;
    let mut client = Client::open(
        Cache::open(data)?,
        grant.hello(),
        projection,
        Arc::new(compiler),
    )
    .await?;
    let mut subscription = Hub::new(cms, "dev", 4)?
        .subscribe(grant, client.hello())
        .await?;
    // Each fetch returns the next artifact directly. Continue until the SDK
    // has staged the entire snapshot for recovery on the server's next boot.
    let mut pending = Some(subscription.next().await?);
    while let Some(message) = pending.take() {
        for reply in client.receive(message).await? {
            if let Some(frame) = subscription.receive(reply).await? {
                pending = Some(frame);
            }
        }
    }
    anyhow::ensure!(client.hello().cursor.is_some(), "release was not staged");
    Ok(Pin {
        entry: entry.id,
        projection,
        release,
    })
}
