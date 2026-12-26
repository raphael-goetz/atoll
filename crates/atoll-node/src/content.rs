//! Provision an assignment's pinned Kraken release into the instance's data
//! directory before the server starts, and write its `[content]` and
//! `[items]` sections. The node is the only party that talks to control;
//! the server restores the verified view from local files only.
//!
//! - No pin: nothing is fetched and no section is written, so the server
//!   runs vanilla.
//! - A pin that this data directory already holds and still verifies is
//!   reused without a round trip, so a restart works while control is away.
//! - Otherwise the node replays the distribution protocol locally: control
//!   hands it one sealed snapshot (`node.content`), the Kraken SDK requests
//!   each missing artifact and the node fetches it through `node.artifact`.

use std::{
    collections::BTreeSet,
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

use atoll_control::{FetchArtifact, ProvisionContent, Work};
use atoll_kraken::{
    builtin::BindingCatalog,
    client::{Cache, Client, Compiler},
    distribution::{ClientMessage, ConsumerKind, Hello, Phase, ServerMessage, VERSION},
};
use atoll_ops::{
    control::NODE_ARTIFACT,
    follow::{ContentBundle, ItemBuild, NODE_CONTENT},
};
use atoll_store::BlobId;
use atoll_types::{ApiError, ErrorCode, NetworkId, ReleaseId, Timestamp};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use toml::{Table, Value};
use tracing::warn;

use crate::transfer::Control;

/// Record of the last release provisioned into this data directory.
const PIN_FILE: &str = "content.json";
const CACHE_DIR: &str = "kraken-cache-v1";
/// Upper bound on protocol rounds: one per artifact plus the snapshot.
const MAX_ROUNDS: usize = 4096;

/// The verified release in a data directory and its trusted settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Provisioned {
    release: ReleaseId,
    consumer: String,
    environment: String,
    capabilities: BTreeSet<String>,
    projection: BlobId,
    items: Option<ItemBuild>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ContentError {
    /// Control could not hand out the release or one of its artifacts.
    #[error("content release unavailable")]
    Unavailable(#[from] ApiError),
    /// The release failed verification, compilation or staging.
    #[error("content release rejected: {0}")]
    Rejected(String),
    #[error("content staging failed")]
    Io(#[from] io::Error),
}

impl ContentError {
    /// Stable reason in the instance status.
    pub(crate) fn reason(&self) -> &'static str {
        match self {
            Self::Unavailable(e) if e.code == ErrorCode::Forbidden => "content_forbidden",
            Self::Unavailable(e) if e.code == ErrorCode::InvalidInput => "content_rejected",
            Self::Unavailable(_) => "content_unavailable",
            Self::Rejected(_) => "content_rejected",
            Self::Io(_) => "content_staging_failed",
        }
    }

    /// Stable control error code, without private diagnostics.
    pub(crate) fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Unavailable(e) => Some(e.code),
            _ => None,
        }
    }
}

fn kraken(error: atoll_types::ApiError) -> ContentError {
    ContentError::Rejected(error.message)
}

impl Provisioned {
    fn hello(&self) -> Hello {
        Hello {
            version: VERSION,
            consumer: self.consumer.clone(),
            kind: ConsumerKind::Server,
            environment: self.environment.clone(),
            capabilities: self.capabilities.clone(),
            cursor: None,
        }
    }

    async fn open(&self, data: &Path) -> Result<Client, ContentError> {
        let compiler = Compiler::server(&BindingCatalog::default()).map_err(kraken)?;
        let root = data.to_owned();
        let cache = tokio::task::spawn_blocking(move || Cache::open(root))
            .await
            .map_err(|_| ContentError::Rejected("cache worker stopped".into()))?
            .map_err(kraken)?;
        Client::open(cache, self.hello(), self.projection, Arc::new(compiler))
            .await
            .map_err(kraken)
    }

    // The same checks the server makes at boot, plus the item files.
    async fn verify(&self, data: &Path) -> bool {
        let Ok(client) = self.open(data).await else {
            return false;
        };
        let restored = client.readiness(Timestamp::now(), None).ready
            && client.view().and_then(|v| v.release()) == Some(self.release);
        restored
            && self.items.as_ref().is_none_or(|items| {
                [
                    ("manifest.json", items.manifest),
                    ("registry.json", items.registry),
                ]
                .into_iter()
                .all(|(name, pin)| {
                    fs::read(data.join("items").join(name))
                        .is_ok_and(|bytes| BlobId::digest(&bytes) == pin)
                })
            })
    }
}

struct Fetcher<'a> {
    control: &'a Control,
    request: FetchArtifact,
}

