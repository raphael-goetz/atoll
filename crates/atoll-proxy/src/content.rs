//! The proxy as a Kraken consumer. It follows one environment of its network
//! through the ordinary distribution hub and shows the server list entry of
//! the release it runs.
//!
//! Create both halves with [`follow`]. Run the [`Consumer`] next to the proxy
//! and hand the [`LiveContent`] to [`Proxy::with_content`]. A proxy that cannot
//! reach the hub keeps the last release from its cache.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use atoll_kraken::{
    Kraken,
    builtin::{
        BindingCatalog, CompiledMotd, CompiledServerList, MOTD, Problem, SERVER_LIST, Value, Values,
    },
    client::{Boundary, Cache, Client, Compiler},
    distribution::{ClientMessage, ConsumerKind, Grant, Hub, ServerMessage, Subscription},
};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId, ReleaseId, Timestamp};
use atoll_wire::edge::{self, ServerStatus};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use tokio::sync::watch;

use crate::Proxy;

/// Rollout group of every proxy. A guarded rollout can name it.
pub const GROUP: &str = "proxy";

// Vanilla accepts exactly this icon size. More bytes than this never fit into
// an answer. The complete answer is checked when a release is activated.
const ICON_PIXELS: u32 = 64;
const ICON_BYTES: usize = 24 * 1024;
const TICK: Duration = Duration::from_millis(50);
const RETRY: Duration = Duration::from_secs(1);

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

/// The server list content of one release.
#[derive(Clone, Default)]
struct Presentation {
    release: Option<ReleaseId>,
    list: Option<CompiledServerList>,
    motd: Option<CompiledMotd>,
    icon: Option<String>,
    /// The longest answer that fits, found by [`Self::fitted`].
    fits: Option<(ServerStatus, String)>,
    /// Whether this one is for a network that is closed for players.
    maintenance: bool,
    /// The one to show instead while the network is closed.
    closed: Option<Arc<Presentation>>,
}

/// The second line of a closed network whose content has no maintenance text.
const CLOSED: &str = "Closed right now";

/// The configured text of a closed network.
pub(crate) fn closed_motd(motd: &str) -> String {
    format!("{}\n{CLOSED}", motd.lines().next().unwrap_or_default())
}

/// Tell in the second line that the network is closed.
fn close(mut description: serde_json::Value, authored: bool) -> serde_json::Value {
    if !authored && let Some(line) = description.pointer_mut("/extra/2") {
        *line = serde_json::json!({ "text": CLOSED });
    }
    description
}

/// A failed evaluation can reuse an answer only for the same presentation.
#[derive(Default)]
struct Answer {
    shown: Option<Arc<Presentation>>,
    at: Option<Instant>,
    reply: Option<Reply>,
    warned: bool,
}

/// Both editions use one evaluation of the published server list. Bedrock
/// takes the plain first line, without Java styles, favicon or version label.
#[derive(Clone)]
struct Reply {
    java: Arc<[u8]>,
    name: Arc<str>,
}

impl Reply {
    fn encode((status, name): (ServerStatus, String)) -> Result<Self, &'static str> {
        Ok(Self {
            java: edge::status_packet(&status).map_err(|_| "encode")?.into(),
            name: name.into(),
        })
    }
}

/// Current content for the listener. Cheap to clone. A ping evaluates it at
/// most once per refresh interval of the entry.
#[derive(Clone)]
pub struct LiveContent {
    shown: watch::Receiver<Arc<Presentation>>,
    answer: Arc<Mutex<Answer>>,
}

/// Synchronization loop. Exactly one owner drives it.
pub struct Consumer {
    config: FollowConfig,
    shown: watch::Sender<Arc<Presentation>>,
}

/// Prepare a consumer without I/O.
pub fn follow(config: FollowConfig) -> (Consumer, LiveContent) {
    let (shown, seen) = watch::channel(Arc::default());
    let content = LiveContent {
        shown: seen,
        answer: Arc::default(),
    };
    (Consumer { config, shown }, content)
}

impl Presentation {
    fn refresh(&self) -> Duration {
        let ticks = match (&self.list, &self.motd) {
            (Some(list), _) => list.refresh_ticks(),
            (None, Some(motd)) => motd.refresh_ticks(),
            (None, None) => 0,
        };
        TICK * u32::from(ticks)
    }

