//! Which addresses other computers reach, and how a person opens and closes
//! them. Only the command line decides that, never Studio.

use std::{
    env,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
};

use atoll_types::ApiError;
use clap::ArgMatches;

use super::{bootstrap, invalid};

const JAVA: u16 = 25565;
const PACKS: u16 = 8081;

/// Only emit fixed, copyable commands. Never paste `argv[0]` or a build path
/// into Studio. Cargo may put the debug executable outside the workspace.
fn restart_command(program: &Path, cwd: Option<&Path>, manifest: Option<&Path>) -> &'static str {
    if program == Path::new("./atoll") {
        return "./atoll up";
    }
    if let Some(root) = cwd
        && program.ends_with("debug/atoll")
        && (program == Path::new("target/debug/atoll")
            || program == root.join("target/debug/atoll")
            || manifest.is_some_and(|dir| dir == root.join("crates/atoll")))
        && root.join("crates/atoll/Cargo.toml").is_file()
        && root.join("Cargo.lock").is_file()
    {
        return "cargo run --locked -p atoll -- up";
    }
    "atoll up"
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Doors {
    /// Where players join.
    pub java: SocketAddr,
    /// Where players on other computers load resource packs.
    pub packs: Option<SocketAddr>,
}

impl Doors {
    pub(super) fn from_args(args: &ArgMatches) -> Result<Self, ApiError> {
        let friends = args.get_flag("friends");
        let offline = args.get_flag("offline-dev");
        if friends && offline {
            return Err(invalid(
                "Without account checks anybody can call themselves by your name. Leave out --offline-dev.",
            ));
        }
        let java = args
            .get_one::<SocketAddr>("listen-public")
            .copied()
            .unwrap_or_else(|| {
                let ip = if friends {
                    Ipv4Addr::UNSPECIFIED
                } else {
                    Ipv4Addr::LOCALHOST
                };
                (ip, JAVA).into()
            });
        let local = java.ip().is_loopback();
        if offline && !local {
            return Err(invalid("--offline-dev requires a loopback Java listener"));
        }
        if friends && local {
            return Err(invalid(
                "--friends lets other computers join, and --listen-public names an address that only this computer reaches. Use 0.0.0.0 with your port, or leave it out",
            ));
        }
        let elsewhere = args.contains_id("pack-base-url");
        let packs = match args.get_one::<SocketAddr>("listen-packs").copied() {
            Some(_) if local => {
                return Err(invalid(
                    "--listen-packs is for players on other computers. Add --friends",
                ));
            }
            Some(packs) if packs.ip().is_loopback() && !elsewhere => {
                return Err(invalid(
                    "Other computers cannot reach --listen-packs on a loopback address. Use 0.0.0.0 with your port",
                ));
            }
            Some(packs) => Some(packs),
            // Another host has the packs, so nothing needs to open here.
            None if friends && !elsewhere => Some((java.ip(), PACKS).into()),
            None => None,
        };
        Ok(Self { java, packs })
    }

    /// The commands that let friends join this installation and that keep it
    /// to this computer again, with everything else as in this start. `java`
    /// is the bound address, so that a port chosen by the system stays.
    pub(super) fn commands(
        args: &ArgMatches,
        java: SocketAddr,
    ) -> Result<(String, String), ApiError> {
        let start = restart_command(
            Path::new(&env::args_os().next().unwrap_or_default()),
            env::current_dir().ok().as_deref(),
            env::var_os("CARGO_MANIFEST_DIR").as_deref().map(Path::new),
        );
        Self::commands_for(start, args, java)
    }

    fn commands_for(
        start: &str,
        args: &ArgMatches,
        java: SocketAddr,
    ) -> Result<(String, String), ApiError> {
        let mut common = String::from(start);
        if args.contains_id("data-dir") {
            let folder = bootstrap::absolute(args)?;
            common += &format!(
                " --data-dir {}",
                bootstrap::quoted(&folder.to_string_lossy())
            );
        }
        let given = |name: &str| {
            args.get_raw(name)
                .and_then(|mut values| values.next())
                .map(|value| format!(" --{name} {}", bootstrap::quoted(&value.to_string_lossy())))
                .unwrap_or_default()
        };
        for name in [
            "listen-api",
            "listen-appeals",
            "appeal-origin",
            "game-ports",
            "studio-dir",
            "lobby-pack",
            "pack-base-url",
        ] {
            common += &given(name);
        }
        let port = |ip: Ipv4Addr| {
            if java.port() == JAVA {
                String::new()
            } else {
                format!(" --listen-public {ip}:{}", java.port())
            }
        };
        let (open, close) = if java.ip().is_loopback() {
            (port(Ipv4Addr::UNSPECIFIED), given("listen-public"))
        } else {
            (given("listen-public"), port(Ipv4Addr::LOCALHOST))
        };
        Ok((
            format!("{common} --friends{open}{}", given("listen-packs")),
            format!("{common}{close}"),
        ))
    }

