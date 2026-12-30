# Webhook delivery

Atoll sends committed events as HTTP POST requests with the header
`Content-Type: application/json`. Verify the signature over the raw body,
commit its work once per event ID, then return a 2xx status. A lost response
can cause redelivery even when the receiver completed its work.

## Event envelope v1

The [event projection](../../crates/atoll-ops/src/hooks/events.rs) selects
the fields to send for each event. This example shows a test delivery.

```json
{
  "id": "op_01J00000000000000000000000",
  "type": "webhook.test",
  "version": 1,
  "occurred_at": "2026-01-02T03:04:05Z",
  "environment": "network",
  "payload": {}
}
```

`id` is an opaque string. It stays the same across destinations, retries and
manual replays. `occurred_at` is the event's original UTC time in RFC 3339.
Kraken events use the release environment. The other events use `network`.
Dispatch on the integer `version` and the exact `type` string.

| Type | Payload fields | When sent |
| --- | --- | --- |
| `kraken.release.published` | `release` (ID), `generation` (integer) | A change or promotion publishes a release. |
| `kraken.release.rolled_back` | `release` (ID), `generation` (integer) | A restore or automatic recovery publishes a new generation. |
| `map.release.published` | `map` (ID), `release` (ID) | A map release is published. |
| `sanction.decided` | `reference` (opaque sanction ID), `category` | A sanction is issued, reduced or revoked. |
| `webhook.test` | Empty object | An operator requests a test for this destination. |

Case and appeal events (`case.opened`, `case.escalated`, `appeal.filed`,
`appeal.decided`) and the `discord` body format are described in
[moderation integrations](moderation-integrations.md).

Sanction categories are `warn`, `kick`, `mute`, `ban`, `confine`, `reduce`
and `revoke`. The projection omits player identities, addresses, chat,
decision reasons, evidence, staff identities and release contents. Treat
references as sensitive and require separate authorization for any lookup.

## Subscribe to a public event

Fetch `/v1/openapi.json` in the network scope. The `x-atoll-events` object
lists each event you can receive with its name, version, required right and
body schema. It is absent when there are no visible events. Built-in
projections require `webhooks.manage`. The test send has one destination
and cannot be selected as a subscription.

Use the name in the `events` array of `webhook.create` or `webhook.update`.
Part events also require the declared listener right. The worker checks the
authorizing account or token and the approved declaration before sending.
If authority is lost, check the permissions, update the subscription and
resume it. History and replay also check the listener right. A changed
declaration cannot release a queued body approved under the old one.
Choose the Atoll envelope format to receive the fields of a part event.
Discord messages for part events show only the event name.

For a WebSocket, post the name in `operation` to `/v1/events/ticket` with
`after` set to the last processed cursor, or zero to start. Open
`/v1/events` with protocols `atoll.v1` and `ticket.<ticket>`. A public event
has the usual `type: event` envelope plus `version` and `body`. Its
`topic` is the public name. Store the cursor with the effect, then send
`{"cursor":123}` using the cursor you received. Acknowledge in order.
Other events can use intervening cursor numbers. After a disconnect, get a
new ticket using your saved cursor. The server resumes strictly after it.

A part service must publish through the host's checked outbox in the same
transaction as its effects. Registration alone produces no events. The
service runtime is still pending in this build.

## Verify a delivery

The [sender](../../crates/atoll-ops/src/hooks/transport.rs) supplies four
headers. `X-Atoll-Event-Id` and `Idempotency-Key` both repeat the envelope ID.
`X-Atoll-Timestamp` contains decimal Unix seconds for this attempt.
`X-Atoll-Signature` contains `v1=<tag>`, with a second comma-separated
`v1=<tag>` during rotation. The current key's tag appears first.

Each tag is the unpadded URL-safe Base64 encoding of HMAC-SHA256. Use the
exact UTF-8 bytes of the issued secret string as the HMAC key. The signed
bytes are the ASCII timestamp header, one literal period byte, and the
unaltered request body, in that order. Preserve whitespace and JSON field
order. Use the signed body's ID for deduplication because the two ID headers
are outside the signature.

This Rust receiver uses `ring`, `base64` and `serde_json` from the workspace.
Pass the receiver's current Unix time as `now`. The example accepts five
minutes of clock skew in either direction. Limit the body size before
buffering it and reject missing or duplicate signature or timestamp headers.

