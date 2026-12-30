//! A Bedrock test player for direct NetherNet listeners.
//!
//! [Bot::connect] signs in with a fresh self-signed key, accepts the pack
//! stack by default, and waits for the server to spawn the player. Use only
//! with a test server configured for offline players. No account service is
//! contacted. Packet framing and identity checks are independent of Pumpkin.

mod actions;
mod codec;
mod identity;
mod observe;
mod packs;
mod session;
mod terrain;
mod transport;

use std::{
    net::SocketAddr,
    sync::{
        Arc, PoisonError, RwLock, RwLockReadGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinHandle,
    time::timeout,
};
use uuid::Uuid;

pub use actions::Slot;
pub use observe::*;
pub use packs::{Pack, PackPolicy, Packs};
pub use terrain::Terrain;
pub use transport::{ServerInfo, server_info};

/// Bedrock network version at the current engine pin.
pub const PROTOCOL_VERSION: i32 = 2259;

/// Settings for one connection.
#[derive(Clone, Debug)]
pub struct BotOptions {
    /// Display name before any server prefix or space replacement.
    pub name: String,
    /// Synthetic numeric test account. Defaults to a stable value derived from the name.
    pub xuid: Option<u64>,
    /// Language reported by the test client.
    pub locale: String,
    /// Send a synthetic 64 × 64 classic skin in this solid RGB colour.
    pub skin_color: Option<[u8; 3]>,
    /// Override for testing version rejection.
    pub protocol: i32,
    /// Requested radius in chunks.
    pub view_distance: u8,
    /// Deadline across signalling, WebRTC, login and initial spawn.
    pub connect_timeout: Duration,
    /// How to answer pack offers.
    pub packs: PackPolicy,
    /// Optional SHA-256 pin of the DER server identity key from an earlier connection.
    pub server_key: Option<[u8; 32]>,
    /// Automatically request a new spawn after death.
    pub auto_respawn: bool,
}

impl Default for BotOptions {
    fn default() -> Self {
        Self {
            name: "AtollBot".into(),
            xuid: None,
            locale: "en_US".into(),
            skin_color: None,
            protocol: PROTOCOL_VERSION,
            view_distance: 4,
            connect_timeout: Duration::from_secs(30),
            packs: PackPolicy::Download,
            server_key: None,
            auto_respawn: true,
        }
    }
}
impl BotOptions {
    /// A named player using the pinned network version.
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Default::default()
        }
    }
}

/// Result of a Bedrock client operation.
pub type Result<T> = std::result::Result<T, Error>;

