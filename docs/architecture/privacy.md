# Player privacy and audit retention

Step 90A uses the existing operation registry, embedded database and job runner.
The control host installs the checked inventory in `atoll_auth::registry()`.
The registry lives in `crates/atoll-auth/src/privacy/`. Domain owners provide
their own storage handlers. The public operation contracts live in
`crates/atoll-ops/src/privacy.rs`. See [the security decision](../adr/0013-security-and-privacy.md),
[MD-046–050](../requirements/moderation.md) and [PL-025–026](../requirements/platform.md).

## Request an export or erasure

| Operation | Required authority | Result |
| --- | --- | --- |
| `privacy.export` | Linked player for themselves or network staff with `privacy.export` and a reason | Planned job returning a `job_id` |
| `privacy.erase` | Same ownership rules with `privacy.erase` and destructive-plan approval | Planned job returning a `job_id` |
| `job.get` | Requester with `jobs.read` and the original operation grant | Progress and terminal status |
| `privacy.download` | Original requester with current export authority in the same scope | Base64 ZIP and exclusive `expires_at` |
| `privacy.retention.preview` | Global staff with `audit.retention`, without a selected scope | Policy, eligible counts and review queue |
| `privacy.retention.change` | Global staff with `audit.retention` and human confirmation | Configure, renew or release |
| `audit.query` | Global staff with `audit.read` | Filtered page of events |
| `audit.export` | Global staff with `audit.export` | Machine-readable page with the same filters and continuation rules |

A game connection alone has no management grants. Complete the verified
`player.link.start` and `player.link.confirm` flow, then exchange a fresh
provider proof through `Authenticator::linked_session` and call
`Authenticator::linked_context` for every request. Choose the network on the
trusted host. The five-minute assertion is tied to the link generation. A
linked player can supply `{"locale":"de"}` or `{}`. A supplied reference must
match their own. An invalidated or expired assertion cannot resume a job.

The reserved `atoll` provider requires a current interactive staff credential
and the player's in-game confirmation. Only one player across the installation
can hold this binding to an account. When present it requires a fresh proof
from that account, including on self-service requests. A pre-existing generic
provider named `atoll` must be unlinked and verified again. Matching a name
or an external identifier to a staff handle cannot establish ownership.
Rotating the staff session or revoking the link invalidates pending authority.

Staff authenticate in the exact network, supply a `reference` and choose
`subject_request` or `legal_obligation` as `reason`. Staff need the installation-wide
privacy grant to act on a linked installation account. The `duty.privacy`
role covers requests. Owner accounts must relinquish protected status before
erasure and the bootstrap owner is protected. Delegated tokens cannot use
privacy or audit operations.

Use the usual [plan and apply flow](operations.md). A destructive plan needs
interactive staff confirmation with both `privacy.erase` and `ops.production`.
For a player request, an authorized reviewer in the same network inspects
`plan.get` and confirms the exact digest via `plan.approve`. The player applies
the approved plan. The worker rechecks the reviewer, requester, policy and
binding at publication. Reuse the same request ID and plan for a lost apply
response. An expired or revoked authorization requires a fresh request.

Use the job receipt as the input to `privacy.download`. A job ID alone grants
no access. The ZIP contains `data.json` with `locale` and `sections`, and
`README.txt` in English (`en`, default) or German (`de`). The operation returns
the bytes directly. No public file route, bearer link or ordinary artifact
digest is issued. Do not log the response. Each section is an independent
snapshot taken at its checkpoint. The archive excludes expired records at
selection time and omits credentials, free-form review text, unrelated actors
and internal session identifiers.

## Durability and erasure

The runner advances one source per lease. A private content-addressed section
is staged once under the job ID and section name. An interrupted worker can
reuse the section even if it lost the cursor update. Completion commits the
verified archive reference, audit event and job result together. The private
blob namespace has an independent set of collection roots. Expired downloads,
abandoned stages and unreferenced files are reclaimed on scheduled sweeps.
A policy reduction shortens access. A later increase cannot extend the
original deadline.

Erasure checkpoints discovery before a single fenced transaction removes
player profiles, live and historic sessions, links, challenges, directory
entries, staff credentials, delegations, private exports and derived indexes.
It also invalidates affected plans, receipts and pending jobs. Kraken severs
authorship and review attribution without rewriting immutable release bytes.
An open blocking vote remains a block. The erasing player's identity mapping
disappears, so staff use the audited job ID for follow-up. The job result,
structured reason, exception records and backup-expiry schedule commit
with the deletion. A failed commit leaves the previous state intact.

### Erasures across a restore