    // `None` without an entry for the server list.
    fn status(
        &self,
        online: u32,
        max: u32,
        now: Timestamp,
    ) -> Result<Option<(ServerStatus, String)>, Problem> {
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
            ("maintenance".into(), Value::Bool(self.maintenance)),
        ]);
        // A status request carries no language, so the entry's own default applies.
        if let Some(list) = &self.list {
            let view = list.render(list.default_locale(), &values)?;
            let status = ServerStatus {
                description: close(
                    view.motd.description(),
                    !self.maintenance || list.has_maintenance(),
                ),
                // An entry without a label leaves the real game version.
                version: Some(view.version_name).filter(|name| !name.is_empty()),
                players: view.players.map(|p| (p.online, p.max)),
                favicon: view.icon.and(self.icon.clone()),
            };
            let [first, _] = view.motd.lines;
            return Ok(Some((status, first.plain)));
        }
        let Some(motd) = &self.motd else {
            return Ok(None);
        };
        let view = motd.render(motd.default_locale(), &values)?;
        let status = ServerStatus {
            description: close(
                view.description(),
                !self.maintenance || motd.has_maintenance(),
            ),
            version: None,
            players: Some((online, max)),
            favicon: None,
        };
        let [first, _] = view.lines;
        Ok(Some((status, first.plain)))
    }

    /// Check the complete answer with the longest values that still render,
    /// and leave out an icon that does not fit.
    fn fitted(mut self) -> Self {
        if self.list.is_none() && self.motd.is_none() {
            return self;
        }
        let release = self.release.map(|id| id.to_string()).unwrap_or_default();
        let now = Timestamp::now();
        let longest = i32::MAX as u32;
        let found = (1..=10)
            .rev()
            .map(|digits| {
                10_u32
                    .checked_pow(digits)
                    .map_or(longest, |n| (n - 1).min(longest))
            })
            .find_map(|online| match self.status(online, u32::MAX, now) {
                Ok(Some(status)) => Some((online, status)),
                _ => None,
            });
        let Some((online, (mut status, name))) = found else {
            tracing::warn!(
                release,
                "The server list entry of this release cannot be shown"
            );
            return self;
        };
        if online < longest {
            tracing::warn!(
                release,
                online,
                "A server list line of this release is too long for more players than this. The last answer of this release that fits then stays"
            );
        }
        if self.icon.is_some() && edge::status_packet(&status).is_err() {
            tracing::warn!(
                release,
                "The server list icon of this release is left out, because the answer would exceed 32767 bytes. Use a smaller PNG or less formatting"
            );
            self.icon = None;
            status.favicon = None;
        }
        self.fits = Some((status, name));
        self
    }

    /// The first answer of a release whose lines are too long right now. The
    /// texts are those of the activation check, the counts are the real ones.
    fn first(&self, online: u32, max: u32) -> Option<Reply> {
        let (mut status, name) = self.fits.clone()?;
        let authored = self.list.is_some();
        status.players = status
            .players
            .map(|(_, shown)| (online, if authored { shown } else { max }));
        Reply::encode((status, name)).ok()
    }
}

impl LiveContent {
    /// The encoded answer. `None` keeps the configured MOTD.
    fn answer(
        &self,
        closed: bool,
        online: u32,
        max: u32,
        at: Instant,
        now: Timestamp,
    ) -> Option<Arc<[u8]>> {
        self.current(closed, online, max, at, now)
            .map(|reply| reply.java)
    }

    pub(crate) fn bedrock_name(&self, online: u32, max: u32) -> Option<Arc<str>> {
        self.current(false, online, max, Instant::now(), Timestamp::now())
            .map(|reply| reply.name)
            .filter(|name| !name.trim().is_empty())
    }

