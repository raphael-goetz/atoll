use std::{collections::VecDeque, time::Duration};

use atoll_observe::Counter;
use atoll_wire::{
    ChunkCache, FrameReader, FrameWriter, RelayFrame, WireError, exchange::SessionKeys, serverbound,
};
use tokio::{
    io::{AsyncWrite, BufReader},
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    time::{Instant, sleep_until, timeout},
};

use crate::{ProxyError, metrics::Traffic};

const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const CLIENT_LOGIN_BYTES: usize = 4096;
const BACKEND_LOGIN_BYTES: usize = 128 * 1024;

// Each backend connection can send 64 packets at once, then 400/s.
// Leave room below Pumpkin's 500/s for uneven delivery.
const PACKET_TIME: Duration = Duration::from_micros(2500);
const BURST: Duration = Duration::from_millis(160);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Client,
    Backend,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Handshake,
    Status,
    Login,
    Configuration,
    Play,
}

struct Input {
    stream: FrameReader<BufReader<OwnedReadHalf>>,
    bytes: Counter,
    frames: Counter,
    side: Side,
    interval: Instant,
    packets: usize,
    decoded: usize,
}

impl Input {
    async fn read(
        &mut self,
        phase: Phase,
        cache: Option<&ChunkCache>,
    ) -> Result<RelayFrame, ProxyError> {
        let packet = match phase {
            Phase::Handshake | Phase::Status | Phase::Login => {
                let cap = match self.side {
                    Side::Client => CLIENT_LOGIN_BYTES,
                    Side::Backend => BACKEND_LOGIN_BYTES,
                };
                self.stream.read_bounded(cap).await?.into()
            }
            Phase::Configuration | Phase::Play => match cache {
                Some(cache) => self.stream.read_relay(cache).await?,
                None => self.stream.read().await?.into(),
            },
        };
        self.bytes.increment(self.stream.last_size() as u64);
        self.frames.increment(1);
        if self.interval.elapsed() >= Duration::from_secs(1) {
            self.interval = Instant::now();
            self.packets = 0;
            self.decoded = 0;
        }
        self.packets += 1;
        self.decoded += packet.packet().len();
        let (packets, bytes) = match self.side {
            Side::Client => (2048, 8 << 20),
            Side::Backend => (16_384, 64 << 20),
        };
        if self.packets > packets || self.decoded > bytes {
            return Err(ProxyError::Limit);
        }
        if self.packets.is_multiple_of(32) {
            tokio::task::yield_now().await;
        }
        Ok(packet)
    }
}

struct Output<W = OwnedWriteHalf> {
    stream: FrameWriter<W>,
    // When the full allowance will be available again, across all batches.
    backend_until: Option<Instant>,
    bytes: Counter,
    frames: Counter,
}

impl<W: AsyncWrite + Unpin> Output<W> {
    fn new(writer: W, side: Side, metrics: &Traffic) -> Self {
        Self {
            stream: FrameWriter::new(writer),
            backend_until: (side == Side::Backend).then(Instant::now),
            bytes: metrics.outbound.clone(),
            frames: metrics.outbound_packets.clone(),
        }
    }

    async fn write(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        self.write_batch(std::iter::once(packet.into())).await
    }

    async fn write_batch(
        &mut self,
        mut packets: impl ExactSizeIterator<Item = RelayFrame>,
    ) -> Result<(), ProxyError> {
        let mut remaining = packets.len();
        while remaining > 0 {
            let mut count = remaining;
            if let Some(end) = self.backend_until {
                let credit = BURST.saturating_sub(end.saturating_duration_since(Instant::now()));
                if credit < PACKET_TIME {
                    sleep_until(end + PACKET_TIME - BURST).await;
                    continue;
                }
                count = count.min((credit.as_micros() / PACKET_TIME.as_micros()) as usize);
            }
            // Write the whole available prefix together. A stalled write
            // can restore credit, so charge it when the write completes.
            timeout(
                WRITE_TIMEOUT,
                self.stream.write_batch(packets.by_ref().take(count)),
            )
            .await
            .map_err(|_| ProxyError::Timeout)??;
            if let Some(end) = &mut self.backend_until {
                *end = (*end).max(Instant::now()) + PACKET_TIME * count as u32;
            }
            self.bytes.increment(self.stream.last_size() as u64);
            self.frames.increment(count as u64);
            remaining -= count;
        }
        Ok(())
    }
}

