//! One immutable release per world opening. The catalog coalesces lookups,
//! never archive bytes. Only one bounded read is outstanding per connection.

use std::{net::IpAddr, sync::Arc, time::Duration};

use atoll_pack::{
    host::{BedrockTransfer, DeliveryPack, HostError},
    offer::{Gate, PackSession, Phase, Response},
};
use atoll_types::ReleaseId;
use atoll_wire::bedrock::world::{
    self,
    packs::{self, Reply, Resource},
    resources::{Pin, Registry},
};
use tokio::{
    sync::watch,
    time::{Instant, timeout},
};
use uuid::Uuid;

use super::{Change, PackConfig, PackEvent, read_pack};
use crate::{Backend, Proxy, ProxyError, bedrock::Client, placement::Target};

static BEDROCK_READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

// Coalesce a release's reads without keeping its document, open archive or
// decoded tables alive after the last visit. None caches a Java-only release.
pub(super) struct Live<T>(tokio::sync::Mutex<Option<std::sync::Weak<T>>>);

impl<T> Live<T> {
    pub(super) fn new() -> Self {
        Self(tokio::sync::Mutex::new(Some(std::sync::Weak::new())))
    }

    pub(super) async fn get_or_try_init<F>(
        &self,
        load: impl FnOnce() -> F,
    ) -> Result<Option<Arc<T>>, ProxyError>
    where
        F: Future<Output = Result<Option<Arc<T>>, ProxyError>>,
    {
        let mut slot = self.0.lock().await;
        let Some(previous) = slot.as_ref() else {
            return Ok(None);
        };
        if let Some(active) = previous.upgrade() {
            return Ok(Some(active));
        }
        let value = load().await?;
        *slot = value.as_ref().map(Arc::downgrade);
        Ok(value)
    }
}

pub(crate) struct Companion {
    transfer: BedrockTransfer,
    pub(crate) pin: Pin,
    data: Vec<u8>,
    registry: Registry,
}

/// Record the decision even on an optional refusal. Limbo and a real
/// destination must agree on what was offered, and a required destination
/// may not reuse a refusal of the very same archive.
pub(crate) struct Decision {
    pub(crate) pack: Arc<Companion>,
    session: Option<Uuid>,
}

impl Decision {
    pub(crate) fn registry(&self) -> Option<&Registry> {
        self.session.map(|_| &self.pack.registry)
    }
}

impl Companion {
    pub(crate) fn reusable(&self, decision: Option<&Decision>) -> bool {
        decision.is_some_and(|d| {
            d.pack.pin == self.pin && (d.session.is_some() || !self.transfer.offer().required)
        })
    }

    pub(crate) async fn supply(
        &self,
        link: &mut atoll_wire::bedrock::link::Link<tokio::net::TcpStream>,
        decision: Option<&Decision>,
    ) -> std::io::Result<()> {
        use atoll_wire::pack_gate::{Layer, Snapshot};
        let offer = self.transfer.offer();
        if !self.reusable(decision) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let data = if let Some(session) = decision.and_then(|d| d.session) {
            let snapshot = Snapshot {
                session,
                revision: 1,
                release: offer.release,
                ready: true,
                layers: vec![Layer {
                    uuid: offer.uuid,
                    name: "base".into(),
                    required: offer.required,
                    usable: true,
                }],
            };
            link.send(&serde_json::to_vec(&snapshot)?).await?;
            Some(self.data.as_slice())
        } else {
            link.send(&[0]).await?;
            None
        };
        self.pin.supply(link, data).await
    }
}

impl PackConfig {
    pub(super) async fn companion(
        self: &Arc<Self>,
        release: ReleaseId,
    ) -> Result<Option<Arc<Companion>>, ProxyError> {
        let entry = self.entry(release);
        entry
            .companion
            .get_or_try_init(|| async {
                let config = self.clone();
                read_pack(&BEDROCK_READS, move || {
                    if config.publication(release)?.is_none() {
                        return Ok(None);
                    }
                    match config.host.bedrock_transfer(&config.scope, release, None) {
                        Ok(transfer) => {
                            let data = config
                                .host
                                .bedrock_document(&config.scope, release)
                                .map_err(|_| ProxyError::PackUnavailable)?;
                            let pin = Pin::new(&data, transfer.offer().sha256)?;
                            let registry = Registry::decode(&data)?;
                            Ok(Some(Arc::new(Companion {
                                transfer,
                                pin,
                                data,
                                registry,
                            })))
                        }
                        // Published legacy and capacity-limited builds are Java-only.
                        Err(HostError::NotFound) => Ok(None),
                        Err(_) => Err(ProxyError::PackUnavailable),
                    }
                })
                .await
            })
            .await
    }
}

