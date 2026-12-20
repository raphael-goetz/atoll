//! One local stream per generation. Only the monitor and its direct child
//! receive the bootstrap. Never serialize it into an ownership or log file.

use std::{
    env,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    time::{Duration, Instant},
};

use atoll_control::{RuntimePhase, RuntimeReport, RuntimeRequirements};
use atoll_types::InstanceId;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

use crate::monitor::Launch;

const VERSION: u8 = 1;
const MAX_FRAME: usize = 8192;
const RUN: u8 = 1;
const DRAIN: u8 = 2;
const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bootstrap {
    endpoint: u16,
    key: [u8; 32],
    requirements: RuntimeRequirements,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    version: u8,
    instance: InstanceId,
    generation: u64,
    port: u16,
    key: [u8; 32],
}

fn refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "runtime registration refused",
    )
}

/// Process-local channel to the owning node monitor. A registration is consumed
/// once, before world loading. Subsequent reports use the same ordered stream.
pub struct RuntimeLink {
    stream: Option<tokio::net::TcpStream>,
    assignment: (InstanceId, u64),
    requirements: RuntimeRequirements,
    draining: bool,
}

impl RuntimeLink {
    /// Authenticate a managed launch using its inherited input pipe and the
    /// actual Java port. Standalone launches never read standard input.
    pub async fn register(port: u16) -> io::Result<Option<Self>> {
        if env::var_os("ATOLL_RUNTIME_LINK").is_none() {
            return Ok(None);
        }
        let bootstrap: Bootstrap =
            serde_json::from_reader(io::stdin().lock().take(MAX_FRAME as u64))
                .map_err(|_| refused())?;
        let identity = |name| env::var(name).map_err(|_| refused());
        let registration = Register {
            version: VERSION,
            instance: identity("ATOLL_INSTANCE_ID")?
                .parse()
                .map_err(|_| refused())?,
            generation: identity("ATOLL_GENERATION")?
                .parse()
                .map_err(|_| refused())?,
            port,
            key: bootstrap.key,
        };
        let stream = timeout(
            TIMEOUT,
            tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, bootstrap.endpoint)),
        )
        .await??;
        let mut link = Self {
            stream: Some(stream),
            assignment: (registration.instance, registration.generation),
            requirements: bootstrap.requirements,
            draining: false,
        };
        link.exchange(&registration).await?;
        Ok(Some(link))
    }

    /// Validated replica identity and generation for matching arrival grants.
    pub fn assignment(&self) -> (InstanceId, u64) {
        self.assignment
    }

    /// The immutable requirements of this exact generation.
    pub fn requirements(&self) -> &RuntimeRequirements {
        &self.requirements
    }

    /// A shutdown request is sticky for the remainder of this process.
    pub fn draining(&self) -> bool {
        self.draining
    }

    /// Send one sample and receive the current instruction. A timeout or any
    /// transport error invalidates this stream. Do not retry on a new socket.
    pub async fn report(&mut self, report: &RuntimeReport) -> io::Result<()> {
        self.exchange(report).await
    }

    async fn exchange(&mut self, value: &impl Serialize) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(value).map_err(|_| refused())?;
        if bytes.len() >= MAX_FRAME {
            return Err(refused());
        }
        bytes.push(b'\n');
        // A timeout or cancellation can leave a late reply in flight. Never
        // interpret it as the acknowledgement of a subsequent report.
        let mut stream = self.stream.take().ok_or_else(refused)?;
        let command = timeout(TIMEOUT, async {
            stream.write_all(&bytes).await?;
            stream.read_u8().await
        })
        .await??;
        self.draining = match command {
            RUN if !self.draining => false,
            DRAIN => true,
            _ => return Err(refused()),
        };
        self.stream = Some(stream);
        Ok(())
    }
}

struct Pending {
    listener: TcpListener,
    key: [u8; 32],
    expires: Instant,
}

impl Pending {
    fn accepts(&self, registration: &Register, launch: &Launch, now: Instant) -> bool {
        now < self.expires
            && registration.version == VERSION
            && registration.instance == launch.instance
            && registration.generation == launch.generation
            && registration.port == launch.port
            && bool::from(self.key.ct_eq(&registration.key))
    }
}

/// Bounded, nonblocking polling keeps both the exit check and the independent
/// kill deadline live even if a peer never sends the rest of a frame.
pub(crate) struct MonitorLink {
    pending: Option<Pending>,
    peer: Option<TcpStream>,
    buffer: [u8; MAX_FRAME],
    used: usize,
    connected: Instant,
    last_tick: Option<Instant>,
}

