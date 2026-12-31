//! Two data channels per peer. Framing adapted from Pumpkin-MC/Pumpkin
//! net/bedrock/nethernet/session.rs (GPL-3.0-only).

use std::{
    io,
    net::SocketAddr,
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

use bytes::{BufMut, Bytes, BytesMut};
use rtc_ice::{mdns::MulticastDnsMode, network_type::NetworkType};
use tokio::{
    sync::{Mutex, OwnedSemaphorePermit, Semaphore, mpsc},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use webrtc::{
    data_channel::{DataChannel, DataChannelEvent},
    peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
        RTCPeerConnectionState, RTCSessionDescription, SettingEngineBuilder,
    },
};

use super::{OfferError, State};

const SEGMENT: usize = 10_000;
const MAX_BATCH: usize = SEGMENT * (u8::MAX as usize + 1);
const QUEUE_BYTES: usize = 4 * 1024 * 1024;
const RELIABLE: u8 = 1;
const UNRELIABLE: u8 = 2;

type Queued = (Bytes, OwnedSemaphorePermit);

/// One direct Bedrock connection, independent of any game server.
/// Dropping the last handle also releases the peer's shared UDP registration.
pub struct Session {
    advertised: SocketAddr,
    channels: Arc<Channels>,
    incoming: Mutex<mpsc::Receiver<Queued>>,
    writer: Mutex<()>,
    peer_key: Option<Vec<u8>>,
    finished: CancellationToken,
}

struct Channels {
    attempt: super::Attempt,
    reliable: OnceLock<Arc<dyn DataChannel>>,
    opened: AtomicU8,
    ready: CancellationToken,
    closed: CancellationToken,
    bytes: Arc<Semaphore>,
    incoming: mpsc::Sender<Queued>,
}

struct Events {
    channels: Weak<Channels>,
    gathered: CancellationToken,
}

impl Session {
    /// Anonymous timings for this join, through the first confirmed seat.
    pub fn attempt(&self) -> &super::Attempt {
        &self.channels.attempt
    }

    pub(super) async fn negotiate(
        state: &State,
        local: SocketAddr,
        description: String,
        peer_key: Option<Vec<u8>>,
        attempt: super::Attempt,
    ) -> Result<(Self, String), OfferError> {
        use OfferError::Description;

        let slot = state
            .peers
            .clone()
            .try_acquire_owned()
            .map_err(|_| OfferError::Unavailable)?;
        let offer = RTCSessionDescription::offer(description).map_err(|_| Description)?;
        let (sender, receiver) = mpsc::channel(128);
        let channels = Arc::new(Channels {
            attempt,
            reliable: OnceLock::new(),
            opened: AtomicU8::new(0),
            ready: CancellationToken::new(),
            closed: state.stop.child_token(),
            bytes: Arc::new(Semaphore::new(QUEUE_BYTES)),
            incoming: sender,
        });
        let events = Arc::new(Events {
            channels: Arc::downgrade(&channels),
            gathered: CancellationToken::new(),
        });
        // The shared socket authenticates ICE checks and learns the peer's
        // live route. ICE Lite never dials addresses supplied by the offer.
        let settings = SettingEngineBuilder::new()
            .with_lite(true)
            // A game peer never needs a per-connection mDNS socket.
            .with_multicast_dns_mode(MulticastDnsMode::Disabled)
            .with_network_types(vec![NetworkType::Udp4, NetworkType::Udp6])
            .with_crypto_provider(state.crypto.clone())
            .build();
        let peer = Box::pin(
            PeerConnectionBuilder::<SocketAddr>::new()
                .with_setting_engine(settings)
                .with_udp_mux(state.mux.0.clone())
                .with_handler(events.clone())
                .with_data_channel_send_buffer_limit(QUEUE_BYTES)
                .build(),
        )
        .await
        .map_err(|_| OfferError::Unavailable)?;
        let session = Self {
            advertised: SocketAddr::new(
                state
                    .config
                    .external_ip
                    .unwrap_or(local.ip().to_canonical()),
                local.port(),
            ),
            channels,
            incoming: Mutex::new(receiver),
            writer: Mutex::new(()),
            peer_key,
            finished: CancellationToken::new(),
        };
        // Shutdown must also run when the HTTP client disappears in the
        // middle of creating the answer, or no data channels ever open.
        let peer = Arc::new(peer);
        let closing = peer.clone();
        let socket = state.mux.clone();
        let closed = session.channels.closed.clone();
        let finished = session.finished.clone();
        tokio::spawn(async move {
            // A dropped Session signals closure, but does not free capacity.
            // Wake close waiters even if the peer implementation panics.
            let _finished = finished.drop_guard();
            let _slot = slot;
            closed.cancelled().await;
            let _ = closing.close().await;
            drop(closing);
            drop(socket);
        });

        peer.set_remote_description(offer)
            .await
            .map_err(|_| Description)?;
        let answer = peer.create_answer(None).await.map_err(|_| Description)?;
        peer.set_local_description(answer)
            .await
            .map_err(|_| Description)?;
        events.gathered.cancelled().await;
        let answer = peer.local_description().await.ok_or(Description)?;
        let answer = public_answer(&answer.sdp, state.config.external_ip)?;
        Ok((session, answer))
    }

    pub(super) async fn ready(&self) -> bool {
        tokio::select! {
            biased;
            () = self.channels.closed.cancelled() => false,
            () = self.channels.ready.cancelled() => true,
        }
    }

    #[cfg(test)]
    pub(super) fn finished_for_test(&self) -> CancellationToken {
        self.finished.clone()
    }

    /// Return address for this listener. Use the actual interface of the
    /// accepted connection on wildcard binds, or the configured public IP.
    pub fn advertised_addr(&self) -> SocketAddr {
        self.advertised
    }

    /// The uncompressed P-384 SEC1 key that signed the offer, if present.
    /// The login must prove the same key before any admission takes place.
    pub fn peer_key(&self) -> Option<&[u8]> {
        self.peer_key.as_deref()
    }

    /// Receive one complete batch, without the NetherNet segment header.
    /// Safe to cancel while waiting for a message.
    pub async fn recv(&self) -> Option<Bytes> {
        let mut packets = self.incoming.lock().await;
        tokio::select! {
            biased;
            () = self.channels.closed.cancelled() => None,
            packet = packets.recv() => packet.map(|(bytes, _)| bytes),
        }
    }

    /// Queue a complete batch on the reliable channel, applying backpressure
    /// at the SCTP buffer limit. Canceling a partial write ends the connection.
    pub async fn send(&self, data: Bytes) -> io::Result<()> {
        if data.is_empty() || data.len() > MAX_BATCH {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let _writer = self.writer.lock().await;
        let channel = self.reliable()?;
        let guard = self.channels.closed.clone().drop_guard();
        let chunks = data.chunks(SEGMENT);
        let count = chunks.len();
        for (index, chunk) in chunks.enumerate() {
            let mut segment = BytesMut::with_capacity(chunk.len() + 1);
            segment.put_u8((count - index - 1) as u8);
            segment.extend_from_slice(chunk);
            tokio::select! {
                () = self.channels.closed.cancelled() => return Err(io::ErrorKind::BrokenPipe.into()),
                result = channel.send(segment) => result.map_err(|_| io::ErrorKind::BrokenPipe)?,
            }
        }
        guard.disarm();
        Ok(())
    }

    fn reliable(&self) -> io::Result<&Arc<dyn DataChannel>> {
        self.channels
            .reliable
            .get()
            .filter(|_| !self.is_closed())
            .ok_or_else(|| io::ErrorKind::NotConnected.into())
    }

    /// Wait for reliable data to be acknowledged before closing after a kick.
    pub async fn flush_reliable(&self, duration: Duration) -> io::Result<()> {
        timeout(duration, async {
            let _writer = self.writer.lock().await;
            let channel = self.reliable()?;
            while channel
                .outstanding_bytes()
                .await
                .map_err(|_| io::ErrorKind::BrokenPipe)?
                != 0
            {
                sleep(Duration::from_millis(5)).await;
            }
            Ok(())
        })
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
    }

    /// Whether either side has ended the connection.
    pub fn is_closed(&self) -> bool {
        self.channels.closed.is_cancelled()
    }

    /// Wait until the peer has stopped and released its route.
    pub async fn close(&self) {
        self.channels.closed.cancel();
        self.finished.cancelled().await;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.channels.closed.cancel();
    }
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Events {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.gathered.cancel();
        }
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        if state == RTCPeerConnectionState::Connected
            && let Some(channels) = self.channels.upgrade()
            && channels.opened.load(Ordering::Acquire) == 0
        {
            channels.attempt.mark(
                "connected",
                "Minecraft connected but did not open the game channels.",
            );
        }
        if matches!(
            state,
            RTCPeerConnectionState::Failed
                | RTCPeerConnectionState::Disconnected
                | RTCPeerConnectionState::Closed
        ) && let Some(channels) = self.channels.upgrade()
        {
            channels.closed.cancel();
        }
    }

    async fn on_data_channel(&self, channel: Arc<dyn DataChannel>) {
        if let Some(channels) = self.channels.upgrade()
            && channels.attach(channel).await.is_none()
        {
            channels
                .attempt
                .finish(Some("Minecraft opened an unsupported game channel."));
            channels.closed.cancel();
        }
    }
}

impl Channels {
    async fn attach(self: &Arc<Self>, channel: Arc<dyn DataChannel>) -> Option<()> {
        let ordered = channel.ordered().await.ok()?;
        let retry = channel.max_retransmits().await.ok()?;
        if !channel.protocol().await.ok()?.is_empty()
            || channel.negotiated().await.ok()?
            || channel.max_packet_life_time().await.ok()?.is_some()
        {
            return None;
        }
        let bit = match channel.label().await.ok()?.as_str() {
            "ReliableDataChannel" if ordered && retry.is_none() => {
                self.reliable.set(channel.clone()).ok()?;
                RELIABLE
            }
            "UnreliableDataChannel" if !ordered && retry.is_none_or(|n| n == 0) => UNRELIABLE,
            _ => return None,
        };
        // Record both channels before publishing readiness, even if their
        // callbacks run on separate workers.
        let stage = if bit == RELIABLE {
            "reliable"
        } else {
            "unreliable"
        };
        self.attempt
            .mark(stage, "Minecraft did not open the second game channel.");
        let previous = self.opened.fetch_or(bit, Ordering::AcqRel);
        if previous & bit != 0 {
            return None;
        }
        if (previous | bit) == (RELIABLE | UNRELIABLE) {
            self.ready.cancel();
        }
        let channels = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = channels.closed.cancelled() => {}
                _ = channels.read(channel, bit == RELIABLE) => channels.closed.cancel(),
            }
        });
        Some(())
    }

    async fn read(&self, channel: Arc<dyn DataChannel>, reliable: bool) -> Option<()> {
        let mut fragments = Fragments::default();
        while let Some(event) = channel.poll().await {
            match event {
                DataChannelEvent::OnMessage(msg) if !msg.is_string => {
                    let Some(data) = fragments.push(msg.data.freeze(), reliable).ok()? else {
                        continue;
                    };
                    let permit = self
                        .bytes
                        .clone()
                        .try_acquire_many_owned(data.len() as u32)
                        .ok()?;
                    self.incoming.try_send((data, permit)).ok()?;
                }
                DataChannelEvent::OnClose
                | DataChannelEvent::OnError
                | DataChannelEvent::OnMessage(_) => break,
                _ => {}
            }
        }
        None
    }
}

