//! The proxy as a Kraken consumer. It follows one environment of its network
//! through the ordinary distribution hub, shows the server list entry of the
//! release it runs and names the pack that release offers.
//!
//! Create both halves with [`follow`]. Run the [`Consumer`] next to the proxy
//! and hand the [`LiveContent`] to [`Proxy::with_content`] and, for packs, to
//! [`crate::packs::PackConfig::follow`]. A proxy that cannot reach the hub
//! keeps the last release from its cache.

use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use atoll_kraken::{
    Kraken, ReleaseManifest,
    builtin::{
        BLOCK, BindingCatalog, CompiledMotd, CompiledServerList, FONT, HUD, ITEM, MOTD,
        SERVER_LIST, Value, Values,
    },
    client::{Boundary, Cache, Client, Compiler},
    distribution::{ClientMessage, ConsumerKind, Grant, Hub, ServerMessage, Subscription},
};
use atoll_ops::Applied;
use atoll_pack::{compiler::Target, host::PackHost};
use atoll_store::{BlobId, EventStream, ReadTransaction, Storage, Store};
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId, ReleaseId, Timestamp};
use atoll_wire::edge::ServerStatus;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use tokio::sync::watch;

use crate::Proxy;

/// Rollout group of every proxy. A guarded rollout can name it.
pub const GROUP: &str = "proxy";

// Vanilla accepts exactly this icon size. The byte limit keeps a status
// response far below the packet limit.
const ICON_PIXELS: u32 = 64;
const ICON_BYTES: usize = 24 * 1024;
const RETRY: Duration = Duration::from_secs(1);
const PACK_POLL: Duration = Duration::from_secs(5);
/// Generations to search for the last release whose pack was published.
const ANCESTORS: usize = 256;

/// Identity and storage of one proxy consumer.
pub struct FollowConfig {
    /// The control store that owns the releases.
    pub store: Store,
    /// Network served by this proxy.
    pub network: NetworkId,
    /// Kraken environment to follow.
    pub environment: String,
    /// Name shown by `kraken.consumer.list`.
    pub consumer: String,
    /// Private directory for the last working release.
    pub cache: PathBuf,
}

#[derive(Default)]
struct Presentation {
    list: Option<CompiledServerList>,
    motd: Option<CompiledMotd>,
    icon: BTreeMap<String, String>,
}

/// Current content for the listener. Cheap to clone and never blocks.
#[derive(Clone)]
pub struct LiveContent {
    shown: watch::Receiver<Arc<Presentation>>,
    pack: watch::Receiver<Option<ReleaseId>>,
}

/// Synchronization loop. Exactly one owner drives it.
pub struct Consumer {
    config: FollowConfig,
    shown: watch::Sender<Arc<Presentation>>,
    release: watch::Sender<Option<ReleaseId>>,
    pack: watch::Sender<Option<ReleaseId>>,
}

/// Prepare a consumer without I/O.
pub fn follow(config: FollowConfig) -> (Consumer, LiveContent) {
    let (shown, seen) = watch::channel(Arc::default());
    let (pack, offered) = watch::channel(None);
    (
        Consumer {
            config,
            shown,
            release: watch::channel(None).0,
            pack,
        },
        LiveContent {
            shown: seen,
            pack: offered,
        },
    )
}

impl LiveContent {
    /// The published release whose pack belongs to the content in effect.
    pub fn pack(&self) -> watch::Receiver<Option<ReleaseId>> {
        self.pack.clone()
    }

    // `None` keeps the configured MOTD.
    fn status(&self, online: u32, max: u32, now: Timestamp) -> Option<ServerStatus> {
        let shown = self.shown.borrow().clone();
        let count = Value::Int(online.min(i32::MAX as u32).into());
        let clock = now.to_string();
        let values = Values::from([
            ("online".into(), count.clone()),
            ("server_online".into(), count.clone()),
            ("group_online".into(), count),
            ("server".into(), Value::Text("proxy".into())),
            ("group".into(), Value::Text("network".into())),
            (
                "time".into(),
                Value::Text(clock.get(11..16).unwrap_or_default().into()),
            ),
            ("maintenance".into(), Value::Bool(false)),
        ]);
        // A status request carries no language, so the entry's own default
        // applies. An unknown tag falls through to it.
        let locale = "en";
        let rendered = if let Some(list) = &shown.list {
            list.render(locale, &values).map(|view| ServerStatus {
                description: view.motd.description(),
                version: Some(view.version_name),
                players: view.players.map(|p| (p.online, p.max)),
                favicon: view
                    .icon
                    .and_then(|icon| shown.icon.get(&icon.hash.to_string()).cloned()),
            })
        } else {
            shown
                .motd
                .as_ref()?
                .render(locale, &values)
                .map(|view| ServerStatus {
                    description: view.description(),
                    version: None,
                    players: Some((online, max)),
                    favicon: None,
                })
        };
        rendered
            .inspect_err(|problem| tracing::debug!(%problem, "Server list entry not rendered"))
            .ok()
    }
}

