# Installation

Atoll ships as one archive per platform. The `atoll` executable inside is
the whole default installation: CLI, `atoll up`, control plane, node agent,
proxy with limbo, API, MCP and the embedded Studio. It also runs the game
servers it supervises. The systemd units and container files are optional; `atoll up` needs none of them.

## Platforms

| Target | Runs on |
|---|---|
| `x86_64-unknown-linux-gnu` | 64-bit x86 Linux with glibc 2.35 or newer, for example Ubuntu 22.04 or Debian 12 |
| `aarch64-unknown-linux-gnu` | 64-bit Arm Linux with glibc 2.35 or newer |
| `aarch64-apple-darwin` | macOS on Apple silicon |
| `x86_64-apple-darwin` | macOS on Intel |

The Linux archives are built on Ubuntu 22.04. `cargo xtask dist --max-glibc 2.35`
fails the release when a binary needs a newer glibc, and `manifest.json`
records the measured minimum. The macOS archives use the Rust toolchain's
default minimum macOS version and are not notarized.

## Verify a download

Each archive has a `.sha256` file. The release also lists every file in
`SHA256SUMS`.

```sh
sha256sum -c atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz.sha256      # Linux
shasum -a 256 -c atoll-0.0.0-aarch64-apple-darwin.tar.gz.sha256      # macOS
tar -xzf atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz
```

| Archive member | Purpose |
|---|---|
| `atoll` | The single executable, with Studio embedded |
| `atoll-proxy` | Optional standalone Java proxy for split deployments |
| `systemd/` | Optional systemd units, the `atoll` account and environment templates |
| `examples/proxy.toml` | Template for `atoll-proxy` |
| `COPYING`, `SOURCE.md`, `PATCHES.md` | GPL-3.0 text, corresponding source and rebuild steps, and the vendored Pumpkin patch history |
| `licenses/` | Texts for every bundled crate, font and data notice, indexed in `licenses/README.md` |
| `manifest.json` | Version, source revision, build command, SHA-256 of every file and the resolved dependencies |

`atoll --version` prints the version, source revision, commit date, target,
whether Studio is embedded and the license.

## Build an archive from source

From the repository root, run

```sh
cargo xtask dist
```

It builds the Studio bundle, then the release binaries for the host with
the revision and commit date compiled in, and writes to `target/dist`:

- `atoll-<version>-<target>.tar.gz` and its `.sha256` file,
- `atoll-<version>-source.tar.gz`, the committed tree as corresponding
  source, and its `.sha256` file.

Before archiving, it runs each staged binary with `--version` and checks
every member against [the asset inventory](../../packaging/assets.toml).
Unlisted or unapproved material stops the build. The license bundle comes
from `cargo tree` for each binary, with the license and notice files each
crate ships. Crates without a license file get the canonical text for their
declared license. `--target TRIPLE` cross-builds without the smoke test.
`--out DIR` changes the output directory. The
[release workflow](../../.github/workflows/release.yml) runs the same
command for each platform when a version tag is pushed and attaches the
archives to a draft release. A manual run of that workflow is a dry run;
see [CI](../development/ci.md).

## Install as a systemd service

Atoll ships no install script. Run these steps as root from the extracted
archive directory. They copy files only; nothing starts until you enable a
unit. Skip the `install` lines for files in `/etc/atoll` that you have
already edited, because `install` overwrites them.

```sh
# Binaries and the documents the units link to
install -m 0755 atoll atoll-proxy /usr/local/bin/
install -d -m 0755 /usr/local/share/doc/atoll
cp -R README.md COPYING SOURCE.md manifest.json licenses /usr/local/share/doc/atoll/

# The unprivileged atoll account, home /var/lib/atoll
install -D -m 0644 systemd/atoll.sysusers /etc/sysusers.d/atoll.conf
systemd-sysusers /etc/sysusers.d/atoll.conf
install -d -m 0700 -o atoll -g atoll /var/lib/atoll

# Configuration templates and units
install -d -m 0755 /etc/atoll
install -m 0600 systemd/atoll.env systemd/control.env systemd/node.env /etc/atoll/
install -m 0644 examples/proxy.toml /etc/atoll/proxy.toml
install -m 0644 systemd/*.service /etc/systemd/system/
systemctl daemon-reload
systemd-analyze verify /etc/systemd/system/atoll*.service
```

