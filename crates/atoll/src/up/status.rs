//! A local, read-only snapshot for operators who own the data directory.
//! The publisher locks the inode before making it visible. A stale snapshot
//! left after a crash cannot be mistaken for a running installation.

use std::{
    fs::{File, TryLockError},
    io::{self, Write},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
};

use atoll_control::Instance;
use atoll_node::Orphan;
use atoll_ops::control::Friends;
use atoll_types::{ApiError, ErrorCode};
use clap::ArgMatches;
use serde_json::{Value, json};
use tempfile::NamedTempFile;

use super::{bootstrap, doors::Doors, seed::Seed, unavailable};

const FILE: &str = "up.json";

pub(crate) fn status(args: &ArgMatches) -> Result<Value, ApiError> {
    let path = bootstrap::directory(args)?.join(FILE);
    read_status(|| File::open(&path))
}

fn read_status(mut open: impl FnMut() -> io::Result<File>) -> Result<Value, ApiError> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    let stopped = || {
        ApiError::new(
            ErrorCode::Unavailable,
            "Atoll is not running in this data directory",
        )
    };
    for _ in 0..3 {
        let file = open().map_err(|_| stopped())?;
        match file.try_lock_shared() {
            Err(TryLockError::WouldBlock) => {
                return serde_json::from_reader(file).map_err(|_| stopped());
            }
            Ok(()) => {
                // The publisher releases the old lock after replacing its file.
                #[cfg(unix)]
                if file
                    .metadata()
                    .map_err(|_| unavailable("Cannot check local status"))?
                    .nlink()
                    == 0
                {
                    continue;
                }
                return Err(stopped());
            }
            Err(TryLockError::Error(_)) => return Err(unavailable("Cannot check local status")),
        }
    }
    Err(unavailable("Local status changed repeatedly. Try again"))
}