/// A socket owns both cipher directions and its own negotiated threshold.
/// Neither side borrows protocol state from its peer.
pub(crate) struct Link {
    input: Input,
    output: Output,
    phase: Phase,
}

impl Link {
    pub(crate) fn new(
        socket: TcpStream,
        side: Side,
        metrics: &Traffic,
    ) -> Result<Self, ProxyError> {
        socket.set_nodelay(true)?;
        let (reader, writer) = socket.into_split();
        Ok(Self {
            input: Input {
                stream: FrameReader::new(BufReader::new(reader)),
                side,
                bytes: metrics.inbound.clone(),
                frames: metrics.inbound_packets.clone(),
                interval: Instant::now(),
                packets: 0,
                decoded: 0,
            },
            output: Output::new(writer, side, metrics),
            phase: Phase::Handshake,
        })
    }

    pub(crate) fn transition(&mut self, next: Phase) -> Result<(), ProxyError> {
        match (self.phase, next) {
            (Phase::Handshake, Phase::Status | Phase::Login)
            | (Phase::Login, Phase::Configuration)
            | (Phase::Configuration, Phase::Play) => {
                self.phase = next;
                Ok(())
            }
            _ => Err(WireError::Invalid("out-of-order state transition").into()),
        }
    }

    pub(crate) async fn receive(&mut self) -> Result<Vec<u8>, ProxyError> {
        Ok(self.input.read(self.phase, None).await?.into_packet())
    }

    pub(crate) async fn send(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        self.output.write(packet).await
    }

    pub(crate) fn encrypt(&mut self, keys: &SessionKeys) -> Result<(), ProxyError> {
        self.input
            .stream
            .set_encryption(&keys.inbound_key, &keys.inbound_iv)?;
        self.output
            .stream
            .set_encryption(&keys.outbound_key, &keys.outbound_iv)?;
        Ok(())
    }

    pub(crate) async fn acknowledge(
        mut self,
        threshold: Option<usize>,
        cache: Option<ChunkCache>,
    ) -> Result<Peer, ProxyError> {
        let ack = serverbound::login_acknowledged()?;
        match self.input.side {
            Side::Client => {
                if self.receive().await? != ack {
                    return Err(WireError::Invalid("expected login acknowledgement").into());
                }
            }
            Side::Backend => self.send(ack).await?,
        }
        if let Some(size) = threshold {
            self.input.stream.set_compression(size);
            self.output.stream.set_compression(size);
        }
        self.transition(Phase::Configuration)?;
        Ok(Peer::start(self, cache))
    }
}

/// After login the framing options are fixed. Keep the one in-progress read
/// alive across select branches, including a cutover in the middle of a
/// length prefix. Reserve before reading so a stalled consumer applies
/// backpressure as soon as its single bounded batch is full.
pub(crate) struct JavaPeer {
    // A terminal live denial may cancel a pending write. In that case the
    // only safe action is to close, never append to a partial frame.
    interrupted: bool,
    dismissed: bool,
    frames: tokio::sync::mpsc::Receiver<Batch>,
    pending: Batch,
    reader: tokio::task::JoinHandle<()>,
    output: Output,
    phase: Phase,
}

pub(crate) type Batch = VecDeque<Result<RelayFrame, ProxyError>>;
const MAX_BATCH_FRAMES: usize = 64;
const MAX_BATCH_BYTES: usize = 64 * 1024;

/// Poll the next frame once. When the stream stalls, send what is ready
/// immediately, then finish the same read without losing a partial prefix.
/// One last legal frame can cross the byte watermark.
async fn read_batches(
    mut input: Input,
    phase: Phase,
    cache: Option<ChunkCache>,
    sender: tokio::sync::mpsc::Sender<Batch>,
) {
    let Ok(mut permit) = sender.reserve().await else {
        return;
    };
    let mut batch = Batch::new();
    let mut bytes = 0;
    loop {
        let read = input.read(phase, cache.as_ref());
        tokio::pin!(read);
        let result = if batch.is_empty() {
            read.await
        } else {
            tokio::select! {
                biased;
                ready = &mut read => ready,
                () = std::future::ready(()) => {
                    permit.send(std::mem::take(&mut batch));
                    let Ok(next) = sender.reserve().await else { return };
                    permit = next;
                    bytes = 0;
                    read.await
                }
            }
        };
        let failed = result.is_err();
        if let Ok(frame) = &result {
            bytes += frame.retained_bytes();
        }
        batch.push_back(result);
        if failed || batch.len() >= MAX_BATCH_FRAMES || bytes >= MAX_BATCH_BYTES {
            permit.send(std::mem::take(&mut batch));
            if failed {
                return;
            }
            let Ok(next) = sender.reserve().await else {
                return;
            };
            permit = next;
            bytes = 0;
        }
    }
}