For a new installation, create the owner account and start the all-in-one
unit. If you have a backup to recover, [restore it](upgrades.md#restore)
before the first start and skip the bootstrap.

```sh
sudo -u atoll atoll auth bootstrap --data-dir /var/lib/atoll/control
sudo systemctl enable --now atoll.service
journalctl -u atoll.service -f
```

The units start `/usr/local/bin/atoll`. Edit `ExecStart` if you install the
binaries elsewhere.

| Unit | Role | Command | Configuration |
|---|---|---|---|
| `atoll.service` | All-in-one host | `atoll up` | `/etc/atoll/atoll.env`; set `ATOLL_UP_ARGS=--friends` to accept players from other computers |
| `atoll-control.service` | Control plane, API, Studio and MCP | `atoll api serve` | `/etc/atoll/control.env`; a remote listener needs `--tls-cert`, `--tls-key` and `--origin` |
| `atoll-node.service` | Node agent | `atoll node run` | `/etc/atoll/node.env` with the control URL and node tokens, and `/var/lib/atoll/node/node.toml` as in [Provision a host](../../crates/atoll-node/README.md#provision-a-host) |
| `atoll-proxy.service` | Standalone proxy | `atoll-proxy` | `/etc/atoll/proxy.toml` as in the [proxy guide](../../crates/atoll-proxy/README.md#configuration) |

Run either `atoll.service` or the split units on a host. The units conflict
with each other where they would share a data directory. Each unit runs as
`atoll` with no capabilities and `NoNewPrivileges`, a read-only system
(`ProtectSystem=strict`), no access to home directories, a private `/tmp`,
a system call filter and writable state under `/var/lib/atoll`.
Run `systemd-analyze security atoll.service` to review the
settings. Notes on behavior:

- `atoll.service` stops the main process first so it can drain the lobby.
- `atoll-node.service` restarts only the agent. Supervised game servers
  keep running and are adopted again, so drain a node from control before
  shutting its host down.
- Create the proxy's forwarding key once with
  `sudo -u atoll sh -c 'cd /var/lib/atoll/proxy && atoll-proxy --config /etc/atoll/proxy.toml --generate-secret'`.

### Size an all-in-one host

`atoll.service` runs `atoll up`. It gives the default network and local node
the same planning limits. Each gets all available hardware threads and
70% of machine memory, rounded down to whole MiB. On Linux the calculation
uses the smaller of machine memory and the detected cgroup memory limit.
The minimum is 3 CPUs and 2,816 MiB, even on smaller machines. Each limit
includes headroom of half a CPU and 256 MiB. The API counts CPU in
thousandths, so `"cpu_millis": 3000` means three CPUs.

At startup both limits follow the machine while both totals and both
headroom settings still match the defaults Atoll last chose. This includes
older installations with the original 2.5 CPUs and 2,304 MiB.
If a decrease would displace a server, startup keeps the previous values
and logs a warning. Changing either total or either reserve puts both
limits under your control. Inspect them with `network.list` and `node.list`.
Use `network.resources.set` and `node.resources.set` to
[change them while the host runs](publish-content.md#more-servers-on-one-machine).

Reservations help the planner decide what fits. They cannot guarantee
physical memory or cap actual use. The node limits worker pools to the
server's steady CPU allocation rounded up to whole cores, bounded by the
available threads. The supplied unit uses no per-server kernel limits.

On Linux you can delegate a writable cgroup v2 subtree with CPU, memory
and PIDs controllers and set its absolute path as the top-level `cgroup_root` in
`/var/lib/atoll/control/node/node.toml`. The supplied unit protects
control groups, so delegation also needs a service override. The node then
sets `cpu.max` and `memory.max` from each server's template at startup and
switches to the steady values on the first successful readiness probe.
It sets `pids.max` to 64 plus 16 per allowed core. A missing controller or
a failed limit write prevents the server from becoming ready. See
[Resource enforcement](../../crates/atoll-node/README.md#resource-enforcement-and-observations).

### Allow a backup repository

Both `atoll.service` and `atoll-control.service` create
`/var/lib/atoll/backups` for the `atoll` account on startup. It is private
(mode `0700`), writable under `ProtectSystem=strict` and outside the control
data directory. [Configure backups](upgrades.md#back-up) to use it. If this
is on the same disk as the data, a disk failure can still cost you both.

For a different folder, mount the backup disk first. As root, give the
service account a private folder there and open a systemd drop-in:

```sh
install -d -m 0700 -o atoll -g atoll /srv/atoll-backups
systemctl edit atoll.service
```

In the editor, add these lines:

```ini
[Service]
ReadWritePaths=/srv/atoll-backups
```

Save the drop-in, run `systemctl restart atoll.service`, then use
`/srv/atoll-backups` in `backup.configure`. With the split units, edit and
restart `atoll-control.service` instead. Keep the folder outside `/home`,
`/root`, `/tmp` and `/var/tmp`, which the units hide or replace.

### Uninstall

To uninstall, disable the units, then remove `/usr/local/bin/atoll`,
`/usr/local/bin/atoll-proxy` and `/etc/systemd/system/atoll*.service`. The
data in `/var/lib/atoll` and the configuration in `/etc/atoll` stay until you
delete them.

## Containers

[packaging/container](../../packaging/container/) holds a minimal Dockerfile
per role. Each one verifies a Linux release archive against its `.sha256`
file, copies one binary into a distroless image and runs it as UID 65532.
No images are published yet. Build them from an archive in `target/dist`:

```sh
docker build -f packaging/container/up.Dockerfile \
  --build-context dist=target/dist \
  --build-arg ARCHIVE=atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz \
  -t atoll-up packaging/container
```

| Dockerfile | Starts | Notes |
|---|---|---|
| `up.Dockerfile` | `atoll up` | Studio, the API and MCP listen on loopback only. Use host networking, as the compose example does. |
| `control.Dockerfile` | `atoll api serve` | Mount a TLS certificate and key as the `tls-cert` and `tls-key` secrets. |
| `node.Dockerfile` | `atoll node run` | Supply the node tokens and mount `node.toml`. Publish the node's port range. |
| `proxy.Dockerfile` | `atoll-proxy` | Mount the configuration at `/etc/atoll/proxy.toml`. |

The [compose example](../../packaging/container/compose.yaml) starts the
all-in-one host by default and the split roles with `--profile split`. Every
service has a read-only root filesystem, a private `/tmp`, no capabilities
and `no-new-privileges`. State lives in named volumes under `/var/lib/atoll`.

## Network access

By default Atoll contacts one external service: Mojang's HTTPS session
service, during online login. It sends no telemetry and checks for no
updates. Studio, the API and MCP stay on loopback unless `atoll api serve`
is configured with TLS.

| Port | Open to other computers | What it answers |
|---|---|---|
| 25565 | with `--friends` or `--listen-public` | Minecraft Java players |
| 8081 | with `--friends` or `--listen-packs` | `GET` and `HEAD` for published resource packs, and nothing else |
| 8080 | never under `atoll up` | Studio, the API and MCP |

See [Let friends join](quickstart.md#let-friends-join). Building from source additionally downloads crates and,
unless `PUMPKIN_MINECRAFT_SERVER_JAR` points to a local copy, the vanilla
server data Pumpkin's build reads. See the
[server build inputs](../../crates/atoll-server/README.md#build-inputs-and-offline-test).

## Licenses

The binaries are GPL-3.0-only because they link Pumpkin. `SOURCE.md` in each
archive names the source revision and how to rebuild it. The final license
set awaits owner confirmation in roadmap step 100, as recorded in the
[licensing decision](../adr/0012-licensing.md).
