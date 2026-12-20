# Atoll proxy

The proxy answers Java status on its own and connects each authenticated
player to the first ready backend in configuration order. The pinned release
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
| `proxy.secret_file`, `server.forwarding.secret_file` | Same single-line UTF-8 key, 32–4096 bytes excluding a final line ending. |
| `server.forwarding.trusted_proxies` | Nonempty list of trusted TCP source addresses or the fixed IPv4 loopback alias `localhost`. All other peers are dropped before handshake. |

Each `[[backends]]` entry sets `replica`, a positive `generation`, `endpoint`,
`ready`, `capacity` and `connections`. A static ready entry is an operator's
assertion that registration, reachability and engine readiness are satisfied.
Use a new generation after replacement. Missing occupancy means unknown,
so set `connections = 0` for an empty backend. Optional fields are
`lease_until` (Unix seconds), `phase`, `release`, `capabilities` (strings),
`participant_limit` and `participants`. An active participant limit requires
a known participant count. Report counts excluding this proxy's sessions,
which it tracks locally from assignment through disconnect. Set
`ready = false` when draining.

[BackendDirectory](src/directory.rs) exposes immutable snapshots. A control
plane can publish full, revision-ordered replacements through
`DirectoryPublisher`. This lets a consumer skip revisions without losing a
removal. The proxy rejects stale generations, rechecks the selected generation
before forwarding and suspends new assignments if the publisher disappears.
The standalone process loads a static list at startup. Local
connection limits are per proxy. Shared reservations, failover and switching
are later [roadmap steps](../../docs/ROADMAP.md).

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
and the backend cap is 128 KiB. Each direction has one in-flight frame and
a 15-second write deadline. Slow writers apply TCP backpressure. Zlib and
large cipher jobs share four blocking-worker permits. In a one-second window,
a client can send up to 2048 packets and 8 MiB decoded, and a backend up to
16384 packets and 64 MiB decoded. Exceeding either limit closes that session.

Embedding hosts can install an asynchronous `AdmissionPolicy` for each login
and reconnect. A deny decision or loss of the subscribed policy closes the
session. The standalone command has no sanctions service. Metrics are local
to [the listener](src/metrics.rs). Use `Proxy::metrics().render_prometheus()`
for counts, bytes, failure categories and login latency. The binary uses
`atoll-observe` tracing and opens no metrics port.

Run the [loopback scenarios](../atoll-testkit/tests/proxy.rs) with
`cargo test -p atoll-testkit --test proxy`. They use a test session verifier
and require no account or external login service.
