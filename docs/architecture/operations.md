# The operation registry

[Add an operation](../guide/add-an-operation.md) walks through a read and
a write. [ADR-0005](../adr/0005-operation-registry.md) defines the client
contract. The [registry tests](../../crates/atoll-ops/tests/all/registry.rs)
cover discovery, authorization, retries and rollback.

## Contracts and discovery

[`Operation`](../../crates/atoll-ops/src/lib.rs) supplies the input and
output types, stable dotted name, version, summary, description, required
capability, risk and idempotence. `VERSION` starts at 1. Increment it for
incompatible changes. Registration rejects duplicate names, including
collisions after MCP replaces dots with underscores.

| Registration | Handler | Result |
| --- | --- | --- |
| `register_read` | `ReadOperation::execute` | Query output in any mode |
| `register_mutation` | `Mutation::preview` and `apply` | Impact, plan or committed output |
| `register_job` | [`JobOperation`](../../crates/atoll-ops/src/jobs/worker.rs) | Impact, plan or a durable `JobRef` |

[`atoll_auth::registry()`](../../crates/atoll-auth/src/lib.rs) extends
`Registry::standard()` with control and identity operations. The trusted
host supplies the caller, scope, request ID and services through
[`Context`](../../crates/atoll-ops/src/context.rs). Handlers obtain
services with `ctx.service::<T>()?`. Domain crates own decisions such as
[scheduling](../../crates/atoll-control/README.md) and
[sanctions](../../crates/atoll-moderation/README.md).

