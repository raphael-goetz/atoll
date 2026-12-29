//! One local stream per generation. Only the monitor and its direct child
//! receive the bootstrap. Never serialize it into an ownership or log file.
//!
//! The monitor answers each report with one instruction byte. A runtime that
//! announces [CONSOLE_CAPABILITY] in its reports may also receive operator
//! console lines, each as a `CONSOLE` byte, a big-endian `u16` length and the
//! UTF-8 line, before that instruction byte. Accepting arena runtimes may
//! receive one bounded ARENA frame containing a generation-fenced operation.
//! A monitor offering link 2 also accepts a CHECKPOINT byte before a normal
//! report frame. Registration and the report itself stay unchanged.
//! A live-capable generation can also receive one bounded RELOAD frame with
//! the expected and proposed release and their trusted staging parameters.
//! It carries no secrets: the process keeps the ones it started with.

use std::{
    collections::VecDeque,
    env,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    time::{Duration, Instant},
};

use atoll_control::{
    ARENA_CAPABILITY, ArenaCommand, DEV_CAPABILITY, DevCommand, MAX_SECRET_BYTES,
    MAX_SERVICE_SECRETS, RuntimePhase, RuntimeReport, RuntimeRequirements, ServiceSecrets,
};
use atoll_types::{
    InstanceId, TemplateId,
    instances::{MAX_COMMAND, console_command},
};
use atoll_world::MapId;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::watch,
    time::timeout,
};
use zeroize::Zeroizing;

use crate::{Reload, monitor::Launch, reload};

const VERSION: u8 = 1;
// Only an authenticated development launch opts into larger frames. Other
// runtimes may be running under a monitor from before development profiles.
const LEGACY_FRAME: usize = 8 * 1024;
const MAX_FRAME: usize = 12 * 1024;
// The two one-shot stdin messages may carry JSON-escaped values (up to
// six bytes per byte), names, and punctuation. Report frames stay small.
const MAX_BOOTSTRAP: usize = MAX_FRAME + MAX_SERVICE_SECRETS * (6 * MAX_SECRET_BYTES + 128);
const RUN: u8 = 1;
const DRAIN: u8 = 2;
const CONSOLE: u8 = 3;
const ARENA: u8 = 4;
// Prefix of a report, sent by the server. The others are monitor replies.
const CHECKPOINT: u8 = 5;
const DEV: u8 = 6;
const RELOAD: u8 = 7;
pub(crate) const CHECKPOINT_LINK: &str = "2";
pub(crate) const ARENA_FILE: &str = "arena.json";
pub(crate) const DEV_FILE: &str = "dev.json";
const MAX_INSTRUCTION: usize = 768;

pub(crate) fn arena_command(path: &std::path::Path) -> Option<ArenaCommand> {
    instruction(path)
}

pub(crate) fn dev_command(path: &std::path::Path) -> Option<DevCommand> {
    instruction(path)
}

/// The instruction files of one generation, as last read from its directory.
#[derive(Clone, Default)]
pub(crate) struct Instructions {
    arena: Option<ArenaCommand>,
    dev: Option<DevCommand>,
    reload: Option<reload::Instruction>,
}

impl Instructions {
    pub(crate) fn read(directory: &std::path::Path) -> Self {
        Self {
            arena: arena_command(&directory.join(ARENA_FILE)),
            dev: dev_command(&directory.join(DEV_FILE)),
            reload: reload::Instruction::read(&directory.join(reload::FILE)),
        }
    }
}

/// Remove an overlay instruction that this report acknowledges.
pub(crate) fn remove_acknowledged(
    directory: &std::path::Path,
    launch: &Launch,
    report: &RuntimeReport,
) {
    let path = directory.join(DEV_FILE);
    if launch.requirements.as_ref().is_some_and(|r| r.development)
        && report.capabilities.contains(DEV_CAPABILITY)
        && let Some(dev) = &report.dev
        && let Some(command) = dev_command(&path)
        && command.instance_id == launch.instance
        && command.generation == launch.generation
        && matches!(command.action, atoll_control::DevAction::Overlay { .. })
        && command.sequence <= dev.sequence
        && let Err(error) = std::fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(kind = ?error.kind(), "Could not remove acknowledged overlay instruction");
    }
}

fn instruction<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_INSTRUCTION as u64 {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    serde_json::from_reader(file.take(MAX_INSTRUCTION as u64)).ok()
}

async fn read_instruction<T: serde::de::DeserializeOwned>(
    stream: &mut tokio::net::TcpStream,
    limit: usize,
) -> io::Result<T> {
    let len = usize::from(stream.read_u16().await?);
    if len == 0 || len > limit {
        return Err(refused());
    }
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(|_| refused())
}

fn write_instruction(reply: &mut Vec<u8>, kind: u8, command: &impl Serialize) -> io::Result<()> {
    let bytes = encode(command)?;
    if bytes.len() > MAX_INSTRUCTION {
        return Err(refused());
    }
    reply.push(kind);
    reply.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    reply.extend(bytes);
    Ok(())
}

const TIMEOUT: Duration = Duration::from_secs(2);
/// How long a healthy server waits for a monitor that is alive but late, for
/// example on a host whose disk or processor is blocked. A monitor that has
/// died closes the link, which ends the wait at once.
pub(crate) const PATIENCE: Duration = Duration::from_secs(30);
// The engine can block a tick in a required flush. Reports announcing a
// periodic save can defer a restart, but only real ticks renew this budget.
const CHECKPOINT_TIMEOUT: Duration = Duration::from_secs(60);
/// Most console lines before one instruction byte.
pub(crate) const CONSOLE_BATCH: usize = 8;
/// Undrained console lines a runtime keeps. Older lines are dropped first.
const CONSOLE_BUFFER: usize = 64;

/// Runtime capability announcing that the process takes operator console
/// lines from this link and drains them with [RuntimeLink::take_commands].
pub const CONSOLE_CAPABILITY: &str = "console";