impl Fetcher<'_> {
    async fn get(&mut self, digest: BlobId) -> Result<Vec<u8>, ContentError> {
        self.request.digest = digest;
        let encoded: String = self.control.read(NODE_ARTIFACT, &self.request).await?;
        let bytes = STANDARD
            .decode(encoded)
            .map_err(|_| ContentError::Rejected("artifact is not base64".into()))?;
        if BlobId::digest(&bytes) != digest {
            return Err(ContentError::Rejected("artifact digest mismatch".into()));
        }
        Ok(bytes)
    }
}

fn publish(directory: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = NamedTempFile::new_in(directory)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(directory.join(name))
        .map_err(|error| error.error)?;
    Ok(())
}

pub(super) fn data_dir(directory: &Path) -> PathBuf {
    // `artifacts::render` points the server at `../data`, the directory
    // shared by every generation of this instance.
    directory.join("..").join("data")
}

/// Make the assignment's pinned release locally available, if it has one.
pub(crate) async fn provision(
    control: &Control,
    network_id: NetworkId,
    work: &Work,
    directory: &Path,
) -> Result<Option<Provisioned>, ContentError> {
    let data = crate::managed_content_dir(&data_dir(directory), work.manifest.content_release);
    provision_into(control, network_id, work, data).await
}

