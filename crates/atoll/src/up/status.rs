//! A local, read-only snapshot for operators who own the data directory.
//! The publisher locks the inode before making it visible. A stale snapshot
//! left after a crash cannot be mistaken for a running installation.

use std::{
    fs::{File, TryLockError},
    io::{self, Write},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
};

use atoll_control::Instance;
use atoll_node::Orphan;
use atoll_types::{ApiError, ErrorCode};
use clap::ArgMatches;
use serde_json::{Value, json};
use tempfile::NamedTempFile;

use super::{bootstrap, seed::Seed, unavailable};

const FILE: &str = "up.json";

pub(crate) fn status(args: &ArgMatches) -> Result<Value, ApiError> {
    let path = bootstrap::directory(args)?.join(FILE);
    let stopped = || {
        ApiError::new(
            ErrorCode::Unavailable,
            "Atoll is not running in this data directory",
        )
    };
    let file = File::open(path).map_err(|_| stopped())?;
    match file.try_lock_shared() {
        Err(TryLockError::WouldBlock) => serde_json::from_reader(file).map_err(|_| stopped()),
        Ok(()) => Err(stopped()),
        Err(TryLockError::Error(_)) => Err(unavailable("Cannot check local status")),
    }
}

pub(super) struct Status {
    pub(super) api: SocketAddr,
    pub(super) public: SocketAddr,
    data: PathBuf,
    custom_dir: bool,
    json: bool,
    offline: bool,
    orphans: Vec<Value>,
    published: Option<(File, Value)>,
}

impl Status {
    pub(super) fn new(
        args: &ArgMatches,
        api: SocketAddr,
        public: SocketAddr,
    ) -> Result<Self, ApiError> {
        Ok(Self {
            api,
            public,
            data: bootstrap::directory(args)?,
            custom_dir: args.contains_id("data-dir"),
            json: args.get_flag("json"),
            offline: args.get_flag("offline-dev"),
            orphans: Vec::new(),
            published: None,
        })
    }

    pub(super) fn update(
        &mut self,
        seed: &Seed,
        node_pid: Option<u32>,
        instances: &[Instance],
        ready: bool,
        routing_revision: u64,
    ) -> Result<(), ApiError> {
        let lobby: Vec<_> = instances
            .iter()
            .map(|instance| {
                let a = &instance.assignment;
                json!({
                    "id": a.id, "generation": a.generation, "phase": instance.phase,
                    "intent": a.intent, "port": a.port,
                    "revision": a.revision, "canary": instance.canary,
                    "runtime": instance.runtime.as_ref().map(|r| r.phase),
                    "players": instance.runtime.as_ref().and_then(|r| r.connections),
                })
            })
            .collect();
        let value = json!({
            "api": self.api, "studio": format!("http://{}/", self.api),
            "mcp": format!("http://{}/v1/mcp", self.api),
            "public": self.public, "online_mode": !self.offline,
            "control_pid": std::process::id(), "node_pid": node_pid,
            "network_id": seed.network_id, "group_id": seed.group_id, "node_id": seed.node_id,
            "routing_revision": routing_revision,
            "owner_exists": seed.owner_exists, "lobby": lobby, "limbo": true, "ready": ready,
            "orphans": self.orphans,
        });
        if self
            .published
            .as_ref()
            .is_some_and(|(_, old)| *old == value)
        {
            return Ok(());
        }
        let file =
            publish(&self.data, &value).map_err(|_| unavailable("Cannot publish local status"))?;
        self.published = Some((file, value));
        Ok(())
    }

    /// Tell the operator which processes block a replacement and how to end
    /// them. Log lines alone are easy to miss. Call this on every change.
    pub(super) fn waiting(
        &mut self,
        orphans: &[Orphan],
        instances: &[Instance],
    ) -> Result<(), ApiError> {
        let resolved = orphans.is_empty() && !self.orphans.is_empty();
        self.orphans = orphans.iter().map(|o| describe(o, instances).0).collect();
        let mut err = io::stderr().lock();
        let failed = |_| unavailable("Cannot display blocked startup");
        if self.json {
            if !orphans.is_empty() || resolved {
                writeln!(err, "{}", json!({"waiting_for": self.orphans})).map_err(failed)?;
            }
        } else if resolved {
            writeln!(
                err,
                "The earlier game server has exited. Atoll is starting a replacement."
            )
            .map_err(failed)?;
        } else if !orphans.is_empty() {
            writeln!(err, "Waiting for a game server from an earlier run to exit. Its monitor is gone, so Atoll cannot stop it and will not start a replacement that could write the same world.").map_err(failed)?;
            for orphan in orphans {
                let (_, who, how) = describe(orphan, instances);
                writeln!(err, "  {who}\n    {how}").map_err(failed)?;
            }
            writeln!(err, "Atoll continues as soon as it has exited.").map_err(failed)?;
        }
        err.flush().map_err(failed)
    }