```rust
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::hmac;

fn verified_id(
    secret: &str,
    now: i64,
    timestamp: &str,
    signature: &str,
    body: &[u8],
) -> Option<String> {
    let sent = timestamp.parse::<i64>().ok()?;
    if now.abs_diff(sent) > 300 {
        return None;
    }
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let signed = [timestamp.as_bytes(), b".", body].concat();
    let valid = signature
        .split(',')
        .filter_map(|s| s.trim().strip_prefix("v1="))
        .filter_map(|tag| URL_SAFE_NO_PAD.decode(tag).ok())
        .any(|tag| hmac::verify(&key, &signed, &tag).is_ok());
    if !valid {
        return None;
    }
    let event: serde_json::Value = serde_json::from_slice(body).ok()?;
    if event["version"].as_u64()? != 1 {
        return None;
    }
    Some(event["id"].as_str()?.to_owned())
}
```

Reject an invalid signature or stale timestamp before processing the event.
Validate the type and payload, then insert the verified ID under a unique
constraint in the same transaction as the local effect or durable work item.
If the ID already exists, return success without repeating the effect. Keep
the ID for as long as a replay could repeat that effect. An old event can
arrive with a fresh, valid signature. Avoid logging signatures or bodies.

## Signing keys and recovery

Save the signing secret in the receiver's secret store when creating a
destination or rotating its key. The [registry](../../crates/atoll-ops/src/mutation.rs)
excludes one-time credentials from retry receipts. A lost secret requires
rotation. Secret-bearing operations are excluded from MCP discovery and
execution.

During the 15 minutes after rotation, Atoll signs each request with both
keys. Switch the receiver to the new secret and verify a test delivery before
the deadline. The old key stops signing at the deadline. A second rotation
during this window returns a conflict.

The [key store](../../crates/atoll-ops/src/hooks/secrets.rs) encrypts the
signing keys together using ChaCha20-Poly1305 and authenticates the
destination ID and rotation deadline. The node generates `webhooks.key` in
the data directory. Restrict access to the service account. Unix systems
reject a key file with any group or other permissions. Keep a protected
backup of this file separate from the database backup and restore the
matching file before opening a restored store. A newly generated node key
cannot decrypt existing destinations. The same holds for `webhook-urls.key`,
which seals the addresses: keep and restore both files together.

## Configure a destination

The control host and standalone MCP host run delivery as part of
`Registry::run_jobs`. The [authentication registry](../../crates/atoll-auth/src/lib.rs)
installs the audit sink. A custom registry must install its transactional
sink with `Registry::enable_webhook_worker` before starting jobs. No broker or
external scheduler is required.

Use the same authenticated scope as the source. Content releases and sanctions
use the exact network scope. Map releases use the scope of the publishing
operation. The server records the creating principal as owner. A grant in
one scope gives no access to another scope's subscriptions or history.

The [operations](../../crates/atoll-ops/src/hooks/operations.rs) use the
[registry plan and apply protocol](operations.md). The REST path is
`POST /v1/operations/<name>`. The CLI accepts `atoll ops call <name> --input @file.json`.
MCP uses underscores in place of dots and excludes credential issuance.
Studio can use the authorized descriptors and OpenAPI schemas.

| Operation | Grant | Input and effect |
| --- | --- | --- |
| `webhook.create` | `webhooks.manage` | Supply the configuration below. Save the returned `id` and one-time `secret`. |
| `webhook.list`, `webhook.get` | `webhooks.read` | Supply an empty object or a destination `id`, respectively. Check state, pause reason, unresolved failures, failure streak and latest failure time. |
| `webhook.update` | `webhooks.manage` | Supply `id`, description and events; these replace the stored ones. An absent `url`, `format`, `environments` or `studio_url` keeps what is stored. An empty `environments` list selects all, an empty `studio_url` removes it. Network exceptions cannot be added or changed. |
| `webhook.rotate` | `webhooks.manage` | Supply `id`. Save the replacement secret and check `overlap_until`. |
| `webhook.test` | `webhooks.manage` | Supply `id`. Queue a signed test for just this active destination, independent of filters. |
| `webhook.disable`, `webhook.resume` | `webhooks.manage` | Supply `id`. Disabling suspends queued work and skips new events. Resuming reactivates the queue and clears the failure streak. |
| `webhook.delete` | `webhooks.manage` | Supply `id`. Destructive confirmation with `ops.production` removes the destination, secrets, queue and delivery history. Audit records remain. |
| `webhook.history` | `webhooks.read` | Supply `id`, optional `failed_only`, `limit` (1–100, default 25) and `before` (exclusive outbox sequence). Read newest first and continue with the last sequence. |
| `webhook.replay` | `webhooks.replay` | Supply `id` and `event_id` from a delivered or failed item. |
| `webhook.replay_failed` | `webhooks.replay` | Supply `id`, inclusive `from` and exclusive `until` as RFC 3339 failure times. Requires explicit staff confirmation of the planned selection. |

Example creation input for a release receiver under a network scope

