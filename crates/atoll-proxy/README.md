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
| `proxy.motd`, `proxy.max_players` | Plain display text and advertised maximum. Online count includes local sessions that finished configuration. |
| `proxy.online_mode` | Defaults to true. False accepts unverified names on loopback, derives offline UUIDs, skips encryption and emits a warning. Use only for local development. |
| `proxy.compression_threshold` | Byte threshold on the client link. The default is 256. Zero compresses every packet. Use -1 to disable. |
| `proxy.login_timeout_ms` | A single deadline covering handshake, authentication, backend connection and configuration. Default 10000, range 1–120000. |
| `proxy.max_connections` | Hard concurrent socket session limit including incomplete logins and status. Default 512, range 1–65536. |
| `proxy.switch_staff` | List of UUID strings authorized for `/server` and `/send`. Empty by default. Offline loopback identities are unverified and suitable only for tests. |
| `proxy.secret_file`, `server.forwarding.secret_file` | Same single-line UTF-8 key, 32–4096 bytes excluding a final line ending. |
| `server.forwarding.trusted_proxies` | Nonempty list of trusted TCP source addresses or the fixed IPv4 loopback alias `localhost`. All other peers are dropped before handshake. |

Each `[[backends]]` entry sets `replica`, a positive `generation`, `endpoint`,
`ready`, `capacity` and `connections`. A static ready entry is an operator's
assertion that registration, reachability and engine readiness are satisfied.
Use a new generation after replacement. Missing occupancy means unknown,
so set `connections = 0` for an empty backend. Optional fields are
`lease_until` (Unix seconds), `phase`, `release`, `capabilities` (strings),
`participant_limit`, `participants`, `group`, `weight` and `pending`.
Lobby selection uses weighted utilization including pending seats. Game
selection favors the fullest eligible waiting game that fits the request.
The stable replica ID breaks ties. An active participant limit requires
a known participant count. Report counts excluding this proxy's sessions,
which it tracks locally from assignment through disconnect. Set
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
Managed heartbeats include local sessions. For each occupancy count,
the proxy uses the larger of that report and the current local connections.
Pending local seats count in addition to the directory's pending seats.
The standalone process loads a static list at startup. Local
connection limits are per proxy. Shared reservations and cross-proxy ownership
belong to later [roadmap steps](../../docs/ROADMAP.md).

The virtual host can match a rule but never supplies a network endpoint.
`Proxy::with_routing_context` supplies effective permissions, player and party
state, size, phase and release pins from a trusted local snapshot.
Configured switch staff receive the `proxy.switch` routing permission.
The listener classifies a return within 30 seconds of a confirmed disconnect
as a reconnect, retaining at most 4,096 recent disconnects. That classification
confers no rights. Login and every move still run the admission checks.

## Switching and recovery

Authorized staff can use `/server <replica>` for themselves or
`/send <player> <replica>` for another connected player. These are unsigned
Java commands. Only configured UUIDs can move players. An embedding runtime
can retain `let switches = proxy.switches();` before calling `serve`, then
await `switches.switch(player_uuid, "lobby")`. This is a trusted Rust handle.
The caller authorizes the requester. Requests address the current connection
and have one queue slot per player. Completion means the proxy delivered
the destination's play login. Every destination gets a fresh policy check.

`SwitchHandle::request_move` accepts a
[`MoveRequest`](../atoll-types/src/social/policy.rs) for an instance, a
group, or a party leader on this listener. Its trusted resolver must
revalidate the requester, session epochs, membership revision and visibility
from current local data. The proxy checks the confirmed destination again
before dialing and cutover. Hidden and absent leaders both return
`Unavailable`. A changed destination invalidates a pending follow.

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
into the new validator. Signed commands pass through to the backend.

Transport loss, interrupted configuration, the vanilla shutdown, full or
timeout translations and Pumpkin's exact shutdown text `Server stopped`
trigger fallback. A staff kick with that exact text is indistinguishable
from [engine shutdown](../../vendor/pumpkin/crates/pumpkin-core/src/lib.rs).
Other kicks in an attached session reach the client verbatim. Fallback tries
at most three eligible lobbies in directory order, skipping failed generations.
Each preparation gets at most three seconds or one quarter of the login
deadline, whichever is shorter.

## Built-in limbo

An empty backend list is valid. [Limbo](src/waiting.rs) shares one vanilla
registry snapshot across connections. It sends one empty spectator chunk,
starts no simulation and does not forward chat. Players receive their local
waiting position in English or German and can leave with `/cancel`. The proxy
sends an immediate keepalive, checks its reply every ten seconds and updates
the displayed position when it changes. Placement retries after one second,
then after two, four and at most eight seconds. Network-wide priority, tickets
and admission order belong to step 53. If a host installs an admission policy
it must also implement `subscribe_limbo` to allow waiting without a backend.

The [idle regression test](../atoll-testkit/tests/limbo.rs) limits resident
memory growth to 200 MiB with 200 idle bots and the proxy in the same process,
compression enabled and eight concurrent joins. It counts the client event
buffers, allocator and shared registries. It excludes kernel buffers and does
not measure peak memory during a login burst.

## Authentication and network access

The proxy listens locally by default. Status requires no external calls.
Online login sends the username and session hash to Mojang's
`sessionserver.mojang.com/session/minecraft/hasJoined` via HTTPS with
rustls. Verification failure or unavailability denies access. The proxy also
connects to the configured backend. It sends no external telemetry or update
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

## Limits and diagnostics

[Frame readers](../atoll-wire/src/frame.rs) cap the wire body below 2 MiB
and decoded data at 8 MiB. Before configuration, the client cap is 4 KiB
and the backend cap is 128 KiB. Each post-login socket has a one-frame reader queue and
a 15-second write deadline. Slow writers apply TCP backpressure. Zlib and
large cipher jobs share four blocking-worker permits. In a one-second window,
a client can send up to 2048 packets and 8 MiB decoded, and a backend up to
16384 packets and 64 MiB decoded. Exceeding either limit closes that session.

Embedding hosts can install an asynchronous `AdmissionPolicy` for each login
and reconnect. A deny decision or loss of the subscribed policy closes the
session. The standalone command has no sanctions service. Metrics are local
to [the listener](src/metrics.rs). Use `Proxy::metrics().render_prometheus()`
for counts, bytes, failure categories and login latency. It also exposes
`atoll_proxy_switches_total`, `atoll_proxy_switch_failures_total`,
`atoll_proxy_fallbacks_total`, `atoll_proxy_limbo_players` and
`atoll_proxy_limbo_retries_total`. Routing exports
`atoll_routing_decisions_total`, `atoll_routing_no_destination_total`
and [fixed rejection counters](../atoll-routing/src/metrics.rs).
The binary uses
`atoll-observe` tracing and opens no metrics port.

Run the [loopback scenarios](../atoll-testkit/tests/proxy.rs) with
`cargo test -p atoll-testkit --test proxy`. They use a test session verifier
and require no account or external login service. Run the
[controlled packet exchanges](tests/handoff.rs) with
`cargo test -p atoll-proxy --test handoff` and report idle memory with
`cargo test -p atoll-testkit --test limbo -- --nocapture`.