impl JavaPeer {
    fn start(link: Link, cache: Option<ChunkCache>) -> Self {
        let Link {
            input,
            output,
            phase,
        } = link;
        let (sender, frames) = tokio::sync::mpsc::channel(1);
        let reader = tokio::spawn(read_batches(input, phase, cache, sender));
        Self {
            interrupted: false,
            dismissed: false,
            pending: Batch::new(),
            frames,
            reader,
            output,
            phase,
        }
    }

    pub(crate) fn playing(&self) -> bool {
        self.phase == Phase::Play
    }

    pub(crate) fn transition(&mut self, next: Phase) -> Result<(), ProxyError> {
        match (self.phase, next) {
            (Phase::Configuration, Phase::Play) | (Phase::Play, Phase::Configuration) => {
                self.phase = next;
                Ok(())
            }
            _ => Err(WireError::Invalid("out-of-order state transition").into()),
        }
    }

    /// Wait for a batch without consuming its first packet.
    pub(crate) async fn fill_pending(&mut self) -> Result<(), ProxyError> {
        if self.pending.is_empty() {
            self.pending = self.receive_batch().await?;
        }
        Ok(())
    }

    pub(crate) async fn receive(&mut self) -> Result<Vec<u8>, ProxyError> {
        self.fill_pending().await?;
        Ok(self
            .pending
            .pop_front()
            .ok_or(WireError::Invalid("empty batch"))??
            .into_packet())
    }

    pub(crate) async fn receive_batch(&mut self) -> Result<Batch, ProxyError> {
        if !self.pending.is_empty() {
            return Ok(std::mem::take(&mut self.pending));
        }
        self.frames
            .recv()
            .await
            .ok_or_else(|| WireError::Invalid("reader stopped").into())
    }

    pub(crate) async fn send_batch(&mut self, packets: Vec<RelayFrame>) -> Result<(), ProxyError> {
        if self.interrupted {
            return Err(ProxyError::Denied);
        }
        self.interrupted = true;
        self.output.write_batch(packets.into_iter()).await?;
        self.interrupted = false;
        Ok(())
    }

    pub(crate) async fn send(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        if self.interrupted {
            return Err(ProxyError::Denied);
        }
        self.interrupted = true;
        self.output.write(packet).await?;
        self.interrupted = false;
        Ok(())
    }

    /// Send the packet that ends this connection with a reason.
    pub(crate) async fn dismiss(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        self.send(packet).await?;
        self.dismissed = true;
        Ok(())
    }

    /// Whether the player was sent a reason for the end of this connection.
    pub(crate) fn dismissed(&self) -> bool {
        self.dismissed
    }

    /// Only a live disconnect may finish a cancelled frame. A lost
    /// cipher during encoding remains terminal with no appended traffic.
    pub(crate) async fn before_disconnect(&mut self) -> Result<(), ProxyError> {
        if self.interrupted {
            let count = self
                .output
                .stream
                .finish_pending()
                .await?
                .ok_or(ProxyError::Denied)?;
            self.output
                .bytes
                .increment(self.output.stream.last_size() as u64);
            self.output.frames.increment(count as u64);
            self.interrupted = false;
        }
        Ok(())
    }

    pub(crate) fn idle(&mut self) {
        self.output.stream.release_buffers();
    }
}

impl Drop for JavaPeer {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// Both editions use one session driver. Only the Java transport has
/// configuration phases, cached frames and stream ciphers.
#[allow(
    clippy::large_enum_variant,
    reason = "keep the common Java path allocation-free"
)]
pub(crate) enum Peer {
    Java(JavaPeer),
    Bedrock(Box<crate::bedrock::Client>),
    Managed(Box<crate::bedrock::Game>),
}

impl Peer {
    fn start(link: Link, cache: Option<ChunkCache>) -> Self {
        Self::Java(JavaPeer::start(link, cache))
    }

    pub(crate) fn playing(&self) -> bool {
        match self {
            Self::Java(peer) => peer.playing(),
            Self::Bedrock(client) => client.playing(),
            Self::Managed(_) => true,
        }
    }

    pub(crate) fn locale<'a>(&'a self, java: &'a str) -> &'a str {
        match self {
            Self::Bedrock(client) => client.locale(),
            _ => java,
        }
    }