impl Proxy {
    pub(crate) async fn companion(
        &self,
        backend: Option<&Backend>,
    ) -> Result<Option<Arc<Companion>>, ProxyError> {
        let Some(config) = &self.packs else {
            return Ok(None);
        };
        let pin = if let Some(server) = backend {
            config.pin(server)?
        } else if let Some((_, release)) = config.lobby_pack {
            Some(release)
        } else {
            // A waiting room has no destination of its own. Only inherit a
            // common lobby pin, never a pack from an arbitrary game server.
            let view = self.directory.snapshot();
            let mut lobbies = view.backends().iter().filter(|b| b.lobby);
            let Some(first) = lobbies.next() else {
                return Ok(None);
            };
            let pin = config.pin(first)?;
            for other in lobbies {
                if config.pin(other)? != pin {
                    return Ok(None);
                }
            }
            pin
        };
        match pin {
            Some(release) => config.companion(release).await,
            None => Ok(None),
        }
    }

    pub(crate) async fn offer_bedrock(
        &self,
        client: &mut Client,
        target: &Target<'_>,
        host: &str,
        ip: IpAddr,
        arrived: IpAddr,
        deadline: &watch::Sender<Instant>,
    ) -> Result<(), ProxyError> {
        let Some(config) = &self.packs else {
            return client.packs().await;
        };
        let selected = match target.server.as_ref().map(|s| &s.link) {
            Some(crate::transport::Peer::Managed(game)) => game.pending.clone(),
            Some(_) => return Err(ProxyError::Backend),
            None => self.companion(None).await?,
        };
        let Some(resources) = selected else {
            return client.packs().await;
        };
        deadline.send_modify(|at| *at += config.timeout);
        let offer = resources.transfer.offer();
        let url = config
            .base_for(host, ip, arrived)
            .map(|base| base.pack_url(offer.digest));
        let resource = Resource {
            uuid: offer.uuid,
            version: offer.version,
            required: offer.required,
            size: offer.size,
            url: url.as_deref(),
        };
        let layer = DeliveryPack {
            name: "base".into(),
            order: 0,
            dependencies: Vec::new(),
            uuid: offer.uuid,
            required: offer.required,
            size: offer.size,
            digest: offer.digest,
            url: url.clone().unwrap_or_default(),
            // The common gate compares digests. Only Java uses a SHA-1.
            sha1: String::new(),
        };
        let mut session = PackSession::new(Uuid::new_v4());
        let phase = Phase::Configuration;
        let start = Instant::now();
        let actions = session
            .register(
                offer.release,
                &[layer],
                phase,
                Duration::ZERO,
                config.timeout,
            )
            .map_err(|_| ProxyError::PackUnavailable)?;
        let push = session.offer().ok_or(ProxyError::PackUnavailable)?;
        let player = client.player_id();
        let emit = |change| {
            if let Some(observer) = &config.observe {
                observer(PackEvent {
                    player,
                    offer: push,
                    phase,
                    change,
                });
            }
        };
        for action in actions {
            emit(Change::Action(action));
        }
        let mut report = |response| {
            let now = start.elapsed();
            let response = if now >= config.timeout {
                Response::Timeout
            } else {
                response
            };
            emit(Change::Response(offer.uuid, response));
            for action in session.respond(push.session, offer.release, offer.uuid, response, now) {
                emit(Change::Action(action));
            }
        };
        // A held seat belongs to a particular destination and release. A
        // stalled download must not keep it after that destination changes.
        let changed = async {
            let Some(mut updates) = self.directory.pack_updates() else {
                return std::future::pending().await;
            };
            loop {
                if let Err(error) = target.check().await {
                    return error;
                }
                if target.server.is_none()
                    && !matches!(self.companion(None).await, Ok(Some(current))
                        if current.transfer.offer().release == offer.release)
                {
                    return ProxyError::Backend;
                }
                if updates.changed().await.is_err() {
                    return ProxyError::Backend;
                }
            }
        };
        let outcome = tokio::select! {
            error = changed => Ok(Err(error)),
            result = timeout(config.timeout, exchange(client, &resources, &resource, &mut report)) => result,
        };
        let response = match outcome {
            Ok(Ok(response)) => response,
            Ok(Err(ProxyError::PackUnavailable)) => Response::FailedDownload,
            Ok(Err(error)) => {
                report(Response::Discarded);
                return Err(error);
            }
            Err(_) => Response::Timeout,
        };
        if let Err(error) = target.check().await {
            report(Response::Discarded);
            return Err(error);
        }
        report(response);
        if matches!(session.gate(), Gate::Held { .. }) {
            client.attempt().finish(Some(match response {
                Response::Declined => "The player declined the required resource pack.",
                Response::Timeout => "Minecraft took too long to apply the required resource pack.",
                Response::FailedReload => "Minecraft could not apply the required resource pack.",
                _ => "Minecraft could not download the required resource pack.",
            }));
            return Err(ProxyError::Refused(atoll_wire::packs::disconnect_text(
                response == Response::Declined,
                client.locale(),
            )));
        }
        if !session.fully_applied() {
            client.send(&world::pack_stack()?).await?;
            client.attempt().mark(
                "pack_skipped",
                "Minecraft did not confirm it could play without the optional pack.",
            );
            loop {
                let packet = client.receive().await?;
                match packs::reply(&packet)? {
                    Some(Reply::Applied) => break,
                    None => continue,
                    _ => return Err(ProxyError::Denied),
                }
            }
        }
        client
            .attempt()
            .mark("pack_confirmed", "The game server did not send the world.");
        client.install_pack(Decision {
            pack: resources,
            session: session.fully_applied().then_some(push.session),
        });
        target.check().await?;
        Ok(())
    }
}

