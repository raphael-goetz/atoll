# Service units

The release archive holds four systemd units. The
[installation guide](../guide/installation.md#install-as-a-systemd-service)
installs all of them and starts one. This page says what each unit runs, what
it may do and how Atoll works out the limits of the machine.

## The four units

| Unit | Role | Command | Configuration |
|---|---|---|---|
| `atoll.service` | All-in-one host | `atoll up` | `/etc/atoll/atoll.env`; set `ATOLL_UP_ARGS=--friends` to accept players from other computers |
| `atoll-control.service` | Control plane, API, Studio and MCP | `atoll api serve` | `/etc/atoll/control.env`; a remote listener needs `--tls-cert`, `--tls-key` and `--origin` |
| `atoll-node.service` | Node agent | `atoll node run` | `/etc/atoll/node.env` with the control URL and node tokens, and `/var/lib/atoll/node/node.toml` as in [Provision a host](../../crates/atoll-node/README.md#provision-a-host) |
| `atoll-proxy.service` | Standalone proxy | `atoll-proxy` | `/etc/atoll/proxy.toml` as in the [proxy guide](../../crates/atoll-proxy/README.md#configuration) |

Use `atoll.service` for games. The split units are experimental. A remote
node can register, but no operation publishes the executable and configuration
needed to start a game there. The units conflict
with each other where they would share a data directory. They start
`/usr/local/bin/atoll`. Edit `ExecStart` if the binaries are elsewhere.

- `atoll.service` stops the main process first so it can drain the lobby.
- `atoll-node.service` restarts only the agent. Supervised game servers
  keep running and are adopted again, so drain a node from control before
  shutting its host down.
- Create the proxy's forwarding key once with
  `sudo -u atoll sh -c 'cd /var/lib/atoll/proxy && atoll-proxy --config /etc/atoll/proxy.toml --generate-secret'`.

## What a unit may do

Each unit runs as `atoll` with no capabilities and `NoNewPrivileges`, a
read-only system (`ProtectSystem=strict`), no access to home directories, a
private `/tmp`, a system call filter and writable state under
`/var/lib/atoll`. Run `systemd-analyze security atoll.service` to review the
settings.

`atoll.service` and `atoll-control.service` create `/var/lib/atoll/backups` for
the `atoll` account on startup. It is private (mode `0700`), writable under
`ProtectSystem=strict` and outside the control data directory. Another folder
needs a drop-in with `ReadWritePaths`, as in
[Allow a backup repository](../guide/installation.md#allow-a-backup-repository).
With the split units, the drop-in belongs to `atoll-control.service`.

## Limits of the machine

`atoll up` gives the default network and the local node the same planning
limits. Each gets all available hardware threads and 70% of machine memory,
rounded down to whole MiB. On Linux the calculation uses the smaller of
machine memory and the detected cgroup memory limit. The minimum is 3 CPUs and
2,816 MiB, even on smaller machines. Each limit includes headroom of half a CPU
and 256 MiB. The API counts CPU in thousandths, so `"cpu_millis": 3000` means
three CPUs.

At startup both limits follow the machine while both totals and both
headroom settings still match the defaults Atoll last chose. This includes
older installations with the original 2.5 CPUs and 2,304 MiB.
If a decrease would displace a server, startup keeps the previous values
and logs a warning. Changing either total or either reserve puts both
limits under your control. Inspect them with `network.list` and `node.list`.
Use `network.resources.set` and `node.resources.set` to
[change them while the host runs](../guide/machine-limits.md).

Leave room for the replacement to start while the old lobby still serves
players. The minimum limits fit a lobby, two games and one replacement with the
bundled profiles. Both the network and the node must have room for these
reservations.

| What the planner counts | Thousandths of a CPU | Memory (MiB) |
|---|---:|---:|
| Three running servers (half a CPU and 512 MiB each) | 1,500 | 1,536 |
| One server starting | 1,000 | 1,024 |
| Headroom for other work | 500 | 256 |
| Total | 3,000 | 2,816 |

These are planning reservations. Actual memory use can be higher. A server
keeps its reservation until the node confirms it has exited.

Each server also needs a port. On first start `atoll up` picks one free
loopback port per 512 MiB after headroom, with a minimum of four and a
maximum of 32. They lie between 26000 and 29999, where the system gives none
to connections of other programs. The next start expands an old pair of
individual ports and keeps any ranges you added. If a port is already in use
before launch, the node looks for a free one in its pool.

To add ports now, pass the complete list of ranges to `node.ports.set`.
Keep every port still assigned to a server. To add a range at the next
start, use `atoll up --game-ports 25600-25631`.

Reservations help the planner decide what fits. They cannot guarantee
physical memory or cap actual use. The node limits worker pools to the
server's steady CPU allocation rounded up to whole cores, bounded by the
available threads. The supplied units use no per-server kernel limits.

On Linux you can delegate a writable cgroup v2 subtree with CPU, memory and
PIDs controllers. Set its absolute path as the top-level `cgroup_root` in
`/var/lib/atoll/control/node/node.toml`. `atoll.service` protects control
groups, so delegation also needs a service override there. A missing
controller or a failed limit write prevents a server from becoming ready.
[Resource enforcement](../../crates/atoll-node/README.md#resource-enforcement-and-observations)
lists the limits that the node then sets.

## Network access

By default Atoll contacts one external service: Mojang's HTTPS session
service, during online login. It sends no telemetry and checks for no updates.
Integrations that you switch on, such as Tern and webhooks,
contact the services you name. Studio, the API and MCP stay on loopback unless
`atoll api serve` is configured with TLS.

| Port | Open to other computers | What it answers |
|---|---|---|
| 25565 | with `--friends` or `--listen-public` | Minecraft Java players |
| 8081 | with `--friends` or `--listen-packs` | `GET` and `HEAD` for published resource packs, and nothing else |
| 8080 | never under `atoll up` | Studio, the API and MCP |