async fn provision_into(
    control: &Control,
    network_id: NetworkId,
    work: &Work,
    data: PathBuf,
) -> Result<Option<Provisioned>, ContentError> {
    let Some(pin) = work.manifest.content_release else {
        return Ok(None);
    };
    fs::create_dir_all(&data)?;
    let a = &work.assignment;
    let mut fetcher = Fetcher {
        control,
        request: FetchArtifact {
            network_id,
            node_id: a.node_id,
            instance_id: a.id,
            generation: a.generation,
            digest: BlobId::digest(&[]),
        },
    };
    let request = ProvisionContent {
        network_id,
        node_id: a.node_id,
        instance_id: a.id,
        generation: a.generation,
    };
    if let Ok(bytes) = fs::read(data.join(PIN_FILE))
        && let Ok(mut local) = serde_json::from_slice::<Provisioned>(&bytes)
        && local.release == pin
        && local.consumer == a.id.to_string()
        && local.verify(&data).await
    {
        // The Java build can appear after the release was first provisioned.
        // Without an answer the server starts with what it has.
        if local.items.is_none()
            && let Some(items) = late_items(&mut fetcher, &request, &local, &data).await
        {
            local.items = Some(items);
            record(&data, &local)?;
        }
        return Ok(Some(local));
    }
    let bundle = control
        .read::<Option<ContentBundle>>(NODE_CONTENT, &request)
        .await?
        .ok_or(ContentError::Rejected(
            "assignment has no content release".into(),
        ))?;
    if bundle.release != pin {
        return Err(ContentError::Rejected(
            "control handed out another release".into(),
        ));
    }
    let provisioned = Provisioned {
        release: bundle.release,
        consumer: bundle.consumer,
        environment: bundle.environment,
        capabilities: bundle.capabilities,
        projection: bundle.projection,
        items: bundle.items,
    };
    // Another release, or a damaged copy of this one: start from an empty
    // cache so the server cannot restore a different slot.
    let _ = fs::remove_file(data.join(PIN_FILE));
    match fs::remove_dir_all(data.join(CACHE_DIR)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let mut client = provisioned.open(&data).await?;
    let mut next: Option<ServerMessage> = Some(
        serde_json::from_value(bundle.snapshot)
            .map_err(|_| ContentError::Rejected("invalid snapshot frame".into()))?,
    );
    let mut staged = false;
    for _ in 0..MAX_ROUNDS {
        let Some(message) = next.take() else { break };
        for reply in client.receive(message).await.map_err(kraken)? {
            match reply {
                ClientMessage::Fetch { cursor, digest } => {
                    let bytes = fetcher.get(digest).await?;
                    next = Some(ServerMessage::Artifact {
                        cursor,
                        digest,
                        bytes,
                    });
                }
                ClientMessage::Ack(ack) => match ack.phase {
                    Phase::Staged => staged = true,
                    Phase::Rejected(error) => return Err(ContentError::Rejected(error.message)),
                    _ => {}
                },
                _ => {}
            }
        }
    }
    if !staged {
        return Err(ContentError::Rejected("release was not staged".into()));
    }
    drop(client);
    if let Some(items) = &provisioned.items {
        store_items(&mut fetcher, &data, items).await?;
    }
    record(&data, &provisioned)?;
    Ok(Some(provisioned))
}

/// Stage a separate, complete cache. Do not touch the startup pin or any
/// files the server could still be opening for an earlier request.
pub(crate) async fn stage(
    control: Control,
    network: NetworkId,
    work: Work,
    data: PathBuf,
) -> Result<crate::ReloadSource, ContentError> {
    let local = provision_into(&control, network, &work, data)
        .await?
        .ok_or_else(|| ContentError::Rejected("missing target release".into()))?;
    if local.consumer != work.assignment.id.to_string() {
        return Err(ContentError::Rejected("wrong server consumer".into()));
    }
    Ok(crate::ReloadSource {
        environment: local.environment,
        projection: local.projection,
        manifest: local.items.map(|build| build.manifest),
        capabilities: local.capabilities,
    })
}

async fn late_items(
    fetcher: &mut Fetcher<'_>,
    request: &ProvisionContent,
    local: &Provisioned,
    data: &Path,
) -> Option<ItemBuild> {
    let bundle: Option<ContentBundle> = fetcher.control.ask(NODE_CONTENT, request).await.ok()?;
    let bundle = bundle.filter(|b| b.release == local.release)?;
    let items = bundle.items?;
    match store_items(fetcher, data, &items).await {
        Ok(()) => Some(items),
        Err(error) => {
            warn!(release = %local.release, reason = error.reason(), "item build not fetched, starting without it");
            None
        }
    }
}

async fn store_items(
    fetcher: &mut Fetcher<'_>,
    data: &Path,
    items: &ItemBuild,
) -> Result<(), ContentError> {
    let path = data.join("items");
    fs::create_dir_all(&path)?;
    for (name, pin) in [
        ("manifest.json", items.manifest),
        ("registry.json", items.registry),
    ] {
        let bytes = fetcher.get(pin).await?;
        publish(&path, name, &bytes)?;
    }
    Ok(())
}

// Written last, so an interrupted transfer is never taken for a complete one.
fn record(data: &Path, provisioned: &Provisioned) -> Result<(), ContentError> {
    let bytes = serde_json::to_vec(provisioned)
        .map_err(|_| ContentError::Rejected("invalid record".into()))?;
    publish(data, PIN_FILE, &bytes)?;
    Ok(())
}

/// Replace any `[content]` and `[items]` tables of the pinned configuration
/// with the node's own: the trusted projection and the item build pin. The
/// item language is the template's choice and stays.
pub(crate) fn configure(directory: &Path, content: Option<&Provisioned>) -> io::Result<()> {
    let Some(content) = content else {
        return Ok(());
    };
    let path = directory.join("atoll.toml");
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid rendered configuration");
    let mut config: Table = toml::from_str(&fs::read_to_string(&path)?).map_err(|_| invalid())?;
    let mut section = Table::new();
    section.insert("consumer".into(), content.consumer.clone().into());
    section.insert("environment".into(), content.environment.clone().into());
    section.insert("projection".into(), content.projection.to_string().into());
    config.insert("content".into(), Value::Table(section));
    let locale = config
        .remove("items")
        .and_then(|items| items.get("locale").cloned());
    if let Some(items) = &content.items {
        let mut section = Table::new();
        section.insert("release".into(), content.release.to_string().into());
        section.insert("manifest".into(), items.manifest.to_string().into());
        if let Some(locale) = locale {
            section.insert("locale".into(), locale);
        }
        config.insert("items".into(), Value::Table(section));
    }
    let rendered = toml::to_string(&config).map_err(|_| invalid())?;
    publish(directory, "atoll.toml", rendered.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_templates_item_language_survives_provisioning() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("atoll.toml");
        let pin = BlobId::digest(b"build");
        let mut content = Provisioned {
            release: ReleaseId::generate(),
            consumer: "server".into(),
            environment: "dev".into(),
            capabilities: BTreeSet::new(),
            projection: BlobId::digest(b"projection"),
            items: Some(ItemBuild {
                manifest: pin,
                registry: pin,
            }),
        };
        let render = |content: &Provisioned| -> Table {
            fs::write(&path, "[items]\nrelease = \"old\"\nlocale = \"de\"\n").unwrap();
            configure(dir.path(), Some(content)).unwrap();
            toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap()
        };
        let config = render(&content);
        assert_eq!(config["items"]["locale"].as_str(), Some("de"));
        assert_eq!(
            config["items"]["release"].as_str(),
            Some(content.release.to_string().as_str())
        );
        assert_eq!(
            config["items"]["manifest"].as_str(),
            Some(pin.to_string().as_str())
        );
        content.items = None;
        assert!(!render(&content).contains_key("items"));
    }
}
