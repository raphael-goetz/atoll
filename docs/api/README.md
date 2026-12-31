# Atoll management API v1

The [OpenAPI 3.1 document](openapi.json) describes the full installation
catalog, including login. A running host serves only the operations the current
credential can discover. Changes to the registry flow through
[the HTTP adapter](../../crates/atoll-api/src/lib.rs) and
[the typed client](../../crates/atoll-client/src/lib.rs).

## Start a private host

Run the first command once, offline. Supply the first owner's password at
the hidden prompt. Both commands default to the same control directory.

```sh
atoll auth bootstrap
atoll api serve
```

The [listener](../../crates/atoll/src/serve.rs) defaults to loopback port
8080. Use `--data-dir` on both commands to select another store. An explicit
`--listen` takes a socket address. Non-loopback listeners require
`--tls-cert` and `--tls-key` with a PEM certificate chain and private key.
Set `--origin` to the exact public browser origin when a hostname or reverse
proxy differs from the listener. Serve Studio and the API on the same origin.
The host ignores forwarding headers for login throttling. With `--json`,
the readiness line contains the bound port and a TLS boolean.

## Open Studio

From the repository root, build the bundle, bootstrap the owner **once**
while the control process is stopped, then start the host.

```sh
cargo xtask studio
cargo run -p atoll -- auth bootstrap
cargo run -p atoll -- api serve --origin http://localhost:8080
```