async fn exchange(
    client: &mut Client,
    resources: &Arc<Companion>,
    resource: &Resource<'_>,
    report: &mut (impl FnMut(Response) + Send),
) -> Result<Response, ProxyError> {
    for packet in resource.login()? {
        client.send(&packet).await?;
    }
    client.attempt().mark(
        "pack_offer",
        "Minecraft did not answer the resource pack offer.",
    );
    let offer = resources.transfer.offer();
    let bare = offer.uuid.to_string();
    let full = format!("{bare}_{}", offer.version);
    let mut download = None;
    let mut stacked = false;
    let mut remaining = offer.chunk_count.saturating_mul(2).saturating_add(16);
    loop {
        let packet = client.receive().await?;
        let reply = packs::reply(&packet).map_err(|_| ProxyError::PackUnavailable)?;
        match reply {
            None => continue,
            Some(Reply::Refuse) => {
                return Ok(if stacked {
                    Response::FailedReload
                } else if download.is_some() {
                    Response::FailedDownload
                } else {
                    Response::Declined
                });
            }
            Some(Reply::Download(id))
                if download.is_none() && !stacked && (id == bare || id == full) =>
            {
                report(Response::Accepted);
                client.attempt().mark(
                    "pack_accepted",
                    "Minecraft did not finish downloading the resource pack.",
                );
                download = Some(id.to_owned());
                client
                    .send(&resource.info(id, offer.chunk_size, offer.chunk_count, offer.sha256)?)
                    .await?;
            }
            Some(Reply::Chunk(id, index))
                if !stacked
                    && remaining > 0
                    && download.as_deref() == Some(id)
                    && index < offer.chunk_count =>
            {
                remaining -= 1;
                let shared = resources.clone();
                let id = id.to_owned();
                let packet = read_pack(&BEDROCK_READS, move || {
                    let piece = shared
                        .transfer
                        .chunk(&id, index)
                        .map_err(|_| ProxyError::PackUnavailable)?;
                    Ok::<_, ProxyError>(packs::chunk(&id, index, piece.offset, piece.data)?)
                })
                .await?;
                client.send(&packet).await?;
            }
            Some(Reply::Ready) if !stacked => {
                report(Response::Downloaded);
                client.send(&resource.stack()?).await?;
                client.attempt().mark(
                    "pack_response",
                    "Minecraft did not confirm the resource pack stack.",
                );
                stacked = true;
            }
            Some(Reply::Applied) if stacked => return Ok(Response::Loaded),
            _ => return Err(ProxyError::PackUnavailable),
        }
    }
}