The [backup repository](../../crates/atoll-store/src/backup/erasures.rs)
keeps `erasures.json` outside the generations. Each entry is sealed for the
same recovery recipient as the backups. It holds a job ID, decision time,
deadline, rules, owner inventory, and the retention decisions used by the
owners, including their grounds and review dates. The selectors for the
network's player, directory reference and linked account are keyed digests.
There is no name, login credential or copy of the evidence in the list.
The installation key lives in `.backup-erasures.key` and in each encrypted
generation body. It authenticates the list and its repository identity.

The repository lock covers generation creation and the final erasure
transaction. An erasure records exactly which generations exist, so a clock
change cannot exempt an older copy or select a newer one. Even with scheduled
backups disabled, the configured repository must be writable. A failed
prepare aborts erasure. After a crash the original store can reconcile
`erasures.pending` against its committed deadline on the next scheduler run.
Every backup refreshes the list. An offline restore cannot guess the outcome
of a pending transaction. See [Restore](../guide/upgrades.md#restore) for
recovery and the limits of an explicit override.

Restore stages the matching decisions in `backup.replay`. Before opening
listeners, the host [runs the checked registry](../../crates/atoll-auth/src/privacy/replay.rs)
in decision order. It matches the player and account independently, even if
the restored account predates the link. Owners apply the recorded policy and
exceptions to records that exist in the snapshot. Later changes to a hold
are outside this decision. Review the restored queue against any subsequent
releases or renewals. Kraken removes attribution through its privacy owner.
Immutable content and release links keep their original digests.

Local node files can be newer than the store. Replay checks them even when
the player is absent from the directory. It clears matching player saves,
furniture ownership and queued results, and publishes a new checkpoint before
retiring the old one. A live erasure queues keyed selectors for the next
offline start. Until that cleanup completes, the same player cannot sign in
to reuse an old save. Control also checks late round submissions at commit.
New backups filter checkpoint and node files as they are read. They keep the
deadline but omit the spent selectors and file queue. The proxy rebuilds its
sanctions cache from the restored authority. Remote nodes and files outside
the installation need separate cleanup. The offline pass is safe to repeat. Each database deletion commits
with its audit record, deadline and removal from the replay queue. An
interruption leaves the remaining work and final retention sweep due at startup.

The `privacy.backup.expire` outbox event carries only the job ID, erasure
instant and deadline. The [scheduler](../../crates/atoll-ops/src/backups.rs)
reads `privacy.backup_expiry` and prunes the covered generations ahead of the
deadline even when normal retention would keep them. It collects unreferenced
objects and retires list entries once no covered generation remains. A
different repository cannot confirm expiry for the original one. Check
`backup.status` for unmet deadlines and expire operator-held copies by hand.

## Social relationships and presence

The [social owner](../../crates/atoll-social/src/privacy.rs) exports the
player's settings, visible relationship and invitation counts, and whether
they belong to a party. It omits other players, routes, staff concealment and
party identifiers. Network-keyed address selectors stay private to the current
session and are deleted on transfer, disconnect or erasure. Erasure removes
the player's current state, references on
other accounts, incoming and outgoing invitations and party membership. The
same transaction updates leadership and the deadline index. The retention
sweep applies the [invitation and reconnect deadlines](../../crates/atoll-social/README.md).
Social outbox events contain no player references.

## Game results

The `game_results` source owns `control.game_results`, the rounds games
played on arenas. The [result store](../../crates/atoll-control/src/results.rs)
has the callbacks. An export lists the player's rounds with game, time, place,
score and statistics, without other players. Erasure removes the player's
place and statistics from every round of the network, and the round's winner
and summary, because games write those texts and can name the player. The rest
of the round stays. Its key stays too, so a repeated report restores nothing.

Known gaps:

- Places and statistics carry the player's ID, but the winner is only a text.
  A round that names a player as its winner and gives them no place or
  statistic is therefore found by the player's current and retained names. A
  win under a name that retention has already pruned is missing from an export
  and keeps that name after an erasure. A reused name also matches the other
  player's win: an export lists that round, and an erasure clears its winner
  and summary. Sealing the winner's ID with the result would close this.
- A detached node can still deliver an old round after local cleanup has
  finished. Check its outbox before reconnecting it.
- Results have no retention period: they stay until erased.

## Sanctions and enforcement

The [sanctions owner](../../crates/atoll-moderation/src/decisions/privacy.rs)
covers network policies, decisions, issue indexes, enforcement projections,
the journal and its edge replicas. An export includes the subject's unexpired
actions and dates, plus any recent requester or reviewer roles of a verified
staff account. It excludes reasons, explanations, case and actor identifiers,
address selectors and staff exemptions. Erasure removes eligible decisions,
withdraws directory bindings and exemptions, and replaces the erased staff
account's attribution on other decisions with an unlinked identifier.

An active or scheduled ban, mute or confinement survives erasure under an
`active_case` exception. Review it within 30 days or by its earlier deadline.
An open-ended restriction requires ongoing review. End the restriction via
the moderation workflow before releasing its enforcement hold. A reduction
or reversal brings deferred deletion forward to the next sweep after the
restriction ends. Case owners can separately call `Retention::protect` for
`sanctions` with the `(NetworkId, SanctionId)` key. That hold still requires
its own release or expiry, even if the restriction ends. A closed case on
hold retains its subject index until the final protected decision is removed.

To prevent a fresh profile from bypassing a restriction, moderation keeps a
network-scoped lookup from a digest of the verified game identity to its
enforcement reference. Treat this lookup as personal data. A verified return
while enforcement is required reuses the reference and consumes the lookup.
Otherwise the sweep removes it when enforcement ends. Ordinary retention
uses the `audit` period after the later of the last decision and effective
end, or after the last decision for a reversal. For a warning or kick with
no expiry, the start counts as its end. Live restrictions never age out.

The authority scrubs replay data in the deletion transaction. A disconnected
edge still has its previous copy until it [reconciles](../../crates/atoll-moderation/README.md#integrate-a-trusted-edge).

## Reports and cases

The `cases` source owns the case store, the open-case index and report
quotas. Preserved chat snapshots of a resolved case follow the `evidence`
period and the rest of the case the `audit` period, both counted from
resolution. Open cases are deferred with an `active_case` exception. See
[case retention](cases.md#retention-and-erasure).

## Chat history

The `chat` source ([owner](../../crates/atoll-chat/src/privacy.rs)) covers the
evidence buffers, which exist only in the memory of each listener. It has no
section in an export: messages are kept for the capture window only, at most
24 hours. An erasure commits the opaque player reference to `chat.erasures`,
and the buffers drop that player, see
[chat evidence](chat.md). The row goes after 25 hours.

## Appeals

The `appeals` source owns appeal records and their per-sanction index.
Statements and reasoned responses are the appellant's personal data. A
decided appeal follows the `audit` period counted from the decision. A
pending appeal is deferred with an `active_case` exception. See
[appeal retention](appeals.md#retention-and-erasure).

## Support conversations

The `support` source ([owner](../../crates/atoll-moderation/src/support/privacy.rs))
owns conversations, messages, staff notes, delivery marks and counters. An
ended conversation is deleted 180 days after it ended, and an open one after 180
days without any message, note or change of state. Both periods are fixed.
Messages and notes go with their conversation.
An erasure deletes the player's conversations in any state, and replaces a
staff account in the conversations of others. An export holds the messages as
the player saw them. Notes follow the rule of
[case notes](cases.md#retention-and-erasure): they go with their record and an
export never contains them. The counters hold no reference to anyone and stay.

## Kraken attribution and content retention

The [Kraken history guide](../development/kraken-history.md) describes the
separate collection plan and offline backup format. The two retention
mechanisms share the store writer and have different responsibilities.

| Owner | What it changes | What it preserves |
| --- | --- | --- |
| Privacy erasure and the audit-age sweep | Account, delegation and approval fields in drafts, reviews, release and mutation audits, author briefs and recovery authorizations | Mutation sequences, change digests, release links, rollout gates and immutable content |
| Kraken collection | Unpinned manifests, revisions, candidates, closed proposal overlays and network blob roots under a reviewed reachability plan | Identity inventory, tombstones, generation links, audit evidence, live pins and recovery baselines |

Privacy scans the attribution tables across networks directly, including
closed drafts and collected generations absent from live lists. The inventory
contains content IDs, draft IDs and candidate digests. Retired content and
collected-release tombstones have no account fields. Custom items use this
same revision and mutation history. The player archive includes the subject's
roles and times, never item payloads, briefs, comments, other participants,
credential references or consumer identities. The `item.give` preview stores
no recipient in Kraken.

Expiry preserves the original author on a retained release so an author
cannot approve their own promotion. Once Kraken marks the release collected,
the next due privacy sweep clears that last field, even if its other fields
expired earlier. Active votes remain effective until closure. Erasure severs
authorship immediately, discards the erased author's open drafts and removes
their briefs and delegated credentials. It withdraws approvals while keeping
other authors' blocked work blocked. Only Kraken collection can reclaim
abandoned submission bytes. A pending recovery keeps its approved baseline
and threshold with an unassigned authorizer. Undated legacy discards and
guard decisions lose attribution on the first sweep.

An offline `HistoryArchive` is a copy held by its custodian. Current exports
reflect completed sweeps and erasures. For a standalone archive taken before either,
use `Kraken::import_history_with_privacy` with the erased account IDs from
the current erasure authority and the current audit cutoff. It verifies
the original archive, then installs and sanitizes records in one transaction
before recovery becomes visible. Never infer decisions from the older copy.
The custodian must still expire that copy on schedule.

## Configure and enforce retention

The following defaults are operator choices. Review them before deployment.
Times are UTC. Ordinary records expire at the exact cutoff.

| Policy field | Default | Owner |
| --- | ---: | --- |
| `messages` | 30 days | Routine messages |
| `private_messages` | 7 days | Private-channel capture, independently of collection consent |
| `evidence` | 180 days | Preserved case evidence |
| `staff_notes` | 90 days | Not applied yet: case and support notes go with their record |
| `audit` | 365 days | Staff audit, ended sanctions and Kraken activity |
| `export_hours` | 24 hours | Authenticated downloads |
| `annotations` | 30 days | Derived model output |
| `history` | 90 days | Closed player sessions and identity history |
| `backups` | 30 days | Backup expiry schedule |

Read `privacy.retention.preview` with `{}`. Edit the returned policy object,
then send the complete object under the `configure` key. Durations range from
1 to 3650 days, with exports limited to 1–168 hours. The runner checks for
due work on startup and every minute. A durable deadline prevents duplicate
sweeps. Enforcement commits owner changes, exception cleanup, audit and
outbox together. File collection follows the commit. The tests advance the
same clock through `Registry::run_maintenance`.

An erasure preserves unexpired security audit rows under finite exceptions
with a review within 30 days or earlier at expiry. A review date is a staff
obligation. It does not silently release an indefinite legal hold. Inspect
`protected` in the preview, ordered by next review. Use `renew` with `id`,
`reason` and a future `review_at` within a year, or `release` with `id`.
The next sweep deletes the deferred record after release or finite expiry.
Repeating an identical active hold returns the same review ID. A conflicting
decision or an attempt to revive a released hold fails.
Audit readers cannot change holds. Expired rows are hidden from ordinary
audit inspection and export even while physical pruning is pending.
The operation registry audits authorization failures and sensitive reads.
Keep record keys, identifiers, reasons containing
free text and archive bodies out of logs, diagnostics and metric labels.

## Register a data owner

The built-in inventory covers player tables and indexes, accounts and
passwords, interactive and delegated credentials, audit rows, sanctions and
their enforcement replicas, social relationships, parties, presence and
deadlines, game round results, Kraken drafts,
briefs, release and mutation history, rollout attribution, privacy files
and expiry metadata, and operation
plans, receipts and jobs. Declare each new table in the owning domain,
including indexes and caches. Keep the table list independent of handler
registration. The host can extend the inventory before it installs auth.

```rust
let mut privacy = atoll_auth::privacy::Registry::default();
privacy.require(evidence::PLAYER_TABLES);
privacy.register(evidence::privacy_source());
atoll_auth::register_with_privacy(&mut operations, privacy)?;
```

Return an `atoll_auth::privacy::Source` or compose it in a host adapter to
avoid a dependency cycle. Provide a stable lower-case section name, table
names and all six callbacks. Startup rejects missing, duplicate and undeclared
owners. Use a single source for records that share a lifecycle.

1. Discover the verified `Target` on the supplied snapshot, including expired
   records waiting for cleanup. Export eligible data and project only the
   subject's fields in `redact`. No callback may trust client-provided IDs.
2. Erase primary rows, indexes and derived data in the supplied write
   transaction. Stage external effects by stable ID through the outbox.
   Check `Retention::disposition` before deleting. Use `Retention::protect`
   to defer a deletion with a stable opaque key, reason and review time.
3. Share selection predicates between `preview` and `retain`. Keep protected
   records, remove due deferred deletions and use `Retention::cutoff` for the
   owner's policy field. Propagate failures to roll back the whole step.
4. Add a synthetic multi-party export, interrupted job, erasure and cutoff
   test. Exercise owner-specific denials without copying real records.

Chat and support should separate private capture
from ordinary messages and redact other participants. Evidence should own
its case references, preserved bytes and integrity metadata separately
from the ordinary buffer. AI owners should remove annotations, search indexes
and cached summaries with their source. These settings establish retention
hooks only and do not enable capture or create those later stores.