`Registry::descriptors` filters by capability. Dispatch checks the grant
again before decoding input. A read can require extra grants for returned
fields with `read_grants`, recheck access to the result with `read_check`
or filter individual rows with `read_rows`. See [chat access](chat.md#configure-and-inspect)
for reads that require a live case grant.

The [CLI](../api/README.md#use-the-cli-or-rust-client) builds its short
commands from the local context, which grants only `system.read`. Use
`atoll ops call` for operations discovered on a host. Studio's
[console](../../crates/atoll-studio/src/console.rs) and
[MCP](ai.md#what-a-client-can-see) also filter which operations they offer.
The registry excludes `plan.approve`, mutations with sensitive inputs or
one-time outputs, and selected reads from MCP. The MCP server enforces
that restriction for discovery and calls.

MCP places plain object fields beside `mode`. For maps, unions, scalar
inputs or a field named `mode`, `plan_id`, `approval_token` or `cursor`,
the [tool schema](../../crates/atoll-mcp/src/lib.rs) uses an `input` wrapper.

[Input errors](../../crates/atoll-ops/src/decode.rs) report the published
field path in `details.path` or `.` for the whole input. A close misspelling
can produce `details.suggestion`. `ApiError::with_guidance` supplies a
specific next step.

## Changes that require a plan

[`Authenticator::context`](../../crates/atoll-auth/src/lib.rs) installs
`WriteServices` with the store and transactional audit sink. The
[mutation protocol](../../crates/atoll-ops/src/mutation.rs) uses the
following boundaries.

| Mode | Checks and effects |
| --- | --- |
| `dry_run` (default) | Check grants and preview against a snapshot. Return public impact. |
| `plan` | Bind the request, impact, private `observed` dependencies and expiration to a digest. Return the plan ID, digest, expiration and impact. |
| `apply` | Check the same caller, scope, input and plan ID. Recheck authority, expiration, preview and approvals in the write transaction. A stale plan returns `conflict`. |

The change, audit record, outbox event, plan consumption and retry receipt
commit together. An authorized retry with the same scoped request ID and
payload returns the receipt. A different change under that ID conflicts.
One-time credentials can't be replayed.

`Context::with_approval` binds a staff confirmation to the plan ID and
digest. The reviewer needs the operation and related grants in that scope,
plus `ops.production` for production or destructive changes.
`Context::with_agent_surface` enables redacted auditing of successful
previews and adds a single-plan `approval_token` to the plan response.
Apply checks it through `Context::with_approval_token` even for a plan
that also requires staff confirmation.

The registry sorts JSON object keys recursively for fingerprints. Override
`Mutation::normalized_input` to serialize typed defaults and aliases
consistently. Include every field that could affect execution. Keep secret
material out of impact summaries. Mark secret inputs with `SENSITIVE_INPUT`
and non-replayable credentials with `ONE_TIME_OUTPUT`. Neither is available
through MCP or the public plan index.

Use `HUMAN_CONFIRMATION` for protected operations beyond the built-in risk
and capability checks. A staff session can confirm another credential's
pending proposal with `plan.approve`. `plan.list` shows the proposals the
caller may confirm. The host supplies `ReviewerAuthority`
to verify the recorded staff session again in the apply transaction.
See [agent review and ordered batches](ai.md#authority-and-review).

### Map operations

For large immutable inputs, see the
[map operations and upload flow](../../crates/atoll-world/README.md).
The host validates the world and pins its immutable objects under a scoped
upload ID. Applying a `map.import` plan queues a durable job and returns a
`JobRef`. The worker verifies batches of objects outside the write transaction.
Publication rechecks the initiating credential, scoped upload, source revision
and collection fence. It consumes the upload in the same transaction as the
new branch, job completion, audit and outbox record. Cancellation leaves the
upload available for another plan.

The map catalog exposes reversible edits. `map.archive` retains all branch
heads and can be undone. Deletion and shared blob collection are outside the
registry. Any future destructive or production map operation must use the
corresponding risk classification for staff confirmation and `ops.production`.

## Queue long-running work

A `JobOperation` returns a `JobRef` on apply. Its input must round-trip
through Serde. Keep secrets out of the input and private checkpoint.

| Method | Contract |
| --- | --- |
| `preview` | Describe the final effects. Include revisions, evidence and artifact pins in `observed`. |
| `step` | Return `Step::Progress { percent, checkpoint }` to resume or `Step::Ready(value)` to request publication. A lease can expire mid-step. Keep work bounded and replayable. Never publish or charge here. |
| `publish` | Use the supplied transaction. The worker rejects stale leases, rechecks authority and the preview, then commits the terminal row, audit and outbox together. Stage external effects through the outbox. |

The API host and standalone MCP process run `Registry::run_jobs` with
`Authenticator::job_context` to restore the exact initiating credential
without extending its lifetime. Signing out therefore ends such a job. An
operation that sets `JobOperation::OUTLIVES_SESSION` can continue under the
requesting account. Each check reads its state and grants again. Work
started with a token still ends with the token. Use this flag only for work that is
harmless without its requester. Today that is `moderation.assist.triage`, which
stores an advisory note. A custom host must install its domain
services on the restored context too. See the [resumable test operation](../../crates/atoll-ops/src/jobs/tests.rs)
and [job API](../api/README.md).

The [privacy workflow](privacy.md) uses the same worker for resumable subject
requests and scheduled retention. It covers session verification, destructive
approval, authenticated downloads and adding a new data owner.

## HTTP and browser clients

The host opens one store and builds `atoll_api::Api` with that store and
`atoll_auth::registry()`. Install the trusted browser origin with
`with_origin` and serve the router with socket connect info. The listener
uses loopback by default and requires TLS for explicit remote exposure.
See the [v1 protocol and CLI reference](../api/README.md) for request
examples, limits, retries, exit codes and schema regeneration.

An API bearer or staff session is resolved for the requested resource
scope on every call. Only the login exchange receives an anonymous context.
Cookie POSTs require the configured Origin and a session-bound proof.
The host accepts confirmation of an exact plan digest from authenticated
staff and takes the reviewer identity from the session. The registry checks
the plan and reviewer again at commit.

`GET /v1/operations` and `GET /v1/openapi.json` use the same authorized
descriptors. The committed [OpenAPI document](../api/openapi.json) uses the
complete registry so CI can detect drift in any operation. The HTTP adapter
maps `CallRequest` to the registry call and uses the apply idempotency key
as its request ID. `CallResponse` carries a summary, typed output, trace and
optional continuation. The shared types are in `atoll-types`. A continuation
is resolved only after authorization. Registry reads and read denials still
go through the audit sink.

## Publishing changes

The mutation transaction appends an [`Applied` record](../../crates/atoll-ops/src/mutation.rs)
to `operation.applied` with a server-generated
event ID, operation name, request ID and the exact authorized scope. Set
`Mutation::PRIVATE_EVENTS` for changes visible only to the acting subject.
Keep arguments, secrets and results out of the event. Scope resource access
in the operation itself before permitting a change.

`POST /v1/events/ticket` binds a short-lived, single-use upgrade ticket to a
principal, mutation and exclusive cursor. The `/v1/events` socket follows
`Store::subscribe_from` for both replay and live delivery. Each socket has
its own bounded acknowledgement window. A full window that times out
produces a reset. Access is checked before delivery and during idle periods,
so revocation also terminates quiet streams. Native and WASM callers use
`atoll_client::Client::events` and persist the last processed cursor for
recovery across restarts. After restoring a backup, discard saved cursors,
refresh state and subscribe from zero. A cursor past the last durable event
ends the stream with `Conflict`. If the restored store has already reused
the cursor, the sequence number alone cannot reveal the restore.

## Runtime artifact limit

A server runtime is an executable, and a debug build is several hundred MiB.
`atoll_store::RUNTIME_ARTIFACT_MAX_BYTES` (2 GiB) is the one per-object limit
for runtimes. The control store opens its blob store with it, and the node
checks the runtime pin of an assignment against it, both when it fetches the
artifact and when it prepares an instance. Every other pin on the node, and
every blob that a fresh `BlobStore::open` handles, keeps the generic
`DEFAULT_BLOB_MAX_BYTES` (256 MiB). User-supplied content is bounded where it
enters: the pack compiler (256 MiB), world import (1 GiB archive, 16 MiB per
NBT file) and chat configuration (256 MiB). An object over the runtime limit
fails with `BlobError::TooLarge`, which a node reports as
`artifact_unavailable`. The node transfer encodes an artifact as base64 in one
response and holds it in memory, so a node on a small machine should receive
its runtime through the cache seed or an image until the transfer streams.

## Outbound webhooks

See [webhook delivery](webhooks.md) for registry operations, subscription
scope, key rotation, the signed envelope, retry policy and failure recovery.
