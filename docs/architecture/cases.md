# Reports and cases

Step 84 adds durable [cases](../../crates/atoll-moderation/src/cases.rs) and
[registry operations](../../crates/atoll-ops/src/cases.rs). The boundaries
follow [MD-024 to MD-029](../requirements/moderation.md).
[Appeals](appeals.md) (step 85) join the case that owns the sanction.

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

- Each player may file five reports in ten minutes.
- A report about a player with an open case joins that case. An identical
  repeat from the same reporter changes nothing. A newly cited source
  makes another statement eligible even if the reason is unchanged.
- Identical deliveries share one preserved copy. Different proxy audiences
  for the same source message retain their own sealed records.
- Three or more independent reporters raise the priority. Reports never
  impose a sanction.
- Every snapshot must match its statement, sender, channel and delivered
  audience and pass the BLAKE3 check. The writer binds the preserved copy
  to the final case ID, which can differ from the provisional statement ID.

## Staff open a case

`moderation.case.open` (grant `moderation.evidence`, carried by the built-in
`moderator` and `duty.evidence` roles) records a staff statement about a
player of the network with its reason and up to 16 literal evidence
references (message IDs, log lines, screenshot links), each an
`evidence_referenced` timeline entry after the statement. If the player
already has an open case, the statement joins it. Staff statements are not
rate limited. References follow the evidence rules: readers without
`moderation.evidence` do not see them, and they are cleared with the
preserved snapshots when the evidence period ends. The returned `case_id`
is what `sanction.issue` needs.

`sanction.issue` refuses, with the field named in the message, a `case_id` that
does not exist in the authenticated network (a case of another network is
unknown here), a case about another player, a resolved case, and a `subject`
that never joined the network.

## Staff directory

Live grants decide whether someone moderates; the per-network staff
directory (`crates/atoll-moderation/src/decisions.rs`) only narrows how far.
Limits are a rank, the longest timed sanction, scopes, kinds and the
address-range opt-in.

- An account that holds `moderation.sanction` in a network and has no entry
  uses the role default: rank 1, at most 30 days, the whole network, every
  kind, no address ranges. Assigning the `moderator` role is therefore the
  only step; no directory write follows it.
- An account that holds `moderation.staff` (built-in `admin` and `owner`)
  acts with the manager limits (rank 1000, no duration limit, no address
  ranges). The directory cannot narrow a manager. The owner who creates a
  network holds both grants there, so a creator has authority at once.
  `atoll up` writes no directory entry.
- `moderation.staff.candidates` lets a staff session with `moderation.staff`
  choose whose limits to set by name. It lists other active accounts that
  hold `moderation.sanction` in this network and have chosen their own
  password. Handling a case needs `moderation.read` as well, so somebody with
  only the `duty.sanctions` role is on this list and cannot be given a case.