#[derive(Default)]
struct Fragments {
    next: Option<u8>,
    data: BytesMut,
}

impl Fragments {
    fn push(&mut self, segment: Bytes, reliable: bool) -> Result<Option<Bytes>, io::ErrorKind> {
        let remaining = *segment.first().ok_or(io::ErrorKind::InvalidData)?;
        let data = segment.slice(1..);
        if data.is_empty()
            || self.data.len() + data.len() > MAX_BATCH
            || (!reliable && remaining != 0)
            || self.next.is_some_and(|n| n != remaining)
        {
            return Err(io::ErrorKind::InvalidData);
        }
        if self.next.is_none() && remaining == 0 {
            return Ok(Some(data));
        }
        self.data.extend_from_slice(&data);
        self.next = remaining.checked_sub(1);
        Ok((remaining == 0).then(|| self.data.split().freeze()))
    }
}

// Only advertise the data channel's UDP component. Behind NAT the public
// address replaces the local one in SDP, leaving the bound mux unchanged.
fn public_answer(sdp: &str, external_ip: Option<std::net::IpAddr>) -> Result<String, OfferError> {
    let mut result = String::new();
    let mut candidate = false;
    for line in sdp.lines() {
        if line.starts_with("a=candidate:") {
            let mut fields: Vec<_> = line.split_whitespace().collect();
            if fields.len() < 8 || fields[1] != "1" || !fields[2].eq_ignore_ascii_case("udp") {
                continue;
            }
            candidate = true;
            let ip;
            if let Some(external) = external_ip {
                ip = external.to_string();
                fields[4] = &ip;
            }
            result.push_str(&fields.join(" "));
        } else {
            result.push_str(line);
        }
        result.push_str("\r\n");
    }
    candidate.then_some(result).ok_or(OfferError::Description)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reassembly_checks_countdown_channel_and_size() {
        let mut fragments = Fragments::default();
        assert_eq!(
            fragments.push(Bytes::from_static(b"\x01ab"), true),
            Ok(None)
        );
        assert_eq!(
            fragments.push(Bytes::from_static(b"\0cd"), true),
            Ok(Some(Bytes::from_static(b"abcd")))
        );
        assert!(
            fragments
                .push(Bytes::from_static(b"\x01ab"), false)
                .is_err()
        );
        assert!(fragments.push(Bytes::from_static(b"\0"), true).is_err());
        assert!(
            fragments
                .push(Bytes::from(vec![0; MAX_BATCH + 2]), true)
                .is_err()
        );
        assert_eq!(
            fragments.push(Bytes::from_static(b"\x02ab"), true),
            Ok(None)
        );
        assert!(fragments.push(Bytes::from_static(b"\0cd"), true).is_err());
    }
}
