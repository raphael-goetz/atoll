//! An authenticated control-plane feed and a durable, listener-local replica.
//! Mount [authority()] in the control process and enable [Proxy::with_sanctions]
//! on each trusted proxy. Management decisions remain registry operations.

mod authority;
mod door;
pub(crate) mod games;
mod gate;
pub(crate) mod menus;
mod muted;
pub(crate) mod observe;
mod refusal;
mod replica;
pub(crate) mod social;
pub(crate) mod support;

use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use atoll_moderation::edge::Status;
use atoll_types::{NetworkId, Timestamp};
use reqwest::{Client, Url, redirect};
use serde::de::DeserializeOwned;
use tokio::{sync::watch, task::JoinSet};

use crate::{Proxy, ProxyError, commands};
use authority::Request;
pub(crate) use authority::cluster::{BATCH, Inventory, Offer, Operation, Survey};
pub use authority::{
    authority,
    cluster::{ClusterHandle, Counts, Endpoint, cluster_authority},
    local_authority, local_authority_with,
};
mod network;
mod relay;
pub(crate) use authority::relay::{Envelope, Outgoing, Page as RelayPage, Receipt};
pub(crate) use gate::{Gate, Identity, UNVERIFIED, worded};
pub(crate) use network::Network;
pub use refusal::Refusal;
use replica::Shared;

/// Connection settings for a single authorized network. Never log the token
/// or the installation key. Neither belongs in the cache directory.
#[derive(Clone)]
pub struct EdgeConfig {
    /// Network authenticated by the control plane.
    pub network: NetworkId,
    /// Base URL. Plain HTTP is restricted to numeric loopback addresses.
    pub endpoint: String,
    /// Network-scoped server credential enrolled for this proxy.
    pub token: String,
    /// Private, writable proxy data directory, unique per process.
    pub data_dir: PathBuf,
    /// Maximum age of a confirmed view before suspending admissions.
    pub freshness: Duration,
    /// Stable network address-selector key, independent of transport keys.
    pub address_key: [u8; 32],
    /// Registered command aliases mapped to canonical dispatch channels.
    pub channels: BTreeMap<String, String>,
}

#[derive(Clone, Copy)]
struct Progress {
    cursor: u64,
    status: Status,
    verified: Option<Timestamp>,
}

/// Read-only monitoring handle. Keeping it does not keep a listener or its
/// storage lock alive after shutdown.
#[derive(Clone)]
pub struct EdgeStatus {
    updates: watch::Receiver<Progress>,
    freshness: Duration,
}

impl EdgeStatus {
    /// Wait for all session and blocking workers to release this cache.
    /// After cancelling the listener, wait here before reopening its directory.
    pub async fn closed(&self) {
        let mut updates = self.updates.clone();
        while updates.changed().await.is_ok() {}
    }

    /// Last cursor durably applied by this listener.
    pub fn cursor(&self) -> u64 {
        self.updates.borrow().cursor
    }

    /// Current enforcement state, including idle expiry and loss of the worker.
    pub fn status(&self) -> Status {
        let p = *self.updates.borrow();
        if self.updates.has_changed().is_err()
            || p.verified.is_some_and(|at| {
                Timestamp::now()
                    .duration_since(at)
                    .is_none_or(|age| age >= self.freshness)
            }) && p.status != Status::CatchingUp
        {
            Status::Stale
        } else {
            p.status
        }
    }
}

pub(crate) struct Edge {
    shared_seats: bool,
    shared: Arc<Shared>,
    status: EdgeStatus,
    // Cancellation must also stop polling when serve() is dropped.
    _workers: JoinSet<()>,
}

impl Edge {
    pub(crate) fn network(&self) -> NetworkId {
        self.shared.network
    }

    /// Whether the last door this proxy heard of is closed for players.
    pub(crate) async fn closed(&self) -> bool {
        let local = self.shared.local.lock().await;
        let now = Timestamp::now();
        local
            .door
            .as_ref()
            .is_some_and(|door| door::closed(door, now))
    }