impl Proxy {
    /// Answer server list pings from the followed release. Without a server
    /// list or MOTD entry the configured text stays.
    #[must_use]
    pub fn with_content(mut self, content: LiveContent) -> Self {
        self.content = Some(content);
        self
    }

    pub(crate) fn content_status(&self, online: u32) -> Option<ServerStatus> {
        self.content
            .as_ref()?
            .status(online, self.config.max_players, Timestamp::now())
    }
}

fn stopped<E>(_: E) -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Proxy content worker stopped")
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work).await.map_err(stopped)?
}

impl Consumer {
    /// Follow the environment until cancelled. Every failure is retried and
    /// leaves the last working release in place.
    pub async fn run(self) {
        tokio::join!(self.synchronize(), self.follow_packs());
    }

    async fn synchronize(&self) {
        let mut reported = None;
        loop {
            if let Err(error) = self.session().await
                && reported.as_ref() != Some(&error.message)
            {
                tracing::warn!(code = ?error.code, reason = error.message, "Proxy content subscription interrupted, retrying");
                reported = Some(error.message);
            }
            tokio::time::sleep(RETRY).await;
        }
    }

    // One subscription over the hub in this process. Each exchange finishes
    // before the next delivery, like the ordered WebSocket transport.
    async fn session(&self) -> Result<(), ApiError> {
        let config = &self.config;
        let cms = Kraken::new(config.store.clone(), config.network);
        let grant = Grant::new(&config.consumer, ConsumerKind::Proxy, &config.environment)
            .group(GROUP)
            .allow_schema(MOTD)
            .allow_schema(SERVER_LIST);
        let hello = grant.hello();
        let projection = grant.projection(config.network, &hello)?;
        let mut compiler = Compiler::default().any_build();
        compiler.register_builtins(&BindingCatalog::default())?;
        let path = config.cache.clone();
        let cache = blocking(move || Cache::open(path)).await?;
        let mut client = Client::open(cache, hello, projection, Arc::new(compiler)).await?;
        self.show(&client).await?;
        let environment = config.environment.clone();
        let hub = blocking(move || Hub::new(cms, &environment, 32)).await?;
        let mut feed = hub.subscribe(grant, client.hello()).await?;
        let mut tick = 0;
        loop {
            let message = feed.next().await?;
            exchange(&mut client, &mut feed, message).await?;
            let staged = client.hello().cursor;
            if let Some(cursor) = staged
                && client.view().is_none_or(|view| view.cursor() != cursor)
            {
                tick += 1;
                let reply = match client.activate(
                    cursor.generation,
                    tick,
                    Boundary::Live,
                    &Default::default(),
                ) {
                    Ok((_, ack)) => ack,
                    Err(error) => Some(error.into_message()),
                };
                self.show(&client).await?;
                if let Some(reply) = reply {
                    feed.receive(reply).await?;
                }
            }
        }
    }

    async fn show(&self, client: &Client) -> Result<(), ApiError> {
        let (Some(view), Some(snapshot)) = (client.view(), client.snapshot()) else {
            return Ok(());
        };
        if view.cursor() != snapshot.cursor {
            return Ok(());
        }
        // One network has one server list. The first key wins so that the
        // choice does not depend on creation order.
        let first = |schema: &str| -> Option<ContentId> {
            let mut rows: Vec<_> = snapshot
                .entries
                .values()
                .filter(|row| row.schema == schema && !row.tombstone)
                .collect();
            rows.sort_by(|a, b| a.key.as_str().cmp(b.key.as_str()));
            if rows.len() > 1 {
                tracing::warn!(schema, used = %rows[0].key, "The release has several entries for the server list");
            }
            rows.first().map(|row| row.id)
        };
        let list = first(SERVER_LIST);
        let mut next = Presentation {
            list: list.and_then(|id| view.get::<CompiledServerList>(id).cloned()),
            motd: first(MOTD).and_then(|id| view.get::<CompiledMotd>(id).cloned()),
            icon: BTreeMap::new(),
        };
        if let Some(row) = list.and_then(|id| snapshot.entries.get(&id)) {
            let hashes: Vec<String> = ["/normal/icon/hash", "/maintenance/icon/hash"]
                .iter()
                .filter_map(|path| row.payload.pointer(path)?.as_str().map(String::from))
                .collect();
            if !hashes.is_empty() {
                let store = self.config.store.clone();
                let network = self.config.network;
                next.icon = blocking(move || icons(&store, network, hashes)).await?;
            }
        }
        self.shown.send_replace(Arc::new(next));
        self.release.send_replace(snapshot.release);
        tracing::info!(
            generation = snapshot.cursor.generation,
            "Proxy content activated"
        );
        Ok(())
    }