// A console line as the control plane accepted it: normalized and printable.
fn console_line(line: &str) -> bool {
    console_command(line).is_ok_and(|normalized| normalized == line)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bootstrap {
    endpoint: u16,
    key: [u8; 32],
    requirements: RuntimeRequirements,
    #[serde(default, skip_serializing_if = "ServiceSecrets::is_empty")]
    secrets: ServiceSecrets,
}

pub(crate) fn complete(names: &[String], values: &ServiceSecrets) -> bool {
    names.len() <= MAX_SERVICE_SECRETS
        && names.len() == values.len()
        && values.iter().all(|(name, value)| {
            names.contains(name) && (1..=MAX_SECRET_BYTES).contains(&value.expose().len())
        })
}

// Neither the agent's other assignments nor a monitor's startup deadline
// may block on a message larger than the OS pipe buffer. The receiving end
// requires a complete message and EOF before it can proceed.
pub(crate) fn start_pipe(value: &impl Serialize) -> io::Result<io::PipeReader> {
    let bytes = Zeroizing::new(encode(value)?);
    if bytes.len() > MAX_BOOTSTRAP {
        return Err(refused());
    }
    let (reader, mut writer) = io::pipe()?;
    std::thread::Builder::new().spawn(move || {
        if writer.write_all(&bytes).is_err() {
            tracing::warn!("process closed its startup pipe early");
        }
    })?;
    Ok(reader)
}

pub(crate) fn read_start<T: DeserializeOwned>(pipe: impl Read) -> io::Result<T> {
    let mut bytes = Zeroizing::new(Vec::new());
    pipe.take(MAX_BOOTSTRAP as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BOOTSTRAP {
        return Err(refused());
    }
    serde_json::from_slice(&bytes).map_err(|_| refused())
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

// A node from before a variable does not set it.
fn optional<T: std::str::FromStr>(name: &str) -> io::Result<Option<T>> {
    match env::var(name) {
        Ok(value) => value.parse().map(Some).map_err(|_| refused()),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(_) => Err(refused()),
    }
}

/// Process-local channel to the owning node monitor. A registration is consumed
/// once, before world loading. Subsequent reports use the same ordered stream.
pub struct RuntimeLink {
    stream: Option<tokio::net::TcpStream>,
    assignment: (InstanceId, u64),
    template: Option<TemplateId>,
    map: Option<MapId>,
    reviewed_map: Option<atoll_store::BlobId>,
    requirements: RuntimeRequirements,
    secrets: ServiceSecrets,
    draining: bool,
    checkpoint_frames: bool,
    checkpointing: bool,
    console: VecDeque<String>,
    arena: Option<ArenaCommand>,
    reload: Option<reload::Instruction>,
    dev: Option<DevCommand>,
    hurry: watch::Sender<bool>,
}

impl RuntimeLink {
    /// Authenticate a managed launch using its inherited input pipe and the
    /// actual Java port. Standalone launches never read standard input.
    pub async fn register(port: u16) -> io::Result<Option<Self>> {
        let Some(link_version) = env::var_os("ATOLL_RUNTIME_LINK") else {
            return Ok(None);
        };
        let bootstrap: Bootstrap = read_start(io::stdin().lock())?;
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
        let template = optional("ATOLL_TEMPLATE_ID")?;
        let map = optional("ATOLL_MAP_ID")?;
        let stream = timeout(
            TIMEOUT,
            tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, bootstrap.endpoint)),
        )
        .await??;
        let mut link = Self {
            stream: Some(stream),
            assignment: (registration.instance, registration.generation),
            template,
            map,
            reviewed_map: optional("ATOLL_REVIEWED_MAP")?,
            requirements: bootstrap.requirements,
            secrets: bootstrap.secrets,
            draining: false,
            checkpoint_frames: link_version == CHECKPOINT_LINK,
            checkpointing: false,
            console: VecDeque::new(),
            arena: None,
            reload: None,
            dev: None,
            hurry: watch::Sender::new(false),
        };
        link.exchange(encode(&registration)?, PATIENCE).await?;
        Ok(Some(link))
    }

    /// Validated replica identity and generation for matching arrival grants.
    pub fn assignment(&self) -> (InstanceId, u64) {
        self.assignment
    }

    /// Server template of this replica, unless the node is too old to name it.
    pub fn template(&self) -> Option<TemplateId> {
        self.template
    }

    /// Permanent identity of the assigned map. Absent without a published map
    /// and when the node is too old to name it.
    pub fn map(&self) -> Option<MapId> {
        self.map
    }

    /// Map identity for authored content. Readiness always uses the delivery
    /// digest in the launch requirements, including for relit worlds.
    pub fn reviewed_map(&self) -> Option<atoll_store::BlobId> {
        self.reviewed_map.or(self.requirements.map)
    }

    /// The immutable requirements of this exact generation.
    pub fn requirements(&self) -> &RuntimeRequirements {
        &self.requirements
    }

    /// Move this generation's credentials to the server once. They never
    /// enter the runtime requirements, reports, or reconnect records.
    pub fn take_secrets(&mut self) -> ServiceSecrets {
        std::mem::take(&mut self.secrets)
    }

    /// A shutdown request is sticky for the remainder of this process.
    pub fn draining(&self) -> bool {
        self.draining
    }

    /// Mark reports while a periodic world save can interrupt ticks. Announce
    /// it before starting the save, so even the first flush is covered.
    pub fn set_checkpointing(&mut self, running: bool) {
        self.checkpointing = running && self.checkpoint_frames && self.requirements.writable;
    }

    /// Send one sample and receive the current instruction. A timeout or any
    /// transport error invalidates this stream. Do not retry on a new socket.
    /// Leaves the mobs out when the sample would not fit into a frame with them.
    /// A server in play waits up to 30 seconds for a late monitor. A server
    /// that is ending waits 2 seconds, so that its final save is not held up.
    pub async fn report(&mut self, report: &RuntimeReport) -> io::Result<()> {
        let bytes = report_bytes(report, self.checkpointing && report.phase.accepting())?;
        let patience = if report.phase == RuntimePhase::Preparing || report.phase.accepting() {
            PATIENCE
        } else {
            TIMEOUT
        };
        self.exchange(bytes, patience).await
    }

    /// Call the result when this process was told to stop by its host. From
    /// then on, also in a report under way, a late monitor gets 2 seconds.
    pub fn hurry(&self) -> impl Fn() + use<> {
        let hurry = self.hurry.clone();
        move || {
            hurry.send_replace(true);
        }
    }

    /// Operator console lines received since the last call, oldest first.
    /// Only runtimes that report [CONSOLE_CAPABILITY] receive any. Run each
    /// as the server console. Lines are normalized and contain no slash prefix.
    pub fn take_commands(&mut self) -> Vec<String> {
        self.console.drain(..).collect()
    }

    /// Take one pending instruction from the last successful report exchange.
    pub fn take_arena_command(&mut self) -> Option<ArenaCommand> {
        self.arena.take()
    }

    /// The latest live update, withdrawn on cancellation, acknowledgement or drain.
    pub fn reload(&self) -> Option<&Reload> {
        match self.reload.as_ref()? {
            reload::Instruction::Offer(offer) => Some(offer),
            reload::Instruction::Withdraw { .. } => None,
        }
    }

    /// Return the withdrawal to acknowledge after discarding pending work.
    pub fn withdrawal(&self, release: Option<atoll_types::ReleaseId>) -> Option<u64> {
        match self.reload.as_ref()? {
            reload::Instruction::Withdraw {
                cursor, serving, ..
            } if Some(*serving) == release => Some(*cursor),
            _ => None,
        }
    }

    /// Take a generation-fenced operation from a development assignment.
    pub fn take_dev_command(&mut self) -> Option<DevCommand> {
        self.dev.take()
    }

    async fn exchange(&mut self, mut bytes: Vec<u8>, patience: Duration) -> io::Result<()> {
        if bytes.len() >= MAX_FRAME {
            return Err(refused());
        }
        bytes.push(b'\n');
        // A timeout or cancellation can leave a late reply in flight. Never
        // interpret it as the acknowledgement of a subsequent report.
        let mut stream = self.stream.take().ok_or_else(refused)?;
        let mut hurry = self.hurry.subscribe();
        let reply = async {
            stream.write_all(&bytes).await?;
            let mut lines = Vec::new();
            let mut arena = None;
            let mut dev = None;
            let mut reload = None;
            loop {
                match stream.read_u8().await? {
                    CONSOLE if lines.len() < CONSOLE_BATCH => {
                        let len = usize::from(stream.read_u16().await?);
                        if len == 0 || len > MAX_COMMAND {
                            return Err(refused());
                        }
                        let mut line = vec![0; len];
                        stream.read_exact(&mut line).await?;
                        let line = String::from_utf8(line).map_err(|_| refused())?;
                        if !console_line(&line) {
                            return Err(refused());
                        }
                        lines.push(line);
                    }
                    ARENA if arena.is_none() => {
                        let cmd: ArenaCommand =
                            read_instruction(&mut stream, MAX_INSTRUCTION).await?;
                        if (cmd.instance_id, cmd.generation) != self.assignment || cmd.sequence == 0
                        {
                            return Err(refused());
                        }
                        arena = Some(cmd);
                    }
                    DEV if dev.is_none() && self.requirements.development => {
                        let cmd: DevCommand =
                            read_instruction(&mut stream, MAX_INSTRUCTION).await?;
                        if (cmd.instance_id, cmd.generation) != self.assignment || cmd.sequence == 0
                        {
                            return Err(refused());
                        }
                        dev = Some(cmd);
                    }
                    RELOAD if reload.is_none() => {
                        let next: reload::Instruction =
                            read_instruction(&mut stream, reload::LIMIT).await?;
                        if !next.valid_for(self.assignment) {
                            return Err(refused());
                        }
                        reload = Some(next);
                    }
                    command => return Ok((command, lines, arena, dev, reload)),
                }
            }
        };
        let (command, lines, arena, dev, reload) = {
            tokio::pin!(reply);
            tokio::select! {
                // After a stall of this process the answer and the end of
                // the wait can both be due. The answer counts.
                biased;
                result = &mut reply => result?,
                _ = hurry.wait_for(|hurry| *hurry) => timeout(TIMEOUT, &mut reply).await??,
                () = tokio::time::sleep(patience) => return Err(io::ErrorKind::TimedOut.into()),
            }
        };
        self.draining = match command {
            RUN if !self.draining => false,
            DRAIN => true,
            _ => return Err(refused()),
        };
        for line in lines {
            if self.console.len() == CONSOLE_BUFFER {
                self.console.pop_front();
            }
            self.console.push_back(line);
        }
        self.arena = arena.filter(|_| !self.draining);
        self.dev = dev.filter(|_| !self.draining);
        self.reload = reload.filter(|_| !self.draining);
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
    /// The current instruction files. It must not wait for the disk.
    pub(crate) instructions: Box<dyn Fn() -> Instructions + Send>,
    /// Only a pin offered on this stream may replace the active launch pin.
    offered: Option<atoll_types::ReleaseId>,
    active: Option<atoll_types::ReleaseId>,
    peer: Option<TcpStream>,
    buffer: [u8; MAX_FRAME],
    used: usize,
    connected: Instant,
    last_tick: Option<Instant>,
    checkpoint_until: Option<Instant>,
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
            instructions: Box::new(Instructions::default),
            offered: None,
            active: launch.requirements.as_ref().and_then(|r| r.release),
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
            checkpoint_until: None,
        })
    }

    pub(crate) fn bootstrap(
        &self,
        launch: &Launch,
        secrets: ServiceSecrets,
    ) -> io::Result<io::PipeReader> {
        let pending = self.pending.as_ref().ok_or_else(refused)?;
        let grant = Bootstrap {
            endpoint: pending.listener.local_addr()?.port(),
            key: pending.key,
            requirements: launch.requirements.clone().ok_or_else(refused)?,
            secrets,
        };
        start_pipe(&grant)
    }

    pub(crate) fn fresh(&self, now: Instant) -> bool {
        self.peer.is_some()
            && self
                .last_tick
                .is_some_and(|t| now.duration_since(t) < TIMEOUT)
    }

    /// The process may still finish a checkpoint. Stalled ticks still close
    /// admission and a disconnected runtime gets no extra time.
    pub(crate) fn saving(&self, now: Instant) -> bool {
        self.peer.is_some() && self.checkpoint_until.is_some_and(|until| now < until)
    }

    /// Leave out a time in which this monitor did not run and read no report.
    pub(crate) fn excuse(&mut self, stall: Duration) {
        for at in [&mut self.last_tick, &mut self.checkpoint_until]
            .into_iter()
            .flatten()
        {
            *at += stall;
        }
    }

    fn observe_tick(&mut self, now: Instant, advanced: bool, checkpoint: bool) {
        if advanced {
            self.last_tick = Some(now);
            self.checkpoint_until = None;
        }
        if checkpoint {
            self.checkpoint_until = self.last_tick.map(|last| last + CHECKPOINT_TIMEOUT);
        } else if let Some(until) = &mut self.checkpoint_until {
            // The save may have finished just before its tick was sampled.
            *until = (*until).min(now + TIMEOUT);
        }
    }

    /// Read at most one frame and answer it. Console lines are offered only
    /// with an answer to a report that announces [CONSOLE_CAPABILITY] while
    /// not draining. Lines written to the peer are removed from `console`.
    pub(crate) fn poll(
        &mut self,
        launch: &Launch,
        previous: Option<&RuntimeReport>,
        draining: bool,
        now: Instant,
        console: &mut Vec<String>,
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
        let mut tick = None;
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
            let (checkpoint, frame) = match frame.strip_prefix(&[CHECKPOINT]) {
                Some(frame) => (true, frame),
                None => (false, frame),
            };
            let report: RuntimeReport = serde_json::from_slice(frame).map_err(|_| refused())?;
            let old = previous.ok_or_else(refused)?;
            let mut requirements = launch.requirements.clone().ok_or_else(refused)?;
            if report.phase.accepting() && self.offered.is_some() && self.offered == report.release
            {
                self.active = self.offered;
            }
            requirements.release = self.active;
            if (checkpoint && (!requirements.writable || !report.phase.accepting()))
                || !can_follow(old.phase, report.phase)
                || report.metrics.tick_count < old.metrics.tick_count
                || report.validate(&requirements).is_err()
            {
                return Err(refused());
            }
            tick = Some((
                report.metrics.tick_count > old.metrics.tick_count,
                checkpoint,
            ));
            report
        };
        let mut reply = Vec::new();
        self.offered = None;
        let instructions = (self.instructions)();
        if !draining
            && report.phase.accepting()
            && report
                .capabilities
                .contains(atoll_control::RELOAD_CAPABILITY)
            && let Some(request) = instructions.reload
            && request.valid_for((launch.instance, launch.generation))
            && Some(request.expected()) == self.active
        {
            let frame = encode(&request)?;
            if frame.len() <= reload::LIMIT {
                if let reload::Instruction::Offer(offer) = &request
                    && offer.source.is_ok()
                {
                    self.offered = Some(offer.release);
                }
                reply.push(RELOAD);
                reply.extend_from_slice(&(frame.len() as u16).to_be_bytes());
                reply.extend(frame);
            }
        }
        if !draining
            && report.phase.accepting()
            && report.capabilities.contains(ARENA_CAPABILITY)
            && let Some(arena) = &report.arena
            && let Some(command) = instructions.arena
            && command.instance_id == launch.instance
            && command.generation == launch.generation
            && arena
                .last_command
                .map_or(0, |ack| ack.sequence)
                .checked_add(1)
                == Some(command.sequence)
        {
            write_instruction(&mut reply, ARENA, &command)?;
        }
        if !draining
            && report.phase.accepting()
            && launch.requirements.as_ref().is_some_and(|r| r.development)
            && report.capabilities.contains(DEV_CAPABILITY)
            && let Some(dev) = &report.dev
            && let Some(command) = instructions.dev
            && command.instance_id == launch.instance
            && command.generation == launch.generation
            && dev.sequence.checked_add(1) == Some(command.sequence)
        {
            write_instruction(&mut reply, DEV, &command)?;
        }
        let mut offered = 0;
        if !draining && report.capabilities.contains(CONSOLE_CAPABILITY) {
            for line in console
                .iter()
                .take(CONSOLE_BATCH)
                .take_while(|line| console_line(line))
            {
                reply.push(CONSOLE);
                reply.extend_from_slice(&(line.len() as u16).to_be_bytes());
                reply.extend_from_slice(line.as_bytes());
                offered += 1;
            }
        }
        reply.push(if draining { DRAIN } else { RUN });
        // A broken reply path invalidates the link, not a report we already
        // verified. Keep its receipt and let the normal health or stop deadline
        // bound the child's exit, including any final checkpoint in progress.
        if peer.write_all(&reply).is_err() {
            self.peer = None;
        } else {
            console.drain(..offered);
        }
        if let Some((advanced, checkpoint)) = tick {
            self.observe_tick(now, advanced, checkpoint);
        }
        Ok(Some(report))
    }
}

