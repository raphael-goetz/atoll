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

use atoll_client::Client as Control;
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

    /// Only a transfer failure can succeed on a later attempt.
    pub(crate) fn transient(&self) -> bool {
        matches!(self, Self::Unavailable(e) if e.code != ErrorCode::Forbidden)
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
        let mut compiler = Compiler::default();
        compiler
            .register_builtins(&BindingCatalog::default())
            .map_err(kraken)?;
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
        let encoded = self
            .control
            .read::<String>(NODE_ARTIFACT, &self.request)
            .await?
            .output;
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

fn data_dir(directory: &Path) -> PathBuf {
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
    let Some(pin) = work.manifest.content_release else {
        return Ok(None);
    };
    let data = data_dir(directory);
    fs::create_dir_all(&data)?;
    if let Ok(bytes) = fs::read(data.join(PIN_FILE))
        && let Ok(local) = serde_json::from_slice::<Provisioned>(&bytes)
        && local.release == pin
        && local.verify(&data).await
    {
        return Ok(Some(local));
    }
    let a = &work.assignment;
    let request = ProvisionContent {
        network_id,
        node_id: a.node_id,
        instance_id: a.id,
        generation: a.generation,
    };
    let bundle = control
        .read::<Option<ContentBundle>>(NODE_CONTENT, &request)
        .await?
        .output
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
    let mut fetcher = Fetcher {
        control,
        request: FetchArtifact {
            network_id,
            node_id: a.node_id,
            instance_id: a.id,
            generation: a.generation,
            digest: provisioned.projection,
        },
    };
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
        let path = data.join("items");
        fs::create_dir_all(&path)?;
        for (name, pin) in [
            ("manifest.json", items.manifest),
            ("registry.json", items.registry),
        ] {
            let bytes = fetcher.get(pin).await?;
            publish(&path, name, &bytes)?;
        }
    }
    let record = serde_json::to_vec(&provisioned)
        .map_err(|_| ContentError::Rejected("invalid record".into()))?;
    publish(&data, PIN_FILE, &record)?;
    Ok(Some(provisioned))
}

/// Replace any `[content]` and `[items]` tables of the pinned configuration
/// with the node's own: the trusted projection and the item build pin.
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
    config.remove("items");
    if let Some(items) = &content.items {
        let mut section = Table::new();
        section.insert("release".into(), content.release.to_string().into());
        section.insert("manifest".into(), items.manifest.to_string().into());
        config.insert("items".into(), Value::Table(section));
    }
    let rendered = toml::to_string(&config).map_err(|_| invalid())?;
    publish(directory, "atoll.toml", rendered.as_bytes())
}