    /// Follow both the active release and later pack publications.
    async fn follow_packs(&self) {
        let mut release = self.release.subscribe();
        let mut tail = None;
        loop {
            let active = *release.borrow_and_update();
            let store = self.config.store.clone();
            let network = self.config.network;
            let next = blocking(move || {
                let tail = store.read(|tx| tx.outbox_tail())?;
                let pack = active
                    .map(|id| offered(&store, network, id))
                    .transpose()?
                    .flatten();
                Ok((tail, pack))
            })
            .await;
            match next {
                Ok((at, pack)) => {
                    tail = Some(at);
                    self.pack.send_if_modified(|current| {
                        let changed = *current != pack;
                        *current = pack;
                        changed
                    });
                }
                Err(error) => tracing::debug!(code = ?error.code, "Pack selection deferred"),
            }
            let published = async {
                let Some(tail) = tail else {
                    return std::future::pending().await;
                };
                let mut events = self.config.store.subscribe_from(tail);
                loop {
                    match events.recv().await {
                        Ok(Some(event))
                            if event.topic == Applied::TOPIC
                                && event.payload["operation"] == "pack.publish" =>
                        {
                            return;
                        }
                        Ok(Some(_)) => {}
                        _ => return std::future::pending().await,
                    }
                }
            };
            tokio::select! {
                _ = release.changed() => {}
                () = published => {}
                () = tokio::time::sleep(PACK_POLL) => {}
            }
        }
    }
}

async fn exchange(
    client: &mut Client,
    feed: &mut Subscription,
    message: ServerMessage,
) -> Result<(), ApiError> {
    let mut replies: VecDeque<ClientMessage> = client.receive(message).await?.into();
    while let Some(reply) = replies.pop_front() {
        if let Some(response) = feed.receive(reply).await? {
            replies.extend(client.receive(response).await?);
        }
    }
    Ok(())
}

// Only registered assets of this network can become public in a ping.
fn icons(
    store: &Store,
    network: NetworkId,
    hashes: Vec<String>,
) -> Result<BTreeMap<String, String>, ApiError> {
    let scope = format!("network:{network}");
    let allowed = store.read(|tx| atoll_ops::assets::library_hashes(tx, &scope))?;
    let mut icons = BTreeMap::new();
    for hash in hashes {
        let usable = hash
            .parse::<BlobId>()
            .ok()
            .filter(|id| allowed.contains(id))
            .and_then(|id| store.blobs().get(id).ok())
            .filter(|bytes| icon_size(bytes) == Some((ICON_PIXELS, ICON_PIXELS)))
            .filter(|bytes| bytes.len() <= ICON_BYTES);
        match usable {
            Some(bytes) => {
                icons.insert(
                    hash,
                    format!("data:image/png;base64,{}", STANDARD.encode(bytes)),
                );
            }
            None => tracing::warn!(
                "Server list icon skipped. Upload a 64x64 PNG of at most 24 KiB as an asset"
            ),
        }
    }
    Ok(icons)
}

fn icon_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let header = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?.get(4..16)?;
    let number = |range| Some(u32::from_be_bytes(header.get(range)?.try_into().ok()?));
    (&header[..4] == b"IHDR")
        .then(|| Some((number(4..8)?, number(8..12)?)))
        .flatten()
}

type Visuals = (Vec<(ContentId, BlobId)>, Vec<(String, BlobId)>);

fn visuals(manifest: &ReleaseManifest) -> Option<Visuals> {
    let rows: Vec<_> = manifest
        .content
        .values()
        .filter(|row| !row.tombstone && [FONT, HUD, BLOCK, ITEM].contains(&row.schema.as_str()))
        .map(|row| (row.id, row.digest))
        .collect();
    (!rows.is_empty()).then(|| {
        let artifacts = manifest.artifacts.iter();
        (rows, artifacts.map(|(n, id)| (n.clone(), *id)).collect())
    })
}

