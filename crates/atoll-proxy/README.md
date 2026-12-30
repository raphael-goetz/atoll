# Atoll proxy

The proxy answers Java status on its own and uses the
[compiled routing policy](../atoll-routing/src/lib.rs) for login, reconnect,
directed moves, fallback and retries from limbo. With no available
backend it can hold the player in a built-in spectator world. The pinned release
is Java **26.4.1**, protocol **779**. Other versions can ping and receive a
client-localized version message at login. See [the wire adapter](../atoll-wire/src/edge.rs)
and [the generated pin](../../vendor/pumpkin/crates/pumpkin-data/src/generated/game_version.rs).

## Run a local pair

Copy [atoll.example.toml](atoll.example.toml) to `atoll.toml` in the
repository root. Both programs read that file by default. From that directory,
create the key once and start the backend.

```sh
cargo run --locked -p atoll-proxy -- --generate-secret
cargo run --locked -p atoll-server
```

Wait for the Java listener to be ready, then run the proxy in a second terminal.

```sh
cargo run --locked -p atoll-proxy
```

Join `localhost:25565` in Java Edition. The backend uses port 25566.
Both commands accept `--config PATH`. Relative paths are resolved from the
working directory. Use Ctrl-C to stop the proxy and its connections.

The generator creates a private file with 32 random bytes encoded as hex
and refuses to overwrite a file. On Unix its mode is 0600. Protect the file
with operating system permissions and keep it out of version control. Both
processes load it at startup. Rotate it by replacing both copies together
and restarting. The default example stores runtime state under `data/`.

## Configuration

| Setting | Meaning |
| --- | --- |
| `proxy.listen` | Numeric socket address or `localhost:PORT` for IPv4 loopback. Only online mode with the pinned exchange can listen publicly. |
| `proxy.motd`, `proxy.max_players` | Plain display text and advertised maximum. Standalone status counts local sessions that finished configuration. Cluster status uses the last confirmed global aggregate. |
| `proxy.online_mode` | Defaults to true. False accepts unverified names on loopback, derives offline UUIDs, skips encryption and emits a warning. Use only for local development. |
| `proxy.compression_threshold` | Byte threshold on the client link. The default is 256. Zero compresses every packet. Use -1 to disable. |
| `proxy.backend_compression` | Request the client threshold from compatible Atoll backends during v4 forwarding. Defaults to false. |
| `proxy.login_timeout_ms` | Deadline for handshake, authentication, backend connection and configuration. Default 10000, range 1–120000. With packs enabled, admitted clients get the additional pack budget during configuration. A login waits for the end of the same player's previous connection for at most a quarter of this time, and never longer than 3 s. The time it waited is added to the deadline. |
| `proxy.max_connections` | Hard concurrent socket session limit including incomplete logins and status. Default 512, range 1–65536. |
| `proxy.switch_staff` | List of UUID strings authorized for `/server` and `/send`. Empty by default. Offline loopback identities are unverified and suitable only for tests. |
| `proxy.secret_file`, `server.forwarding.secret_file` | Same single-line UTF-8 key, 32–4096 bytes excluding a final line ending. |
| `server.forwarding.trusted_proxies` | Nonempty list of trusted TCP source addresses or the fixed IPv4 loopback alias `localhost`. All other peers are dropped before handshake. |

The proxy waits for a local command handler for up to three seconds or a
quarter of `proxy.login_timeout_ms`, whichever is shorter. A timeout keeps
the command local. Work already started can finish later, so check the
result before trying again.

Each `[[backends]]` entry sets `replica`, a positive `generation`, `endpoint`,
`ready`, `capacity` and `connections`. A static ready entry is an operator's
assertion that registration, reachability and engine readiness are satisfied.
Use a new generation after replacement. Missing occupancy means unknown,
so set `connections = 0` for an empty backend. Optional fields are
`lease_until` (Unix seconds), `phase`, `release`, `capabilities` (strings),
`participant_limit`, `participants`, `spectator_limit`, `weight`, `pending`
and `spectator_pending`. For a managed
backend, supply the control directory's `group` and `instance` IDs together.
The group ID is authoritative for both routing and network sanctions.
A standalone backend without these IDs can use `routing_group` to name
its group for routing.
Lobby selection uses weighted utilization including pending seats. Game
selection favors the fullest eligible waiting game that fits the request.
The stable replica ID breaks ties. An active role limit requires a known
participant count. The spectator count is total connections less participants.
Static counts describe players and holds outside the admission authority. Set
`draining = true` to refuse new connections while allowing current players
to finish. The proxy also excludes the phase `draining`, unready or expired
replicas, `online = false`, `blocked = true`, `failed = true`,
unknown or exhausted capacity and a mismatched `protocol` (defaults
to 779). Set `lobby = false` on game servers to exclude them from automatic
fallback and placement from limbo. Static entries default to lobby eligibility.

[BackendDirectory](src/directory.rs) exposes immutable snapshots. A control
plane publishes the directory and policy together via `Snapshot::with_policy`
and `DirectoryPublisher`. The latter reports policy changes in structured
logs. `Snapshot::policy_revision` and `Proxy::routing_revision` expose the
current policy revision. New decisions use the latest complete view.
Established play continues across policy changes. The proxy rejects stale
revisions and generations, rechecks eligibility and the selected generation
before forwarding and suspends new assignments if the publisher disappears.
Managed heartbeats include established sessions. The authority combines
them with confirmed occupancy and counts pending seats separately. The
standalone process loads a static list at startup.