pub(super) struct Status {
    pub(super) api: SocketAddr,
    doors: Doors,
    friends: Arc<Friends>,
    /// Who signs in to Studio, once somebody can.
    pub(super) owner: Option<String>,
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
        doors: Doors,
        friends: Arc<Friends>,
    ) -> Result<Self, ApiError> {
        Ok(Self {
            api,
            doors,
            friends,
            owner: None,
            data: bootstrap::absolute(args)?,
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
            "public": self.doors.java, "packs": self.doors.packs, "online_mode": !self.offline,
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

    pub(super) fn announce(&self) -> Result<(), ApiError> {
        let Some((_, value)) = &self.published else {
            return Err(unavailable("Missing local status"));
        };
        let mut out = io::stdout().lock();
        let failed = |_| unavailable("Cannot display network readiness");
        if self.json {
            writeln!(out, "{value}").map_err(failed)?;
        } else {
            write!(out, "{}", self.ready()).map_err(failed)?;
        }
        out.flush().map_err(failed)
    }
}

impl Status {
    /// What a person needs after the start, in the order they need it.
    fn ready(&self) -> String {
        let mut java = self.doors.java;
        let wide = java.ip().is_unspecified();
        if wide {
            java.set_ip(if java.is_ipv4() {
                Ipv4Addr::LOCALHOST.into()
            } else {
                Ipv6Addr::LOCALHOST.into()
            });
        }
        let sign_in = self
            .owner
            .as_ref()
            .map(|name| format!(", sign in as {name}"))
            .unwrap_or_default();
        let version = atoll_wire::GAME_VERSION;
        let mut text = format!(
            "Atoll is ready.\n\n  Studio     http://{}/{sign_in}\n",
            self.api
        );
        if self.doors.java.ip().is_loopback() {
            text += &format!("  Minecraft  {java}, with Java Edition {version}\n\n");
        } else {
            text += &format!("  Minecraft  Java Edition {version}\n");
            if wide {
                text += &format!("             {java} on this computer\n");
            }
            for address in self.friends.addresses(self.doors.java) {
                text += &format!("             {address} in your home network\n");
            }
            let mut ports = self.doors.java.port().to_string();
            let mut name = "port";
            if let Some(port) = self.friends.pack_port {
                ports += &format!(" and {port}");
                name = "ports";
            }
            text += &format!(
                "\nFriends elsewhere: forward the TCP {name} {ports} to this computer in your router. They then join at the public address of this connection.\nStrangers can find an open server. Studio > Settings > Joining decides who comes in.\nStudio stays on this computer only.\n\n"
            );
        }
        if self.owner.is_none() {
            let folder = if self.custom_dir {
                format!(
                    " --data-dir {}",
                    bootstrap::quoted(&self.data.to_string_lossy())
                )
            } else {
                String::new()
            };
            text += &format!(
                "Nobody can sign in to Studio yet. Stop Atoll, because only one program can use its data folder at a time, and run\n  atoll auth bootstrap{folder}\n\n"
            );
        }
        if self.offline {
            text += "Accounts are not checked (--offline-dev). Anybody on this computer can join under any name.\n\n";
        }
        text += "Press Ctrl-C to stop.\n";
        text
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
        let path = bootstrap::quoted(&orphan.directory.to_string_lossy());
        return (
            record,
            format!("An unidentified process still runs for {lifetime}."),
            format!("Find it with `lsof +D {path}` and stop it."),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn status_reopens_a_retired_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let owner = publish(dir.path(), &json!(1)).unwrap();
        let mut old = Some(File::open(&path).unwrap());
        let live = publish(dir.path(), &json!(2)).unwrap();
        drop(owner);
        let got = read_status(|| old.take().map_or_else(|| File::open(&path), Ok));
        assert_eq!(got.unwrap(), json!(2));
        drop(live);
        assert!(read_status(|| File::open(&path)).is_err());
    }

    fn text(line: &[&str], owner: Option<&str>) -> String {
        // The switch for every command comes from the program itself.
        let args = super::super::command()
            .arg(clap::arg!(--json))
            .try_get_matches_from(["up"].iter().chain(line))
            .unwrap();
        let doors = Doors::from_args(&args).unwrap();
        let friends = Friends {
            home: || vec!["192.168.1.20".parse().unwrap()],
            pack_port: doors.pack_port(&args),
            open: String::new(),
            close: String::new(),
        };
        let mut status = Status::new(
            &args,
            "127.0.0.1:8080".parse().unwrap(),
            doors,
            Arc::new(friends),
        )
        .unwrap();
        status.owner = owner.map(str::to_owned);
        status.ready()
    }

    #[test]
    fn the_start_ends_with_the_three_things_a_person_needs() {
        let local = text(&[], Some("owner"));
        let places: Vec<_> = [
            "http://127.0.0.1:8080/, sign in as owner",
            "127.0.0.1:25565, with Java Edition",
            "Press Ctrl-C to stop",
        ]
        .iter()
        .map(|part| {
            local
                .find(part)
                .unwrap_or_else(|| panic!("{part} in {local}"))
        })
        .collect();
        assert!(places.is_sorted());
        for word in ["node", "proxy", "limbo", "MCP", "router", "bootstrap"] {
            assert!(!local.contains(word), "{word} in {local}");
        }
    }

    #[test]
    fn friends_are_told_where_to_join_and_what_to_forward() {
        let open = text(&["--friends"], Some("owner"));
        for part in [
            "192.168.1.20 in your home network",
            "TCP ports 25565 and 8081 to this computer in your router",
            "Strangers can find an open server",
            "Studio stays on this computer only",
        ] {
            assert!(open.contains(part), "{part} in {open}");
        }
        let elsewhere = text(
            &["--friends", "--pack-base-url", "https://packs.example.org"],
            Some("owner"),
        );
        assert!(elsewhere.contains("TCP port 25565 to this"), "{elsewhere}");
        let loopback = text(
            &[
                "--friends",
                "--pack-base-url",
                "https://packs.example.org",
                "--listen-packs",
                "127.0.0.1:8082",
            ],
            Some("owner"),
        );
        assert!(loopback.contains("TCP port 25565 to this"), "{loopback}");
        assert!(!loopback.contains("8082"));
    }

    #[test]
    fn router_advice_omits_a_loopback_pack_listener() {
        let message = text(
            &[
                "--friends",
                "--pack-base-url",
                "https://packs.example.org",
                "--listen-packs",
                "127.0.0.1:8082",
            ],
            Some("owner"),
        );
        assert!(message.contains("TCP port 25565 to this"));
        assert!(!message.contains("8082"));
    }

    #[test]
    fn loopback_pack_listener_is_not_forwarded() {
        let ready = text(
            &[
                "--friends",
                "--pack-base-url",
                "https://packs.example.org",
                "--listen-packs",
                "127.0.0.1:8082",
            ],
            Some("owner"),
        );
        assert!(ready.contains("TCP port 25565 to this"));
        assert!(!ready.contains("8082"));
    }

    #[test]
    fn without_an_owner_there_is_one_command_to_run() {
        let text = text(&["--data-dir", "/my games/atoll"], None);
        assert!(
            text.contains("\n  atoll auth bootstrap --data-dir '/my games/atoll'\n"),
            "{text}"
        );
        assert!(!text.contains("sign in as"));
    }
}