/// Find the published pack for a release. A release that restores or promotes
/// earlier visuals uses the pack built for them. Until a new pack is
/// published, players keep the pack of the nearest earlier release.
fn offered(
    store: &Store,
    network: NetworkId,
    active: ReleaseId,
) -> Result<Option<ReleaseId>, ApiError> {
    let hosted = PackHost::new(store.clone()).list(&format!("network:{network}"))?;
    if hosted.is_empty() {
        return Ok(None);
    }
    let cms = Kraken::new(store.clone(), network);
    let mut packs = Vec::new();
    for item in hosted.iter().filter(|r| r.target == Target::Java26_4_1) {
        // Retention can remove a release and keep its public pack.
        if let Ok(manifest) = cms.release(item.release) {
            packs.push((item.release, visuals(&manifest)));
        }
    }
    let mut next = Some(active);
    for _ in 0..ANCESTORS {
        let Some(id) = next else { break };
        let Ok(manifest) = cms.release(id) else { break };
        let Some(wanted) = visuals(&manifest) else {
            return Ok(None);
        };
        if packs.iter().any(|(pack, _)| *pack == id) {
            return Ok(Some(id));
        }
        // Later publications come last and win.
        if let Some((pack, _)) = packs
            .iter()
            .rev()
            .find(|(_, built)| built.as_ref() == Some(&wanted))
        {
            return Ok(Some(*pack));
        }
        next = manifest.parent;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_kraken::DraftEdit;
    use atoll_types::AccountId;
    use serde_json::json;

    fn publish(cms: &Kraken, edits: &[DraftEdit]) -> anyhow::Result<ReleaseId> {
        let author = AccountId::generate();
        let draft = cms.create_draft("dev", "Server list", author)?;
        let draft = cms.save_draft(draft.id, draft.edit_version, edits)?;
        let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
        Ok(cms.publish(draft.id, candidate.digest, author)?.release)
    }

    fn motd(text: &str) -> serde_json::Value {
        let line = |text: &str| json!({"translations":{}, "packaged":text});
        json!({
            "locales":{"network_default":"en", "required":[]},
            "refresh_ticks":20, "lines":[line(text), line("<online:int> online")]
        })
    }

    #[tokio::test]
    async fn a_published_motd_replaces_the_configured_text_and_survives_a_restart()
    -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path().join("control"))?;
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        cms.register_builtins(&BindingCatalog::default())?;
        let start = || {
            follow(FollowConfig {
                store: store.clone(),
                network,
                environment: "dev".into(),
                consumer: "edge".into(),
                cache: data.path().join("cache"),
            })
        };
        let text = |live: &LiveContent| {
            live.status(3, 20, Timestamp::now())
                .map(|status| status.description.to_string())
        };
        let (consumer, mut live) = start();
        assert!(text(&live).is_none());
        let task = tokio::spawn(consumer.run());
        let entry = cms.create("network:motd".parse()?, MOTD, 1, motd("First light"))?;
        publish(&cms, &[DraftEdit::Pin(entry.reference())])?;
        live.shown.wait_for(|shown| shown.motd.is_some()).await?;
        let first = text(&live).unwrap_or_default();
        assert!(first.contains("First light") && first.contains("3 online"));
        let changed = cms.update(entry.id, entry.revision, 1, motd("Second wind"))?;
        live.shown.borrow_and_update();
        let release = publish(&cms, &[DraftEdit::Pin(changed.reference())])?;
        live.shown.changed().await?;
        assert!(text(&live).unwrap_or_default().contains("Second wind"));
        let hub = Hub::new(cms.clone(), "dev", 1)?;
        while hub
            .status("edge")?
            .and_then(|status| status.active)
            .is_none_or(|ack| ack.generation != 2)
        {
            tokio::task::yield_now().await;
        }
        assert_eq!(cms.active_release("dev")?.map(|r| r.release), Some(release));
        task.abort();
        let _ = task.await;
        let (consumer, mut live) = start();
        let task = tokio::spawn(consumer.run());
        live.shown.wait_for(|shown| shown.motd.is_some()).await?;
        assert!(text(&live).unwrap_or_default().contains("Second wind"));
        task.abort();
        Ok(())
    }

    #[test]
    fn only_png_headers_reveal_an_icon_size() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend([0, 0, 0, 64, 0, 0, 0, 64, 8]);
        assert_eq!(icon_size(&png), Some((64, 64)));
        assert_eq!(icon_size(&png[..20]), None);
        assert_eq!(icon_size(b"GIF89a"), None);
    }
}