    pub(crate) fn transition(&mut self, phase: Phase) -> Result<(), ProxyError> {
        match self {
            Self::Java(peer) => peer.transition(phase),
            _ => Err(ProxyError::Backend),
        }
    }

    #[cfg(test)]
    pub(crate) async fn fill_pending(&mut self) -> Result<(), ProxyError> {
        match self {
            Self::Java(peer) => peer.fill_pending().await,
            _ => Err(ProxyError::Backend),
        }
    }

    pub(crate) async fn receive(&mut self) -> Result<Vec<u8>, ProxyError> {
        match self {
            Self::Java(peer) => peer.receive().await,
            Self::Bedrock(client) => client.receive().await,
            Self::Managed(game) => game.receive().await,
        }
    }

    pub(crate) async fn receive_batch(&mut self) -> Result<Batch, ProxyError> {
        match self {
            Self::Java(peer) => peer.receive_batch().await,
            _ => Ok(VecDeque::from([Ok(self.receive().await?.into())])),
        }
    }

    pub(crate) async fn send_batch(&mut self, packets: Vec<RelayFrame>) -> Result<(), ProxyError> {
        match self {
            Self::Java(peer) => peer.send_batch(packets).await,
            _ => Err(ProxyError::Backend),
        }
    }

    pub(crate) async fn send(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        match self {
            Self::Java(peer) => peer.send(packet).await,
            Self::Managed(game) => game.send(&packet).await,
            // A Java-only producer must never put bytes on the Bedrock connection.
            Self::Bedrock(_) => Err(ProxyError::Backend),
        }
    }

    pub(crate) async fn status(&mut self, text: &str) -> Result<(), ProxyError> {
        match self {
            Self::Bedrock(client) => {
                client
                    .send(&atoll_wire::bedrock::world::message(text)?)
                    .await
            }
            _ => self.send(atoll_wire::limbo::status(text)?).await,
        }
    }

    pub(crate) async fn line(
        &mut self,
        pieces: &[atoll_wire::limbo::Piece],
    ) -> Result<(), ProxyError> {
        use atoll_wire::limbo::Piece;
        if matches!(self, Self::Bedrock(_)) {
            let mut text = String::new();
            for piece in pieces {
                match piece {
                    Piece::Text(part) => text.push_str(part),
                    Piece::Run { label, command } => {
                        text.push_str(label);
                        text.push_str(" (");
                        text.push_str(command);
                        text.push(')');
                    }
                }
            }
            self.status(&text).await
        } else {
            self.send(atoll_wire::limbo::line(pieces)?).await
        }
    }

    pub(crate) async fn dismiss(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        match self {
            Self::Java(peer) => peer.dismiss(packet).await,
            _ => Err(ProxyError::Backend),
        }
    }

    pub(crate) fn dismissed(&self) -> bool {
        match self {
            Self::Java(peer) => peer.dismissed(),
            Self::Bedrock(client) => client.dismissed,
            Self::Managed(_) => false,
        }
    }

    pub(crate) async fn before_disconnect(&mut self) -> Result<(), ProxyError> {
        if let Self::Java(peer) = self {
            peer.before_disconnect().await?;
        }
        Ok(())
    }