/// Failure to connect, exchange packets or observe the requested outcome.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The test client rejected an action or server packet.
    #[error("{0}")]
    Invalid(&'static str),
    /// An incoming packet could not be decoded.
    #[error("Bedrock packet {id}: {source}")]
    Packet {
        /// Packet type on the wire.
        id: u32,
        /// Unexpected field or state.
        source: Box<Error>,
    },
    /// A version or login rejection.
    #[error("server rejected login with play status {0}")]
    Status(i32),
    /// The server ended the session.
    #[error("disconnected: {0}")]
    Disconnected(String),
    /// A transport channel closed before the request finished.
    #[error("Bedrock connection closed")]
    Closed,
    /// The deadline expired.
    #[error("Bedrock bot timed out after {0:?}")]
    Timeout(Duration),
    /// Connection deadline and the step the player was waiting for.
    #[error("Bedrock login timed out after {0:?} while waiting for {1}")]
    LoginTimeout(Duration, &'static str),
    /// Movement was superseded by a server correction.
    #[error("server changed position during movement")]
    MovementInterrupted,
    /// A data channel or peer operation failed.
    #[error("WebRTC: {0}")]
    Rtc(#[from] webrtc::error::Error),
    /// HTTP signalling failed.
    #[error("NetherNet signalling failed: {0}")]
    Http(#[from] reqwest::Error),
    /// A signed message contained malformed base64.
    #[error("invalid identity encoding: {0}")]
    Base64(#[from] base64::DecodeError),
    /// Invalid JSON in a form or identity.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// Batch compression or local I/O failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The event receiver fell behind or closed.
    #[error(transparent)]
    Events(#[from] broadcast::error::RecvError),
    /// The reader task stopped unexpectedly.
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
}

/// One local player. The background task continues to observe play while idle.
pub struct Bot {
    name: String,
    uuid: Uuid,
    server_key: [u8; 32],
    shared: Arc<RwLock<State>>,
    tick: Arc<AtomicU64>,
    actions: mpsc::Sender<session::Action>,
    events: broadcast::Receiver<Event>,
    updates: watch::Receiver<Option<String>>,
    task: JoinHandle<Result<()>>,
}

impl Bot {
    /// Join a direct address, negotiate both channels and wait for PlayerSpawn.
    pub async fn connect(addr: SocketAddr, options: BotOptions) -> Result<Self> {
        let limit = options.connect_timeout;
        let mut stage = "a local offer";
        let result = timeout(limit, Box::pin(session::connect(addr, options, &mut stage))).await;
        result.map_err(|_| Error::LoginTimeout(limit, stage))?
    }
    /// Offline player UUID for the test account.
    pub fn uuid(&self) -> Uuid {
        self.uuid
    }
    /// Digest to use as [BotOptions::server_key] on a second connection.
    pub fn server_key(&self) -> [u8; 32] {
        self.server_key
    }
    /// Runtime entity ID of the local player.
    pub fn entity_id(&self) -> i32 {
        self.state().entity_id
    }
    /// Current predicted feet position, including server corrections.
    pub fn position(&self) -> [f64; 3] {
        self.state().position
    }
    /// Read the latest observations. Release this guard before awaiting anything.
    pub fn state(&self) -> RwLockReadGuard<'_, State> {
        self.shared.read().unwrap_or_else(PoisonError::into_inner)
    }
    /// Queued observations in wire order, including events during login.
    pub fn events(&mut self) -> &mut broadcast::Receiver<Event> {
        &mut self.events
    }

    /// Wait for a matching event, failing promptly on disconnect.
    pub async fn wait_for(
        &mut self,
        mut predicate: impl FnMut(&Event) -> bool,
        limit: Duration,
    ) -> Result<Event> {
        timeout(limit, async {
            loop {
                let event = self.events.recv().await?;
                if predicate(&event) {
                    return Ok(event);
                }
                if let Event::Disconnected(reason) = event {
                    return Err(Error::Disconnected(reason));
                }
            }
        })
        .await
        .map_err(|_| Error::Timeout(limit))?
    }

    /// Check the current state and every subsequent change without consuming events.
    pub async fn wait_until(
        &self,
        mut predicate: impl FnMut(&State) -> bool,
        limit: Duration,
    ) -> Result<()> {
        let mut updates = self.updates.clone();
        timeout(limit, async {
            loop {
                let disconnected = updates.borrow_and_update().clone();
                if predicate(&self.state()) {
                    return Ok(());
                }
                if let Some(reason) = disconnected {
                    return Err(Error::Disconnected(reason));
                }
                updates.changed().await.map_err(|_| Error::Closed)?;
            }
        })
        .await
        .map_err(|_| Error::Timeout(limit))?
    }

    fn next_tick(&self) -> u64 {
        self.tick.fetch_add(1, Ordering::Relaxed)
    }
    async fn send(&self, id: u32, body: Vec<u8>) -> Result<()> {
        let (sent, rx) = oneshot::channel();
        self.actions
            .send(session::Action { id, body, sent })
            .await
            .map_err(|_| Error::Closed)?;
        rx.await.map_err(|_| Error::Closed)?
    }

    /// Send a packet body using the negotiated framing, for protocol fixtures.
    pub async fn send_raw(&self, id: u32, body: &[u8]) -> Result<()> {
        self.send(id, body.to_vec()).await
    }

    /// Leave and wait for the connection task to finish.
    pub async fn disconnect(self) -> Result<()> {
        drop(self.actions);
        self.task.await?
    }
}
