# Node agent v0

Run one unprivileged agent per environment. It starts one native game process
and one small monitor per assignment. Control owns placement, the exact port
and the process generation. The monitor owns the child handle, runtime link,
probes and log pipes. Restarting the agent leaves the monitor and game running.

## Integrated node

`atoll up` uses [`Agent::open_local`](src/lib.rs) with a pre-enrolled identity.
Its binding fixes the network, node and environment while allowing the
loopback API port to change on restart. The template pins the versioned
`LOCAL_RUNTIME` launch contract. The node [verifies that pin](src/artifacts.rs)
and starts the installed executable as the server. Updating the executable
also updates this local runtime. The integrated node rejects external
executables and requires signed forwarding through the private node root's
`forwarding.secret`. Only its path enters the rendered configuration.

On shutdown the control process requests a drain, waits for terminal reports
and reaps the monitors. Local cleanup can still request stops and wait for
exit receipts during a control outage.

## Provision a host

**Remote enrollment is experimental.** These steps let an agent register and
poll for work. No operation publishes the server executable and configuration
for a remote node, so assigned servers fail to start. Use the
[integrated node](#integrated-node) to run games.

1. Start the management API and create the network and deployment environment
   as described in [the control guide](../atoll-control/README.md). The agent
   makes outbound requests through [atoll-client](../atoll-client/src/lib.rs).
   It opens no management listener. Use HTTPS with a trusted certificate
   between machines. Plain HTTP is limited to loopback. Redirects are disabled.
2. As staff, use `token.create` twice with `kind` set to `node`, the exact
   network scope and explicit expiries. Give the short-lived enrollment
   credential only `node.report`. Give the regular identity `node.assignments`
   and `node.report`. Keep the two returned secrets in a service credential
   manager. Only their non-secret IDs belong in the registration.
3. Plan and apply `node.register` as the operator. Supply `network_id`, a unique
   `name`, the existing `environment`, `enrollment_id`, `credential_id` for the
   regular identity, `capacity`, optional `headroom`, and `ports` as disjoint
   inclusive intervals. A pending host cannot receive placements. Control
   consumes the bootstrap binding on `node.enroll`. Only the regular identity
   can fetch work, download assigned artifacts and report observations.
   Existing direct registrations can run without a bootstrap credential.
4. Create a private directory owned by the service account with Unix mode
   `0700`. Put the following in `node.toml`, replacing the two placeholders
   with the network and registered node IDs. The supervision table shows
   defaults. Omit optional labels, link capacity or cgroup delegation when
   unknown.

```toml
network_id = "<network-id>"
node_id = "<node-id>"
environment = "dev"
labels = ["local"]
# network_mbps = 1000
# cgroup_root = "<absolute delegated cgroup v2 directory>"

[supervision]
startup_ms = 60000
grace_ms = 15000
backoff_ms = 1000
restart_limit = 3
log_bytes = 1048576
```

5. Inject the regular secret as `ATOLL_NODE_TOKEN` and the bootstrap secret
   as `ATOLL_ENROLLMENT_TOKEN` into the service environment. Run the command
   below. Remove the bootstrap secret from the service environment after
   activation. Subsequent runs need only the regular identity.

```sh
atoll node run --control http://localhost:8080 --data-dir ./node-data
```

The agent first tries the regular identity. If the registration is pending,
it redeems the bootstrap binding, then polls again as the node. Restarting
after a lost activation response therefore works. Wrong or revoked credentials
cannot authorize work. The root locks out concurrent agents and records the
control origin, network, host and environment in `identity.json`. Reuse the
same origin spelling. No bearer secret is written there or passed to children.

The staff member who issued a regular node token can use `token.rotate`
with its `token_id` to replace the bearer without changing the registration.
Update `ATOLL_NODE_TOKEN` and restart the agent. The previous bearer stops
working at commit. A bundled node gets a fresh bearer on each launch.

## Service secrets

Only a node bound to the group's deployment environment can start a template
that names secrets. The agent calls `node.secrets` under `node.assignments`
after preparing the artifacts and rechecking the assignment. The response
goes through standard input to the detached monitor and then to the server.
The launch record retains only names. The monitor masks exact values in
child logs, including matches split across reads. Neither pipe protects
against a compromised host or a server that deliberately exports its input.
The heartbeat says `service_secrets` if the agent can do this. A node without it
cannot take a template with secrets. The signal covers the agent only: an older
server executable that the template pins can still reject the startup message.
Use TLS for a remote control connection and restrict access to the host.
See [service secrets](../../docs/guide/game-rules.md#give-a-game-a-service-secret)
for rotation, deletion and stale generations.

## Launch and recovery

The [template workflow](../atoll-control/README.md) expects pins for the
server executable and UTF-8 TOML containing a `[server]` table. Publishing
those pins alone cannot supply the files to a remote node. The node polls
the v1 operation API about once per second and retries transient failures
with a delay of up to 15 seconds. It starts with a full snapshot on every
restart. A saved cursor fences rollback. A [restore](../../docs/guide/restore.md)
leaves the cursor out and the file `restored` in its place. The node then
matches its instance records with the first assignments. It removes every
ended generation, with its logs, launch record and exit receipt, except those
that control lists as started. This includes the previous generation of a
server and all generations of a stopped or failed one. The copy in the backup
stays. A generation that control lists as started, but for which the node has
no record, is recorded as ended with `monitor_lost`.
It starts nothing until every process of the restored records has ended, and
removes the file. During a control outage the node
keeps established processes running and waits for instructions before
replacing failed children.

- Each current and starting assignment counts against host headroom, memory,
  CPU and its port range. Before preparing a server, the node probes its
  assigned port. If busy, it can propose a free port from its own pool.
  Control checks for competing reservations, and the node waits for the
  updated assignment before launch. The monitor probes again before spawn.
  Another process can still take the port before the server binds it.
- The agent fetches missing direct manifest pins through `node.artifact`.
  It verifies BLAKE3 before cache publication and on reuse. A damaged cache
  entry blocks launch. Inspect the failed digest, remove that entry while the
  node is offline and use `group.reconcile` for an authorized retry. V0 moves
  each blob as one base64 JSON response. Budget transient memory for both
  encoded and decoded bytes and the client's request deadline for large pins.
  The store's default maximum is 256 MiB per object.
- The root contains `<environment>/cache/blobs/` and
  `<environment>/instances/<instance-id>/<generation>/`. The latter holds
  the rendered `atoll.toml`, launch record, monitor lock, status and logs.
  The sibling `data/` persists across generations. Forwarding, if enabled,
  reads only `data/forwarding.secret` under the instance root. See the
  [server guide](../atoll-server/README.md) for the shared file format.
  Writable worlds use the engine's writer fence. Mapless read-only and
  copy-on-write assignments use disposable generation-local terrain with
  chunk saving disabled. Explicit map pins fail closed until there is a
  validated snapshot materializer. The server verifies any required Kraken
  release against its provisioned cache before becoming ready.
- An exclusive monitor lock and durable claim precede child launch. PID,
  parent PID, process start time, instance, generation and port are checked
  on adoption. Only the monitor signals its own unreaped child. A stale PID
  never authorizes a signal. The server inherits a locked `server.lock` at
  spawn, so the OS releases that lease only after the whole server process
  tree has exited, even if the monitor dies first. If the monitor dies
  without an exit receipt, the health sample loses liveness and readiness
  and the generation stays claimed. Other verified siblings remain
  supervised. Once neither lock is held and no live process matches the
  recorded PID and start time, the agent records `monitor_lost`, reports the
  generation failed and requests a replacement. Records from monitors
  without the lease rely on the recorded PID and start time alone.
  [`orphans`](src/lib.rs) names any surviving process, and `atoll up` prints
  it with instructions. Stop that process to continue. When using a service
  manager, preserve the monitors' process groups on agent restart.
- The monitor opens a private loopback endpoint for each launch. It passes
  the endpoint, a single-use random credential and the required runtime
  settings through the child's standard input. Registration expires after
  ten seconds or the startup budget, whichever comes first. The monitor
  validates protocol version, instance, generation and Java port before
  closing the registration listener. Further reports and commands use that
  connection. No credential appears in arguments, environment or files.
  See [the runtime protocol](src/runtime.rs).
- The monitor offers saved console commands in order. If it cannot read
  a command, later ones wait until the read succeeds or the file expires.
  Commands expire 60 seconds after acceptance. A full queue or a failed
  write can still prevent delivery.
- Readiness requires authenticated registration, matching capabilities,
  release and limits, at least two completed ticks and a successful TCP
  probe of the assigned Java endpoint. Logs have no effect on readiness.
  Losing the probe, connection or tick progress withdraws local readiness.
  After startup, five seconds without a healthy probe normally ends the
  process. When an updated writable server announces a periodic checkpoint
  to an updated monitor, stalled ticks withdraw readiness after two seconds
  but the monitor allows up to 60 seconds from the last advancing tick.
  Repeated reports of the same tick cannot extend that deadline. A lost
  connection gets no extra time. Startup and shutdown keep their own
  deadlines. Combine the current assignment and fresh node health with
  [the routing check](../atoll-control/src/health.rs) before offering seats.
- Drain and stop withdraw capacity and return a drain instruction on the
  runtime link. The child closes admission, allows connected players to
  leave, then shuts down and acknowledges the verified checkpoint or
  discard. Players have until three seconds before `grace_ms`. The monitor enforces `grace_ms` from its first stop observation
  even when the runtime stalls. It kills only its own child and waits for
  exit. The exit code or signal, last runtime sample and drain and save
  acknowledgements survive agent restarts in `status.json`. A forced stop
  without a checkpoint receipt leaves durability unconfirmed.
- A crash report withdraws readiness and requests a fresh generation in the
  same transaction. Control rechecks startup capacity and cordoning.
  A retry normally keeps the port. If the monitor reported `port_busy`,
  control can assign a spare on that node, up to three times in a row. These
  tries are no retries: they neither need nor use up `restart_limit`. The
  replacement server of a rollout gets them as well, and only while it has
  not started. Every other failure of it still follows the rollback rules,
  and so does every failure of a canary. Retries and other ports wait one,
  two and four seconds by default, doubling from `backoff_ms` up to one
  minute. Control allows at most eight retries. A server that has been ready
  for ten minutes without a break has all its retries again.
  Exhaustion, a cordon, insufficient startup capacity or a bad pin
  leaves the replica failed. Inspect `instance.list`, fix the cause and
  apply `group.reconcile` to restore desired capacity. Scale to zero to
  retire a group. Stopping the agent alone preserves its games.

## Resource enforcement and observations

| Host | Enforcement |
| --- | --- |
| All supported hosts | Reserve startup and steady resources. Cap each simulation, compute, generation and chunk I/O pool at the smaller of available parallelism and the steady CPU budget rounded up to whole cores, with a minimum of one. Bound Tokio and Rayon through worker-count environment variables. |
| Linux with delegated cgroup v2 | Configure an absolute `cgroup_root` with CPU, memory and PIDs controllers delegated to the service account. A helper joins a fresh leaf before executing server code. Set `cpu.max` and `memory.max` at startup and reduce them to steady limits on readiness. Set `pids.max` to 64 plus 16 per allowed core. Missing controllers or failed writes block launch. |
| macOS and Linux without delegation | Reservations and worker limits apply. Kernel CPU, resident memory and process-count caps are unavailable in this mode. A structured warning and `limits_enforced = false` expose this. |

On Linux, managed `dev` servers use Landlock when the kernel supports it,
independently of cgroups. The child can read and write its generation and
instance data directories. Its temporary files stay in the generation
directory. It can read the executable, system libraries and selected process
and CPU statistics. Only the bundled runtime gets read access to the node's
forwarding key. The server cannot create symlinks. A failure to install
available rules stops launch.

On all hosts the node checks the generation and data trees before staging
a dev instance. Remove symbolic links and special files from those trees.
Unix hosts also reject hard-linked files.

Use separate OS accounts, private roots, node credentials and reservations
for development and production, even on a shared machine. macOS and Linux
without Landlock rely on those account permissions. Older Linux kernels
may enforce only part of the rules, including less protection against
truncation. Landlock leaves network access and some metadata operations
unrestricted. Native execution trusts the operator who publishes the
executable. Use independently isolated hosts for untrusted code.

Read `node.health` with `network.read` and the network and node IDs. The
agent sends observations after transitions, on occupancy changes and about
every ten seconds.
Control retains the latest sample in each of 30 rotating ten-second slots.
It includes host CPU, memory, disk, Linux I/O pressure where available, up
to 256 cached digests and up to 1024 process samples, subject to the API's
request size limit. Samples include RSS, CPU, readiness, enforcement status
and the [runtime observation](../atoll-control/src/runtime.rs). The
observation includes connection and participant counts, TPS in thousandths,
tick timings, missed deadlines, entities, chunk and network queue pressure.
Check sample timestamps for staleness. Heartbeats cannot allocate seats.
Transition history and terminal outcomes are in `instance.list`.

Each output stream keeps a current log and one rotated file. A new launch
keeps the previous generation for diagnosis and prunes older confirmed exits.
The first match after a [restore](#launch-and-recovery) removes the previous
generation too. Rotation counts and log errors appear in `status.json` and
health samples. Protect raw child output as private operational data.
Structured agent events contain operation ID, generation, instance, template
revision and diagnostic codes. Raw child output stays on the node.

## Verification

Run `cargo test -p atoll-node`. The [acceptance binary](tests/supervision.rs)
hosts an authenticated control API and runs a [test child](tests/fixture/mod.rs)
as a separate native process. The suite needs no engine build or external
service. Live cgroup enforcement additionally needs a delegated Linux host.