impl MonitorLink {
    pub(crate) fn bind(launch: &Launch) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let mut key = [0; 32];
        getrandom::fill(&mut key)
            .map_err(|_| io::Error::other("cannot issue runtime credential"))?;
        let now = Instant::now();
        Ok(Self {
            pending: Some(Pending {
                listener,
                key,
                expires: now + Duration::from_millis(launch.startup_ms.min(10_000)),
            }),
            peer: None,
            buffer: [0; MAX_FRAME],
            used: 0,
            connected: now,
            last_tick: None,
        })
    }

    pub(crate) fn bootstrap(&self, mut pipe: impl Write, launch: &Launch) -> io::Result<()> {
        let pending = self.pending.as_ref().ok_or_else(refused)?;
        let grant = Bootstrap {
            endpoint: pending.listener.local_addr()?.port(),
            key: pending.key,
            requirements: launch.requirements.clone().ok_or_else(refused)?,
        };
        let bytes = serde_json::to_vec(&grant).map_err(|_| refused())?;
        if bytes.len() >= MAX_FRAME {
            return Err(refused());
        }
        pipe.write_all(&bytes)
    }

    pub(crate) fn fresh(&self, now: Instant) -> bool {
        self.peer.is_some()
            && self
                .last_tick
                .is_some_and(|t| now.duration_since(t) < TIMEOUT)
    }

    pub(crate) fn poll(
        &mut self,
        launch: &Launch,
        previous: Option<&RuntimeReport>,
        draining: bool,
        now: Instant,
    ) -> io::Result<Option<RuntimeReport>> {
        if let Some(pending) = &self.pending {
            if now >= pending.expires {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if self.peer.is_none() {
                let (peer, _) = match pending.listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                    Err(e) => return Err(e),
                };
                peer.set_nonblocking(true)?;
                self.connected = now;
                self.peer = Some(peer);
                self.used = 0;
            }
            if now.duration_since(self.connected) >= Duration::from_millis(250) {
                self.peer = None;
                return Ok(None);
            }
        }
        let Some(peer) = &mut self.peer else {
            return Ok(None);
        };
        let count = match peer.read(&mut self.buffer[self.used..]) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(_) | Ok(0) => {
                self.peer = None;
                return Ok(None);
            }
            Ok(count) => count,
        };
        self.used += count;
        let frame = &self.buffer[..self.used];
        if !frame.ends_with(b"\n") {
            if self.used == MAX_FRAME {
                self.peer = None;
            }
            return Ok(None);
        }
        self.used = 0;
        let report = if let Some(pending) = &self.pending {
            if !serde_json::from_slice::<Register>(frame)
                .is_ok_and(|r| pending.accepts(&r, launch, now))
            {
                self.peer = None;
                return Ok(None);
            }
            // Drop both the listener and one-use credential before replying.
            self.pending = None;
            RuntimeReport::default()
        } else {
            let report: RuntimeReport = serde_json::from_slice(frame).map_err(|_| refused())?;
            let old = previous.ok_or_else(refused)?;
            if !can_follow(old.phase, report.phase)
                || report.metrics.tick_count < old.metrics.tick_count
                || report
                    .validate(launch.requirements.as_ref().ok_or_else(refused)?)
                    .is_err()
            {
                return Err(refused());
            }
            if report.metrics.tick_count > old.metrics.tick_count {
                self.last_tick = Some(now);
            }
            report
        };
        // A broken reply path invalidates the link, not a report we already
        // verified. Keep its receipt and let the normal health or stop deadline
        // bound the child's exit, including any final checkpoint in progress.
        if peer
            .write_all(&[if draining { DRAIN } else { RUN }])
            .is_err()
        {
            self.peer = None;
        }
        Ok(Some(report))
    }
}