- `moderation.staff.list`, `moderation.staff.set` and `moderation.staff.remove`
  (grant `moderation.staff`) manage explicit entries. Changes need a staff
  session and human confirmation. Nobody changes their own entry, an entry's
  rank must stay below the manager rank, and an entry can never allow more than
  the manager holds. `set` refuses an account that does not exist, more than 64
  scopes, a scope named twice and a malformed channel name. Removing an entry
  returns the account to the role default and drops its character bindings. No
  operation writes such bindings yet, see the [known
  limit](../guide/moderation.md#known-limit).
- Address ranges are opt-in for everyone. An entry has to grant them, also
  to a manager, and another manager writes that entry. Managers can grant
  them without holding them.
- Every directory change bumps the policy revision, which invalidates
  pending sanction plans.

A refusal names the limit that failed ("may not issue a ban", "may set
restrictions of at most 600 seconds") and points at a staff member with a
wider entry or at `moderation.staff.set`. Reversals (`sanction.revoke`,
`sanction.reduce`) refuse anyone who took part in the original decision with
"Independent reviewer required"; another moderator plans and applies the
reversal, or confirms the requester's plan with `plan.approve`. Appeal
decisions use the same limits for both parties.

One exception: whoever holds both `moderation.staff` and
`moderation.permanent`, which of the built-in roles only the owner does, may
take back or shorten a decision of their own. The adjustment in the sanction
history and the audit row then carry `own_decision: true`. While an appeal
against that decision waits, the exception does not apply, because it would
decide the appeal.

## Handle a case

| Operation | Grant | Effect |
| --- | --- | --- |
| `moderation.case.list` | `moderation.read` | Newest cases, optionally by `status`, with evidence withheld |
| `moderation.case.get` | `moderation.read` | Timeline in revision order. Evidence and its integrity also need `moderation.evidence` |
| `moderation.case.open` | `moderation.evidence` | Open a case as staff, or add a statement to the open case |
| `moderation.case.claim` | `moderation.read` | Take an open case, or a case whose assignee can no longer moderate the network |
| `moderation.case.reassign` | `moderation.staff` | Give an unresolved case to another moderator, or release it |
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

The timeline records `reported`, `evidence_attached`, `evidence_referenced`,
`claimed`, `reassigned`, `commented`, `resolved`, `appeal_filed` and
`appeal_decided` events. While any appeal is pending, the case cannot be
resolved with `moderation.case.resolve`. The last appeal decision closes
it. Resolution clears the open-case index, so a later
report opens a new case. The registry and in-game writer use the same
hashed case reference for audit. In-game reports commit their audit row,
private event and evidence in the same transaction.

### Cases of someone who left

A claim does not block a case once its owner lost the rights. An assignee who is
disabled or no longer holds both `moderation.read` and `moderation.sanction` in
the network counts as departed, and any other moderator can claim the case.
`moderation.staff.remove` releases the claims of the removed account in the same
change. A holder of `moderation.staff` can also move or release any unresolved
case with `moderation.case.reassign`, while the assignee is still on the team.
The new assignee needs both grants. Each of these adds a `reassigned` entry that
names who acted, the previous and the new assignee. The issuer of an appealed
sanction can neither take over nor receive its case.

## Moderate from a program

Studio does these steps for a moderator. A program or the command line does them
one by one.

1. Find the player reference with `player.lookup {name}`.
2. Open a case with `moderation.case.open {subject, reason, evidence: [...]}`.
   Evidence entries are references such as message IDs or screenshot links.
   A player's own report also opens a case.
3. Issue the sanction against that case with `sanction.issue`: `case_id`,
   `subject`, the subject's current revision (`sanction.list`), kind, scope and
   `duration_seconds`. Null means without an end, and an end more than ten years
   away counts the same: both parties need `moderation.permanent`. Staff confirm
   the plan before it applies, and the length counts from that confirmation,
   however long the plan was open. For a fixed period, supply `starts_at` and
   `expires_at` instead.

A kick names the player's current session. If the player changes to another
server before the confirmation, the kick follows them. If they left, connected
again or changed servers more than once, it is refused, because it would reach
nobody.

Whoever took part in a decision cannot revoke or reduce it. A second moderator
runs `sanction.revoke` or `sanction.reduce`, or confirms the first moderator's
plan with `plan.approve`. The longest length of a role limits what is left after
a reduction, counted from now. How long ago the sanction began does not matter.

`moderation.case.list` takes `mine: true` for your assignments,
`oldest_first: true` for the longest waits first and `subject` for the cases
about one player reference.

To add a moderator, use `account.create` with a password. It works for 7 days,
and the moderator chooses their own at the first sign-in. Until then the session
can do nothing else. `account.password.reset` gives them a new one. Then call
`role.assign {account_id, scope: {"network": "<id>"}, role: "moderator"}`. The
same call with `remove: true` ends it.
`moderation.staff.set {account_id, limits: {rank, max_duration_secs, scopes, address_ranges, kinds}}`
creates or replaces an entry in the staff directory. Ranks run from 1 to 999.

## Evidence

A snapshot copies the delivery record, the exact displays and their recipients,
the capture and preservation times and a digest. It survives buffer rotation and
restarts. `Case::intact` checks the digest, case, subject and matching
attachment in the timeline. Only an authorized case read includes source IDs,
snapshots, digests and integrity flags. Listings and edit receipts always omit
them. Private channel capture and investigation grants follow [chat
evidence](chat.md#evidence-lifecycle).

The rolling buffer's age and size limits apply only to the original
messages. A case copy follows the case lifecycle below.

## Retention and erasure

The [case privacy owner](../../crates/atoll-moderation/src/cases/privacy.rs)
is registered with the installation's
[privacy registry](../../crates/atoll-auth/src/privacy/cases.rs) as the
`cases` source, covering the case store, the open-case index and report
quotas. The [retention policy](privacy.md#configure-and-enforce-retention)
sets the following periods.

| Record | Kept | Then |
| --- | --- | --- |
| Staff comments and closing notes | `staff_notes` days from writing (default 90), or until the case is deleted | The text is cleared. The event and revision stay on the timeline |
| Open or claimed case and its evidence | Until resolved | The case remains active even when old note text expires |
| Preserved snapshots of a resolved case | `evidence` days after resolution (default 180) | Snapshots are erased. Each `evidence_attached` entry keeps its message ID and digest and the timeline gains one `evidence_erased` entry with the count |
| Rest of a resolved case (timeline, reasons) | `audit` days after resolution (default 365), never shorter than `evidence` | The case is deleted |
| Report quota rows | Ten-minute window | Pruned once no filing is recent |

A deadline equal to the sweep instant has expired. A privacy hold on a case
defers all three steps. Releasing a hold schedules deletion on the first
sweep after the case is resolved, even when it is still open at release.

An erasure request for a player or staff account:

- deletes resolved cases about the player,
- redacts resolved cases they reported or handled: their reporter reference
  or staff account is replaced, their reasons and notes are cleared and the
  preserved snapshots are erased, because snapshots list every recipient and
  cannot be edited without breaking their digest,
- erases snapshots of resolved cases in which they were a recipient,
- removes their report quotas,
- removes their messages from the [chat history](chat.md) that evidence is
  taken from, and their reference from the recipients of other messages,
- defers open and claimed cases with an `active_case` exception reviewed
  every 30 days.

So an erasure removes at once what no open case needs: closed cases, their
snapshots and the chat history. What a case preserved stays until the case is
resolved, even if the player asked for erasure, because the decision and a
possible appeal rest on it. Once the case is resolved and staff release its
`active_case` exception, the next sweep deletes it.

A message ID may stay in an audit row after the case evidence is erased. It
names no person by itself and does not lead to anything the erased player
wrote in the chat history. Another case that preserved the same message still
shows it for as long as that case keeps its evidence.

An export lists the player's own role, dates, case status and own reasons.
It omits other reporters, recipients, evidence and staff notes. Once the
audit period ends, the case is omitted even if a hold or evidence period
keeps it in storage.

Claim, comment and resolution receipts store only the case ID and revision.
A retry reads the current case with the caller's current permissions. If
the case has since changed revision or disappeared, the retry fails.

## Notifications and AI moderation assist

Opening or escalating a case and filing or deciding an appeal notify webhook
and Discord destinations with identifiers only. Optional, advisory triage and
summaries of a case are described in
[moderation integrations](moderation-integrations.md).