    pub(super) fn announce(&self, seed: &Seed) -> Result<(), ApiError> {
        let Some((_, value)) = &self.published else {
            return Err(unavailable("Missing local status"));
        };
        let mut out = io::stdout().lock();
        let failed = |_| unavailable("Cannot display network readiness");
        if self.json {
            writeln!(out, "{value}").map_err(failed)?;
        } else {
            writeln!(
                out,
                "Atoll is ready. The local node, proxy and limbo are running."
            )
            .map_err(failed)?;
            if !seed.owner_exists {
                writeln!(out, "Press Ctrl-C to set up the first owner. Run the following command and enter a password, then repeat your original up command.").map_err(failed)?;
                if self.custom_dir {
                    // Shell-quote the operator's directory, including spaces and apostrophes.
                    let path = self.data.to_string_lossy().replace('\'', "'\\''");
                    writeln!(out, "  atoll auth bootstrap --data-dir '{path}'").map_err(failed)?;
                } else {
                    writeln!(out, "  atoll auth bootstrap").map_err(failed)?;
                }
            }
            writeln!(
                out,
                "Open Studio at http://{}/ and sign in. MCP is at http://{}/v1/mcp.",
                self.api, self.api
            )
            .map_err(failed)?;
            let mut java = self.public;
            if java.ip().is_unspecified() {
                java.set_ip(if java.is_ipv4() {
                    Ipv4Addr::LOCALHOST.into()
                } else {
                    Ipv6Addr::LOCALHOST.into()
                });
            }
            writeln!(
                out,
                "Connect with Minecraft Java {} at {}.",
                atoll_wire::GAME_VERSION,
                java
            )
            .map_err(failed)?;
            if self.offline {
                writeln!(
                    out,
                    "Offline development mode is active. Player identities are unverified."
                )
                .map_err(failed)?;
            }
        }
        out.flush().map_err(failed)
    }
}

/// A structured record, who blocks startup, and how to end it.
fn describe(orphan: &Orphan, instances: &[Instance]) -> (Value, String, String) {
    let group = instances
        .iter()
        .find(|i| i.assignment.id == orphan.instance)
        .map(|i| i.assignment.group_id);
    let record = json!({
        "pid": orphan.pid, "suspended": orphan.suspended, "instance": orphan.instance,
        "generation": orphan.generation, "group": group, "directory": orphan.directory,
    });
    let group = group.map_or_else(|| "unknown".into(), |g| g.to_string());
    let lifetime = format!(
        "instance {}, generation {}, group {group}",
        orphan.instance, orphan.generation
    );
    let Some(pid) = orphan.pid else {
        // Shell-quote the operator's directory, including spaces and apostrophes.
        let path = orphan.directory.to_string_lossy().replace('\'', "'\\''");
        return (
            record,
            format!("An unidentified process still runs for {lifetime}."),
            format!("Find it with `lsof +D '{path}'` and stop it."),
        );
    };
    if orphan.suspended {
        (
            record,
            format!("Process {pid} ({lifetime}) is suspended."),
            format!("End it with `kill -9 {pid}`, or let it shut down with `kill -CONT {pid}`."),
        )
    } else {
        (
            record,
            format!("Process {pid} ({lifetime}) is still running."),
            format!("Stop it with `kill {pid}`. If it keeps running, use `kill -9 {pid}`."),
        )
    }
}

/// Shutdown cannot confirm an exit that only the operator can bring about.
pub(super) fn unconfirmed(orphans: &[Orphan], instances: &[Instance]) -> ApiError {
    let causes: Vec<_> = orphans
        .iter()
        .map(|orphan| {
            let (_, who, how) = describe(orphan, instances);
            format!("{who} {how}")
        })
        .collect();
    ApiError::new(
        ErrorCode::Unavailable,
        format!(
            "Cannot confirm that a game server without its monitor has exited. {} Then start atoll up again.",
            causes.join(" ")
        ),
    )
}

fn publish(data: &Path, value: &Value) -> io::Result<File> {
    let mut temporary = NamedTempFile::new_in(data)?;
    serde_json::to_writer(&mut temporary, value)?;
    temporary.as_file().try_lock()?;
    Ok(temporary.persist(data.join(FILE))?)
}