fn can_follow(old: RuntimePhase, next: RuntimePhase) -> bool {
    use RuntimePhase::*;
    match old {
        Preparing => matches!(next, Preparing | Ready | Draining | Failed),
        Ready | Serving => matches!(next, Ready | Serving | Draining | Failed),
        Draining => matches!(next, Draining | Saving | Failed),
        Saving => matches!(next, Saving | Stopped | Failed),
        Stopped | Failed => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::tests::launch;

    fn register(launch: &Launch, link: &MonitorLink) -> io::Result<(u16, Register)> {
        let mut bytes = vec![];
        link.bootstrap(&mut bytes, launch)?;
        let grant: Bootstrap = serde_json::from_slice(&bytes)?;
        Ok((
            grant.endpoint,
            Register {
                version: VERSION,
                instance: launch.instance,
                generation: launch.generation,
                port: launch.port,
                key: grant.key,
            },
        ))
    }

    fn send(port: u16, hello: &Register) -> io::Result<TcpStream> {
        let mut peer = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        let mut frame = serde_json::to_vec(hello)?;
        frame.push(b'\n');
        peer.write_all(&frame)?;
        peer.set_read_timeout(Some(TIMEOUT))?;
        Ok(peer)
    }

    #[test]
    fn only_a_current_single_use_registration_can_publish_health() -> io::Result<()> {
        let mut launch = launch()?;
        launch.startup_ms = 10_000;
        let mut link = MonitorLink::bind(&launch)?;
        let (endpoint, hello) = register(&launch, &link)?;
        let mut wrong = hello.key;
        wrong[0] ^= 1;
        for invalid in [
            Register {
                key: wrong,
                ..hello
            },
            Register {
                generation: hello.generation + 1,
                ..hello
            },
            Register {
                instance: InstanceId::generate(),
                ..hello
            },
            Register {
                version: VERSION + 1,
                ..hello
            },
            Register {
                port: hello.port + 1,
                ..hello
            },
        ] {
            let mut peer = send(endpoint, &invalid)?;
            for _ in 0..100 {
                assert!(link.poll(&launch, None, false, Instant::now())?.is_none());
                if link.peer.is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(link.pending.is_some() && link.peer.is_none());
            assert_eq!(peer.read(&mut [0])?, 0);
        }
        let mut peer = send(endpoint, &hello)?;
        let preparing = loop {
            if let Some(report) = link.poll(&launch, None, false, Instant::now())? {
                break report;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let mut ack = [0];
        peer.read_exact(&mut ack)?;
        assert_eq!(ack, [RUN]);
        assert_eq!(preparing.phase, RuntimePhase::Preparing);
        assert!(link.pending.is_none());
        assert!(!link.fresh(Instant::now()));

        let mut ready = RuntimeReport {
            phase: RuntimePhase::Ready,
            ..Default::default()
        };
        ready.metrics.tick_count = 2;
        let mut bytes = serde_json::to_vec(&ready)?;
        peer.write_all(&bytes[..1])?;
        assert!(
            link.poll(&launch, Some(&preparing), false, Instant::now())?
                .is_none()
        );
        bytes.push(b'\n');
        peer.write_all(&bytes[1..])?;
        let start = Instant::now();
        loop {
            if let Some(report) = link.poll(&launch, Some(&preparing), true, Instant::now())? {
                assert_eq!(report, ready);
                break;
            }
            assert!(start.elapsed() < TIMEOUT);
            std::thread::sleep(Duration::from_millis(1));
        }
        peer.read_exact(&mut ack)?;
        assert_eq!(ack, [DRAIN]);
        assert!(link.fresh(Instant::now()));
        assert!(!link.fresh(Instant::now() + TIMEOUT));
        link.peer
            .as_ref()
            .ok_or_else(refused)?
            .shutdown(std::net::Shutdown::Write)?;
        let failed = RuntimeReport {
            phase: RuntimePhase::Failed,
            outcome: Some(atoll_control::RuntimeOutcome::EngineFailed),
            ..ready.clone()
        };
        let mut bytes = serde_json::to_vec(&failed)?;
        bytes.push(b'\n');
        peer.write_all(&bytes)?;
        let start = Instant::now();
        loop {
            if let Some(report) = link.poll(&launch, Some(&ready), true, Instant::now())? {
                assert_eq!(report, failed);
                break;
            }
            assert!(start.elapsed() < TIMEOUT);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(link.peer.is_none());
        assert!(!link.fresh(Instant::now()));
        assert!(!can_follow(RuntimePhase::Draining, RuntimePhase::Ready));
        assert!(!can_follow(RuntimePhase::Stopped, RuntimePhase::Serving));
        Ok(())
    }

    #[test]
    fn correct_credential_at_expiry_is_refused() -> io::Result<()> {
        let launch = launch()?;
        let mut link = MonitorLink::bind(&launch)?;
        let (port, registration) = register(&launch, &link)?;
        let _peer = send(port, &registration)?;
        let deadline = link.pending.as_ref().unwrap().expires;
        assert_eq!(
            link.poll(&launch, None, false, deadline)
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert!(!link.fresh(deadline));
        Ok(())
    }
}