The virtual host can match a rule but never supplies a network endpoint.
`Proxy::with_routing_context` supplies effective permissions, player and party
state, size, phase and release pins from a trusted local snapshot.
Configured switch staff receive the `proxy.switch` routing permission.
The listener classifies a return within 30 seconds of a confirmed disconnect
as a reconnect, retaining at most 4,096 recent disconnects. A live grant
from the authority also identifies a returning player on a different listener.
Both paths require fresh admission checks.

## Seat reservations

`atoll up` injects the network's durable
[admission authority](../atoll-control/src/admission.rs). Embedders can pass
clones of one authority to several listeners with `Proxy::with_authority`.
The standalone default has an in-memory authority for one listener. Independent
standalone processes do not share capacity. `proxy.max_players` affects only
the server list. `proxy.max_connections` also limits sockets still awaiting
login. The [global and destination limits](../atoll-control/README.md) govern
actual placements. A standalone embedder setting a global limit should call
`Authority::publish_directory` with the full directory so that even external
players on replicas the listener has yet to visit count toward that limit.

The [admission path](src/routing.rs) checks sanctions, the current routing
policy and any installed access policy before reserving. It ranks candidates
using an overlay of occupied and held seats. If another edge claims the final
seat after ranking, the proxy records the reason and tries the next eligible
candidate with the same request ID. The trusted routing state `spectator`
requires `network.spectate` and consumes a spectator seat and a connection.
A party size alone cannot claim seats for unnamed players. Use
`Authority::reserve_party` with the full verified roster and membership revision.

For managed backends, [placement](src/placement.rs) presents the claim on
the backend socket using the [authenticated handoff](../atoll-control/src/handoff.rs).
The proxy redeems it before Java login. The [session](src/session.rs)
relays play while awaiting the runtime's acknowledgement of the named
player's world load. The proxy confirms the seat under the new session
epoch, acknowledges the runtime and publishes the destination. A standalone
Velocity backend has no managed callback. Its admission barrier is Join Game.
The [seat guard](src/seats.rs) releases failed placements and reconciles a
lost acknowledgement by reservation ID before retrying.

On edge loss the authority protects a confirmed seat for the configured
reconnect window. An authenticated return first attempts that generation.
If the grant fails revalidation the proxy falls back to an eligible lobby
or authorized limbo. A known kick, backend failure or switch releases its
previous seat. An unavailable authority prevents new ownership and
commitments. Existing play continues while the authority reconciles.
After a store failure the listener retries departures by claim, preserving
the original edge loss time. It resumes admission automatically only when
its live inventory matches every confirmed attachment and no arrival is
uncertain. Explicit suspension requires an explicit resume. For several
listeners, a trusted control host can collect `SwitchHandle::occupied()`
from each surviving listener and pass the combined inventory to
`Authority::resume`. The claims include private identity bindings. Keep
them out of logs and operator views.

## Resource packs

For the bundled network see [offering a release with
`atoll up`](../../docs/architecture/pack-hosting.md). The optional
`--lobby-pack` selection is scoped to the bundled lobby. There it replaces
the pack of the release the server runs. It uses the ordinary seat deadline
and leaves the runtime pin as it is.

For a release pin with pack delivery enabled, the authority adds the pack
timeout to the arrival hold once, rounded up to whole seconds and capped by
the request replay window. The proxy and managed runtime receive the same
immutable deadline before forwarding. Client progress cannot extend it.
The proxy withholds Finish Configuration until required layers are applied
and confirms occupancy after the normal arrival checks. Declines, failures,
timeouts and disconnects during configuration retire the pending claim.
A failed live replacement sends the player to limbo and releases the
previous seat without a reconnect grant.

For the standalone pair, [stage and publish](../atoll-pack/README.md) a Java
26.4.1 release, close the publishing store and enable the commented `[packs]`
table in [the example](atoll.example.toml). Use the same catalog directory
and authorized scope as the publisher. Set `release` on each participating
backend to its published `rel_…` ID. The proxy opens the catalog exclusively
and serves the [public ZIP route](../atoll-api/src/packs.rs) at `packs.listen`.
Use an externally reachable HTTPS `public_base` behind a reverse proxy for
remote players. The loopback example only works for local clients.

An embedding process can share its existing store and HTTP listener. Pass
`PackConfig::new(PackHost::new(store.clone()), scope, public_base)` to
[`Proxy::with_packs`](src/packs.rs) before serving. Use the same trusted
public base on the HTTP host. Without pack delivery enabled, a directory
release is only a routing constraint. With delivery enabled, an absent pin
selects vanilla and an unavailable pin blocks entry. Keep backend-managed
pack pushes disabled. The proxy owns the stack and treats a competing
backend push or removal as a protocol failure.