Open [Studio on localhost](http://localhost:8080/) and sign in with the
default handle `owner` and the password you entered at the hidden prompt.
For an existing installation skip bootstrap. To isolate a test installation,
pass the same `--data-dir` to bootstrap and serve. The sign-in page always
includes first-run instructions. The anonymous API does not expose whether an
owner exists. The owner adds other accounts under **Settings**, **Team**.

The [Rust builder](../../xtask/src/studio.rs) checks the token
projection and builds `atoll-studio` for `wasm32-unknown-unknown` with the
size-optimized `studio-wasm` profile. It installs the matching `wasm-bindgen`
CLI from the workspace lockfile into `~/.cargo/bin` when needed. The generated self-starting ES module,
interpreter modules, CSS and WASM have content-hashed filenames. The builder
adds a reproducible `.gz` copy wherever compression saves bytes. No separate
JavaScript runtime or development server is needed.

The [host](../../crates/atoll/src/studio.rs) reads `target/studio` from its
working directory at startup. Rebuild and restart after changes. Pass
`--studio-dir <directory>` to load a different bundle. With no default bundle
`atoll api serve` continues to serve the API alone.
[`atoll up`](../../README.md#run-from-source) requires the Studio
bundle and enables authenticated MCP on the same origin. For a self-contained
executable, build in this order and distribute the resulting `atoll` binary.

```sh
cargo xtask studio
cargo xtask games
cargo build --locked --release -p atoll --features embed-studio,embed-games
```

An embedded host serves its compiled assets from any working directory.
An explicit `--studio-dir` overrides them. Use the same `atoll api serve`
arguments as above. Serve the root, route links, assets and `/v1` on the
configured origin. Allow WebSocket upgrades through any terminating proxy.
The host sends a revalidating index, immutable hashed assets and a policy
allowing same-origin scripts and WebAssembly compilation without inline
scripts or JavaScript string evaluation.

The host verifies gzip copies at startup and serves them at the original
URLs to browsers that accept gzip. Other clients get the original bytes.
Both variants have the same cache lifetime. A caching proxy must respect
`Vary: Accept-Encoding` and the index also varies by `Cookie`.

Studio starts in **Dark**. Choose **System** to follow the device, including
changes while Studio is open. The choices are in the account menu. An explicit
**Light**, **Dark** or **System** choice sets a first-party preference cookie. The host varies the index by cookie so the
stylesheet can apply the chosen palette before the app loads. A blocked
preference cookie leaves the choice active for the current page.

### Verify the live view

1. On **Home**, open search and type **Latest changes**. The panel follows
   up to four permitted operation streams and keeps the last 50 events
   in this workspace. Marking them read leaves later arrivals unread.
2. In **Developer console**, choose `role.create` on a disposable
   installation. Supply a new role name and a JSON array of grants such as
   `["system.read"]`. Review the changes, target and affected resources.
   The account menu has **Show technical details** for inspecting the raw
   effects. Cancel to leave the store unchanged, or apply and check
   **Latest changes** for the committed event. Each kind of change has a
   sentence of its own. With technical details on, the operation stands
   behind it on Home.
3. Stop the host. Once refresh or reconnect fails, the last confirmed
   readings stay visible with a stale indication. Restart the same host
   and retry. A revoked or expired session returns to sign-in.
4. Studio selects a sole network automatically. With several networks,
   choose one in the header. Switching requests a new scoped catalog and
   discards pending reviews.
   The route carries only the operation name and optional network ID.
   Player queries require an exact network scope and the appropriate grants.
   Opening `/operations/player.lookup` without a network offers a picker or
   setup guidance. Unknown operations show a message inside the console.
   With `player.lookup`, search for **Find a player** on any page. Players
   opens with the cursor in its search. The name of somebody online opens
   their panel at once. For another name, choose **Look for “…” among
   earlier players**, which also needs `player.list`. A typed name never
   enters the address.
5. Open **Servers** and compare the wanted number of servers with the running
   ones from `group.list` and `instance.list`. Running counts ready or allocated
   instances that still have run intent. Each instance shows its latest live
   server-link phase, player count, tick rate and sample time. A dash in
   the player total means the count is incomplete. A full but healthy
   server still contributes its players. Stale reports expire after 30 seconds.
6. Open **Waiting players** (`/queues?network=<id>`). With `network.read`, the
   page refreshes `queue.inspect` and `reservation.inspect` every 15 seconds,
   and every five while somebody waits. The readings can overlap. A player
   moving to a server can also hold a seat. A fresh network has no
   [mode queues](../architecture/autoscaling.md#scaling-from-an-admission-queue)
   or allocated matches.
7. Check keyboard navigation, the command palette, all three theme choices,
   reduced motion and a 320 CSS pixel viewport. **Sign out** revokes the
   session on the host. Reload to verify that the cookie no longer grants
   access.

Run `cargo test -p atoll --features embed-studio --test studio` after
building the bundle to exercise both serving paths on a temporary listener,
including the browser login exchange. The default test uses a small fixture
for directory serving so native tests can run before a browser build.

## Authenticate

Use one identity per request. A delegated API credential goes in the
Authorization header with the Bearer scheme. Node, server and agent
credentials have different audiences. A staff session travels in the
`atoll_session` cookie. Send an optional JSON-encoded `Scope` in
`X-Atoll-Scope` for an exact resource boundary, such as
`{"namespace":"build"}`. Omit it for global administration. An unrecognized
or out-of-scope credential never falls back to local access.

The agent operations `node.enroll`, `node.assignments`, `node.artifact`,
`node.map`, `node.content`, `node.secrets`, `node.report`, `node.heartbeat`,
`node.results`, `node.live` and `node.access` require a dedicated node bearer and the
exact network in `X-Atoll-Scope`. Bind the non-secret credential IDs with
`node.register` as described in the [node guide](../../crates/atoll-node/README.md).
The host rejects node bearers on all other HTTP routes, including discovery.
Operators inspect samples with `node.health` under `network.read`.

`node.secrets` uses the `node.assignments` grant. It accepts only the network,
node, instance and generation of a preparing assignment. Control resolves
the pinned template, group and deployment environment, audits the handoff
and sends the values once per request over the private node connection.
A retry across a rotation requires a fresh generation. The operation is
unavailable to MCP and Tern. `secret.set`, `secret.delete` and `secret.list`
return only metadata. See [service secrets](../guide/game-rules.md#give-a-game-a-service-secret).

Use `token.list` to find the ID of an active delegation you issued.
From an installation-wide staff session with `auth.tokens`, plan and confirm
`token.rotate` with `token_id`. Capture the replacement bearer on apply.
The old bearer immediately stops working. A retry cannot recover the new one.

Only `POST /v1/operations/auth.login` accepts an anonymous management invocation.
Plan with the handle, password and optional second factor in `input`, then
apply with the identical input and the returned plan ID. For native callers
without Origin, the applied result contains a one-time session secret.
`atoll auth login` does this for the command line, `atoll auth status` shows
the active host and account, and `atoll auth logout` ends the session.
Read credential inputs from a protected pipe or file, and keep the result
out of logs, shell history and shared output. In a browser, the configured
Origin must match. The server removes the session secret from JSON and sets
an HttpOnly, SameSite=Strict cookie scoped to `/v1`, with Secure on HTTPS.
Applying `auth.logout` revokes the session and expires the browser cookie.

A session that began with a password somebody else made reaches only
`GET /v1/operations`, `GET /v1/session/csrf`, `account.password.change` and
`auth.logout`. Everything else answers 403 with `Choose your own password
first`. Discovery with `X-Atoll-Include-Handle` then also returns the header
`X-Atoll-Choose-Password: 1`. The same session has all of its rights as soon
as the change is applied. Every `account.password.change` gives the session a
new secret, in the cookie of the answer. The command line does not keep it, so
run `atoll auth login` again.

Call `network.directory` with `{}` to get only the IDs and names of networks
you may read. Studio opens a single network and offers several by name.
Without a scope, a staff session sees the networks covered by its roles.
An API token needs `network.read` and is limited to the networks its issuer can
still read within the token's scope. For this read alone, a token with no
scope in the request uses its stored scope. An explicit scope still applies.
The host derives `network.discover` from that read access. It cannot be
delegated separately. No access means a refusal, even if the request names
a network that does not exist.

The older `X-Atoll-Networks` header still lists IDs from a staff session's
individual network roles when the client asks for its handle. To read budgets
with `network.list`, select one of your networks or use a role for all networks.
In a network scope, the same session discovery sets `X-Atoll-Can-Erase: 1`
for an Owner who can confirm erasure. Studio hides **Erase** without that
signal. The host still checks the plan and the approval before erasure.

Two reads take `{}` in a staff session scoped to one network. Each returns
only `id` and `display_name` for active staff who have chosen their own
password. Both reject API tokens and agents. The responder list calls the
caller `You` if they can reply. The limits list excludes the caller. A name
containing `@` or matching `You` or the sign-in name appears as `Staff member`.

| Read | Caller needs | Listed staff need in this network |
| --- | --- | --- |
| `support.responders` | `support.assign` | `support.read` and `support.respond` |
| `moderation.staff.candidates` | `moderation.staff` | `moderation.sanction` |

For staff with installation-wide `auth.admin`, `role.list` with `{}` still
lists every role. Pass `{"assignable":{"network":"<id>"}}` to see which
roles you can give there, each with the rights that it gives in that network.
Omit `network` inside `assignable` for all networks.
Include `account_id` inside `assignable` for an existing sign-in to exclude
roles already held there and roles blocked by a temporary password.
`role.assign` checks the rights again when planning and applying.

For cookie-authenticated POSTs, send the configured Origin and the `csrf`
value from `GET /v1/session/csrf` in `X-Atoll-CSRF`. This proof changes with
the session secret. The client handles it automatically. Responses use
`Cache-Control: no-store`. A session that has ended, or whose account was
disabled, answers 401, with or without a proof. Sign in again. See [staff authentication](../../crates/atoll-auth/README.md)
and [request policy](../../crates/atoll-api/src/access.rs).

## Discover and invoke

| Request | Successful result |
| --- | --- |
| `GET /v1/operations` | `items` of authorized descriptors in name order and `next_cursor` |
| `GET /v1/openapi.json` | OpenAPI paths and schemas for the caller |
| `POST /v1/operations/{name}` | `output`, registry `summary`, `trace_id`, `next_cursor` and optional `result_ref` |
| `GET /v1/session/csrf` | Proof for the current session |
| `POST /v1/events/ticket` | Single-use upgrade credential for one operation and cursor |
| `GET /v1/events` | Authorized WebSocket upgrade |

Use JSON objects and `Content-Type: application/json`. For example, send
this body to `POST /v1/operations/system.info` with an authenticated client.

```json
{"input": {}, "mode": "dry_run"}
```

Reads execute in every mode. A mutation defaults to `dry_run` and returns
an impact. `plan` returns the impact, digest, expiry and `plan_id`. Send
`apply` with that ID, the unchanged input and a saved `idempotency_key`
of type `OperationId`. The client defaults the key to the plan's ULID with
the operation prefix. Repeating an authorized apply with the same key
returns the same receipt. Changed input conflicts. Credentials are issued
once and cannot be recovered by retry. For protected changes, show the
entire plan to a staff reviewer before sending its exact digest in
`X-Atoll-Confirm-Plan`. The authenticated staff session supplies the
reviewer's identity. An apply without this header answers 403 `Staff approval
required` and names the next step for the credential in `details.guidance`.
`plan.list` returns the newest 100 plans a staff member may confirm in `plans`,
with `more` set if older ones wait too. `approval` is `stale` for a plan whose
confirmation is no longer valid; it needs a new one. `plan.get` for a plan
of another reachable scope names the scope to select. API and agent credentials cannot approve a plan.
For delegated proposals, use a separate staff session to review and confirm
the original digest. See [MCP profiles and plan review](../architecture/ai.md).

Request the next discovery page with `?cursor=` and the URL-encoded handle.
For a read, send the handle as the outer `cursor` and keep `input` unchanged.
This also applies to `audit.query`. Continue until `next_cursor` is null,
even after an empty page. The [adapter](../../crates/atoll-api/src/pages.rs)
binds handles to the credential, subject, scope, operation and query for
five minutes. A restart invalidates handles. For paginated arrays,
`result_ref` identifies the entire serialized list by BLAKE3 digest. A
changed result requires a fresh query. A reference grants no read access.

The default JSON limit is 256 KiB. Signed-in browser sessions share 1,200
requests per minute across their tabs. Tokens and other callers retain 240
per subject. Both budgets refill continuously and share the limit of 16
concurrent requests or streams per subject. A caller without a credential is
counted by address, an IPv6 network of 64 bits as one, and all of them together
have ten times the budget of one. A refused request does not count as a use of
its token. Use `session_requests_per_minute`
for browser sessions and `requests_per_minute` for the other callers.
Discovery and top-level lists default to 100 items per page. A discovery
page also ends before the next descriptor would take it over 512 KiB of
serialized JSON (`page_bytes`), counting the envelope and cursor. For a
paginated read the same budget covers the result list and its cursor. A
page always holds at least one item, so a larger single item arrives alone.
Clients must follow `next_cursor` and not assume a page size. Hosts can
override these defaults with `Api::with_limits`.

Each discovery descriptor includes full input and output JSON Schemas.
The [discovery regression test](../../crates/atoll-api/tests/all/operations.rs)
requires every default-size `GET /v1/operations` page for an owner to stay
under **512 KiB (524,288 bytes)** of uncompressed JSON, including the
envelope and cursor. The server enforces this budget with `page_bytes`,
and the test keeps the default from drifting.
Run `cargo test -p atoll-api --test all operations::discover -- --nocapture`
to see page sizes and separate totals for input and output schemas.

## Publish and download packs

The [build worker](../../crates/atoll-pack/README.md#build-and-stage) stages
a verified stack in the publisher's scope. Use the normal operation envelope
for these [registry calls](../../crates/atoll-ops/src/packs.rs). A selection
contains `release` (a typed release ID) and optional `target` (defaults to
`java-26.4.1`). The `java-1.21.4` fixture is a compiler target only.

| Operation | Grant | Input and result |
| --- | --- | --- |
| `pack.publish` | `content.publish` | Plan and apply a selection. The reviewed ZIPs become public together. Manifest and registry bytes remain private. |
| `pack.list` | `content.read` | Pass `{}` for published packs grouped by release and target in this scope. |
| `pack.delivery` | `content.read` | Pass a selection for ordered URLs, lengths, BLAKE3 digests, Java SHA-1 hashes, dependencies, required flags and push UUIDs, which stay the same for the same layer. |

Java clients fetch `GET /packs/{digest}.zip` without credentials. A digest
is 64 lowercase hexadecimal digits. Only published ZIPs resolve. Responses
use `application/zip`, a strong quoted ETag and one year of public immutable
caching. `HEAD` returns metadata. `If-None-Match` can return 304. A single
byte range supports closed, open-ended and suffix requests with 206 or 416.
Multipart requests and stale `If-Range` validators get the complete ZIP.

The [API host](../../crates/atoll-api/src/lib.rs) advertises its configured
origin by default. Set `Api::with_pack_host` with a parsed `PublicBaseUrl`
and `packs::PackLimits` to override it. A reverse proxy must strip any
configured path prefix before routing to `/packs/`. Use a reachable HTTP(S)
base without credentials, query or fragment. The default local base is
`http://localhost:8080`. No request header selects a download host.

The public host allows 16 concurrent lookups or streams and 120 requests per
minute per socket peer, with continuous refill. Saturation returns 503 and
peer throttling returns 429. Supply socket connect info on the listener.
Clients behind the same reverse proxy share its budget. Listeners without
connect info share one budget across all peers.

## Manage parts

Select one network. With `parts.read`, call `part.list` with `{}` or
`part.inspect` with `{"id":"trail.beacon_quests"}`. Changes need
`parts.manage`. Stage files with the same credential and scope you will use
to install them.

- Upload a folder as `kind=part` using either route below. Rust clients can
  use `atoll_part::encode_folder`. Send `ATOLL-PART-1` and a newline, then
  repeat until the end of the body. Write two little-endian 32-bit unsigned
  lengths (path bytes, file bytes), the relative UTF-8 path, then the file
  bytes. Include `part.toml` at the root. Use regular files only, up to 32 MiB
  total and 1,024 files and directories.
- Or plan and apply `part.fetch` with `url` and `commit`. Use a public HTTPS
  Git repository with smart HTTP v2, shallow fetches and a full lowercase
  commit ID (40 or 64 hex digits). The host needs Git for this step. It
  follows no redirects and allows up to 20 seconds and 34 MiB on the wire.
  Staging returns an expiring `upload` and leaves the active set alone.

Use `part.install` with `upload`, or `part.update` with `id` and `upload`.
Install dependencies first. Check the network ID, folder lock digest or
verified Git commit, dependency versions and rights in `impact.changes`.
Review the additions, removals and affected entries and read `notices`.
Resolve issues in `blocked` and plan again. The host checks the upload and
active generation again on apply. It keeps earlier releases for readers that
still use them.

An update cannot give a record type another version or key while the network
still has records of the old one, because their fields would become
unreadable. `blocked` names the record type. Keep its version, or save the
new records under another name. A notice says if this server does not run the
code of parts, which is so under `atoll api serve`.

Updating a provider rechecks its enabled dependents, including indirect
ones. A compatible part can keep its installed files and receive a new lock.
To replace dependent folders in the same switch, pass their upload handles
in the optional `together` array on `part.update`. Only parts that already
depend on the selected provider qualify. Each can appear once. Keep the
combined encoded uploads within 128 MiB. A supplied `part.lock` must match
the proposed set. Parts that are off keep their pins unless included
explicitly and stay off either way.

Check `impact.changes.coordinated` for the other versions, origins, rights
and dependency pins. Confirm with the same handles in the same order.
The host consumes all uploads, saves the new locks and changes the network
generation once in one transaction. A failed switch leaves the old set
and its content reviews intact.

The switch selects the enabled parts' type versions and pack files in
the same transaction. The receipt gives the next step in `publication`.
Review and publish each listed **Content import** draft in development.
`draft_id` opens the selected part's draft, or the first pending import
when only its dependents have drafts. A draft can change only pack files.
Review shows the files to add, replace or remove.

Switching off a part hides its types from new forms. New submissions inherit
the released files until the removal draft is published. Existing reviews
and releases keep their pinned files, even if the pack is built later.
A switch that replaces the part's own import
closes its previous review. Unchanged imported translations are proposed
for retirement. Translations edited by the network stay with the network.

Editorial history exports retain ownership of types and imported texts.
Importing that history does not install parts. Entries from missing parts
show their provider and stay read-only until it is installed and enabled.

Use `part.disable` or `part.enable` with `id`. Removal requires
`part.remove` with `id` and `data: "keep"` and a reviewer with
`ops.production`. Removal never erases progress. A later part with the same
ID takes over its records, alarms, failed events and payments, also if
somebody else wrote it. A notice in the plan of that installation counts
them. Before removing a type,
resolve open drafts and proposals, retire its authored entries and publish releases without those entries
in every environment that uses them. To set a local recipe
choice, call `part.replace` with `id`, `recipe`, `step` and `with` (the
inner recipe ID). Omit `with` to restore the folder's choice.

`part.recipe.save` changes more than one step. Send `id`, `recipe`, the
`generation` you read it from and the whole `document`. Only steps and
connections can differ from the part's own recipe. `impact.changes` lists
each one that is added, changed or removed. The installed folder keeps the
original, so saving the original again undoes your version. An update
carries your changes over by the IDs of steps and connections. If the new
version changes the same one, `blocked` names it. All recipes of your own
share 1 MiB per network. A step that another part fills stays with that part.

`part.recipe.reset` with `id` brings back all recipes as the folder supplies
them. It deletes your versions and choices, and the plan says what each of
them did. This also works while the part is off or does not run.

`part.inspect` tells you in `problem` what keeps a part from its work. If
some of it is over, such as a delivery that Atoll gave up, `dismissible` is
true. `part.problem.dismiss` with `id` takes that away once you have read it.
Whatever still waits for another try stays.

A list of a part can have a chat command. `part.inspect` shows it under
`lists`. Call `part.command.set` with `id`, `list` and `"on": false` to
switch it off, and with `true` to bring it back. Menus still open the list. The choice
survives updates of the part. Installation and update refuse a command that
Atoll, Minecraft or another installed part already uses, and name its owner.

An editor starts with `part.studio.list` and `network.read`. It returns the
`generation`, the pages you can use at least one control of and, with
`parts.read`, the recipes. With `cms.write` it also returns the `words` that a
click can send and the `lists` that a menu can show. Each page lists the
operations behind it. Pass
the same `generation` to `part.studio.get` with the `address` of a page or
the ID of a `recipe`. A page comes without the controls that are closed to
you, and with the `definitions` its forms need. A recipe comes as `saved`
and `original`, with the `signatures` of the steps that fit. If the active
set changed since the list, the answer is a conflict. List again.

`part.list` and `part.inspect` name the `problem` of a part that does not
run or could not finish a delivery. If a part fails its checks, for example
because a file is damaged, it stays out together with the parts that need
it. All other parts and the built-in operations keep working. Restore the
file, update exactly this part or switch it off. The same folder is enough
if only a file was lost. New parts and updates of other parts have to wait
until then, and `blocked` names the part. Switching off and removing always
work, starting with what needs the broken part.

Each switch requires staff confirmation. An MCP client must keep its
`approval_token` and wait for a person to confirm the exact plan with
`plan.approve`. The confirming account sets the ceiling for the part's
rights. A service that needs verified results requires a person with
`players.read`. The agent gets no access to the player directory.
An owner holds every right that a part can ask for, an administrator does
not. `denied` lists the missing rights and `blocked` says what helps.

`impact.changes.rights` names what a part asks for and `defines` what it
introduces for its own operations, events and facts. Owners and
administrators of the network hold these rights as long as the part is
installed. No other role, agent or token gets them by itself. Give them to
others with `role.create`, `role.assign` or `token.create`. A new role holds
such a right in the networks that have the part at that time. A token needs
exactly one network in `scope`.

Removing the part, or an update without the right, takes it out of roles,
tokens and agent policies in the same transaction. Another part that uses the
same name later starts without anybody who holds it.

## Upload files and manage the asset library

Files reach the host through one streaming route or through chunked
[operations](../../crates/atoll-ops/src/uploads.rs). Both share one store,
one set of limits and the same checks, so REST, the CLI and MCP behave alike.
Uploads need `content.write` for assets, `parts.manage` for parts and
`maps.write` for worlds. Select a network for assets and parts.
Browser requests carry the session cookie, the `x-atoll-csrf`
proof and the trusted `Origin`, like every other browser mutation.

| Route or operation | Grant | Input and result |
| --- | --- | --- |
| `POST /v1/uploads?kind=asset\|world\|part&name=` | per kind | Raw body, streamed to disk with bounded memory. Returns `201` with `upload`, `size`, `digest` (BLAKE3) and `expires_at`. For a world the ZIP is checked and staged at once; `map_upload` goes to `map.import`, and `findings` lists what was left out of the archive (`skipped_workspace_data`, `skipped_system_file`, `skipped_empty_region`) or changed in it (`removed_item_identity`). A refusal names the entry in the message and in `details.path`. |
| `upload.begin` | per kind | `kind`, exact `size`, optional `name`. Returns the handle and `chunk_bytes`. |
| `upload.append` | per kind | `upload`, `offset` (bytes received so far), `data_base64` of at most `chunk_bytes` (96 KiB, which fits the JSON body limit). |
| `POST /v1/uploads/{upload}/parts?offset=` | per kind | Raw part of up to 4 MiB for an open upload; Studio uses it to show progress. |
| `upload.finish` | per kind | Returns the same receipt as the route. |
| `upload.abort`, `upload.get` | per kind | Drop an unused upload; read progress and expiry. |
| `asset.register` | `content.write` | `upload`, namespaced `path` (for example `mynetwork:models/lantern.bbmodel`), `used_as` (`item_texture`, `block_texture`, `texture`, `font` with `grid`, `sound`, `model`, `blockbench`, `schematic`), optional `replace`. Validates with the asset pipeline and the model importer and returns path, hash, metadata and findings. Textures embedded in a Blockbench project become assets of their own under `textures/<model>/` and are returned in `textures`. A taken path is a `conflict` with `details.path` unless `replace` is set. A rejected file stores nothing. |
| `asset.list` | `content.read` | Optional `query` (path substring), `kind`, `limit`. Returns rows, total, bytes used and the quota. |
| `asset.get` | `content.read` | `path` or `hash`. Returns the asset and up to 20 published entries that reference its hash. |
| `GET /v1/assets/{hash}` | `content.read` | The bytes of a library asset of the caller's scope, with `nosniff`, a sandbox CSP and private immutable caching. |

#### What the checks accept

| File | Use | Checked for |
| --- | --- | --- |
| `.png` | Item texture, block texture, other texture or font sheet | A real PNG. At most 8,192 pixels per side. Square power-of-two frames for item and block textures. An even glyph grid for fonts |
| `.ogg` | Sound | One Ogg Vorbis stream, at most two channels, 8 to 96 kHz, at most ten minutes |
| `.json` | Java block or item model | Valid model JSON within the nesting and size limits |
| `.schem` | Schematic | A readable Sponge schematic. Whether the server knows its blocks is checked when it is pasted |
| `.bbmodel` | Blockbench project | Readable by the model importer. Its findings, such as a texture it cannot find, are shown before saving |

One file may be at most 32 MiB, a `.json` or `.bbmodel` 4 MiB including embedded
textures. A network holds up to 512 MiB of assets. Paths use the network's own
namespace; `minecraft:` is reserved for the game.

By default a chunked upload expires after an hour of inactivity or 24 hours
after opening, whichever comes first. Finishing an asset keeps its expiry.
An asset sent in one request expires an hour after the transfer completes.
Each session runs at most two uploads at once. The CLI sends
parts of 1 MiB, so a large world needs little memory, and only a part that takes
longer than two minutes stops the upload.

Content that uses a replaced file keeps the old one until the file is chosen
again. A picture that a model names by its path is different: a published release
keeps the old one, and the next release that changes an item, a block or another
entry of the resource pack takes the new one. The checks of a draft, the review
request and the publication list such files.

World ZIPs may expand to at most 1 GiB and 32,768 files. Archives with paths that
leave the world folder, links or several worlds are refused. The `.atoll/` folder
of an Atoll workspace and files an operating system adds (`__MACOSX/`,
`.DS_Store`, `Thumbs.db` and similar) are left out and listed. Custom items in
chests, item frames and other places of an imported world or schematic become
plain items, and the import lists the files of a world that had some. A chunk
that contains blocks and specifies an unknown generation stage or retrogen target
is refused, because regenerating it could overwrite builds.

### Build projects

These need the scope of a network and a host that runs build worlds, which is
`atoll up`. Without one they answer `unavailable`. An edit belongs to the
account that made it: nobody else can follow, cancel or undo it. The syntax of
patterns and masks is in the
[build commands](../guide/build-commands.md#name-the-blocks-to-write).

| Operation | Grant | Notes |
| --- | --- | --- |
| `build.edit` | `maps.write`, and `content.read` for a `schematic` | `map`, `branch`, `edit` and an optional `seed`. `edit.action` is `fill`, `outline`, `hollow`, `clear`, `copy` or `schematic`. A fill with a `mask` replaces. The plan returns area, volume, changes, displays, chunks and what is left out. Apply returns a `run`. A world that changed since the plan is a `conflict`. |
| `build.undo`, `build.redo` | `maps.write` | `map`, `branch` and the `number` from the history. Apply returns a `run`. |
| `build.cancel` | `maps.write` | Stops a `run`. What it wrote is taken back. |
| `build.run` | `maps.read` | `waiting`, `running` with progress, `done` with number, changes and places left alone, `cancelled` or `failed`. Kept for ten minutes. |
| `build.history` | `maps.read` | The caller's own edits, oldest first. Opens no world. |
| `build.edits` | `maps.audit` | The bulk edits of every builder, with author, area, counts and whether a revision holds them. Like `build.history`, it leaves out what was lost with a world that was never saved. |
| `build.abandon` | `maps.write` | Gives up a session whose last save failed. The branch continues from its last revision, and the plan names the folder that keeps the files, or says that they are gone after a restore. Needs a confirmation with `ops.production`. |
| `build.export` | `maps.write`, `content.write` | Saves an `area` as a schematic at the library path `asset`. `origin` is the block that a paste puts at its target. |
| `build.link` | `maps.write` | A code that links the caller's character. The account can then move the character, and the character acts for the account: whoever plays it builds with its rights. Needs the caller's own signed-in session. |

Default limits: 32 MiB per asset, 1 GiB per world ZIP, 512 MiB of assets
and 2 GiB of pending worlds per scope, two uploads at once per session, 32
unused uploads per scope and 4,096 parts per transfer. A staged world is
eligible for cleanup after 24 hours. Maintenance retries failed file cleanup
and world removal. Transfer bytes stay in a separate blob namespace until
staging or registration.

An upgrade cannot identify partial files accepted by an earlier host after
an interrupted request. Check the size and digest before registration.
Worlds left pinned without an expiry by an earlier host need manual review.

Hosts override the limits with `Api::with_upload_limits`. Too large returns
413, a used-up quota 409, too many uploads at once 429, a body that stops
halfway 400. World archives keep the existing checks: unsafe or duplicate
paths, links, more than 32,768 entries, more than 1 GiB of declared expansion
and archives without a `level.dat` are refused. The `.atoll/` folder of a
workspace and operating-system files are skipped, not refused.

Pack builds may read the scope's library assets in addition to a release's
own artifacts, and model texture references resolve against library paths.

From the command line, against a running host:

```sh
atoll ops upload lantern.bbmodel --path mynetwork:models/lantern.bbmodel --server http://127.0.0.1:8080 --scope '{"network":"net_..."}'
atoll ops import-world harbor.zip --name Harbor --server http://127.0.0.1:8080 --scope '{"network":"net_..."}'
```

## Inspect custom items and plan a give

These [item operations](../../crates/atoll-ops/src/items.rs) take a published
`release` in the same scope as the pack. They use the pinned Java target.
Staged builds, unpublished drafts and restricted Kraken projections cannot
supply item definitions. Use permanent content IDs for `id`.

| Operation | Grant | Additional input and result |
| --- | --- | --- |
| `item.list` | `content.read` | List active IDs, keys, materials and model selectors in ID order. |
| `item.get` | `content.read` | Pass `id` for the definition, model selector and compiled patch. |
| `item.preview` | `content.read` | Pass `id` and `locale` for Java name and lore components and the model reference. |
| `item.give` | `content.write` | Pass `player` (non-nil UUID), `id`, `count` and `locale` for a proposed canonical stack and recipient. |
| `item.lookup` | `content.read` | Pass a complete `stack` and its `locale` to validate it and retrieve its definition. |

`item.give` is a read-only planning call in every mode. It leaves inventory
unchanged and issues no execution credential. The engine must authorize
delivery separately and verify the active release, recipient and inventory.
See the [item definition and pre-write contract](../development/custom-items.md).

### Managed item grants

Supply `network_id`, `group_id`, `instance_id`, `generation` and `release`
to `item.engine.list` or add `id` for `item.engine.get`. Both require
`content.read` and a live server reporting the exact published Java build.

With `content.write`, add `id`, `player` and `count` to that same target
and plan and apply `item.deliver`. The response contains a queue receipt
and a `request` ID. For `item.delivery.get` use the same target with
`request` in place of `release`. Only `delivered` confirms insertion.
See [server setup and outcomes](../../crates/atoll-server/README.md#custom-items)
before retrying a request.

### Give items and open menus

From a script or the CLI, use the operations.
`item.deliver` puts one stack into the inventory of an online player. It
takes the network, group, instance, its `generation`, the `release`, the
player's UUID as `player`, the item's permanent ID as `id` and a `count`.
`item.engine.list` shows the IDs of the items on an instance.

- A count above the item's stack size is refused with "Count is outside this
  item's stack limit".
- The receipt only says that the delivery is queued. Call
  `item.delivery.get` with its `request` ID. `delivered` means that the stack
  is in the first empty slot, where the hotbar comes first.
- **A replaced lobby starts every player with an empty inventory.** The lobby
  distro does not save player data, so a delivered item is gone after the
  next replacement. Live updates keep the inventory.

`menu.open` opens a menu for an online player. It takes the same instance
fields without the release, the UUID as `player` and the menu's permanent ID
as `menu`. The items that the menu uses as icons must be in the same release.
The answer says `queued`, not opened: a refusal by the server is a warning in
`instance.logs`. A player who is not on that instance is refused at once.

#### Find the UUID of a player

`player.lookup` returns a reference (`pref_…`). Item delivery, menus and
scenes need the UUID. `player.resolve` returns it in the field `player` for
anyone who has joined the network:

```sh
atoll ops call player.resolve --input '{"name":"Player1"}' \
  --scope '{"network":"<id>"}'
```

It needs the grant `players.identity`, which the roles `owner` and
`duty.identity` hold, and a staff session. API and agent tokens cannot call
it. Without a network in `--scope`, all `player.*` operations are refused and
`atoll ops list` leaves them out. Its last line says how many operations are
missing and which `--scope` shows them.

With real accounts this is the Mojang UUID. Under `--offline-dev` it is the
offline UUID that Minecraft derives from the name, including its upper and
lower case.

#### Sign in from a script

Sign in once and reuse the session. An account has five sign-in attempts,
and one comes back every 12 seconds. After that `auth.login` answers
`rate_limited` with "Too many login attempts".

## Inspect custom blocks

The [block operations](../../crates/atoll-ops/src/blocks.rs) require
`content.read` and a published `release` in the authorized scope. They read
the pinned Java build outside the simulation thread. A restricted Kraken
projection cannot access the full private registry.

| Operation | Additional input and result |
| --- | --- |
| `block.list` | List active IDs, editable keys, carrier families and collision classes in ID order. |
| `block.get` | Pass the permanent `id` for the definition, schema version and live appearance reservations. |
| `block.preview` | Pass `id` and a complete `properties` object for the resolved model, textures, rotation and carrier. Omit properties for a stateless block. |
| `block.pool_status` | Pass the namespaced `world` for capacity, active, retired and free slot counts by family. |

An unpublished release, unknown ID or mismatched world returns `NotFound`.
Invalid or incomplete selectors return `InvalidInput`. See the
[block definition and write contract](../development/custom-blocks.md).

## Inspect fonts and preview a HUD

The [six read operations](../../crates/atoll-ops/src/hud.rs) require
`content.read` and a published `release` in the authorized scope. They use
the pinned Java build. Projected Kraken consumers cannot read the full registry.

| Operation | Additional input and result |
| --- | --- |
| `font.list` | List active IDs, keys and glyph counts in permanent ID order. |
| `font.get` | Pass the font `id` for named characters, advances and source references. |
| `font.preview` | Pass the font `id` and local `glyph` name for a Java component and metrics. |
| `hud.list` | List active IDs, keys, surfaces and canvas widths in permanent ID order. |
| `hud.get` | Pass the HUD `id` for all layers, elements and translations. |
| `hud.preview` | Pass the HUD `id`, `locale` and optional typed `values` for the Java component and positioned drawing runs. |

Unknown or retired IDs and missing glyphs return `NotFound`. Invalid locales,
bindings or ratios return `InvalidInput`. Previews neither send packets nor
return PNG bytes. See the [authoring and layout contract](../development/fonts-and-hud.md).

## Follow a job

Applying a [long-running operation](../../crates/atoll-ops/src/jobs/worker.rs)
immediately returns an `output` object containing `job_id`. Reuse the same apply
key if this response is lost. The receipt confirms admission to the queue.
Wait for `state` to reach `committed` before relying on a published effect.

| POST path | Request and result |
| --- | --- |
| `/v1/operations/job.get` | Pass the receipt as `input` for current state, percentage progress, an optional result reference and terminal diagnostics. |
| `/v1/operations/job.list` | Pass an empty object as `input` for active jobs and recent terminal results, newest first. Follow the outer cursor. |
| `/v1/operations/job.cancel` | Plan and apply with the receipt as `input`. Cancellation before commit discards staging. After commit the job keeps its result and records `cancellation_after_commit`. Undo requires a separate reviewed change. |

[Job access](../../crates/atoll-ops/src/jobs/mod.rs) requires `jobs.read`, the
originating grant, the same subject and the exact scope. A delegated credential
can inspect only its own jobs. A staff session can inspect jobs delegated by
that account. Cancellation also requires `jobs.cancel`. An inaccessible job
returns the same response as a missing one.

Each subject may have four jobs in flight across all scopes and credentials.
The host admits up to 256 active jobs. Each job has 64 KiB of private staging
for up to one hour. The worker reclaims a lost lease after 30 seconds and
discards staging on expiry or terminal state. The history retains the most
recent 128 terminal jobs per subject. A failed job carries a redacted error and
the original trace ID.

## Request player data

Plan and apply `privacy.export` or `privacy.erase` in the player's network.
Staff supply a verified player reference and a structured reason. Erasure
also requires interactive approval of the plan. Once an export commits, post
the receipt as `input` to `/v1/operations/privacy.download` as the original
requester. The response contains a private, expiring ZIP encoded as Base64.
Keep the response out of logs. See [player privacy and audit retention](../architecture/privacy.md)
for linked-player proof, permissions, archive contents and expiry rules.

## Failures and retries

Every response includes `X-Trace-Id`. Errors use the shared
[ApiError](../../crates/atoll-types/src/error.rs) envelope with `code`,
`message`, `retryable` and redacted `details`. Look for `details.trace_id`,
`details.guidance` and, on field validation, `details.field_paths`.
Preserve the apply key when retrying an uncertain commit.

| HTTP | Meaning |
| --- | --- |
| 400, 405, 413, 415, 422 | Invalid input, method, size, media type or envelope |
| 401, 403 | Missing or invalid authentication, or access denied |
| 404 | Unknown route or operation |
| 409 | Conflict, changed result or expired plan |
| 429 | Rate or concurrency limit |
| 500, 503 | Internal or unavailable service |

## Follow committed events

1. POST `{"operation":"role.assign","after":0}` to `/v1/events/ticket`
   with normal request authentication. Choose a mutation you may invoke,
   or subscribe to `job.get` for job changes including cancellation.
   The cursor is exclusive. Zero requests the entire eligible history.
2. Within 15 seconds, offer the protocols `atoll.v1` and `ticket.<ticket>`
   in that order on `/v1/events`. The server selects only `atoll.v1`.
   Session tickets require the configured Origin on upgrade. Keep tickets
   out of URLs and logs.
3. An `event` frame contains `id`, `cursor`, `topic` and `operation`. Save
   the cursor after processing. Acknowledge each event in order with a JSON
   object containing its `cursor`. Positions can jump over unrelated events.
   Use the stable event ID to deduplicate after a consumer crash.
4. An unacknowledged window of 32 events for five seconds causes a
   `reset` with the last acknowledged `after`, followed by close. Acquire a
   fresh ticket from the last processed cursor. Revocation sends a terminal
   `error` and closes the stream. A cursor confers no authority.

The [stream](../../crates/atoll-api/src/events.rs) reads the committed
outbox independently per socket. It checks the grant on upgrade, during
replay, before every delivery and while idle. Mutation subscriptions deliver
scoped `operation.applied` notifications. Credential changes can be restricted
to their actor. Legacy records without scope and unrelated topics are excluded.
Use `{"operation":"job.get","after":0}` for `job.changed` notifications.
Each delivery checks current access to the underlying job. Refresh `job.list`
or a known `job.get` reference to read the current state. Direct subscriptions
to `job.cancel` are disabled so cancellation uses the same visibility checks.
The [client](../../crates/atoll-client/src/events.rs) acknowledges
delivery, reconnects with bounded exponential backoff and resumes from the
last cursor returned by `recv`. Consumers own durable progress across restarts.

## Receive signed webhooks

Plan and apply `webhook.create` in the source scope, save the one-time signing
secret and use `webhook.test` to check the receiver. Inspect attempts with
`webhook.history`. See [webhook delivery](../architecture/webhooks.md) for
the Rust verification example, key rotation, retry limits and audited replay.

## Use the CLI or Rust client

Set `ATOLL_SERVER` to the API origin and supply `ATOLL_TOKEN` or
`ATOLL_SESSION` through the process environment. The `--server` and
`--token` flags override the corresponding variables. Prefer the environment
to keep credentials out of process arguments. Without a configured server,
the CLI uses its limited local context.

In a terminal, `atoll auth login` asks for a sign-in name. Press Enter for
`owner` or pass `--handle` to skip the prompt. With piped input the first
line is still the password and the default name is `owner`.

Use `atoll ops call network.directory` to look up IDs by name. Remote
`atoll ops call` selects the network named by a top-level `network_id`
in the input. An explicit `--scope` takes precedence. Calls without either
keep their original scope.

```sh
atoll ops list
atoll ops describe system.info
atoll ops call system.info --json
atoll ops call audit.query --input @query.json --json
atoll ops call role.assign --input - --plan
atoll ops call role.assign --input @assignment.json --review
```

`--review` fetches a fresh plan, displays its effects and requires an
interactive staff confirmation. For ordinary changes, use `--plan` followed
by `--apply` with the plan ID. Override the retry key with
`--idempotency-key`, select a resource with `--scope` and continue reads with
`--cursor`. Machine output goes to stdout and errors to stderr. Remote calls
return the full response envelope in JSON mode.

| Exit | [CLI category](../../crates/atoll/src/main.rs) |
| --- | --- |
| 0 | Success |
| 1 | Internal failure |
| 2 | Command usage |
| 3 | Authentication or permission denied |
| 4 | Not found |
| 5 | Conflict |
| 6 | Rate limited or unavailable |
| 7 | Validation |

In Rust, construct `atoll_client::Client::new` with the API origin. Use
`bearer` for an API credential, `cookie` for a native staff session, or
the default same-origin browser session. `discover_page`, `read`, `dry_run`,
`plan`, `apply`, `invoke` and `events` work on Tokio and browser WASM.
See the [live transport tests](../../crates/atoll-api/tests/all/live.rs) for
typed calls and subscriptions.

### Scripts and a saved sign-in

`atoll auth login` keeps a session for later commands. Scripts on a machine or
account where somebody signed in see this, compared with versions before it:

| Command | Before | Now |
| --- | --- | --- |
| `atoll system info`, `atoll ops list`, `atoll ops describe` after a sign-in | Answered from this machine with exit code 0 | Ask the host of the sign-in. Exit code 3 if the session has ended, 6 if the host does not answer. The message names the host. |
| The same commands if `~/.atoll/sessions.json` is damaged or other users can read it | Did not read a file | Exit code 7 until you sign in again or remove the file. If the file is damaged, or other users can change it or its directory, `atoll auth login` needs `--server` or `ATOLL_SERVER` |
| `atoll system info` with `ATOLL_SERVER` set | Answered from this machine | Asks that server |
| `atoll ops call plan.list` | Did not exist | Returns an object with `plans` and `more` |
| A plan without `--json` | Printed the plan | Prints one more line on standard output with the next step. `--json` output is unchanged. |
| `atoll ops list` against a host, without `--json` and without `--scope` | Printed the operations | Prints one more line on standard output if operations are missing because they need a network |

A second `atoll auth login` to the same host ends the session it replaces. Its
confirmations no longer count, and commands that still run with it fail, for
example a long `atoll ops upload`. Scripts that run in parallel each use their
own `HOME` or `ATOLL_SESSION`. [Review from a
script](../architecture/ai.md#review-from-a-script) says how long the session
of a reviewer must last.

A script that must not depend on a sign-in sets `HOME` to its own directory or
names `--server` and its own `ATOLL_TOKEN`. `atoll auth logout` restores the
local answers.

## Review a contract change

After reviewing the registry and wire schemas, regenerate the offline
document and run the [drift and schema checks](../../crates/atoll-api/tests/openapi.rs).

```sh
ATOLL_BLESS_OPENAPI=1 cargo test -p atoll-api --test openapi openapi_snapshot
cargo test -p atoll-api --test openapi
cargo check -p atoll-client -p atoll-types --target wasm32-unknown-unknown
```
