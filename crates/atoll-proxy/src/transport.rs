use std::time::Duration;

use atoll_observe::Counter;
use atoll_wire::{FrameReader, FrameWriter, WireError, exchange::SessionKeys, serverbound};
use tokio::{
    io::BufReader,
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    time::{Instant, timeout},
};

use crate::{ProxyError, metrics::Traffic};

const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const CLIENT_LOGIN_BYTES: usize = 4096;
const BACKEND_LOGIN_BYTES: usize = 128 * 1024;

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
    async fn read(&mut self, phase: Phase) -> Result<Vec<u8>, ProxyError> {
        let packet = match phase {
            Phase::Handshake | Phase::Status | Phase::Login => {
                let cap = match self.side {
                    Side::Client => CLIENT_LOGIN_BYTES,
                    Side::Backend => BACKEND_LOGIN_BYTES,
                };
                self.stream.read_bounded(cap).await?
            }
            Phase::Configuration | Phase::Play => self.stream.read().await?,
        };
        self.bytes.increment(self.stream.last_size() as u64);
        self.frames.increment(1);
        if self.interval.elapsed() >= Duration::from_secs(1) {
            self.interval = Instant::now();
            self.packets = 0;
            self.decoded = 0;
        }
        self.packets += 1;
        self.decoded += packet.len();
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

struct Output {
    stream: FrameWriter<OwnedWriteHalf>,
    bytes: Counter,
    frames: Counter,
}

impl Output {
    async fn write(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        timeout(WRITE_TIMEOUT, self.stream.write(packet))
            .await
            .map_err(|_| ProxyError::Timeout)??;
        self.bytes.increment(self.stream.last_size() as u64);
        self.frames.increment(1);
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
            output: Output {
                stream: FrameWriter::new(writer),
                bytes: metrics.outbound.clone(),
                frames: metrics.outbound_packets.clone(),
            },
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
        self.input.read(self.phase).await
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
        Ok(Peer::start(self))
    }
}

/// After login the framing options are fixed. Keep the one in-progress read
/// alive across select branches, including a cutover in the middle of a
/// length prefix. Reserve before reading so even a stalled client can have
/// at most one extra decoded frame waiting on each socket.
pub(crate) struct Peer {
    // A terminal live denial may cancel a pending write. In that case the
    // only safe action is to close, never append to a partial frame.
    interrupted: bool,
    frames: tokio::sync::mpsc::Receiver<Result<Vec<u8>, ProxyError>>,
    reader: tokio::task::JoinHandle<()>,
    output: Output,
    phase: Phase,
}

impl Peer {
    fn start(link: Link) -> Self {
        let Link {
            mut input,
            output,
            phase,
        } = link;
        let (sender, frames) = tokio::sync::mpsc::channel(1);
        let reader = tokio::spawn(async move {
            while let Ok(permit) = sender.reserve().await {
                // Both post-login tables have the same frame limits. Only
                // the session owner interprets packet IDs or changes tables.
                let result = input.read(phase).await;
                let failed = result.is_err();
                permit.send(result);
                if failed {
                    break;
                }
            }
        });
        Self {
            interrupted: false,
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

    pub(crate) async fn receive(&mut self) -> Result<Vec<u8>, ProxyError> {
        self.frames
            .recv()
            .await
            .ok_or(WireError::Invalid("reader stopped"))?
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

    pub(crate) fn idle(&mut self) {
        self.output.stream.release_buffers();
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.reader.abort();
    }
}
