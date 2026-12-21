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
the reporter. The
snapshots go to the control host with the report, bound to the authenticated
session, and the reporter receives the case reference. A report with no
eligible message still files the statement with an `unavailable` evidence
status and no source references.

Linked players can file the same report from the web with
`moderation.case.report`. They name message IDs from their own history, and
only public messages delivered to them are preserved.

Every statement passes these checks in one transaction:

- Each reporter may file five reports in ten minutes.
- A report about a player with an open case joins that case. An identical
  repeat from the same reporter changes nothing.
- Preserved messages are deduplicated by source message ID.
- Three or more independent reporters raise the priority. Reports never
  impose a sanction.
- Every snapshot must match its statement and pass the BLAKE3 check.

## Handle a case

| Operation | Grant | Effect |
| --- | --- | --- |
| `moderation.case.list` | `moderation.read` | Newest cases, optionally by `status`, with evidence withheld |
| `moderation.case.get` | `moderation.read` | Timeline in revision order. Evidence and its integrity also need `moderation.evidence` |
| `moderation.case.claim` | `moderation.read` | Take an open case |
| `moderation.case.comment` | `moderation.read` | Add a staff note |
| `moderation.case.resolve` | `moderation.sanction` | Close a claimed case as its assignee with `no_action` or a sanction ID |
| `moderation.case.report` | Linked player's `social.write` | File a report from the web |

Edits supply the case `id`, the `expected_revision` and one `change`. The plan
pins the observed revision, so of two staff members who claim at once exactly
one wins. The other receives a conflict and must refresh. A winner retrying
its claim gets the case unchanged. An example claim follows.

```json
{"id": "case_01J0000000000000000000000", "expected_revision": 1, "change": "claim"}
```

The timeline records `reported`, `evidence_attached`, `claimed`, `commented`
and `resolved` events. Resolution clears the open-case index, so a later
report opens a new case. The registry audits each call with a hashed case
reference.

## Evidence

A snapshot copies the delivery record, the exact displays and their
recipients, the capture and preservation times and a digest. It survives
buffer rotation and restarts. `cases::verify` recomputes the digest, so an
altered copy reports as not intact instead of disappearing. Private channel
capture and investigation grants follow [chat evidence](chat.md#evidence-lifecycle).
