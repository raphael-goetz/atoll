# Add an operation

Define the contract and handler together in `atoll-ops`. Here is a small read
that returns the version with an optional product name. In the crate itself,
import these traits from `crate`. For domain work, call a Rust service obtained
with `ctx.service::<T>()?`.

```rust
use atoll_ops::{Context, Operation, ReadOperation, Registry, RegistrationError, Risk};
use atoll_types::ApiError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Options {
    #[serde(default)]
    labeled: bool,
}

#[derive(Serialize, JsonSchema)]
struct Version { version: String }

struct ShowVersion;

impl Operation for ShowVersion {
    type Input = Options;
    type Output = Version;
    const NAME: &'static str = "example.version";
    const SUMMARY: &'static str = "Show the Atoll version";
    const DESCRIPTION: &'static str = "Include the product name when labeled is true.";
    const CAPABILITY: &'static str = "system.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ShowVersion {
    async fn execute(&self, _: &Context, input: Options) -> Result<Version, ApiError> {
        let prefix = if input.labeled { "Atoll " } else { "" };
        Ok(Version { version: format!("{prefix}{}", env!("CARGO_PKG_VERSION")) })
    }
}

fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(ShowVersion)
}
```

Call `register(&mut registry)?` in `Registry::standard` alongside `system.info`.
The control host uses `atoll_auth::registry()` to add the identity contracts
and [control-plane operations](../../crates/atoll-control/README.md).
The control handlers in `atoll-ops` translate the principal's exact scope and
delegate scheduling and lifecycle decisions to `atoll-control`. See
[sanction decisions and enforcement](../../crates/atoll-moderation/README.md)
for the network policy, human confirmation and edge integration, and
[crates/atoll-auth/README.md](../../crates/atoll-auth/README.md)
for bootstrap, credential exchange and scoped request construction.
The [chat operations](chat.md#configure-and-inspect) describe which reads
require a live case grant and how to publish a filter revision.
Keep the dotted name stable and bump `VERSION` for incompatible changes. The
registry filters discovery and checks the capability again before execution.
`example.version` above is illustrative. The [registry](../../crates/atoll-ops/src/lib.rs)
excludes some operations from MCP, including `plan.approve`, mutations with
sensitive inputs or one-time outputs and selected reads. The
[MCP server](../../crates/atoll-mcp/src/lib.rs) applies that filter. Compare
the three calls below for `system.info` with the same principal after a rebuild.

| Surface | Call after registration |
| --- | --- |
| CLI | `atoll system info` or `atoll ops call system.info --input '{}'` |
| REST | `POST /v1/operations/system.info` with `{"input":{}}` on the host's `atoll_api::Api::router` |
| MCP | Start `atoll mcp --profile build` with an [authenticated profile](ai.md) and call `system_info` with `{}` |

Use `atoll ops describe system.info` to check both schemas. For nested inputs,
`--input @file.json` reads a file and `--input -` reads stdin. The CLI calls a
running host after `atoll auth login`, or with `--server` or `ATOLL_SERVER`;
otherwise it answers from this machine.

MCP arguments have one shape per tool, and the tool's input schema shows it.
Operation fields go at the top level next to `mode`, for example
`{"mode":"plan","group_id":"grp_...","replicas":2}`. The only exception is an
operation whose own input is not a plain object or has a field named `mode`,
`plan_id`, `approval_token` or `cursor`: all its fields go inside `input`. The
other shape is refused with an error that shows the expected arguments.

A rejected input names the field in `details.path`, and for a misspelled one
the nearest valid name in `details.suggestion`. Attach the next step to a
refusal with `ApiError::with_guidance` when the generic advice for its error
category would send the caller the wrong way.

## Changes that require a plan

Implement `Mutation` and use `register_mutation`. The control host supplies
`WriteServices::new(store, audit_sink)` through `Context::with_service`.
`Authenticator::context` installs the transactional audit sink and identity
services. The local demo grants only `system.read`.

1. In `preview`, read from the supplied snapshot. Put revisions and dependency
   pins in `Preview::observed` and public changes, warnings and recovery in
   `impact`. Dry-run returns this impact. Plan adds an ID, digest and UTC expiry.
2. Apply with the same input and the returned `plan_id`. The registry reruns
   the preview inside a write transaction. A changed digest or expired plan
   returns `conflict`. Protected plans require explicit staff confirmation
   through `Context::with_approval`. The reviewer must have the operation grant
   and, for production or destructive plans, `ops.production`. On a context
   marked with `Context::with_agent_surface`, such as every MCP session, plan
   also returns a single-plan `approval_token` and apply requires it through
   `Context::with_approval_token`. The token is checked against the stored plan,
   its normalized input and the caller in the commit transaction. Agent
   surfaces also audit successful dry-runs and plans, with arguments redacted
   by `audit::redact`.
3. In `apply`, stage all changes in the supplied transaction. Audit, outbox,
   plan consumption and the retry receipt commit together. Retry an uncertain
   commit with the same scoped request ID and payload. Credential issuance
   is single-use. Retrying it returns a conflict to avoid persisting secrets.

See `crates/atoll-ops/tests/all/registry.rs` for a working
mutation and `docs/adr/0005-operation-registry.md` for the
shared client contract.

For an example with large immutable inputs, see the
[map operations and upload flow](../../crates/atoll-world/README.md).
The host validates the world and pins its immutable objects under a scoped
upload ID. Applying a `map.import` plan queues a durable job and returns a
`JobRef`. The worker verifies batches of objects outside the write transaction.
Publication rechecks the initiating credential, scoped upload, source revision
and collection fence. It consumes the upload in the same transaction as the
new branch, job completion, audit and outbox record. Cancellation leaves the
upload available for another plan.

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

The map catalog exposes reversible edits. `map.archive` retains all branch
heads and can be undone. Deletion and shared blob collection are outside the
registry. Any future destructive or production map operation must use the
corresponding risk classification for staff confirmation and `ops.production`.

## Queue long-running work

Implement `Operation<Output = JobRef>` and `atoll_ops::jobs::JobOperation`.
Use `Registry::register_job` instead of registering a synchronous mutation.

1. Make the input round-trip through Serde. Keep secrets out of the input
   and private checkpoint. Describe the final effects in `preview`, including
   revisions, evidence and artifact pins in `observed`.
2. Run one bounded, replayable computation in `step`. Return
   `Step::Progress { percent, checkpoint }` to resume on another lease or
   `Step::Ready(value)` to request publication. A worker can lose its lease
   mid-step, so never publish or charge from this method.
3. Use only the supplied transaction in `publish`. The worker fences stale
   leases, rechecks authority and the preview, and commits the terminal row,
   audit and outbox atomically. Stage external effects through the outbox.

The API host and standalone MCP process run `Registry::run_jobs` with
`Authenticator::job_context` to restore the exact initiating credential
without extending its lifetime. Signing out therefore ends such a job. An
operation that sets `JobOperation::OUTLIVES_SESSION` finishes instead with the
account that asked: its state and grants are read again at every check, and work
started with a token still ends with the token. Use it only for work that is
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

The mutation transaction appends an `Applied` record with a server-generated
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