The [configuration exchange](src/configuration.rs) registers the stack after
admission and sends the offers alongside the normal Known Packs exchange.
It preserves the [lobby's precomputed registry and tag frames](../../vendor/pumpkin/crates/pumpkin-core/src/net/java/login/known_packs.rs)
and waits for every required load before sending Finish. Acceptance and
download reports are progress. A required failure or timeout sends a
client-translated disconnect. `packs.timeout_ms` defaults to 20000 and
accepts 1–25000, below the backend's pending-connection idle timeout.
Optional layers use vanilla fallbacks until usable.

For live delivery, publish the artifacts first, then update the same backend
generation's `release` with `DirectoryPublisher::replace`. A custom directory
can implement `BackendDirectory::pack_updates` with the same snapshot feed.
Each viewer keeps confirmed identical layers in order. Changed layers are
withdrawn top-down. Every connection offers the same layer under the same UUID
first, and another one if it returns to a layer it had withdrawn. A failed required replacement
moves that viewer to spectator limbo without automatic retries. If limbo is
unavailable, the connection closes. Reconnect or request an authorized move
to try again. A standalone static directory takes new pins on restart.

[`PackConfig::observe`](src/packs.rs) receives responses before the gate
processes them. `Activate` occurs once per connection and release. A confirmed
rollback produces `Resume`. The [server integration](../atoll-server/README.md#pack-dependent-content)
receives the current visibility revision before its configuration acknowledgement
and on each change in play. Reserve `atoll:pack_gate` on both packet tables,
require trusted forwarding and protect the backend link. Never accept a gate
from an end client or log observer events.

See the [bot scenarios](../atoll-testkit/tests/all/proxy/packs.rs) and
[50-player comparison](../../docs/architecture/distros.md#step-34-proxy-lobby-joins).

## Network sanctions

The local pair runs independently until you enable the optional
`[sanctions]` table in [the example](atoll.example.toml). For a moderated
network, configure **every** proxy and [require forwarding on every
backend](../atoll-server/README.md#sanctions-on-managed-sessions). Keep the
listener in online mode for public use.

[`atoll up`](../atoll/src/up.rs) automatically mounts the authority on the
loopback management listener and enrolls its bundled proxy with a fresh
in-memory credential on each start. The proxy keeps its cursor and policy
under `proxy/sanctions` in the control data directory and uses a ten-second
freshness window. When a bootstrap owner exists and the network has no
moderation policy, [setup](../atoll/src/up/seed.rs) enables that owner's
network-wide sanctions on individual players. Existing policy is preserved.
The following manual steps apply to separately hosted proxies.

1. In the control host, configure [staff authority and sanction
   operations](../atoll-moderation/README.md#configure-staff-authority).
   Use [`token.create`](../atoll-ops/src/auth.rs) to issue an expiring
   `server` credential per proxy with `Scope::Network(network)` and
   `moderation.read`. Store the returned secret in the proxy's `token_file`.
   Register its **token ID** against the trusted proxy instance ID in a
   `BTreeMap<TokenId, InstanceId>`.
2. Merge [`atoll_proxy::sanctions::authority(store, network, bindings)`](src/sanctions/authority.rs)
   into the control host's root Axum router. It serves `POST /sanctions`
   using the same store and network as the operations. Bind this route to
   loopback or protect it with TLS. Set `endpoint` to the HTTPS origin,
   without a path, query or credentials. Plain HTTP requires a numeric
   loopback address. The [integration tests](../atoll-testkit/tests/all/proxy/sanctions.rs)
   show credential issuance and router setup.
3. Give each proxy its own writable `data_dir`. Preserve the directory across
   restarts and limit access to the proxy account. The cache contains
   restricted policy data, one-shot delivery claims and a replay cursor.
   Keep both credential files outside it. Use the same `address_key_file`
   contents on every edge and when computing
   [address selectors](../atoll-moderation/src/policy.rs). Generate 32
   random bytes and encode them as 64 hex digits. Keep this key separate
   from the forwarding secret. The [launcher](src/main.rs) reads each
   credential as a single line at startup.
4. Set `network` to the authority's network ID. Supply the control directory's
   `group` and `instance` IDs on every `[[backends]]` entry for destination
   checks. Set `freshness_ms` to the maximum age of a verified policy view
   in milliseconds, at least 100. A shorter window limits the time an
   isolated edge can admit players against an old view.

The [command gate](src/commands.rs) checks ordinary chat, slash commands in
chat, and signed and unsigned command packets. Direct and reply aliases use
`direct`, including `msg`, `tell`, `w`, `reply`, `r`, `dm` and `whisper`.
`say`, `me` and `tellraw` use `public`. `teammsg` and `tm` use `team`.
`party chat`, `partychat` and `pc` use `party`. `clan chat`, `clanchat` and
`cc` use `clan`. Confinement preserves the bare `/help` route. A wrapper
such as `execute run` never receives the help exception.

List each custom command and alias in `[sanctions.channels]`, keyed by
lowercase command name without the slash. Map aliases to the same canonical
channel used in sanction decisions. A namespaced key takes priority over an
unqualified alias. Built-in mappings are reserved. These entries classify
existing commands. They do not install commands on a backend.

An embedding host can call [`Proxy::with_sanctions`](src/sanctions/mod.rs)
and retain `Proxy::sanctions()` before serving. Its `cursor()` reports the
last durable position. Its `status()` distinguishes synchronized, disconnected
within the freshness window, catching up and stale. The edge resumes from
the cursor after reconnect and repairs gaps before reporting synchronization.
Existing sessions retain cached restrictions with local start and expiry
times during an outage. A gap or stale policy blocks new admissions and moves.
If the session authority is unavailable, the proxy cannot establish fresh
ownership even within the grace period. A cached identity can still receive
the applicable denial explanation. A restarted authority requires a fresh
login before a player can transfer. A lost disconnect report can leave
the registry showing the previous session until the next login. A newer
login fences transfers from the previous epoch but does not close an older
socket on another proxy. Both sockets still enforce the feed.

### Admission and live delivery

The [authority](src/sanctions/authority.rs) checks the enrolled credential,
audience, grant and network on each request and checks authorization again
before returning a feed page. An idle long poll ends with an authoritative
read. On a gap or privacy reset, admissions remain fenced until the proxy
can durably install a complete snapshot. The application stores each edge
database under `data_dir/sanctions`. A monitoring handle can outlive the
listener without keeping that database open. After cancelling a listener
in process, await `EdgeStatus::closed()` before reusing its directory.

After Java authentication the authority registers the player at the proxy
holding area to resolve their network-local reference. The proxy uses its
own instance ID for that area and the same ULID with a group prefix for
its group. Reserve those IDs for the proxy. The authority confirms the
owning epoch and returns a journal position before placement. The proxy
waits for that position, checks every candidate before taking capacity and
checks again before forwarding identity, finishing configuration and
exposing the play login. Each confirmed backend attachment rotates the
epoch. A native Transfer handshake requires fresh account authentication
and ordinary admission. It grants no reservation or cookie-based access.

The [socket monitor](src/sanctions/gate.rs) runs through backend switches
and fallback. It responds to journal changes and rechecks timers every
250 ms. Only the matching epoch can receive a kick. A blocked message is
never forwarded. During a switch the proxy keeps the most recent pending
mute notice until play resumes. Login refusals use the locale cached at login
or arrival. A language change during play takes effect here only on the next
arrival. Without a cached locale the listener uses the recorded network
default before client settings arrive. The recent identity cache is
memory-only, holds at most 4,096 entries and clears on snapshot repair.

### Appeals in game

`/appeal <reason>` appeals the newest active sanction that accepts an
appeal, `/appeal <sanction> <reason>` a specific one and `/appeal status`
lists the player's sanctions with each appeal's outcome. The
[session hook](src/session.rs) hands the command to the
[gate](src/sanctions/gate.rs) before the sanction check, so it works while
the player is muted or confined. The [authority](src/sanctions/authority/appeal.rs)
resolves the player from the owning session epoch, never from the command,
and commits the appeal with its audit row and private event in one
transaction.

With [web appeals](../../docs/guide/ban-appeals.md) enabled in `atoll up`,
the [disconnect handler](src/sanctions/refusal.rs) can add an address and
code for each direct ban. The authority checks the verified player against
the current sanction. A cached identity during an outage, a match on
someone else's address or a failed move by itself gives no code. See
[appeals](../../docs/architecture/appeals.md).

### `/play` and `/lobby` in game

The [listener](src/session/games.rs) answers `/play`, `/lobby` and `/hub` while
a player is on a server, and adds the first two to the command tree of every
server. It leaves all three alone without a control plane or when the network
sets `player_commands` to `false`, which arrives with the next survey.
A session gets 20 of them a minute and 20 completions a second. `/play` moves a
player as a menu does. [`/lobby`](src/session/lobby.rs) takes the fallback route
and keeps the old world until a lobby is ready. The authority works on four lists
of games at a time and refuses more with status 429, so a crowd in the lobby
cannot hold up logins.

### Support in game

`/support` runs in the same place, so it also works while muted or confined.
A session can use it ten times a minute. More never leaves the proxy.
The [authority](src/sanctions/authority/support.rs) stores the message before
the player is told that it was sent. The
[delivery worker](src/sanctions/support.rs) asks for the queued replies of the
players on this proxy, writes each line and then acknowledges it. If it stops
in between, the line is shown again. See [live support](../../docs/guide/support.md).

### Measurements

| Listener metric | Meaning |
| --- | --- |
| `atoll_proxy_sanction_feed_lag` | Last observed network head minus durable cursor, in revisions |
| `atoll_proxy_sanction_cache_age_seconds` | Elapsed time since the authority observed the last complete view |
| `atoll_proxy_sanction_synchronized` | One while caught up, connected and fresh, zero otherwise |
| `atoll_proxy_sanction_disconnect_seconds` | Time from the latest blocking decision's issuance to the edge disconnect attempt, including any scheduled delay |

Age and lag are unknown before the first corresponding observation.
Clock-based latency requires synchronized clocks. The histogram uses
issuance times received with pages or snapshots in this process. The
[socket benchmark](../atoll-testkit/tests/all/proxy/sanctions.rs) independently
measures the client receiving the disconnect and waits for both durable
cursors on every trial. Run it with the following command.

```sh
cargo test -p atoll-testkit --test all proxy::sanctions::live_ban_p99_across_two_proxies -- --ignored --nocapture
```

The step 82B run used the default test profile on one machine, with an
embedded control store, two loopback proxies with separate on-disk caches
and one forwarded Pumpkin lobby. Each of 100 sequential trials connected
a new bot, alternating proxies, then issued one ban through the operations
registry. Both proxies had to apply each decision and the bot had to receive
the expected Java disconnect. All 200 cursor checks and 100 disconnects
completed. Each row uses the 50th and 99th ordered samples.

| Interval | p50 | p99 | Maximum |
| --- | ---: | ---: | ---: |
| Recorded decision to Java disconnect | 13.584 ms | 35.629 ms | 42.274 ms |
| Start of apply to both durable cursors and Java disconnect | 18.188 ms | 38.541 ms | 44.410 ms |

Both intervals must stay below one second at p99. The second includes
operation execution and polling for the last durable cursor. Rerun under
the intended network latency and concurrent load before sizing a deployment.

## Multiple proxy processes

Use one [cluster authority](src/sanctions/authority/cluster.rs) per network.
Each independent listener uses its own edge credential, cache directory and
proxy instance ID. The control process owns the only writable store. The
listeners share the directory, routing policy, player registry, queues, seat
ledger and replay receipts through authenticated HTTP. They can run on separate
hosts. Use loopback or TLS and the same trusted forwarding configuration as
for [network sanctions](#network-sanctions).

1. Build the [managed seat authority](../atoll-control/src/admission.rs)
   from the same store and network. Feed a `LiveDirectory` from trusted
   control snapshots. Include each replica's group, instance, endpoint,
   generation, occupancy and lease. Advance the directory revision on every
   policy or replica change.
2. On a blocking worker, call
   `sanctions::cluster_authority(auth.clone(), store, network, bindings, seats, directory)`.
   Use the API's `Authenticator` so the listener that owns a player can
   receive the menu clicks that the node delivers to `node.live`.
   Mount the returned router at the control root, replacing the plain
   sanctions router. Hold onto its `ClusterHandle`. Enroll a separate
   network-scoped server credential per listener as described above.
3. Set `cluster = true` in the proxy's `[sanctions]` section. Omit
   `[[backends]]`. An embedding can call `Proxy::with_cluster().await`
   after `with_sanctions`. The first full snapshot is required before
   serving clients. Mismatched listener and authority modes refuse login.
4. Read `ClusterHandle::counts()` on the control host to distinguish
   connecting, queued and playing accounts. One player counts once during
   a move. The fenced count is a subset of those states. Java status shows
   the last synchronized total, including queued and connecting players.
   The advertised maximum is still configured on each listener.

The control host serializes ownership and seat operations. A duplicate
login cannot displace an existing owner. With `cluster = true`, a player who
reconnects at once can still be refused once: their login waits until the
proxy has ended the old session, but the control host may not have received
that disconnect yet. The next attempt normally works. The lease binds the proxy, player
and session epoch. A transfer changes the epoch. Delayed commands, renewals
and disconnects cannot change its replacement. The trusted edge supplies
verified routing permissions and matchmaking facts. The host resolves
candidate identity and capacity in its own directory, applies its current
policy and checks managed sanctions and session ownership at the writer.

Upgrade the authority and its listeners together. Before registering a
login, the listener obtains an attempt ID from the authority. Only that
listener can retry the registration or cancel it by ID if the answer is
lost. The ID becomes the first session epoch. It cannot cancel a later
visit or a move to a server. A lost migration answer is cancelled because
its cookie can only be used once.

Each listener normally reports confirmed inventory once per second in
batches of 64. An idle listener sends an empty inventory so that the
authority can reconcile the seat ledger after a storage failure.
Admission stops locally after a failed authority exchange.
After 12 seconds without renewal the authority fences new commitments
network-wide, retaining established sockets and their seats. An initial
configuration can take up to 150 seconds before its first confirmed report.
Reconnection requires the same credential, epoch and occupied reservation.
A directory revision gap installs the next complete snapshot. Older
revisions and generations cannot replace the current view.

A coordinator restart restores live handles and managed claims from the
store in a fenced state. A timeout alone cannot release an isolated
player. If an edge has permanently stopped, independently verify all of
its sockets have closed, revoke its server token, then invoke
`ClusterHandle::retire_listener(proxy)` to retire the exact remaining
claims. Provision a replacement with a new binding. Never use the
single-listener `recover_local_edge` shortcut on a shared installation.
A standalone admission authority is useful in tests and does not persist
seat history across a coordinator process restart.

See the [ownership and recovery tests](src/sanctions/authority/cluster/tests.rs)
and [two-listener Java test](../atoll-testkit/tests/all/proxy/sanctions.rs).

## Player social commands

Listeners with the [authenticated edge](#network-sanctions) consume these
unsigned commands after the live moderation check. The built-in proxy uses
its private loopback authority. Standalone listeners without that authority
leave commands to the backend. Use verified online accounts in production.

| Command | Effect |
| --- | --- |
| `/friend list` | Show visible contacts, pending requests and the player's own blocks. |
| `/friend lookup <name>` | Show coarse presence when the player is visible. |
| `/friend <request\|accept\|refuse\|remove\|block\|unblock> <name>` | Change a relationship. Remove can withdraw an outgoing request. |
| `/party create`, `/party list`, `/party leave`, `/party disband` | Manage membership and inspect the filtered roster and outstanding offers. |
| `/party <invite\|kick\|transfer\|mute\|unmute> <name>` | As leader, manage invitations, membership and party-local mutes. |
| `/party <accept\|decline\|revoke> <invitation>` | Use the exact ID shown in the notice or party list. Only the leader can revoke. |
| `/privacy <presence\|requests\|invites\|messages\|follow> <everyone\|friends\|nobody>` | Change one visibility setting. Follow controls who may follow this leader. |

A sender and recipient must be mutually visible. Invitations and automatic
following default to friends. Refusals give the same answer for a missing,
blocked or concealed contact. With [chat dispatch](#chat-channels-and-reports)
the listener also routes party chat. See the [social policy](../atoll-social/README.md)
for invitation expiry, capacity and reconnect grace.

The listener checks inboxes in batches of at most 64 confirmed sessions once
per second. An unchanged network revision skips projection work. A periodic
full refresh handles timed policy changes. Notices are private and deduplicated
on the connection. A follower can move only from a hub or waiting game to
another eligible destination listed by this listener. Queue tickets,
spectators and active matches are left in place. The proxy attempts one move
per leader epoch, with ordinary policy and seat reservation checks. A failed
preparation leaves the original socket in play. A stale party or leader after
configuration starts fences the final transfer.

## Chat channels and reports

`atoll up` and the proxy binary with `[sanctions]` enabled both dispatch
chat. The static proxy without an authority keeps its raw relay. For an embedded listener, call
`Proxy::with_chat(network, configuration)` after `with_sanctions`. The proxy
checks for newer committed revisions before serving Java and follows
`chat.config.update` on its authenticated network. A failed refresh suspends
dispatch until the policy is current. Public chat and the chat commands below
pass the live moderation check, then the [chat pipeline](../../docs/architecture/chat.md#listener-dispatch)
with its filters, quotas and delivery records. Backends never receive them.

| Command | Effect |
| --- | --- |
| Plain chat | Players on the same backend |
| `/g <text>`, `/global <text>` | Every player on this listener |
| `/msg <player> <text>`, `/w`, `/tell`, `/dm`, `/whisper` | One contact who accepts messages |
| `/r <text>`, `/reply <text>` | Last successful direct partner, after a fresh audience check |
| `/pc <text>`, `/partychat <text>`, `/party chat <text>` | The sender's party members on this listener |
| `/sc <text>`, `/staffchat <text>` | Staff listed in `switch_staff` |
| `/report <player> <reason>` | Open or join a [case](../../docs/architecture/cases.md) with preserved public messages |

The authority checks blocks, visibility, private message preferences and
party mutes for the current session. Fan-out stays on the local listener.
The listener drops client signatures and delivers unsigned chat, so chat keeps
working across switches without forwarding a signature that no longer
verifies. `Proxy::chat` returns a handle with recent delivery records and the
evidence buffers for the audited registry.

## Switching and recovery

Authorized staff can use `/server <replica>` for themselves or
`/send <player> <replica>` for another connected player. These are unsigned
Java commands. Only configured UUIDs can move players. An embedding runtime
can retain `let switches = proxy.switches();` before calling `serve`, then
await `switches.switch(player_uuid, "lobby")`. This is a trusted Rust handle.
The caller authorizes the requester. Requests address the current connection
and have one queue slot per player. Completion means the proxy delivered
the destination's play login. Every destination gets a fresh policy check.
The same handle provides `quick_join`, `party_move` and `follow` for
authorized moves. Each call checks one player's destination.

`SwitchHandle::request_move` accepts a
[`MoveRequest`](../atoll-types/src/social/policy.rs) for an instance, a
group, or a party leader on this listener. Its trusted resolver must
revalidate the requester, session epochs, membership revision and visibility
from current local data. The proxy checks the confirmed destination again
before dialing and cutover. Hidden and absent leaders both return
`Unavailable`. A changed destination invalidates a pending follow.
For a retryable caller, `SwitchHandle::request_move_with_id` takes the
same inputs and an explicit request ID. Reuse that ID if a reply is lost
to prevent a second switch.

The [session owner](src/session.rs) keeps the original connection playing
through forwarding and the first valid configuration frame. A refusal or
timeout here leaves the current world intact. The proxy sends Start
Configuration and waits for the client's play acknowledgement before switching
packet tables. No later packets from the previous backend reach the client.

The [configuration exchange](src/configuration.rs) consumes the saved opener
once (at most 1 MiB) and permits one KnownPacks exchange. One early reply
of up to 64 KiB can wait for its matching request. Pumpkin emits
registries and tags together. The proxy stages that tail until Finish, up
to 256 packets and 4 MiB, so incomplete registry sets can be discarded.
A configuration ping and matching pong drain stale replies on recovery.
Pumpkin can broadcast to a player between [admission and world spawn](../../vendor/pumpkin/crates/pumpkin-core/src/lib.rs).
The proxy holds up to 32 such play packets (1 MiB total) and delivers
them in order immediately after Join Game.
A failure after the client's Finish acknowledgement gets an interim play
join before another Start Configuration. A client that fails to acknowledge
a requested transition is disconnected because its protocol state is unknown.

The [wire adapter](../atoll-wire/src/switch.rs) retains the latest client
settings, brand, up to 128 plugin channels and an unexpired chat-session
announcement. The proxy restores settings and brand in configuration, then
registers the active channels in play, where [Pumpkin installs them](../../vendor/pumpkin/crates/pumpkin-core/src/net/java/mod.rs).
Play messages, signed commands and acknowledgements stay in
order on the original connection through the client's final play ACK.
Each new backend has a fresh [last-seen validator](../../vendor/pumpkin/crates/pumpkin-core/src/net/java/play/chat_ack.rs).
The proxy sends Reset Chat in configuration and restores the session key
announcement before the next play exchange. Protocol 779 has no way to import
another backend's validator or acknowledge messages on a crashed connection.
The proxy never re-signs messages or replays old messages or receipt offsets
into the new validator. With listener dispatch enabled, it sends each
acknowledgement offset to the old backend and strips command signatures.
During cutover the proxy can still forward allowed messages to the old
backend. Without listener dispatch, allowed signed commands pass through
unchanged. If a message cannot be forwarded, the proxy queues a notice
for the player. Only the latest notice survives the switch. A failed
write leaves delivery uncertain, so check before sending again.

Transport loss, interrupted configuration, the vanilla shutdown, full or
timeout translations and Pumpkin's exact shutdown text `Server stopped`
trigger fallback. In play, the arena's exact message `The match was reset or
closed.` also triggers fallback. A staff kick with either exact message is
indistinguishable from the corresponding server action.
Other kicks in an attached session reach the client verbatim. Fallback tries
at most three eligible lobbies in routing policy order, skipping failed generations.
Each preparation gets at most three seconds or one quarter of the login
deadline, whichever is shorter.

## Drain switching

During a [rolling deployment](../../docs/architecture/rollouts.md), keep
the old generation in the directory with `draining = true`. Publish healthy
destinations in the same group first. On each refresh the proxy requests
up to 32 moves for confirmed lobby sessions or waiting game sessions.
The next pass resumes after the last submission so everyone gets a turn
on a stable roster. Joins and departures can change that order.
Players with a match placement and games already in progress stay put.
Standalone replicas need a shared `routing_group` for these moves.

Each request is tied to its source claim. It passes through normal routing,
sanction checks, reservation and backend configuration on the existing
client connection. A busy session or unavailable destination can retry on
the next refresh. Watch `reservation.inspect` and the old runtime's
connection count before removing the process. The rollout controller waits
for both to clear before starting a normal surge drain.

## Built-in limbo

An empty backend list is valid. [Limbo](src/waiting.rs) shares one vanilla
registry snapshot across connections. It sends one empty spectator chunk,
starts no simulation and does not forward chat. Players receive their network or mode
waiting position in English or German and can leave with `/cancel`. The proxy
sends an immediate keepalive, checks its reply every ten seconds and updates
the displayed position when it changes. Placement retries after one second,
then after two, four and at most eight seconds. If a host installs an admission
policy it must also implement `subscribe_limbo` to allow waiting without a backend.

Players keep their resource packs in limbo if the client has confirmed
every layer, including optional ones. Otherwise the proxy removes the whole
stack on entry and retires its push IDs. When the player joins the next
server, the proxy keeps matching layers from the bottom up and removes the
rest before offering replacements. It clears the stack if the server has no pack.

The [admission authority](../atoll-control/README.md#queue-admission-and-mode-selection)
ranks attached tickets once per configured interval. The proxy batches their
readiness and lease renewals. Placement requires a valid keepalive reply and
an authorized reservation. A failed preparation keeps the original ticket.
An explicit cancellation removes it immediately. On unexpected disconnect,
the same player can reconnect within the configured grace period. A mode
room displays its population countdown and then closes its roster.

For [managed matchmaking](../atoll-control/README.md#managed-matchmaking),
a host may install `Proxy::with_match_context` before serving. The callback
receives the authenticated UUID and returns trusted team preference, rating
and measured latency at enrollment. Use a fast local snapshot. A required
measurement that is absent defers the ticket. An ordinary unranked mode
needs no callback. The virtual host selects only a published room.
Every second the proxy refreshes waiting tickets, then asks the managed
authority to advance leases. An offer is bound to the exact player, epoch,
replica generation, match and team. Normal access checks, moderation, load
proof and pack deadlines still apply to every handoff.

The proxy exports `atoll_proxy_queue_players`, `atoll_proxy_queue_oldest_seconds`,
`atoll_proxy_queue_connecting` and `atoll_proxy_queue_releases_total` without
player labels.

The [idle regression test](../atoll-testkit/tests/limbo.rs) limits resident
memory growth to 200 MiB with 200 idle bots and the proxy in the same process,
compression enabled and eight concurrent joins. It counts the client event
buffers, allocator and shared registries. It excludes kernel buffers and does
not measure peak memory during a login burst.

## Planned listener replacement

Use online authentication on both listeners, a common cluster authority and
the network's pinned pack store. The trusted control host calls
`ClusterHandle::set_destinations` with enrolled listener IDs and their public
`sanctions::Endpoint` addresses. The initial allowlist is empty. Removing
or changing an address invalidates outstanding transfers to that listener.
Backends cannot redirect the client or access the reserved `atoll:handoff`
cookie during configuration or play.

Call `SwitchHandle::start_drain` on the old listener to stop registrations and
list remaining players. Submit `migrate(player, destination, capable)` for each
confirmed session. Retry busy or preparing players while the old listener
continues serving them. A rejected request leaves that socket available.
Pass `true` only for clients known to support the pinned native Transfer
protocol. Other clients see a disconnect asking them to reconnect normally.
Sending Transfer does not prove that the destination accepted a player.
Check the new listener's identity and confirmed seat before reporting success.

The old listener sends a random 32-byte reference followed by Transfer.
The control process retains its digest and original virtual host for ten
seconds, bound to the network, account, source epoch, destination and exact
seat or waiting ticket. There is one outstanding reference per player and a
network cap of 65,536. A controller restart invalidates pending transfers.
The new listener asks for the cookie only after a fresh encrypted account
login with Transfer intent. An explicit missing cookie uses ordinary admission.
Invalid, oversized, replayed and expired responses fail closed. If the
client reaches the destination before the old listener confirms closure,
the destination retries only the explicit pending response, with bounded
backoff inside the login deadline. A lost response never triggers a replay.

The handoff does not extend the seat or queue grace period. A valid cookie
restores the original routing host. The destination checks current sanctions,
admission, directory, runtime generation, phase and release before reclaiming
a grant. An ineligible match falls back through normal lobby or waiting-room
selection. A live waiting ticket retains its order under a fresh attachment
and requires a new readiness echo. Each connection confirms its own pinned
pack stack. An application receipt on the old socket cannot unlock a world
on the new one. After a crash, control loss or a refused handoff, reconnect
normally once ownership has been reconciled.

## Authentication and network access

The proxy listens locally by default. Status requires no external calls.
Online login sends the username and session hash to Mojang's
`sessionserver.mojang.com/session/minecraft/hasJoined` via HTTPS with
rustls. Verification failure or unavailability denies access. The proxy also
connects to the configured backend and, when enabled, the sanctions
authority. It sends no external telemetry or update
checks. See [the verifier](src/auth.rs) and [server build inputs](../atoll-server/README.md#build-inputs-and-offline-test).

Java 26.4 changed the key packets. The [pinned exchange](../atoll-wire/src/exchange.rs)
uses X25519, HKDF and distinct directional AES/CFB8 keys. The options
acknowledgement is plaintext. Compression takes effect after the login
acknowledgement on each link. The optional `proxy.rsa_compatibility = true`
is for a custom loopback test peer using the older RSA key and token packets
inside the pinned login sequence. Stock clients require the default. There
is no protocol downgrade or automatic fallback. See
[Pumpkin's packet selection](../../vendor/pumpkin/crates/pumpkin-core/src/net/java/pending.rs).

The backend must issue its own `velocity:player_info` query. The proxy
echoes its ID and signs the address, profile and forwarding version with
HMAC-SHA256. Current Java uses lazy session forwarding (v4), falling back
to v1 for older requests because v2 and v3 require a legacy player key.
[Pumpkin verifies the signature and consumes the query ID once](../../vendor/pumpkin/crates/pumpkin-core/src/net/proxy/velocity.rs).
Velocity signs the profile separately from the query ID. It does not encrypt
the backend link or authenticate the backend to the proxy. Use loopback or
a protected private transport. Never expose the backend publicly.

## Backend compression

Set `backend_compression = true` in `[proxy]` for a network whose backends
support [P029](../../vendor/PATCHES.md). With client compression enabled,
the proxy appends `atoll:zlib/v1`, a zero byte and a big-endian unsigned
32-bit threshold to the signed v4 forwarding payload. The default and v1
payloads remain unchanged. After verification, a compatible server with
Java compression enabled can answer with the standard Set Compression
packet. The proxy follows the actual negotiation on each link. The
`atoll_proxy_compressed_backend_logins_total` counter records compressed
backend logins.

The proxy validates decoded size, zlib completion and the packet table
before forwarding. A matching client can reuse the compressed body, with
its own encryption. A listener caches up to 256 decoded chunk packets
and their original compressed bodies, at most 64 KiB combined per slot.
A cache hit requires an exact byte match and the negotiated size checks.
Every other compressed frame goes through full inflation. The proxy still
checks disconnects, pack offers, phase changes and admission.

## Limits and diagnostics

[Frame readers](../atoll-wire/src/frame.rs) cap the wire body below 2 MiB
and decoded data at 8 MiB. Before configuration, the client cap is 4 KiB
and the backend cap is 128 KiB. Each post-login socket has a single-batch reader
queue and a 15-second write deadline. A batch closes after 64 frames or
64 KiB of retained data. The final complete frame can cross the byte
target. When the next frame is incomplete, the reader immediately delivers
the ready prefix and retains its partial read. Slow writers apply TCP
backpressure. Zlib work above 64 KiB and cipher jobs above 4 KiB share
four blocking-worker permits. In a one-second window,
a client can send up to 2048 packets and 8 MiB decoded, and a backend up to
16384 packets and 64 MiB decoded. Exceeding either limit closes that session.

Embedding hosts can install an asynchronous `AdmissionPolicy` alongside
network sanctions. A deny decision or loss of the subscribed policy closes
the session. Metrics are local
to [the listener](src/metrics.rs). Use `Proxy::metrics().render_prometheus()`
for counts, bytes, failure categories and login latency. It also exposes
`atoll_proxy_switches_total`, `atoll_proxy_switch_failures_total`,
`atoll_proxy_fallbacks_total`, `atoll_proxy_limbo_players` and
`atoll_proxy_limbo_retries_total`. Routing exports
`atoll_routing_decisions_total`, `atoll_routing_no_destination_total`
and [fixed rejection counters](../atoll-routing/src/metrics.rs).
[Seat metrics](../atoll-routing/src/seats/metrics.rs) include held seats,
age of the oldest hold, failures by bounded reason and reconciliations.
The binary uses
`atoll-observe` tracing and opens no metrics port.

Run the [loopback scenarios](../atoll-testkit/tests/all/proxy.rs) with
`cargo test -p atoll-testkit --test all proxy::`. They use a test session verifier
and require no account or external login service. Run the
[controlled packet exchanges](tests/handoff.rs) with
`cargo test -p atoll-proxy --test handoff` and report idle memory with
`cargo test -p atoll-testkit --test limbo -- --nocapture`.