    fn current(
        &self,
        closed: bool,
        online: u32,
        max: u32,
        at: Instant,
        now: Timestamp,
    ) -> Option<Reply> {
        let mut shown = self.shown.borrow().clone();
        if closed && let Some(other) = shown.closed.clone() {
            shown = other;
        }
        // Concurrent pings wait for one evaluation instead of repeating it.
        let mut last = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
        let same = last
            .shown
            .as_ref()
            .is_some_and(|before| Arc::ptr_eq(before, &shown));
        let current = last
            .at
            .is_some_and(|before| at.saturating_duration_since(before) < shown.refresh());
        if same && current {
            return last.reply.clone();
        }
        if !same {
            last.warned = false;
        }
        let packet = shown
            .status(online, max, now)
            .map_err(|_| "render")
            .and_then(|status| status.map(Reply::encode).transpose());
        if packet.is_err() && !same {
            last.reply = shown.first(online, max);
        }
        match packet {
            Ok(packet) => last.reply = packet,
            Err(problem) if !last.warned => {
                let release = shown.release.map(|id| id.to_string()).unwrap_or_default();
                tracing::warn!(
                    release,
                    problem,
                    configured_fallback = last.reply.is_none(),
                    "Could not render the current server list entry"
                );
                last.warned = true;
            }
            Err(_) => {}
        }
        last.shown = Some(shown);
        last.at = Some(at);
        last.reply.clone()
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

    pub(crate) fn content_status(&self, closed: bool, online: u32) -> Option<Arc<[u8]>> {
        self.content.as_ref()?.answer(
            closed,
            online,
            self.config.max_players,
            Instant::now(),
            Timestamp::now(),
        )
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
        let mut reported = None;
        loop {
            if let Err(error) = self.session().await
                && reported != Some(error.code)
            {
                tracing::warn!(code = ?error.code, "Proxy content subscription interrupted, retrying");
                reported = Some(error.code);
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
            if staged.is_none() && client.view().is_none() {
                self.clear();
            }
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

    /// Go back to the configured text, for example after a restore to before
    /// the first publication.
    fn clear(&self) {
        let cleared = self.shown.send_if_modified(|shown| {
            let stale = shown.release.is_some();
            if stale {
                *shown = Arc::default();
            }
            stale
        });
        if cleared {
            tracing::info!("Proxy content withdrawn");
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
            release: snapshot.release,
            list: list.and_then(|id| view.get::<CompiledServerList>(id).cloned()),
            motd: first(MOTD).and_then(|id| view.get::<CompiledMotd>(id).cloned()),
            icon: None,
            fits: None,
            maintenance: false,
            closed: None,
        };
        let entry = list.and_then(|id| snapshot.entries.get(&id));
        let icon_of = async |variant: &str| {
            let hash = entry
                .and_then(|row| row.payload.pointer(variant)?.as_str())
                .map(String::from);
            let Some(hash) = hash else {
                return Ok(None);
            };
            let store = self.config.store.clone();
            let network = self.config.network;
            blocking(move || icon(&store, network, &hash)).await
        };
        next.icon = icon_of("/normal/icon/hash").await?;
        let mut closed = Presentation {
            maintenance: true,
            ..next.clone()
        };
        if next
            .list
            .as_ref()
            .is_some_and(CompiledServerList::has_maintenance)
        {
            closed.icon = icon_of("/maintenance/icon/hash").await?;
        }
        next.closed = Some(Arc::new(closed.fitted()));
        let next = next.fitted();
        self.shown.send_replace(Arc::new(next));
        tracing::info!(
            generation = snapshot.cursor.generation,
            "Proxy content activated"
        );
        Ok(())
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
fn icon(store: &Store, network: NetworkId, hash: &str) -> Result<Option<String>, ApiError> {
    let scope = format!("network:{network}");
    let allowed = store.read(|tx| atoll_ops::assets::library_hashes(tx, &scope))?;
    let usable = hash
        .parse::<BlobId>()
        .ok()
        .filter(|id| allowed.contains(id))
        .and_then(|id| store.blobs().get(id).ok())
        .filter(|bytes| icon_size(bytes) == Some((ICON_PIXELS, ICON_PIXELS)))
        .filter(|bytes| bytes.len() <= ICON_BYTES);
    if usable.is_none() {
        tracing::warn!(
            "Server list icon skipped. Upload a 64x64 PNG of less than 24 KiB as an asset"
        );
    }
    Ok(usable.map(|bytes| format!("data:image/png;base64,{}", STANDARD.encode(bytes))))
}

fn icon_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let header = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?.get(4..16)?;
    let number = |range: std::ops::Range<usize>| {
        Some(u32::from_be_bytes(header.get(range)?.try_into().ok()?))
    };
    (&header[..4] == b"IHDR")
        .then(|| Some((number(4..8)?, number(8..12)?)))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_kraken::DraftEdit;
    use atoll_types::AccountId;
    use atoll_wire::decode_status_response;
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

    struct Bench {
        data: tempfile::TempDir,
        store: Store,
        network: NetworkId,
        cms: Kraken,
    }

    impl Bench {
        fn new() -> anyhow::Result<Self> {
            let data = tempfile::tempdir()?;
            let store = Store::open(data.path().join("control"))?;
            let network = NetworkId::generate();
            let cms = Kraken::new(store.clone(), network);
            cms.register_builtins(&BindingCatalog::default())?;
            Ok(Self {
                data,
                store,
                network,
                cms,
            })
        }

        fn start(&self) -> (Consumer, LiveContent) {
            follow(FollowConfig {
                store: self.store.clone(),
                network: self.network,
                environment: "dev".into(),
                consumer: "edge".into(),
                cache: self.data.path().join("cache"),
            })
        }

        /// Publish one entry and return what the consumer makes of it.
        async fn show(&self, schema: &str, payload: serde_json::Value) -> anyhow::Result<Live> {
            let entry = self
                .cms
                .create("network:list".parse()?, schema, 1, payload)?;
            publish(&self.cms, &[DraftEdit::Pin(entry.reference())])?;
            let (consumer, mut content) = self.start();
            let task = tokio::spawn(consumer.run());
            content
                .shown
                .wait_for(|shown| shown.list.is_some() || shown.motd.is_some())
                .await?;
            Ok(Live {
                content,
                start: Instant::now(),
                task,
            })
        }
    }

    struct Live {
        content: LiveContent,
        start: Instant,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Live {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl Live {
        fn ping(&self, online: u32, seconds: u64) -> Option<Arc<[u8]>> {
            let at = self.start + Duration::from_secs(seconds);
            self.content.answer(false, online, 20, at, Timestamp::now())
        }

        fn text(&self, online: u32, seconds: u64) -> anyhow::Result<String> {
            let packet = self
                .ping(online, seconds)
                .ok_or(anyhow::anyhow!("no answer"))?;
            Ok(decode_status_response(&packet)?.motd)
        }
    }

    /// A line close to the formatting limit: every character has its colour.
    fn gradient(length: usize) -> String {
        (0..length)
            .map(|n| format!("<color:#{n:02x}80ff><bold>i</bold></color>"))
            .collect()
    }

    #[tokio::test]
    async fn an_answer_that_grows_too_large_loses_its_icon_but_never_the_text() -> anyhow::Result<()>
    {
        let bench = Bench::new()?;
        let text = |text: &str| json!({"translations":{}, "packaged":text});
        let payload = json!({
            "locales":{"network_default":"en", "required":[]}, "refresh_ticks":20,
            "normal":{"lines":[text(&gradient(60)), text(&gradient(60))], "version":text("Atoll"),
                "players":{"online_binding":"online", "display_max":20},
                "icon":{"path":"network:icons/list.png", "hash":"a".repeat(64)}}
        });
        let live = bench.show(SERVER_LIST, payload).await?;
        let plain = live.ping(0, 0).ok_or(anyhow::anyhow!("no answer"))?;
        // The asset is not registered, so place icons of a known size here.
        let with_icon = |bytes: usize| {
            let mut shown = (**live.content.shown.borrow()).clone();
            shown.icon = Some("i".repeat(bytes));
            shown.fitted()
        };
        let room = 32_767 - plain.len();
        assert!(with_icon(room - 500).icon.is_some());
        assert!(with_icon(room + 1).icon.is_none());
        let (_sender, shown) = watch::channel(Arc::new(with_icon(24 * 1024 * 4 / 3)));
        let content = LiveContent {
            shown,
            answer: Arc::default(),
        };
        let packet = content.answer(false, i32::MAX as u32, 20, Instant::now(), Timestamp::now());
        let packet = packet.ok_or(anyhow::anyhow!("no answer"))?;
        assert!(decode_status_response(&packet)?.motd.contains("iiii"));
        Ok(())
    }

    #[tokio::test]
    async fn a_line_that_no_longer_fits_keeps_the_last_answer() -> anyhow::Result<()> {
        let bench = Bench::new()?;
        // 64 units per line leave room for one digit only.
        let line = json!({"translations":{}, "packaged":format!("{}<online:int>", "i".repeat(63))});
        let mut payload = motd("Short");
        payload["lines"][0] = line;
        let live = bench.show(MOTD, payload).await?;
        // The activation check found the answer for one digit.
        let packet = live.ping(1250, 0).ok_or(anyhow::anyhow!("no answer"))?;
        let status = decode_status_response(&packet)?;
        assert!(status.motd.contains("i9"));
        assert_eq!((status.online_players, status.max_players), (1250, 20));
        assert!(live.text(0, 2)?.contains("i0"));
        assert!(live.text(1250, 4)?.contains("i0"));
        assert!(live.text(7, 6)?.contains("i7"));

        // The text of the release before never stays under a new one.
        let before = Bench::new()?.show(MOTD, motd("Earlier")).await?;
        let earlier = before.content.shown.borrow().clone();
        let long = live.content.shown.borrow().clone();
        let (sender, shown) = watch::channel(earlier);
        let content = LiveContent {
            shown,
            answer: Arc::default(),
        };
        let text = |online| -> anyhow::Result<String> {
            let packet = content.answer(false, online, 20, Instant::now(), Timestamp::now());
            let packet = packet.ok_or(anyhow::anyhow!("no answer"))?;
            Ok(decode_status_response(&packet)?.motd)
        };
        assert!(text(1250)?.contains("Earlier"));
        sender.send_replace(long);
        assert!(text(1250)?.contains("i9"));
        Ok(())
    }

    #[tokio::test]
    async fn a_restore_to_before_the_first_release_brings_the_configured_text_back()
    -> anyhow::Result<()> {
        let bench = Bench::new()?;
        let live = bench.show(MOTD, motd("Earlier")).await?;
        let earlier = live.content.shown.borrow().clone();
        drop(live);
        let restored = Bench::new()?;
        Kraken::new(restored.store.clone(), bench.network)
            .register_builtins(&BindingCatalog::default())?;
        let (consumer, mut content) = follow(FollowConfig {
            store: restored.store.clone(),
            network: bench.network,
            environment: "dev".into(),
            consumer: "edge".into(),
            cache: bench.data.path().join("cache"),
        });
        // As after a restart, before the proxy reached the publisher.
        consumer.shown.send_replace(earlier);
        assert!(content.shown.borrow().motd.is_some());
        let task = tokio::spawn(consumer.run());
        let cleared = content.shown.wait_for(|shown| shown.release.is_none());
        tokio::time::timeout(Duration::from_secs(30), cleared).await??;
        task.abort();
        let packet = content.answer(false, 0, 20, Instant::now(), Timestamp::now());
        assert!(packet.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_ping_shows_the_default_language_of_the_entry() -> anyhow::Result<()> {
        let line = json!({"translations":{"de":"Hafen", "en":"Harbor"}, "packaged":"Port"});
        let locales = json!({"network_default":"de", "required":[]});
        let mut plain = motd("");
        plain["locales"] = locales.clone();
        plain["lines"][0] = line.clone();
        let list = json!({"locales":locales, "refresh_ticks":20, "normal":{
            "lines":[line, line], "version":line,
            "players":{"online_binding":"online", "display_max":20}}});
        for (schema, payload) in [(MOTD, plain), (SERVER_LIST, list)] {
            let bench = Bench::new()?;
            let live = bench.show(schema, payload).await?;
            let text = live.text(0, 0)?;
            assert!(text.contains("Hafen") && !text.contains("Harbor"), "{text}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn oversized_closed_text_drops_the_open_answer() -> anyhow::Result<()> {
        let mut payload = motd("Open");
        let text = format!("{}<server>", "i".repeat(62));
        payload["maintenance"] = json!([
            {"translations": {}, "packaged": text},
            {"translations": {}, "packaged": "Closed"}
        ]);
        let live = Bench::new()?.show(MOTD, payload).await?;
        assert!(live.text(1, 0)?.contains("Open"));
        for at in [0, 2] {
            let time = live.start + Duration::from_secs(at);
            assert!(
                live.content
                    .answer(true, 1, 20, time, Timestamp::now())
                    .is_none()
            );
        }
        assert!(live.text(1, 2)?.contains("Open"));
        Ok(())
    }

    #[tokio::test]
    async fn a_closed_network_says_so_with_or_without_a_text_of_its_own() -> anyhow::Result<()> {
        let line = |text: &str| json!({"translations":{}, "packaged":text});
        let mut own = motd("Harbor");
        own["maintenance"] = json!([line("We build"), line("Back soon")]);
        let listing = |text: &str| {
            json!({
            "lines":[line(text), line("<online:int> online")], "version":line("Atoll"),
            "players":{"online_binding":"online", "display_max":20}})
        };
        let list = json!({"locales":{"network_default":"en", "required":[]},
            "refresh_ticks":1200, "normal":listing("Harbor")});
        let mut full = list.clone();
        full["maintenance"] = listing("We build");
        for (schema, payload, first, second) in [
            (MOTD, motd("Harbor"), "Harbor", CLOSED),
            (MOTD, own, "We build", "Back soon"),
            (SERVER_LIST, list, "Harbor", CLOSED),
            (SERVER_LIST, full, "We build", "3 online"),
        ] {
            let live = Bench::new()?.show(schema, payload).await?;
            // The change shows at once, also within one refresh interval.
            let text = |closed| -> anyhow::Result<String> {
                let answer = live
                    .content
                    .answer(closed, 3, 20, live.start, Timestamp::now());
                let packet = answer.ok_or(anyhow::anyhow!("no answer"))?;
                Ok(decode_status_response(&packet)?.motd)
            };
            let open = text(false)?;
            assert!(
                open.contains("Harbor") && open.contains("3 online"),
                "{open}"
            );
            let closed = text(true)?;
            assert!(
                closed.contains(first) && closed.contains(second),
                "{closed}"
            );
            assert_eq!(closed.contains("3 online"), second == "3 online");
            assert_eq!(text(false)?, open);
        }
        assert_eq!(closed_motd("Reef\nCome in"), "Reef\nClosed right now");
        Ok(())
    }

    #[tokio::test]
    async fn an_empty_version_label_leaves_the_real_game_version() -> anyhow::Result<()> {
        let text = |text: &str| json!({"translations":{}, "packaged":text});
        for (label, shown) in [("", atoll_wire::GAME_VERSION), ("Harbor 2", "Harbor 2")] {
            let bench = Bench::new()?;
            let payload = json!({
                "locales":{"network_default":"en", "required":[]}, "refresh_ticks":20,
                "normal":{"lines":[text("Harbor"), text("")], "version":text(label),
                    "players":{"online_binding":"online", "display_max":20}}
            });
            let live = bench.show(SERVER_LIST, payload).await?;
            let packet = live.ping(0, 0).ok_or(anyhow::anyhow!("no answer"))?;
            assert_eq!(decode_status_response(&packet)?.version, shown);
        }
        Ok(())
    }

    #[tokio::test]
    async fn many_pings_evaluate_the_entry_once_per_refresh() -> anyhow::Result<()> {
        let bench = Bench::new()?;
        let live = bench.show(MOTD, motd("Harbor")).await?;
        let first = live.ping(3, 0).ok_or(anyhow::anyhow!("no answer"))?;
        for online in 0..500 {
            let next = live.ping(online, 0).ok_or(anyhow::anyhow!("no answer"))?;
            assert!(Arc::ptr_eq(&first, &next));
        }
        assert!(live.text(4, 1)?.contains("4 online"));
        assert_eq!(live.content.bedrock_name(4, 20).as_deref(), Some("Harbor"));
        Ok(())
    }

    #[tokio::test]
    async fn a_published_motd_replaces_the_configured_text_and_survives_a_restart()
    -> anyhow::Result<()> {
        let bench = Bench::new()?;
        let cms = &bench.cms;
        let text = |live: &LiveContent| -> anyhow::Result<Option<String>> {
            live.answer(false, 3, 20, Instant::now(), Timestamp::now())
                .map(|packet| Ok(decode_status_response(&packet)?.motd))
                .transpose()
        };
        let (consumer, mut live) = bench.start();
        assert!(text(&live)?.is_none());
        let task = tokio::spawn(consumer.run());
        let entry = cms.create("network:motd".parse()?, MOTD, 1, motd("First light"))?;
        publish(cms, &[DraftEdit::Pin(entry.reference())])?;
        live.shown.wait_for(|shown| shown.motd.is_some()).await?;
        let first = text(&live)?.unwrap_or_default();
        assert!(first.contains("First light") && first.contains("3 online"));
        let changed = cms.update(entry.id, entry.revision, 1, motd("Second wind"))?;
        live.shown.borrow_and_update();
        let release = publish(cms, &[DraftEdit::Pin(changed.reference())])?;
        live.shown.changed().await?;
        assert!(text(&live)?.unwrap_or_default().contains("Second wind"));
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
        let (consumer, mut live) = bench.start();
        let task = tokio::spawn(consumer.run());
        live.shown.wait_for(|shown| shown.motd.is_some()).await?;
        assert!(text(&live)?.unwrap_or_default().contains("Second wind"));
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
