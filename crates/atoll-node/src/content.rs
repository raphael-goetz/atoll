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

use crate::{reload::LIVE_CACHE, transfer::Control};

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
    #[error("content staging failed: {0}")]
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
    sync(directory)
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
    // Without this copy nothing may start or install: it can be the last one.
    take_back(&data)?;
    let live = data.join(LIVE_CACHE);
    if is_dir(&live)?
        && let Err(error) = clear(&live.join("staging"))
    {
        warn!(%error, "abandoned staged content not removed");
    }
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
    // cache so the server cannot restore a different slot. Fill it next to
    // the one that works, which stays until the new one is complete.
    let next_dir = staging(&data)?;
    let filled = match fill(&mut fetcher, &provisioned, bundle.snapshot, &next_dir).await {
        Ok(()) => install(&next_dir, &data, || record(&data, &provisioned)),
        Err(error) => Err(error),
    };
    // A failed attempt must not keep a second copy on the disk either.
    if let Err(error) = clear(&next_dir) {
        warn!(%error, "staged content not removed");
    }
    filled.map(|()| Some(provisioned))
}

/// Fetch, verify and compile a complete release in an empty directory.
async fn fill(
    fetcher: &mut Fetcher<'_>,
    provisioned: &Provisioned,
    snapshot: serde_json::Value,
    next_dir: &Path,
) -> Result<(), ContentError> {
    let mut client = provisioned.open(next_dir).await?;
    let mut next: Option<ServerMessage> = Some(
        serde_json::from_value(snapshot)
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
        store_items(fetcher, next_dir, items).await?;
    }
    Ok(())
}