    pub(crate) fn idle(&mut self) {
        if let Self::Java(peer) = self {
            peer.idle();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{held::Held, metrics::Metrics};
    use std::{
        error::Error,
        io,
        net::Ipv4Addr,
        pin::Pin,
        task::{Context, Poll},
    };
    use tokio::{io::AsyncWriteExt, net::TcpListener};

    // Count writes below the real frame encoder. TCP reads can combine
    // separate writes and the process-wide wire counters include other tests.
    #[derive(Default)]
    struct Writes(Vec<(Instant, Vec<u8>)>);

    impl AsyncWrite for Writes {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.0.push((Instant::now(), bytes.to_vec()));
            Poll::Ready(Ok(bytes.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn backend_batches_write_the_available_prefix_together() -> Result<(), Box<dyn Error>> {
        for count in [10_u8, 200] {
            let metrics = Metrics::new()?;
            let mut writes = Writes::default();
            let mut output = Output::new(&mut writes, Side::Backend, &metrics.backend);
            let packets = (0..count).map(|id| RelayFrame::from(vec![1, id]));
            timeout(Duration::from_secs(10), output.write_batch(packets)).await??;
            let refilled = output.backend_until;
            drop(output);

            let first = &writes.0[0];
            assert_eq!(first.1.len(), 3 * usize::from(count.min(64)));
            if count == 10 {
                assert_eq!(writes.0.len(), 1);
                assert!(refilled.is_some_and(|end| end >= first.0 + Duration::from_millis(25)));
            }
            let mut wire = Vec::new();
            for (at, bytes) in &writes.0 {
                wire.extend_from_slice(bytes);
                // Every frame is three bytes including its length. The 136
                // frames beyond the initial 64 need at least 340 ms in all.
                let paced = (wire.len() / 3).saturating_sub(64);
                assert!(at.duration_since(first.0) >= Duration::from_micros(2500 * paced as u64));
            }
            let expected: Vec<_> = (0..count).flat_map(|id| [2, 1, id]).collect();
            assert_eq!(wire, expected);
            let stats = metrics.registry.render_prometheus();
            assert!(stats.contains(&format!("atoll_proxy_backend_packets_out_total {count}\n")));
            assert!(stats.contains(&format!(
                "atoll_proxy_backend_bytes_out_total {}\n",
                wire.len()
            )));
        }
        Ok(())
    }

    #[tokio::test]
    async fn replay_paces_the_packets_that_waited_in_the_socket_too() -> Result<(), Box<dyn Error>>
    {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let metrics = Metrics::new()?;
        let mut writer = FrameWriter::new(TcpStream::connect(listener.local_addr()?).await?);
        let (socket, _) = listener.accept().await?;
        let mut link = Link::new(socket, Side::Client, &metrics.client)?;
        link.phase = Phase::Play;
        let mut client = Peer::start(link, None);
        let sink = TcpStream::connect(listener.local_addr()?).await?;
        let mut reader = FrameReader::new(BufReader::new(sink));
        let (socket, _) = listener.accept().await?;
        let mut link = Link::new(socket, Side::Backend, &metrics.backend)?;
        link.phase = Phase::Play;
        let mut backend = Peer::start(link, None);

        timeout(Duration::from_secs(15), async {
            let mut held = Held::default();
            for id in 0..400 {
                held.hold(serverbound::attack(id)?);
            }
            while let Some(packet) = held.next() {
                backend.send(packet).await?;
            }

            // Stall the writer long enough to restore all 64 credits. The
            // client keeps sending while the reader's batch channel fills.
            for id in 400..656 {
                writer.write(serverbound::attack(id)?).await?;
            }
            tokio::time::sleep(BURST).await;
            let tail = Instant::now();
            let mut sent = 0;
            let mut batches = 0;
            while sent < 256 {
                let batch = client.receive_batch().await?;
                sent += batch.len();
                batches += 1;
                backend
                    .send_batch(batch.into_iter().collect::<Result<_, _>>()?)
                    .await?;
                tokio::task::yield_now().await;
            }
            // Only 64 of the 256 can go immediately. Neither the initial
            // replay nor the stall counts towards the remaining 192 / 400 s.
            assert!(tail.elapsed() >= Duration::from_millis(470));
            assert!(batches >= 4);
            for id in 0..656 {
                assert_eq!(reader.read().await?, serverbound::attack(id)?);
            }
            Ok::<_, ProxyError>(())
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn relay_drains_ready_frames_and_preserves_a_partial_next_prefix()
    -> Result<(), Box<dyn Error>> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let mut writer = TcpStream::connect(listener.local_addr()?).await?;
        let (socket, _) = listener.accept().await?;
        let metrics = Metrics::new()?;
        let mut link = Link::new(socket, Side::Backend, &metrics.backend)?;
        link.phase = Phase::Play;
        let mut input = Vec::new();
        for n in 0..80_u8 {
            input.extend_from_slice(&[2, 1, n]);
        }
        input.push(0x80);
        writer.write_all(&input).await?;
        let mut peer = Peer::start(link, Some(ChunkCache::default()));
        timeout(Duration::from_secs(3), async {
            let mut index = 0;
            while index < 80 {
                let packets = peer.receive_batch().await?;
                assert!(!packets.is_empty() && packets.len() <= MAX_BATCH_FRAMES);
                for frame in packets {
                    assert_eq!(frame?.packet(), [1, index]);
                    index += 1;
                }
            }
            writer.write_all(&[1]).await?;
            writer.write_all(&[7; 128]).await?;
            assert_eq!(peer.receive().await?, [7; 128]);
            Ok::<_, ProxyError>(())
        })
        .await??;
        Ok(())
    }
}
