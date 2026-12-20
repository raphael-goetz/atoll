//! Publish through Kraken and provision a server cache through the real SDK.

use std::{path::Path, sync::Arc};

use anyhow::Result;
use atoll_kraken::{
    DraftEdit, Kraken,
    builtin::{BindingCatalog, MESSAGE, VERSION},
    client::{Cache, Client, Compiler},
    distribution::{ConsumerKind, Grant, Hub},
};
use atoll_store::{BlobId, Store};
use atoll_types::{AccountId, ContentId, NetworkId, ReleaseId};
use serde_json::json;

pub(super) struct Pin {
    pub(super) entry: ContentId,
    pub(super) projection: BlobId,
    pub(super) release: ReleaseId,
}

pub(super) async fn provision(
    store: Store,
    network: NetworkId,
    data: &Path,
    capabilities: &[&str],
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
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let release = cms.publish(draft.id, candidate.digest, author)?.release;
    let mut grant = Grant::new("hub", ConsumerKind::Server, "dev").allow_schema(MESSAGE);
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
    for ack in client.receive(subscription.next().await?).await? {
        subscription.receive(ack).await?;
    }
    Ok(Pin {
        entry: entry.id,
        projection,
        release,
    })
}