    /// Studio shows the planned port while explaining how to open a local
    /// installation. Once Java is public, only name a reachable listener.
    pub(super) fn pack_port(self, args: &ArgMatches) -> Option<u16> {
        if self.java.ip().is_loopback() {
            return (!args.contains_id("pack-base-url")).then_some(PACKS);
        }
        self.packs
            .filter(|address| !address.ip().is_loopback())
            .map(|address| address.port())
    }
}

/// Interfaces of virtual machines, containers and tunnels. Nobody in the home
/// network reaches this computer there.
fn virtual_interface(name: &str) -> bool {
    [
        "docker",
        "br-",
        "veth",
        "virbr",
        "vmnet",
        "vboxnet",
        "bridge",
        "utun",
        "tun",
        "tap",
        "wg",
        "tailscale",
        "zt",
        "lxc",
        "lxd",
        "cni",
        "flannel",
        "podman",
        "awdl",
        "llw",
        "anpi",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

/// Private addresses of this computer, IPv4 first.
fn private(interfaces: impl IntoIterator<Item = (String, IpAddr)>) -> Vec<IpAddr> {
    let mut found: Vec<_> = interfaces
        .into_iter()
        .filter(|(name, _)| !virtual_interface(name))
        .map(|(_, address)| address)
        .filter(|address| match address {
            IpAddr::V4(v4) => v4.is_private(),
            IpAddr::V6(v6) => v6.is_unique_local(),
        })
        .collect();
    // Routers for homes nearly always use 192.168, and offices 10.
    found.sort_by_key(|address| match address {
        IpAddr::V4(v4) => (
            match v4.octets()[0] {
                192 => 0,
                10 => 1,
                _ => 2,
            },
            *address,
        ),
        IpAddr::V6(_) => (3, *address),
    });
    found.dedup();
    found
}

/// Where this computer is in its home network right now, read from its own
/// interfaces. Nothing outside is asked.
pub(super) fn home() -> Vec<IpAddr> {
    let Ok(networks) = sysinfo::Networks::new_with_refreshed_list() else {
        return Vec::new();
    };
    private(networks.iter().flat_map(|(name, data)| {
        data.ip_networks()
            .iter()
            .map(|network| (name.to_string_lossy().into_owned(), network.addr))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::up::command;

    fn args(line: &[&str]) -> ArgMatches {
        command()
            .try_get_matches_from(["up"].iter().chain(line))
            .unwrap()
    }

    fn doors(line: &[&str]) -> Result<Doors, String> {
        Doors::from_args(&args(line)).map_err(|error| error.message)
    }

    #[test]
    fn nothing_opens_without_being_asked_for() {
        let open = |java: &str, packs: Option<&str>| {
            Ok(Doors {
                java: java.parse().unwrap(),
                packs: packs.map(|address| address.parse().unwrap()),
            })
        };
        assert_eq!(doors(&[]), open("127.0.0.1:25565", None));
        assert_eq!(
            doors(&["--friends"]),
            open("0.0.0.0:25565", Some("0.0.0.0:8081"))
        );
        assert_eq!(
            doors(&["--listen-public", "0.0.0.0:25570"]),
            open("0.0.0.0:25570", None)
        );
        assert_eq!(
            doors(&["--friends", "--listen-public", "192.168.1.5:25570"]),
            open("192.168.1.5:25570", Some("192.168.1.5:8081"))
        );
        assert_eq!(
            doors(&["--friends", "--listen-packs", "0.0.0.0:9000"]),
            open("0.0.0.0:25565", Some("0.0.0.0:9000"))
        );
        // The packs are elsewhere, so this computer opens one port only.
        let base = "https://packs.example.org";
        assert_eq!(
            doors(&["--friends", "--pack-base-url", base]),
            open("0.0.0.0:25565", None)
        );
    }

    #[test]
    fn studio_only_suggests_a_future_pack_port_before_opening() {
        let port = |line: &[&str]| {
            let args = args(line);
            Doors::from_args(&args).unwrap().pack_port(&args)
        };
        assert_eq!(port(&[]), Some(8081));
        assert_eq!(port(&["--listen-public", "0.0.0.0:25570"]), None);
        assert_eq!(port(&["--friends"]), Some(8081));
        assert_eq!(
            port(&["--friends", "--listen-packs", "0.0.0.0:8082"]),
            Some(8082)
        );
        let base = "https://packs.example.org";
        assert_eq!(port(&["--pack-base-url", base]), None);
        assert_eq!(port(&["--friends", "--pack-base-url", base]), None);
        assert_eq!(
            port(&[
                "--friends",
                "--pack-base-url",
                base,
                "--listen-packs",
                "127.0.0.1:8082"
            ]),
            None
        );

        // The host substitutes the system-selected port after binding.
        let args = args(&["--friends", "--listen-packs", "0.0.0.0:0"]);
        let mut bound = Doors::from_args(&args).unwrap();
        bound.packs = Some("0.0.0.0:31000".parse().unwrap());
        assert_eq!(bound.pack_port(&args), Some(31000));
    }

    #[test]
    fn contradictions_are_refused_in_plain_words() {
        assert_eq!(
            doors(&["--friends", "--offline-dev"]).unwrap_err(),
            "Without account checks anybody can call themselves by your name. Leave out --offline-dev."
        );
        for (line, hint) in [
            (
                &["--friends", "--listen-public", "127.0.0.1:25565"][..],
                "0.0.0.0",
            ),
            (&["--listen-packs", "0.0.0.0:8081"], "--friends"),
            (
                &["--friends", "--listen-packs", "127.0.0.1:8081"],
                "0.0.0.0",
            ),
            (
                &["--offline-dev", "--listen-public", "0.0.0.0:1"],
                "loopback",
            ),
        ] {
            assert!(doors(line).unwrap_err().contains(hint), "{line:?}");
        }
    }

    #[test]
    fn copyable_commands_follow_the_launch_method_without_exposing_paths() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let manifest = root.join("crates/atoll");
        let cargo = "cargo run --locked -p atoll -- up";
        for (program, package, expected) in [
            ("target/debug/atoll", None, cargo),
            ("custom/debug/atoll", Some(manifest.as_path()), cargo),
            ("custom/debug/atoll", None, "atoll up"),
            ("./atoll", None, "./atoll up"),
            ("atoll", None, "atoll up"),
            ("/usr/local/bin/atoll", None, "atoll up"),
            ("other directory/atoll", None, "atoll up"),
        ] {
            let start = restart_command(Path::new(program), Some(root), package);
            let (open, close) = Doors::commands_for(
                start,
                &args(&["--data-dir", "/my games"]),
                "127.0.0.1:25565".parse().unwrap(),
            )
            .unwrap();
            assert_eq!(open, format!("{expected} --data-dir '/my games' --friends"));
            assert_eq!(close, format!("{expected} --data-dir '/my games'"));
        }
        assert_eq!(
            restart_command(&root.join("target/debug/atoll"), Some(root), None),
            cargo
        );
        assert_eq!(
            restart_command(Path::new("target/debug/atoll"), None, None),
            "atoll up"
        );
    }

    #[test]
    fn the_commands_keep_the_rest_of_this_start() {
        let commands = |line: &[&str], java: &str| {
            Doors::commands(&args(line), java.parse().unwrap()).unwrap()
        };
        assert_eq!(
            commands(&[], "127.0.0.1:25565"),
            ("atoll up --friends".into(), "atoll up".into())
        );
        assert_eq!(
            commands(
                &[
                    "--data-dir",
                    "/my games/atoll",
                    "--offline-dev",
                    "--listen-api",
                    "127.0.0.1:9000",
                    "--listen-public",
                    "127.0.0.1:25570",
                ],
                "127.0.0.1:25570"
            ),
            (
                "atoll up --data-dir '/my games/atoll' --listen-api 127.0.0.1:9000 --friends --listen-public 0.0.0.0:25570".into(),
                "atoll up --data-dir '/my games/atoll' --listen-api 127.0.0.1:9000 --listen-public 127.0.0.1:25570".into()
            )
        );
        assert_eq!(
            commands(
                &["--friends", "--listen-packs", "0.0.0.0:9000"],
                "0.0.0.0:25565"
            ),
            (
                "atoll up --friends --listen-packs 0.0.0.0:9000".into(),
                "atoll up".into()
            )
        );
        let (_, close) = commands(
            &["--friends", "--listen-public", "0.0.0.0:25570"],
            "0.0.0.0:25570",
        );
        assert_eq!(close, "atoll up --listen-public 127.0.0.1:25570");
    }

    #[test]
    fn only_addresses_in_the_home_network_are_named() {
        let interfaces = [
            ("lo0", "127.0.0.1"),
            ("en0", "10.0.0.4"),
            ("en1", "192.168.1.20"),
            ("en1", "fd00::20"),
            ("en1", "fe80::1"),
            ("en1", "2001:db8::20"),
            ("en2", "203.0.113.9"),
            ("en3", "169.254.3.4"),
            ("docker0", "172.17.0.1"),
            ("utun3", "100.100.4.2"),
            ("bridge100", "192.168.64.1"),
        ]
        .map(|(name, ip)| (name.to_owned(), ip.parse().unwrap()));
        let shown: Vec<_> = private(interfaces)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(shown, ["192.168.1.20", "10.0.0.4", "fd00::20"]);
    }
}