fn encode(value: &impl Serialize) -> io::Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| refused())
}

// A failed report ends the server. The mobs are only a display, so a server
// with many kinds reports without them instead.
fn report_bytes(report: &RuntimeReport, checkpoint: bool) -> io::Result<Vec<u8>> {
    let limit = if report.dev.is_some() {
        MAX_FRAME
    } else {
        LEGACY_FRAME
    } - usize::from(checkpoint);
    let mut bytes = encode(report)?;
    if bytes.len() >= limit {
        let mut reduced = report.clone();
        reduced.mobs = None;
        bytes = encode(&reduced)?;
        if bytes.len() >= limit
            && let Some(dev) = &mut reduced.dev
        {
            // A missing guest observation postpones destructive review. It can
            // never authorize a restart based on an older sample.
            dev.rounds.clear();
            dev.viewers.clear();
            bytes = encode(&reduced)?;
        }
    }
    if checkpoint {
        bytes.insert(0, CHECKPOINT);
    }
    Ok(bytes)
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
pub(crate) mod tests {
    use super::*;
    use crate::monitor::tests::launch;

    #[test]
    fn both_start_pipes_carry_the_largest_escaped_grant() -> io::Result<()> {
        let mut launch = launch()?;
        launch.secret_names = (0..MAX_SERVICE_SECRETS)
            .map(|i| format!("{i:064}"))
            .collect();
        let value = "\0".repeat(MAX_SECRET_BYTES);
        let secrets: ServiceSecrets = launch
            .secret_names
            .iter()
            .map(|name| (name.clone(), atoll_control::SecretValue::new(value.clone())))
            .collect();
        let handoff: ServiceSecrets = read_start(start_pipe(&secrets)?)?;
        assert!(complete(&launch.secret_names, &handoff));
        let link = MonitorLink::bind(&launch)?;
        let grant: Bootstrap = read_start(link.bootstrap(&launch, handoff)?)?;
        assert!(complete(&launch.secret_names, &grant.secrets));
        assert!(
            grant
                .secrets
                .values()
                .all(|secret| secret.expose() == value)
        );
        Ok(())
    }

    #[test]
    fn a_partial_or_mismatched_secret_handoff_fails_closed() {
        let names = ["assigned".into()];
        let unexpected = ServiceSecrets::from([(
            "other".into(),
            atoll_control::SecretValue::new("synthetic".into()),
        )]);
        assert!(!complete(&names, &unexpected));
        assert!(!complete(&names, &ServiceSecrets::new()));
        assert!(read_start::<ServiceSecrets>(&b"{\"assigned\":\"unfinished"[..]).is_err());
        assert!(read_start::<ServiceSecrets>(io::repeat(b' ')).is_err());
    }

    fn register(launch: &Launch, link: &MonitorLink) -> io::Result<(u16, Register)> {
        let grant: Bootstrap = read_start(link.bootstrap(launch, ServiceSecrets::new())?)?;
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

    #[tokio::test(flavor = "current_thread")]
    async fn dev_registration_key_cannot_authorize_management()
    -> Result<(), Box<dyn std::error::Error>> {
        use atoll_types::{ErrorCode, GroupId, NetworkId};
        use std::fmt::Write as _;

        let directory = tempfile::tempdir()?;
        let store = atoll_store::Store::open(directory.path())?;
        let api = atoll_api::Api::new(atoll_auth::registry()?, store);
        let addresses: Vec<_> = (23290..=23299)
            .map(|port| std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .collect();
        let listener = tokio::net::TcpListener::bind(addresses.as_slice()).await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let service = tokio::spawn(async move { axum::serve(listener, api.router()).await });

        // Even framed as an API bearer, the fresh per-process secret belongs
        // only to its monitor. It must never resolve to a staff grant.
        let mut launch = launch()?;
        launch.requirements.as_mut().unwrap().development = true;
        launch.startup_ms = 10_000;
        let link = MonitorLink::bind(&launch)?;
        let (_, hello) = register(&launch, &link)?;
        let mut bearer = String::from("atl_api_");
        for byte in hello.key {
            write!(bearer, "{byte:02x}")?;
        }
        let input = serde_json::json!({
            "network_id":NetworkId::generate(), "group_id":GroupId::generate(), "replicas": 2
        });
        let result = atoll_client::Client::new(&origin)?
            .bearer(bearer)
            .plan("group.scale", &input)
            .await;
        service.abort();
        assert!(matches!(result, Err(error) if error.code == ErrorCode::Unauthorized));
        Ok(())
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
            peer.set_nonblocking(true)?;
            // The listener may see the connection only after a few polls, so
            // wait for the refusal itself: the closed stream.
            let start = Instant::now();
            loop {
                assert!(
                    link.poll(&launch, None, false, Instant::now(), &mut Vec::new())?
                        .is_none()
                );
                match peer.read(&mut [0]) {
                    Ok(count) => {
                        assert_eq!(count, 0);
                        break;
                    }
                    Err(error) => assert_eq!(error.kind(), io::ErrorKind::WouldBlock),
                }
                assert!(start.elapsed() < TIMEOUT);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(link.pending.is_some() && link.peer.is_none());
        }
        let mut peer = send(endpoint, &hello)?;
        let preparing = loop {
            if let Some(report) =
                link.poll(&launch, None, false, Instant::now(), &mut Vec::new())?
            {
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
            link.poll(
                &launch,
                Some(&preparing),
                false,
                Instant::now(),
                &mut Vec::new()
            )?
            .is_none()
        );
        bytes.push(b'\n');
        peer.write_all(&bytes[1..])?;
        let start = Instant::now();
        loop {
            if let Some(report) = link.poll(
                &launch,
                Some(&preparing),
                true,
                Instant::now(),
                &mut Vec::new(),
            )? {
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
            if let Some(report) =
                link.poll(&launch, Some(&ready), true, Instant::now(), &mut Vec::new())?
            {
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
    fn a_report_leaves_mobs_out_when_they_do_not_fit_into_the_frame() -> io::Result<()> {
        use atoll_control::{ArenaReport, MAX_ARENA_MATCHES, MAX_MOB_KINDS, MatchReport, MobTally};

        let mobs = |kinds: usize| {
            let tally = MobTally {
                live: 512,
                saved: 512,
            };
            Some(
                (0..kinds)
                    .map(|_| (atoll_types::ContentId::generate(), tally))
                    .collect(),
            )
        };
        let sent = |report: &RuntimeReport| -> io::Result<RuntimeReport> {
            let bytes = report_bytes(report, false)?;
            assert!(bytes.len() < MAX_FRAME, "{} bytes", bytes.len());
            serde_json::from_slice(&bytes).map_err(|_| refused())
        };
        let mut report = RuntimeReport {
            phase: RuntimePhase::Serving,
            capabilities: (0..24).map(|n| format!("capability-{n:02}")).collect(),
            release: Some(atoll_types::ReleaseId::generate()),
            mobs: mobs(64),
            ..Default::default()
        };
        assert_eq!(sent(&report)?, report);

        // The most matches a report may list, each with long numbers, and the
        // most kinds of mobs.
        report.arena = Some(ArenaReport {
            capacity: MAX_ARENA_MATCHES,
            matches: (1..=MAX_ARENA_MATCHES.into())
                .map(|id| MatchReport {
                    id,
                    map: "a".repeat(64),
                    revision: u32::MAX.into(),
                    state: "resetting".into(),
                    resets: u32::MAX.into(),
                    players: 1000,
                })
                .collect(),
            last_command: None,
        });
        report.mobs = mobs(MAX_MOB_KINDS);
        assert!(encode(&report)?.len() >= LEGACY_FRAME);
        let expected = RuntimeReport {
            mobs: None,
            ..report.clone()
        };
        assert_eq!(sent(&report)?, expected);
        // A monitor that asked for diagnostics accepts the larger report.
        report.dev = Some(atoll_control::DevReport::default());
        report.mobs = mobs(48);
        let length = encode(&report)?.len();
        assert!((LEGACY_FRAME..MAX_FRAME).contains(&length), "{length}");
        assert_eq!(sent(&report)?, report);
        report.dev = None;
        assert_eq!(sent(&report)?, expected);
        Ok(())
    }

    // Drive the async runtime end and the polled monitor end on one thread.
    async fn exchange(
        runtime: &mut RuntimeLink,
        link: &mut MonitorLink,
        launch: &Launch,
        report: &RuntimeReport,
        draining: bool,
        outbox: &mut Vec<String>,
    ) -> io::Result<()> {
        let previous = report.clone();
        let sent = runtime.report(report);
        tokio::pin!(sent);
        loop {
            tokio::select! {
                result = &mut sent => return result,
                () = tokio::time::sleep(Duration::from_millis(1)) => {
                    link.poll(launch, Some(&previous), draining, Instant::now(), outbox)?;
                }
            }
        }
    }

    fn files(directory: &std::path::Path) -> Box<dyn Fn() -> Instructions + Send> {
        let directory = directory.to_owned();
        Box::new(move || Instructions::read(&directory))
    }

    pub(crate) fn linked_pair() -> io::Result<(Launch, MonitorLink, RuntimeLink, RuntimeReport)> {
        let mut launch = launch()?;
        launch.startup_ms = 10_000;
        let mut link = MonitorLink::bind(&launch)?;
        let (endpoint, hello) = register(&launch, &link)?;
        let mut peer = send(endpoint, &hello)?;
        while link
            .poll(&launch, None, false, Instant::now(), &mut Vec::new())?
            .is_none()
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut ack = [0];
        peer.read_exact(&mut ack)?;
        peer.set_nonblocking(true)?;
        let runtime = RuntimeLink {
            map: None,
            reviewed_map: None,
            template: None,
            stream: Some(tokio::net::TcpStream::from_std(peer)?),
            assignment: (launch.instance, launch.generation),
            requirements: launch.requirements.clone().ok_or_else(refused)?,
            secrets: ServiceSecrets::new(),
            draining: false,
            checkpoint_frames: true,
            checkpointing: false,
            console: VecDeque::new(),
            arena: None,
            reload: None,
            dev: None,
            hurry: watch::Sender::new(false),
        };
        let mut report = RuntimeReport {
            phase: RuntimePhase::Ready,
            ..Default::default()
        };
        report.metrics.tick_count = 2;
        Ok((launch, link, runtime, report))
    }

    #[tokio::test(flavor = "current_thread")]
    async fn only_an_offered_pin_can_replace_the_release_on_a_live_link() -> io::Result<()> {
        use atoll_types::ReleaseId;
        let (launch, mut link, mut runtime, mut report) = linked_pair()?;
        let root = tempfile::tempdir()?;
        let path = root.path().join(reload::FILE);
        link.instructions = files(root.path());
        let next = Reload {
            instance: launch.instance,
            generation: launch.generation,
            expected: ReleaseId::generate(),
            release: ReleaseId::generate(),
            source: Ok(crate::ReloadSource {
                environment: "dev".into(),
                projection: atoll_store::BlobId::digest(b"projection"),
                manifest: None,
                capabilities: Default::default(),
            }),
        };
        link.active = Some(next.expected);
        report.release = link.active;
        let mut lines = Vec::new();
        crate::local::publish(&path, &next)?;
        exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
        assert!(runtime.reload().is_none());
        report
            .capabilities
            .insert(atoll_control::RELOAD_CAPABILITY.into());
        for request in [
            Reload {
                generation: next.generation + 1,
                ..next.clone()
            },
            Reload {
                instance: InstanceId::generate(),
                ..next.clone()
            },
            Reload {
                expected: ReleaseId::generate(),
                ..next.clone()
            },
            next.clone(),
        ] {
            crate::local::publish(&path, &request)?;
            exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
            assert_eq!(runtime.reload(), (request == next).then_some(&next));
        }
        let withdrawal = reload::Instruction::Withdraw {
            instance: launch.instance,
            generation: launch.generation,
            serving: next.expected,
            cursor: 9,
        };
        crate::local::publish(&path, &withdrawal)?;
        exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
        assert!(runtime.reload().is_none());
        assert_eq!(runtime.withdrawal(report.release), Some(9));
        assert_eq!(runtime.withdrawal(Some(next.release)), None);
        assert!(link.offered.is_none());
        crate::local::publish(&path, &next)?;
        exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
        assert_eq!(runtime.withdrawal(report.release), None);
        // The last offer arrived before withdrawal. The new serving pin
        // must be restored before this server can acknowledge cursor 9.
        crate::local::publish(&path, &withdrawal)?;
        report.release = Some(next.release);
        exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
        assert_eq!(link.active, report.release);
        assert!(runtime.reload().is_none());
        assert_eq!(runtime.withdrawal(Some(next.expected)), None);
        report.release = Some(next.expected);
        assert!(
            exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines)
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn one_reply_carries_a_game_build_and_a_release_and_each_waits_for_its_own_receipt()
    -> io::Result<()> {
        use atoll_control::{DevAction, DevReport};
        use atoll_types::ReleaseId;
        let (mut launch, mut link, mut runtime, mut report) = linked_pair()?;
        launch
            .requirements
            .as_mut()
            .ok_or_else(refused)?
            .development = true;
        runtime.requirements.development = true;
        let root = tempfile::tempdir()?;
        let (offers, commands) = (root.path().join(reload::FILE), root.path().join(DEV_FILE));
        link.instructions = files(root.path());
        let next = Reload {
            instance: launch.instance,
            generation: launch.generation,
            expected: ReleaseId::generate(),
            release: ReleaseId::generate(),
            source: Ok(crate::ReloadSource {
                environment: "dev".into(),
                projection: atoll_store::BlobId::digest(b"projection"),
                manifest: None,
                capabilities: Default::default(),
            }),
        };
        let command = DevCommand {
            instance_id: launch.instance,
            generation: launch.generation,
            sequence: 1,
            action: DevAction::Reload {
                build: atoll_store::BlobId::digest(b"guest"),
                manifest: atoll_store::BlobId::digest(b"manifest"),
                restart: None,
            },
        };
        crate::local::publish(&offers, &next)?;
        crate::local::publish(&commands, &command)?;
        link.active = Some(next.expected);
        report.release = link.active;
        report.dev = Some(DevReport::default());
        report
            .capabilities
            .extend([DEV_CAPABILITY, atoll_control::RELOAD_CAPABILITY].map(str::to_owned));
        let mut lines = Vec::new();
        exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
        assert_eq!(runtime.reload(), Some(&next));
        assert_eq!(runtime.take_dev_command(), Some(command));

        // The game build is done first. The release stays on offer.
        let mut game_first = report.clone();
        game_first.dev = Some(DevReport {
            sequence: 1,
            accepted: true,
            ..Default::default()
        });
        exchange(
            &mut runtime,
            &mut link,
            &launch,
            &game_first,
            false,
            &mut lines,
        )
        .await?;
        assert_eq!(runtime.reload(), Some(&next));
        assert_eq!(runtime.take_dev_command(), None);

        // The release is active first. The game build stays on offer.
        report.release = Some(next.release);
        exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
        assert!(runtime.reload().is_none());
        assert_eq!(runtime.take_dev_command(), Some(command));
        assert_eq!(link.active, Some(next.release));
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_legacy_monitor_gets_an_ordinary_report_during_a_save() -> io::Result<()> {
        let (mut launch, mut link, mut runtime, report) = linked_pair()?;
        launch.requirements.as_mut().ok_or_else(refused)?.writable = true;
        runtime.requirements.writable = true;
        runtime.checkpoint_frames = false;
        runtime.set_checkpointing(true);
        let now = Instant::now();
        link.observe_tick(now, true, false);
        exchange(
            &mut runtime,
            &mut link,
            &launch,
            &report,
            false,
            &mut Vec::new(),
        )
        .await?;
        assert!(!link.saving(now));
        assert_eq!(report_bytes(&report, false)?, encode(&report)?);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_save_cannot_renew_its_own_stalled_tick_deadline() -> io::Result<()> {
        let (mut launch, mut link, mut runtime, mut report) = linked_pair()?;
        // The marker is private to the link and consumes no capability slot.
        report.capabilities = (0..32).map(|id| format!("feature-{id}")).collect();
        let first = Instant::now();
        link.observe_tick(first, true, false);
        let mut lines = Vec::new();
        runtime.set_checkpointing(true);
        exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
        assert!(!link.saving(first), "this launch has no world writer");
        launch.requirements.as_mut().ok_or_else(refused)?.writable = true;
        runtime.requirements.writable = true;
        runtime.set_checkpointing(true);
        exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
        assert!(link.saving(first));
        let slow = first + Duration::from_secs(8);
        link.observe_tick(slow, false, true);
        assert!(link.saving(slow));
        assert!(!link.fresh(slow));
        let limit = first + CHECKPOINT_TIMEOUT;
        link.observe_tick(limit, false, true);
        assert!(!link.saving(limit));
        link.observe_tick(limit, true, true);
        assert!(link.saving(limit) && link.fresh(limit));
        link.observe_tick(limit, false, false);
        assert!(!link.saving(limit + TIMEOUT));
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn arena_frames_are_fenced_by_generation_and_receipt() -> io::Result<()> {
        use atoll_control::{ArenaAck, ArenaAction, ArenaReport};

        let (launch, mut link, mut runtime, mut report) = linked_pair()?;
        let root = tempfile::tempdir()?;
        let path = root.path().join(ARENA_FILE);
        link.instructions = files(root.path());
        report.arena = Some(ArenaReport {
            capacity: 1,
            ..Default::default()
        });
        let cmd = ArenaCommand {
            instance_id: launch.instance,
            generation: launch.generation,
            sequence: 1,
            action: ArenaAction::Create { revision: 1 },
        };
        let mut lines = Vec::new();
        crate::local::publish(&path, &cmd)?;
        exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
        assert_eq!(runtime.take_arena_command(), None);
        report.capabilities.insert(ARENA_CAPABILITY.into());
        for command in [
            ArenaCommand {
                generation: cmd.generation + 1,
                ..cmd
            },
            ArenaCommand {
                instance_id: InstanceId::generate(),
                ..cmd
            },
            ArenaCommand { sequence: 2, ..cmd },
            cmd,
        ] {
            crate::local::publish(&path, &command)?;
            exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
            assert_eq!(
                runtime.take_arena_command(),
                (command == cmd).then_some(cmd)
            );
        }
        report.arena.as_mut().unwrap().last_command = Some(ArenaAck {
            sequence: 1,
            match_id: Some(1),
        });
        exchange(&mut runtime, &mut link, &launch, &report, false, &mut lines).await?;
        assert_eq!(runtime.take_arena_command(), None);
        crate::local::publish(&path, &ArenaCommand { sequence: 2, ..cmd })?;
        exchange(&mut runtime, &mut link, &launch, &report, true, &mut lines).await?;
        assert!(runtime.draining() && runtime.take_arena_command().is_none());
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn console_lines_reach_only_runtimes_that_announce_them() -> io::Result<()> {
        let (launch, mut link, mut runtime, mut report) = linked_pair()?;
        // Without the capability nothing is offered.
        let mut outbox = vec!["say hi".to_owned(), "list".to_owned()];
        exchange(
            &mut runtime,
            &mut link,
            &launch,
            &report,
            false,
            &mut outbox,
        )
        .await?;
        assert!(runtime.take_commands().is_empty());
        assert_eq!(outbox.len(), 2);
        report.capabilities.insert(CONSOLE_CAPABILITY.into());
        report.metrics.tick_count += 1;
        exchange(
            &mut runtime,
            &mut link,
            &launch,
            &report,
            false,
            &mut outbox,
        )
        .await?;
        assert_eq!(runtime.take_commands(), ["say hi", "list"]);
        assert!(outbox.is_empty() && !runtime.draining());
        // A draining runtime receives only its instruction.
        outbox.push("list".into());
        report.metrics.tick_count += 1;
        exchange(&mut runtime, &mut link, &launch, &report, true, &mut outbox).await?;
        assert!(runtime.take_commands().is_empty() && runtime.draining());
        assert_eq!(outbox, ["list"]);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_server_in_play_waits_for_a_late_monitor() -> io::Result<()> {
        let (launch, mut link, mut runtime, report) = linked_pair()?;
        tokio::time::pause();
        let previous = report.clone();
        {
            let sent = runtime.report(&report);
            tokio::pin!(sent);
            for silence in [0, 20] {
                tokio::time::advance(Duration::from_secs(silence)).await;
                tokio::select! {
                    biased;
                    result = &mut sent => panic!("gave up early: {result:?}"),
                    () = tokio::task::yield_now() => {}
                }
            }
            tokio::time::resume();
            loop {
                tokio::select! {
                    result = &mut sent => break result?,
                    () = tokio::time::sleep(Duration::from_millis(1)) => {
                        link.poll(&launch, Some(&previous), false, Instant::now(), &mut Vec::new())?;
                    }
                }
            }
        }
        // The late answer still belongs to its own report.
        exchange(
            &mut runtime,
            &mut link,
            &launch,
            &report,
            true,
            &mut Vec::new(),
        )
        .await?;
        assert!(runtime.draining());
        // A monitor that has died is no late one.
        drop(link);
        let error = runtime.report(&report).await.unwrap_err();
        assert_ne!(error.kind(), io::ErrorKind::TimedOut);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_answer_that_arrived_during_a_stall_of_the_server_counts() -> io::Result<()> {
        use std::os::fd::AsFd;

        let (launch, mut link, mut runtime, mut report) = linked_pair()?;
        report.phase = RuntimePhase::Draining;
        tokio::time::pause();
        // An unordered choice between the two would fail one of these.
        for _ in 0..32 {
            let stream = runtime.stream.as_ref().ok_or_else(refused)?;
            let peer = std::net::TcpStream::from(stream.as_fd().try_clone_to_owned()?);
            let sent = runtime.report(&report);
            tokio::pin!(sent);
            loop {
                tokio::select! {
                    biased;
                    result = &mut sent => panic!("no answer yet: {result:?}"),
                    () = tokio::task::yield_now() => {}
                }
                let previous = Some(&report);
                if link
                    .poll(&launch, previous, true, Instant::now(), &mut Vec::new())?
                    .is_some()
                {
                    break;
                }
            }
            // The loopback of macOS delivers a moment after the write.
            while peer
                .peek(&mut [0])
                .is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock)
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            tokio::time::advance(TIMEOUT * 2).await;
            sent.await?;
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_silent_monitor_cannot_hold_up_an_ending_server() -> io::Result<()> {
        for (phase, told, limit) in [
            (RuntimePhase::Serving, false, PATIENCE),
            (RuntimePhase::Serving, true, TIMEOUT),
            (RuntimePhase::Draining, false, TIMEOUT),
            (RuntimePhase::Saving, false, TIMEOUT),
            (RuntimePhase::Failed, false, TIMEOUT),
        ] {
            let (_launch, _link, mut runtime, mut report) = linked_pair()?;
            report.phase = phase;
            if told {
                runtime.hurry()();
            }
            tokio::time::pause();
            let start = tokio::time::Instant::now();
            let error = runtime.report(&report).await.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            let waited = start.elapsed();
            assert!(
                waited >= limit && waited < limit + Duration::from_secs(1),
                "{phase:?} waited {waited:?}"
            );
            tokio::time::resume();
        }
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
            link.poll(&launch, None, false, deadline, &mut Vec::new())
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert!(!link.fresh(deadline));
        Ok(())
    }
}