/// Remove a directory, or the link or file that a server left in its place.
fn clear(path: &Path) -> io::Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(entry) if entry.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    };
    match removed {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// An empty directory on the same file system as the cache in `data`. An
/// interrupted attempt can have left files in it.
fn staging(data: &Path) -> io::Result<PathBuf> {
    let parent = data.join(LIVE_CACHE);
    if fs::symlink_metadata(&parent).is_ok_and(|entry| !entry.is_dir()) {
        fs::remove_file(&parent)?;
    }
    let path = parent.join("staging");
    clear(&path)?;
    fs::create_dir_all(&path)?;
    Ok(path)
}

/// Everything that belongs to one local release. The pin comes first when a
/// release goes away and last when one arrives, so a pin always has its files.
const PARTS: [&str; 3] = [PIN_FILE, CACHE_DIR, "items"];

/// A failed look is an error, never an absent file.
fn found(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(entry) => Ok(Some(entry)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_dir(path: &Path) -> io::Result<bool> {
    Ok(found(path)?.is_some_and(|entry| entry.is_dir()))
}

/// Make renames in this directory survive a loss of power.
fn sync(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(directory)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}

/// Where the working release waits while the next one takes its place.
fn previous(data: &Path) -> PathBuf {
    data.join(LIVE_CACHE).join("previous")
}

/// Move one part, if it exists, and replace what is in its new place. The
/// order of the moves holds on the disk too.
fn shift(name: &str, from: &Path, to: &Path) -> io::Result<()> {
    if found(&from.join(name))?.is_none() {
        return Ok(());
    }
    clear(&to.join(name))?;
    fs::rename(from.join(name), to.join(name))?;
    sync(to)?;
    sync(from)
}

fn set_aside(data: &Path) -> io::Result<()> {
    take_back(data)?;
    let old = previous(data);
    // Parts of two releases must never meet in there: the way back would put
    // them together. So nothing moves until the directory is new.
    clear(&old).map_err(|error| {
        let message = format!(
            "the running release stays, because the one before it cannot be removed from {LIVE_CACHE}/previous: {error}"
        );
        io::Error::new(error.kind(), message)
    })?;
    fs::create_dir_all(data.join(LIVE_CACHE))?;
    fs::create_dir(&old)?;
    sync(&data.join(LIVE_CACHE))?;
    sync(data)?;
    PARTS.iter().try_for_each(|name| shift(name, data, &old))
}

/// Undo [set_aside] if no new pin was written since, also after a crash. The
/// copy goes away only once a pin is in place.
fn take_back(data: &Path) -> io::Result<()> {
    let old = previous(data);
    // The server can write here. Never follow a link it left.
    if !is_dir(&data.join(LIVE_CACHE))? || found(&old)?.is_none() {
        return Ok(());
    }
    if is_dir(&old)? && found(&data.join(PIN_FILE))?.is_none() {
        PARTS
            .iter()
            .rev()
            .try_for_each(|name| shift(name, &old, data))?;
    }
    if let Err(error) = clear(&old) {
        warn!(%error, "earlier content not removed");
    }
    Ok(())
}

/// Move a complete release into place and keep the earlier one until `pin`
/// has recorded the new one.
fn install(
    staged: &Path,
    data: &Path,
    pin: impl FnOnce() -> Result<(), ContentError>,
) -> Result<(), ContentError> {
    let aside = set_aside(data).inspect_err(|error| warn!(%error, "content not installed"));
    let moved = aside.is_ok();
    let place = || -> Result<(), ContentError> {
        aside?;
        fs::rename(staged.join(CACHE_DIR), data.join(CACHE_DIR))?;
        shift("items", staged, data)?;
        sync(data)?;
        pin()?;
        sync(data)?;
        Ok(())
    };
    let placed = place();
    if placed.is_err() && moved {
        // The pin may be written and still be lost with the power. It has to
        // be gone for good before the parts of the earlier release return.
        clear(&data.join(PIN_FILE))?;
        sync(data)?;
    }
    if let Err(error) = take_back(data) {
        warn!(%error, "earlier content waits for the next start");
    }
    placed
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
    // The pin that names these files must not outlive them.
    sync(data)?;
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
/// entry that the server must have and the item language are the template's
/// choice and stay.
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
    if let Some(template) = config.remove("content") {
        for name in ["required_entry", "schema"] {
            if let Some(value) = template.get(name) {
                section.insert(name.into(), value.clone());
            }
        }
    }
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

    #[tokio::test]
    async fn a_failed_item_download_keeps_the_previous_release_bootable()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::{net::Ipv4Addr, time::Duration};

        use atoll_kraken::{Kraken, distribution::Grant};
        use atoll_types::{AccountId, GroupId, InstanceId, NodeId, OperationId, TemplateId};
        use axum::{Router, routing::post};
        use serde_json::json;

        let root = tempfile::tempdir()?;
        let directory = root.path().join("attempt");
        fs::create_dir(&directory)?;
        let network = NetworkId::generate();
        let instance = InstanceId::generate();
        let pin = BlobId::digest(b"fixture");
        let mut work: Work = serde_json::from_value(json!({
            "id": instance, "group_id": GroupId::generate(), "node_id": NodeId::generate(),
            "generation": 1, "port": 24038, "intent": "run",
            "template_id": TemplateId::generate(), "revision": 1, "environment": "dev",
            "restarts": 0, "phase": "assigned", "observed_at": Timestamp::now(),
            "manifest": {
                "runtime_digest": pin, "configuration": pin,
                "protocol": atoll_control::JAVA_PROTOCOL, "distro": "lobby",
                "capacity": {"players": 16},
                "resources": {
                    "steady": {"cpu_millis": 200, "memory_mib": 128},
                    "startup": {"cpu_millis": 300, "memory_mib": 256}
                }
            }
        }))?;
        let cms = Kraken::new(atoll_store::Store::open(root.path().join("cms"))?, network);
        let grant = Grant::new(&instance.to_string(), ConsumerKind::Server, "dev");
        let author = AccountId::generate();
        let mut previous = None;
        // The second release delivers its manifest, then fails the registry digest check.
        for bytes in [b"first".as_slice(), b"second"] {
            let draft = cms.create_draft("dev", "Lobby", author)?;
            let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
            let release = cms.publish(draft.id, candidate.digest, author)?.release;
            work.manifest.content_release = Some(release);
            let snapshot = grant.pinned(&cms, &grant.hello(), release)?;
            let bundle = ContentBundle {
                release,
                consumer: instance.to_string(),
                environment: "dev".into(),
                capabilities: BTreeSet::new(),
                projection: snapshot.cursor.projection,
                snapshot: serde_json::to_value(ServerMessage::Snapshot(snapshot))?,
                items: Some(ItemBuild {
                    manifest: BlobId::digest(bytes),
                    registry: BlobId::digest(b"first"),
                }),
            };
            let respond = |output: serde_json::Value| {
                json!({"output":output, "trace_id":OperationId::generate(), "summary":""})
                    .to_string()
            };
            let content = respond(json!(bundle));
            let artifact = respond(json!(STANDARD.encode(bytes)));
            let router = Router::new()
                .route(
                    "/v1/operations/node.content",
                    post(move || async move { content }),
                )
                .route(
                    "/v1/operations/node.artifact",
                    post(move || async move { artifact }),
                );
            let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
            let client = atoll_client::Client::new(&format!("http://{}", listener.local_addr()?))?;
            let control = Control::new(client, Duration::ZERO);
            let service = tokio::spawn(async move { axum::serve(listener, router).await });
            let result = provision(&control, network, &work, &directory).await;
            service.abort();
            if let Some(first) = previous {
                assert!(
                    matches!(result, Err(ContentError::Rejected(message)) if message == "artifact digest mismatch")
                );
                work.manifest.content_release = Some(first);
                let live = data_dir(&directory).join(LIVE_CACHE);
                assert!(!live.join("staging").exists() && !live.join("previous").exists());
                fs::create_dir(live.join("staging"))?;
                let offline = provision(&control, network, &work, &directory).await?;
                assert!(!live.join("staging").exists());
                assert_eq!(offline.unwrap().release, first);
            } else {
                previous = Some(result?.unwrap().release);
            }
        }
        Ok(())
    }

    fn local(release: ReleaseId) -> Provisioned {
        Provisioned {
            release,
            consumer: "server".into(),
            environment: "dev".into(),
            capabilities: BTreeSet::new(),
            projection: BlobId::digest(b"projection"),
            items: None,
        }
    }

    /// A cache and items with one marked file each.
    fn fill_with(directory: &Path, mark: &str) {
        for part in [CACHE_DIR, "items"] {
            fs::create_dir_all(directory.join(part)).unwrap();
            fs::write(directory.join(part).join("mark"), mark).unwrap();
        }
    }

    fn assert_release(data: &Path, release: ReleaseId, mark: &str) {
        let pin: Provisioned =
            serde_json::from_slice(&fs::read(data.join(PIN_FILE)).unwrap()).unwrap();
        assert_eq!(pin.release, release);
        for part in [CACHE_DIR, "items"] {
            let found = fs::read_to_string(data.join(part).join("mark")).unwrap();
            assert_eq!(found, mark, "{part}");
        }
        assert!(!previous(data).exists());
    }

    #[test]
    fn a_crash_at_any_step_of_an_installation_leaves_a_complete_release() {
        let [old, new] = [(); 2].map(|()| ReleaseId::generate());
        // Steps done before the crash: parts moved away, then parts moved in.
        for step in 0..=6 {
            let root = tempfile::tempdir().unwrap();
            let data = root.path();
            fill_with(data, "old");
            record(data, &local(old)).unwrap();
            let staged = staging(data).unwrap();
            fill_with(&staged, "new");
            let aside = previous(data);
            fs::create_dir_all(&aside).unwrap();
            for part in PARTS.iter().take(step) {
                shift(part, data, &aside).unwrap();
            }
            for part in [CACHE_DIR, "items"].iter().take(step.saturating_sub(3)) {
                shift(part, &staged, data).unwrap();
            }
            if step == 6 {
                record(data, &local(new)).unwrap();
            }
            take_back(data).unwrap();
            let (release, mark) = if step == 6 {
                (new, "new")
            } else {
                (old, "old")
            };
            assert_release(data, release, mark);
        }
    }

    #[test]
    fn a_failure_in_the_last_step_keeps_the_earlier_release() {
        let [old, new] = [(); 2].map(|()| ReleaseId::generate());
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        fill_with(data, "old");
        record(data, &local(old)).unwrap();
        // The staged cache is gone, so it cannot be moved.
        let staged = staging(data).unwrap();
        let pin = || record(data, &local(new));
        assert!(install(&staged, data, pin).is_err());
        assert_release(data, old, "old");
        // Everything is in place, but the pin cannot be written.
        fill_with(&staged, "new");
        let full = || -> Result<(), ContentError> {
            Err(io::Error::from(io::ErrorKind::StorageFull).into())
        };
        assert!(install(&staged, data, full).is_err());
        assert_release(data, old, "old");
        // Or it is written, and the disk fails after that.
        fill_with(&staged, "new");
        let late = || -> Result<(), ContentError> {
            pin()?;
            Err(io::Error::from(io::ErrorKind::StorageFull).into())
        };
        assert!(install(&staged, data, late).is_err());
        assert_release(data, old, "old");
        fill_with(&staged, "new");
        install(&staged, data, pin).unwrap();
        assert_release(data, new, "new");
    }

    #[test]
    fn a_crash_while_the_earlier_release_returns_does_not_lose_it() {
        let old = ReleaseId::generate();
        for step in 0..=3 {
            let root = tempfile::tempdir().unwrap();
            let data = root.path();
            fill_with(data, "old");
            record(data, &local(old)).unwrap();
            set_aside(data).unwrap();
            fill_with(data, "new");
            for part in PARTS.iter().rev().take(step) {
                shift(part, &previous(data), data).unwrap();
            }
            take_back(data).unwrap();
            assert_release(data, old, "old");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_release_that_cannot_return_is_never_deleted() {
        use std::os::unix::fs::PermissionsExt;

        let [old, new] = [(); 2].map(|()| ReleaseId::generate());
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        fill_with(data, "old");
        record(data, &local(old)).unwrap();
        set_aside(data).unwrap();
        let mode = |mode| {
            fs::set_permissions(previous(data), fs::Permissions::from_mode(mode)).unwrap();
        };
        // Nothing can leave this directory, so each attempt has to stop.
        mode(0o500);
        if fs::write(previous(data).join("probe"), "").is_ok() {
            return; // The superuser may write everywhere.
        }
        for _ in 0..3 {
            assert!(take_back(data).is_err());
            let staged = staging(data).unwrap();
            fill_with(&staged, "new");
            let pin = || record(data, &local(new));
            assert!(install(&staged, data, pin).is_err());
            assert!(!data.join(PIN_FILE).exists());
        }
        mode(0o700);
        take_back(data).unwrap();
        assert_release(data, old, "old");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_cleanup_stops_the_next_installation_before_anything_moves() {
        use std::os::unix::fs::PermissionsExt;

        let [first, second, third] = [(); 3].map(|()| ReleaseId::generate());
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        fill_with(data, "first");
        record(data, &local(first)).unwrap();
        // The cache can move, but nobody can empty this directory in it.
        let locked = Path::new(CACHE_DIR).join("locked");
        fs::create_dir(data.join(&locked)).unwrap();
        fs::write(data.join(&locked).join("file"), "").unwrap();
        let mode = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(&data.join(&locked), 0o500);
        if fs::write(data.join(&locked).join("probe"), "").is_ok() {
            return; // The superuser may write everywhere.
        }
        let staged = staging(data).unwrap();
        fill_with(&staged, "second");
        install(&staged, data, || record(data, &local(second))).unwrap();
        assert!(previous(data).join(&locked).exists());

        for _ in 0..2 {
            let staged = staging(data).unwrap();
            fill_with(&staged, "third");
            let result = install(&staged, data, || record(data, &local(third)));
            let message = result.unwrap_err().to_string();
            assert!(message.contains("the running release stays"), "{message}");
            assert!(previous(data).join(&locked).exists());
            let pin = fs::read(data.join(PIN_FILE)).unwrap();
            let pin: Provisioned = serde_json::from_slice(&pin).unwrap();
            assert_eq!(pin.release, second);
            for part in [CACHE_DIR, "items"] {
                let mark = fs::read_to_string(data.join(part).join("mark")).unwrap();
                assert_eq!(mark, "second", "{part}");
            }
        }

        mode(&previous(data).join(&locked), 0o700);
        let staged = staging(data).unwrap();
        fill_with(&staged, "third");
        install(&staged, data, || record(data, &local(third))).unwrap();
        assert_release(data, third, "third");
    }

    #[test]
    fn a_required_entry_survives_the_nodes_trusted_projection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("atoll.toml");
        let entry = atoll_types::ContentId::generate().to_string();
        fs::write(
            &path,
            format!("[content]\nrequired_entry = '{entry}'\nschema = 'atoll.message'\nprojection = 'old'\n"),
        )
        .unwrap();
        let pin = Provisioned {
            release: ReleaseId::generate(),
            consumer: "server".into(),
            environment: "dev".into(),
            capabilities: BTreeSet::new(),
            projection: BlobId::digest(b"trusted"),
            items: None,
        };
        configure(dir.path(), Some(&pin)).unwrap();
        let config: Table = toml::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        let content = &config["content"];
        assert_eq!(
            content["projection"].as_str(),
            Some(pin.projection.to_string().as_str())
        );
        assert_eq!(
            content.get("required_entry").and_then(Value::as_str),
            Some(entry.as_str())
        );
        assert_eq!(
            content.get("schema").and_then(Value::as_str),
            Some("atoll.message")
        );
    }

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
