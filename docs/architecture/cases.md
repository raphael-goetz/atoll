# Reports and cases

Step 84 adds durable [cases](../../crates/atoll-moderation/src/cases.rs) and
[registry operations](../../crates/atoll-ops/src/cases.rs). The boundaries
follow [MD-024 to MD-029](../requirements/moderation.md). Appeals belong to
step 85.

## File a report

In game, `/report <player> <reason>` runs on a listener with
[chat dispatch](chat.md#listener-dispatch). The listener finds the named
player among its own sessions and freezes up to eight of the newest public
(server channel) messages from that player that were actually delivered to
the reporter. The listener pins this author's entries in one read, then
seals complete snapshots up to a combined 220 KiB. They go to the control
host with the report, bound to the authenticated
session, and the reporter receives the case reference. A block after
delivery does not prevent reporting that message. Without eligible public
chat, the listener checks visibility before accepting a name. A hidden
player and an unknown name produce the same reply. A visible subject can
still be reported with an `unavailable` evidence status and no source
references.

The host can file a linked player's report with `moderation.case.report`
using a verified linked context and the listener's `History`. The operation
accepts up to 16 message IDs. It pins the subject's buffered entries in
one read and preserves only distinct public messages delivered to the
reporter. Omit the IDs to request recent context as in game. Expired
citations never cause unrelated recent messages to be preserved. A profile
UI belongs to a later step.

Every statement passes these checks in one transaction:

- Each reporter may file five reports in ten minutes.
- A report about a player with an open case joins that case. An identical
  repeat from the same reporter changes nothing. A newly cited source
  makes another statement eligible even if the reason is unchanged.
- Preserved messages are deduplicated by source message ID.
- Three or more independent reporters raise the priority. Reports never
  impose a sanction.
- Every snapshot must match its statement, sender, channel and delivered
  audience and pass the BLAKE3 check. The writer binds the preserved copy
  to the final case ID, which can differ from the provisional statement ID.

## Handle a case

| Operation | Grant | Effect |
| --- | --- | --- |
| `moderation.case.list` | `moderation.read` | Newest cases, optionally by `status`, with evidence withheld |
| `moderation.case.get` | `moderation.read` | Timeline in revision order. Evidence and its integrity also need `moderation.evidence` |
| `moderation.case.claim` | `moderation.read` | Take an open case |
| `moderation.case.comment` | `moderation.read` | Add a staff note |
| `moderation.case.resolve` | `moderation.read` and `moderation.sanction` | Confirm closure as the assignee with `no_action` or a sanction for this subject and case |
| `moderation.case.report` | Linked player's `social.write` | File a statement with optional source IDs |

Edits supply the case `id`, the `expected_revision` and one `change`. The plan
pins the observed revision, so of two staff members who claim at once exactly
one wins. The other receives a conflict and must refresh. A winner retrying
its claim gets the case unchanged. An example claim follows.

```json
{"id": "case_01J0000000000000000000000", "expected_revision": 1, "change": "claim"}
```

The timeline records `reported`, `evidence_attached`, `claimed`, `commented`
and `resolved` events. Resolution clears the open-case index, so a later
report opens a new case. The registry and in-game writer use the same
hashed case reference for audit. In-game reports commit their audit row,
private event and evidence in the same transaction.

## Evidence

A snapshot copies the delivery record, the exact displays and their
recipients, the capture and preservation times and a digest. It survives
buffer rotation and restarts. `Case::intact` checks the digest, case,
subject and matching attachment in the timeline. Only an authorized case
read includes source IDs, snapshots, digests and integrity flags. Listings
and edit receipts always omit them. Private channel
capture and investigation grants follow [chat evidence](chat.md#evidence-lifecycle).

The rolling buffer's age and size limits apply only to the original
messages. Preserved copies currently remain in the case after resolution.
The separate retention and erasure policy for case evidence is still
pending under [ADR 0013](../adr/0013-security-and-privacy.md).