    pub(crate) async fn chat_config(
        &self,
        revision: u64,
        wait: bool,
    ) -> Result<Option<atoll_types::chat::Configuration>, ProxyError> {
        self.shared
            .remote
            .request(Request::ChatConfig { revision, wait })
            .await
            .map_err(|_| ProxyError::Cache)
    }

    pub(crate) async fn chat_erasures(
        &self,
    ) -> Result<BTreeSet<atoll_types::players::PlayerRef>, ProxyError> {
        self.shared
            .remote
            .request(Request::ChatErasures)
            .await
            .map_err(|_| ProxyError::Cache)
    }
}

impl Proxy {
    /// Add private appeal instructions to ban disconnects on the embedded
    /// listener. Offline profiles never prove ownership of a ban.
    #[must_use]
    pub fn with_web_appeals(mut self, issuer: atoll_moderation::appeals::web::Issuer) -> Self {
        if self.config.online_mode {
            self.web_appeals = Some(issuer);
        }
        self
    }

    /// Open the local cache and attempt reconciliation before the first login.
    /// An unavailable authority leaves a degraded listener with its last
    /// durable policy. Local storage and configuration errors stop startup.
    pub async fn with_sanctions(mut self, config: EdgeConfig) -> Result<Self, ProxyError> {
        if self.sanctions.is_some()
            || config.freshness < Duration::from_millis(100)
            || !commands::valid_channels(&config.channels)
            || config.token.is_empty()
        {
            return Err(ProxyError::Config("invalid sanctions settings"));
        }
        let remote = Remote::new(&config.endpoint, config.token, config.network)?;
        let shared = Shared::open(
            config.data_dir,
            config.network,
            config.freshness,
            config.address_key,
            config.channels,
            remote,
            &self.metrics,
        )
        .await?;
        let mut workers = JoinSet::new();
        let status = shared.start(&mut workers).await;
        self.sanctions = Some(Edge {
            shared_seats: false,
            shared,
            status,
            _workers: workers,
        });
        Ok(self)
    }

    /// Inspect the installed replica independently of listener ownership.
    pub fn sanctions(&self) -> Option<EdgeStatus> {
        self.sanctions.as_ref().map(|edge| edge.status.clone())
    }
}

#[derive(Clone)]
struct Remote {
    network: NetworkId,
    client: Client,
    url: Url,
    token: Arc<str>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Failure {
    Gap,
    Unavailable,
}

impl Remote {
    fn new(base: &str, token: String, network: NetworkId) -> Result<Self, ProxyError> {
        let bad = || ProxyError::Config("invalid sanctions authority");
        let mut url = Url::parse(base).map_err(|_| bad())?;
        let local = url
            .host_str()
            .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback());
        if !(url.scheme() == "https" || url.scheme() == "http" && local)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
        {
            return Err(bad());
        }
        url.set_path("/sanctions");
        let client = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .pool_max_idle_per_host(0)
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(|_| bad())?;
        Ok(Self {
            client,
            url,
            token: token.into(),
            network,
        })
    }

    async fn request<T: DeserializeOwned>(&self, request: Request) -> Result<T, Failure> {
        // Retry only an explicit pre-consumption answer. Uncertain outcomes
        // always fail closed. The outer login deadline still applies.
        let mut attempts = 0;
        let response = loop {
            let response = self
                .client
                .post(self.url.clone())
                .bearer_auth(&*self.token)
                .header("x-atoll-network", self.network.to_string())
                .json(&request)
                .send()
                .await
                .map_err(|_| Failure::Unavailable)?;
            if matches!(request, Request::Migrate { .. })
                && response.status() == reqwest::StatusCode::TOO_EARLY
                && attempts < 5
            {
                tokio::time::sleep(Duration::from_millis(25 << attempts)).await;
                attempts += 1;
                continue;
            }
            break response;
        };
        if response.status() == reqwest::StatusCode::CONFLICT {
            return Err(Failure::Gap);
        }
        if !response.status().is_success() {
            return Err(Failure::Unavailable);
        }
        response.json().await.map_err(|_| Failure::Unavailable)
    }
}