```json
{
  "url": "https://receiver.example.invalid/releases",
  "description": "Release notifications",
  "events": ["kraken.release.published", "kraken.release.rolled_back"],
  "environments": ["production"],
  "allow_private": false,
  "development_http": false
}
```

Set at least one event type. An empty environment list selects every
environment. Query parameters, user information and fragments are rejected.
Only use endpoints approved for the selected data.

### The address is a secret

The path of an address often is the credential, so Atoll treats every address
as one. It is sealed with `webhook-urls.key` in the data directory, and the
worker unseals it only to send. `webhook.get`, `webhook.list`, plans and
previews show scheme and host, for example `https://receiver.example.invalid/…`.
Nobody can read the full address back, so keep it where you got it.

To change only the events of a destination, leave `url`, `format` and
`environments` out of `webhook.update`; they stay as they are. An address that contains `…`, as
copied from a read, is refused: give the full address or leave it out.

If `webhook-urls.key` is missing or does not fit, no destination with a sealed
address can deliver. Attempts fail with `signing_key` in the history.
`webhook.update` names the file in its error, and so does `webhook.create` when
the file is missing or damaged: it has the wrong size, or its group or others
have access to it. If only the permissions are wrong, correct them. An intact
key file from another installation is noticed only by the update. Atoll does not
make a new key while sealed addresses exist, because that would make them
unreadable for good. There are two ways out:

1. Put the original file back into the data directory, readable by the service
   account only. Backups made with `backup.create` hold it, and
   [`atoll restore`](../guide/restore.md) writes it with everything
   else; restore into a new directory and copy the file from there.
2. Without the file, delete every destination with `webhook.delete`, in every
   network, move a damaged key file away, and create the destinations again
   with their full addresses. The first one creates a new key. Each gets a new
   ID and signing secret, and its delivery history is gone.

If no address is sealed yet and the file cannot be created or read,
`webhook.create` says so in a different error. Check the free disk space and
that Atoll may write to the data directory, and move a damaged key file away.
No backup is needed, because nothing depends on the key yet.

Two destinations on one host look the same in a list. Only the description
tells them apart: name the receiver or the channel in it. Readers see the
description, so keep credentials and personal data out of it.

Destinations created by earlier versions may hold their address in plain text
in the store and its backups. Reads hide it, and the next `webhook.update` of
the destination seals it.

Admins and owners have the three ordinary grants. Only an installation owner
in an interactive staff session may create or change a private-network
destination. The additional `webhooks.private` grant cannot be delegated.
HTTPS is required. Plain HTTP needs both creation flags enabled and a
loopback host. Each [attempt](../../crates/atoll-ops/src/hooks/transport.rs)
resolves once and rejects the entire answer set if any address violates
policy. The client pins one address, keeps hostname verification, ignores
proxy settings and refuses redirects. The connect timeout is three seconds.
The ten-second total deadline includes DNS and the bounded diagnostic read.
Only allowlisted words from the first 256 response bytes enter history.

## Delivery and recovery

The [worker](../../crates/atoll-ops/src/hooks/worker.rs) reads the committed
outbox in batches of at most 64. One transaction queues each matching
destination and advances the consumer cursor. A new endpoint starts after
the current outbox tail. Changing the URL or the format cancels outstanding
deliveries.
Filters must match both at publication and at intake. Narrowing a subscription
also cancels queued deliveries it no longer accepts. A live send must finish
before disabling, deleting or editing its destination.

Each attempt is durably claimed before sending. The lease lasts 30 seconds.
A live process guard and revision checks prevent competing workers from
sending the same delivery concurrently or accepting a stale result. After
a crash, an unacknowledged attempt is marked `interrupted` when reclaimed.
History includes attempt time, status, latency, redacted excerpt and error
class. A missing status means the worker recorded no HTTP response.

Any 2xx status succeeds. Other outcomes retry after five seconds, doubling
each time, with up to 25 percent added jitter and a five-minute cap. If a 429
answer names seconds in `Retry-After`, that delivery waits at least that long, up
to the same cap; other deliveries to the destination go on. The budget is eight attempts or 24 hours from occurrence, whichever comes first.
Exhaustion records a persistent failure and emits `webhook.delivery.failed`
in the audit log and outbox. Three consecutive exhausted deliveries pause
the destination and emit `webhook.destination.paused`. A paused destination
keeps accepting events. Use `webhook.get` and `webhook.history` to diagnose
the cause, repair the endpoint, then resume and explicitly replay failures.

Both replay operations use the current authorized destination and filters,
retain the original signed event data and attempt history, and start a fresh
retry budget. A changed selection invalidates a bulk plan. Replan and review
the new count before confirming. Replays are audited and use the same event
ID, so a receiver that has already processed the event can acknowledge it
without repeating work.
