use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use atoll_observe::Counter;
use atoll_wire::{FrameReader, FrameWriter, WireError, edge, exchange::SessionKeys, serverbound};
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

struct Input<'a> {
    stream: FrameReader<BufReader<OwnedReadHalf>>,
    bytes: &'a Counter,
    side: Side,
    interval: Instant,
    packets: usize,
    decoded: usize,
}

impl Input<'_> {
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

struct Output<'a> {
    stream: FrameWriter<OwnedWriteHalf>,
    bytes: &'a Counter,
}

impl Output<'_> {
    async fn write(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        timeout(WRITE_TIMEOUT, self.stream.write(packet))
            .await
            .map_err(|_| ProxyError::Timeout)??;
        self.bytes.increment(self.stream.last_size() as u64);
        Ok(())
    }
}

/// A socket owns both cipher directions and its own negotiated threshold.
/// Neither side borrows protocol state from its peer.
pub(crate) struct Link<'a> {
    input: Input<'a>,
    output: Output<'a>,
    phase: Phase,
}

impl<'a> Link<'a> {
    pub(crate) fn new(
        socket: TcpStream,
        side: Side,
        metrics: &'a Traffic,
    ) -> Result<Self, ProxyError> {
        socket.set_nodelay(true)?;
        let (reader, writer) = socket.into_split();
        Ok(Self {
            input: Input {
                stream: FrameReader::new(BufReader::new(reader)),
                side,
                bytes: &metrics.inbound,
                interval: Instant::now(),
                packets: 0,
                decoded: 0,
            },
            output: Output {
                stream: FrameWriter::new(writer),
                bytes: &metrics.outbound,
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

    pub(crate) async fn acknowledge(&mut self, threshold: Option<usize>) -> Result<(), ProxyError> {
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
        self.transition(Phase::Configuration)
    }
}

// Both directions progress independently. Each owns at most one in-flight
// packet and stops reading until its write completes. Neither a partial frame
// nor an early configuration reply is discarded when the other side wakes.
async fn relay_config(
    input: &mut Input<'_>,
    output: &mut Output<'_>,
    finish_sent: &AtomicBool,
    current: &(impl Fn() -> bool + Sync),
) -> Result<(), ProxyError> {
    let from_client = input.side == Side::Client;
    loop {
        let packet = input.read(Phase::Configuration).await?;
        if edge::config_finished(&packet, from_client)? {
            if from_client && !finish_sent.load(Ordering::Acquire) {
                return Err(WireError::Invalid("early configuration acknowledgement").into());
            }
            if !current() {
                return Err(ProxyError::Backend);
            }
            output.write(packet).await?;
            if !from_client {
                finish_sent.store(true, Ordering::Release);
            }
            return Ok(());
        }
        output.write(packet).await?;
    }
}

pub(crate) async fn configure(
    client: &mut Link<'_>,
    backend: &mut Link<'_>,
    current: impl Fn() -> bool + Sync,
) -> Result<(), ProxyError> {
    let finish_sent = AtomicBool::new(false);
    tokio::try_join!(
        relay_config(
            &mut client.input,
            &mut backend.output,
            &finish_sent,
            &current
        ),
        relay_config(
            &mut backend.input,
            &mut client.output,
            &finish_sent,
            &current
        )
    )?;
    client.transition(Phase::Play)?;
    backend.transition(Phase::Play)
}

async fn relay_play(input: &mut Input<'_>, output: &mut Output<'_>) -> Result<(), ProxyError> {
    loop {
        let packet = input.read(Phase::Play).await?;
        edge::check_play(&packet, input.side == Side::Client)?;
        output.write(packet).await?;
    }
}

pub(crate) async fn play(client: &mut Link<'_>, backend: &mut Link<'_>) -> Result<(), ProxyError> {
    tokio::select! {
        result = relay_play(&mut client.input, &mut backend.output) => result,
        result = relay_play(&mut backend.input, &mut client.output) => result,
    }
}
