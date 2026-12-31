# Player privacy and audit retention

Privacy requests use the operation registry, embedded database and job runner.
The control host installs the checked inventory in `atoll_auth::registry()`.
The registry lives in `crates/atoll-auth/src/privacy/`. Domain owners provide
their own storage handlers. The public operation contracts live in
`crates/atoll-ops/src/privacy.rs`. See [the security decision](../adr/0013-security-and-privacy.md),
[MD-046–050](../requirements/moderation.md) and [PL-025–026](../requirements/platform.md).

## Data inventory

Table names refer to the embedded store. File paths are relative to the state
folder unless noted. Period names below refer to the [settings](#configure-and-enforce-retention).
Erasure can end these lifetimes sooner. Current state stays until it changes,
the owner removes it or a verified erasure reaches it. A hold can defer
deletion. Machine-readable exports use the handler names in the last column.
Some handlers only invalidate a cache or keep an enforcement record.

| What | Where | Purpose | Lifetime or cleanup | Handler |
| --- | --- | --- | --- | --- |
| Game UUID, name, prior names, profile, search indexes, bot logins | `players.profiles`, `names`, `references` | Identify a player within a network | Current profile, prior names for `history` | `players` |
| First-visit scene IDs | `arrival_scenes` in `players.profiles` | Play each arrival scene once across the network | Exported and erased with the profile | `players` |
| Routes, connection times and epochs | `players.live`, `players.sessions`, proxy and server memory | Delivery, transfer and reconnect | Current route until disconnect or revocation, previous epoch for the current move on the same proxy, closed sessions for `history` | `players`, connection teardown |
| Order of the player list: start of the last visit and its end | `players.recent`, `players.visits` | Show a page of players without reading everybody's sessions | As long as a session is kept, replaced at the next visit | `players` |
| Verified external identities, including Discord and staff | `players.links`, `external`, `accounts`, `pending`, `linked_sessions`, `staff_codes`, `discord_codes` | Ownership and login | Links until unlink, offers, staff codes and assertions 5 minutes, Discord codes 10 minutes | `players`, legacy unverified links removed by migration |
| Staff handles, names, roles, password hashes and the end of a temporary password, session fingerprints and indexes | `auth.accounts`, `handles`, `passwords`, `bootstrap`, `directory`, `staff_recipients`, `credentials`, `by_hash`, `inventory` | Sign-in, authorization and recovery | Account lifetime, a password that somebody else made works for 7 days, interactive sessions expire after 30 minutes idle or 12 hours total | `accounts`, `delegations` |
| Scoped automation credentials and last use | `auth.credentials`, `auth.inventory`, `auth.by_hash` | Act with an account's delegated authority | Credential deadline, revocation or account erasure | `delegations`, `accounts` |
| Staff account confirming a part | `parts.sets` | Check the account's current rights before a part acts | Until replaced, removed or erased with the account | `accounts` |
| Part files and content indexes | `parts.files`, `kraken.part_types`, `kraken.part_texts`, `packs.part_files` | Bind checked files, active type versions, translation proposals and pack assets to one network | File digests and retired type names remain for history. A switch replaces active bindings and translation requests. Published message pins remain until their retirement is published | Part installer and Kraken. These indexes hold names, IDs, versions and digests. Accounts and draft authorship are tracked separately |
| Part records, player references and pinned entries | `parts.records`, `record_players`, `record_versions`, `record_expiry`, `record_usage`, `prefixes`, `enrolments` | Keep progress across servers | Each record follows its declared `retention_days` from the last change. Shared records export only activity metadata. A write with the ID of a person outside the key and the marked fields is refused, because neither export nor erasure would find it. Erasure removes the whole affected record and its account. Opaque version markers and the total number and size per part remain | `part_records` |
| Player and record balances, payments and reversals | `control.part_balances`, `part_movements`, `part_reversals`, `part_payments` | Settle rewards and transfers once | Movement details follow `history`. Expiry leaves the balance intact. Erasure removes the account and its references from the other party's history. Spent receipt keys and the number of payments per part remain | `part_ledger` |
| Part delivery answers | `parts.receipts` | Return the first answer on retry | Answers follow `history`. Exports show the consumer and time. Erasure removes answers involving the player. Opaque keys still prevent repeat delivery | `part_receipts` |
| Failed deliveries of a part | `parts.failures`, `parts.missing` | Try again for those who still miss an event | Until the delivery works or is given up, at the latest when newer ones need the room. Only positions, times, names of recipes and the opaque keys of the missing answers, no player | Part worker. Accounts are tracked separately |
| Pending alarms for a part | `parts.alarms`, `alarm_deadlines`, `alarm_counts` | Deliver scheduled work after a restart | Until acknowledged, replaced or cancelled. Exports count alarms whose name or body contains the player's reference. Erasure cancels those alarms | `part_alarms` |
| Staff observation target, return position and state | `moderation.observations` | Return the observer safely after a switch or restart | Until restoration, finished records follow `history`. Erasing a target initiates restoration | `players` |
| Blocks, requests, friendships, parties, preferences, presence, session address selectors | `social.players`, `parties`, `deadlines`, `session_selectors` | Visibility, invitations and reconnect | Relationships until changed, invitations 60 seconds, reconnect grace 120 seconds, selectors for the session | `social` |
| Seats, tickets, queue positions, admission, reservations and match membership | `control.seats`, `control.queues`, proxy routing cache | Capacity, transfer and reconnect | Ticket, queue and match deadlines. Disconnect or reconcile occupied or uncertain seats before erasing. Replay digests and generation totals carry no player ID | `admission` |
| Reports, reporters, assignees, decisions, visibility, chat digests, delivery outcomes, snapshots, staff notes and quotas | `moderation.cases`, `cases.open`, `cases.quota` | Investigation and evidence integrity | Open cases reviewed, snapshots for `evidence` after resolution, notes for `staff_notes`, resolved cases for `audit` | `cases` |
| Sanctions, reversals, exemptions, enforcement lookups and delivery cursors | `moderation.sanctions`, `policy`, `index`, `count`, `subjects`, `current`, `changes`, `range_subjects`, enforcement bindings, deferred erasures and edge projections | Apply an active restriction across proxies and servers | Active or scheduled restrictions survive with a review, ended actions follow `audit`. Edge caches reconcile against authority | `sanctions` |
| Reciprocal game account references and a pending target session | `moderation.ban_pairs`, ban projections, `players.live` | Apply bans on both accounts after both players agree | Offers work for five minutes on the same sessions. Links last until withdrawal or erasure, subject to active and scheduled bans. Projections follow sanction retention | `sanctions`, `players` |
| Ban code nonce, keyed digest, filing count and reverse lookup | `moderation.ban_codes`, `moderation.ban_code_hashes` | Reissue the same code and limit access to one ban | Until expiry or 24 hours after lift, then swept. Erasure revokes the code even under a hold | `sanctions` |
| Appeal form IP address or IPv6 /64 and arrival time | Bounded queues in the host process | Limit page loads and code attempts | 60-second windows, cleaned on requests and every minute | Listener shutdown or window cleanup |
| Appeal statements, responses, reviewers and outcomes | `moderation.appeals`, `moderation.appeals.sanction` | Review a decision | Until decision or appellant erasure, then `audit` from decision unless erased | `appeals` |
| Whether a deleted appeal came from the game, a linked session or a ban code | `moderation.appeals.past` | Keep the limit of appeals per ban | As long as the sanction, without any text or name | `appeals` |
| Messages, audiences, delivery and filter results | Listener RAM, `chat.erasures` | Dispatch, participant reports and restricted evidence capture | Per-channel window up to 24 hours, private capture off by default. Erasure notice for 25 hours | `chat`, listener policy refresh |
| Reply targets, duplicate fingerprints, sender quotas and delivery metadata without bodies | Proxy chat pipeline and connection memory | Direct replies, abuse limits and delivery checks | Reply target for the session, duplicate check up to 60 seconds, quotas until refill, last 256 outcomes for at most 24 hours. Erasure clears the player's entries on refresh | `chat`, listener policy refresh |
| Tickets, posts, assignments, delivery and waiting indexes, notes and quotas | `support.*` and active connection memory | Continue a support conversation and hand it over | `messages` per post, `staff_notes` per note, `support` from end or last activity. Connection state ends on disconnect | `support` |
| Model assessments, staff decisions and attempts | `moderation.assist.annotations`, `moderation.assist.attempts` | Advisory case triage | `annotations` or removal of the case | `assist_annotations` before `cases` |
| Tern prompt, replies, in-flight work, token and cost totals | Studio and turn memory, `assistant.ledger`, `assistant.settings`, sealed key file | User-requested assistance and network budgets | Turn budget 180 seconds, view state until reload, network change or sign-out. Network totals and settings persist without an account or transcript | Turn teardown, `operations` and `kraken` for resulting plans and drafts |
| Round placements, scores, winner, summary, statistics, roster and retry identities | `control.game_results`, `game_starts`, `retired_rounds`, `round_erasures`, game host memory | Results, standings and duplicate prevention | `game_results` for records and erasure selectors, then a network cutoff and opaque retry digests | `game_results` |
| Round files awaiting ingestion or refused | Instance `data/results/` and `data/refused/` | Reliable transfer to control | Until delivered or `game_results` from seal, file age for legacy rows | `world`, `game_results` on ingestion |
| Commands, including item deliveries and rewards | `control.console`, generation `console/*.cmd`, server stdin | Deliver a command at most once per sequence | Command text for 60 seconds or until removed. Last 32 sequence records per instance retain rate and ordering data | `console`, node delivery |
| Delivery acknowledgements | `item-deliveries-v1.json` | Deduplicate grants | Last 32 request IDs and statuses, no recipient or item text | Server delivery ring, `operations` for the request |
| Menu, NPC and furniture clicks, first-visit requests, live queue placeholders | Instance `data/clicks/`, `data/live.json`, control and node memory | Execute approved actions, check first visits and show current positions | Clicks and requests 10 seconds, also while waiting for the server's report on a new release. Snapshot 15 seconds, answers 60 seconds, action cooldown up to an hour | `world`, live exchange |
| Players who used `/pictures off` | Server memory | Skip automatic scenes, game pictures and lightning | Until `/pictures on` or server shutdown, including across reconnects | Server process |
| Automatic scene timers and region membership | Server memory | Space out scenes for each viewer and detect crossings | Region membership lasts for the connection. The pause after playback lasts 200 ticks, including across reconnects to that server. | Server process |
| Inventory, position, statistics and advancements | World `players/{data,stats,advancements}`, legacy `playerdata`, `stats`, `advancements`, save variants and checkpoints | Restore progress | Life of the save, delete the selected player's files on erasure | `world` |
| World from before an upgrade, and the new digests of cleaned saves | Instance `data/rollout-checkpoint/`, `data/.tmp-rollout-v1-*`, `data/rollout-checkpoint.json` | Go back after an upgrade that changes the world format | Until the next such upgrade replaces the copy. Erasure removes the player from it, exports omit it. The digest list holds no player ID | `world` |
| Furniture ownership and pending changes | World `atoll-furniture.json` and instance furniture pages | Placement rights and staff inspection | Until removal or erasure. Keep the piece and clear its owner | `world`, dedicated furniture listing |
| Cached profile names, operators, allowlist and native restrictions | Server `usercache.json`, `ops.json`, `whitelist.json`, `banned-players.json`, `banned-ips.json` | Login, local rights and enforcement | Cache and ban deadlines, remove memberships on erasure. Active bans keep enforcement under review. No attribution by IP | `world` |
| Mob and block IDs, NPC definitions and runtime actors | `atoll-mobs.json`, `atoll-blocks.json`, content releases, actor memory | Restore entities and render interactions | Save or release lifetime. Entity IDs identify the entity, with no player ownership field. Live interaction state ends with the session | World and content lifecycle, `world` for clicks |
| Native entity ownership, trust, villager reputation, memories, interactions, leash, damage and projectile references | Per-dimension `entities/` regions in PUMP or Anvil format and their external chunks | Restore entity behavior | Save lifetime. Erasure removes matching player links and keeps the entities | `world` |
| Map access, pin comments, resolutions, votes and release attribution | `world.access`, `review_threads`, `release_index`, `releases` | Editing and approval | Access until removed, comments for `staff_notes`, closed votes for `audit`, open blocks remain effective. Assign another administrator before removing the last one | `maps` |
| Editing and undo history | `build.edits`, `build.edit_revisions`, build journal | Recovery and undo | Completed edits for `history`, in-flight journal until recovery. Erasure keeps the blocks | `edits` |
| Pending uploads, upload parts and staged worlds | `uploads.files`, `uploads.staged_worlds`, `world.uploads`, blob store | Resume and validate content | Default one-hour inactivity limit, open uploads capped at 24 hours. Staged world pins without uploader identity become eligible for [cleanup](../api/README.md#upload-files-and-manage-the-asset-library) after 24 hours | `uploads`, upload and blob collection |
| Library registrant and original filename | `assets.entries` | Identify the contributor | `audit` or erasure, preserving the published asset path and bytes | `assets` |
| Draft ownership, briefs, votes, authorship, rollout grants and mutation history | `kraken.drafts`, `briefs`, `release_audit`, `mutations`, `distribution` | Change history and separation of duties | `audit` with active approval and release safeguards described below | `kraken` |
| Webhook creator, redacted event references and delivery outcomes | `webhooks.destinations`, `deliveries`, `pending`, cursor | Notify configured destinations, retry and investigate failures | Creator until erasure or destination removal. Terminal and abandoned inactive deliveries for `webhooks`. External copies belong to the recipient | `webhooks` |
| Plans, approvals, job input, private event audiences and retry outputs | `ops.plans`, reviews, batches, consents, receipts, `ops.jobs*` | Confirmation, progress and retries | Plan deadline, staging up to one hour, terminal jobs and receipts for `history`. Keep up to 128 terminal jobs per principal plus unfinished work | `operations` |
| Durable event stream | `__atoll.outbox` | Deliver changes in sequence | Store lifetime. Private events use an opaque event ID and a live receipt lookup. Upgrade removes old audience strings | `operations` and store migration |
| Actor, scope, redacted target, grant failures, sensitive reads and outcomes | `auth.audit_rows`, head, change and pruning indexes | Accountability | `audit`, security or legal holds reviewed separately | `audit` |
| Export sections, ZIP, job binding and access deadline | `privacy.files`, `blobs/private-exports/` | Resume and download an authenticated bundle | Job staging deadline, then `export_hours` or revocation. Collect unreachable bytes at sweep | `exports` |
| Hold, reason, opaque record digest, review time and finite deadline | `privacy.holds` | Preserve required exceptions and remember deferred erasure | Through release or expiry and the owning handler's cleanup | Retention coordinator and named source |
| Deferred erasure selectors and acknowledgements | `privacy.world_erasure`, `.atoll-privacy/` under managed instances | Survive an interrupted handoff | Until writer acknowledgement. Consumed markers lose their selector before collection | `world` |
| Enrolled nodes on separate hosts | Original node volumes mounted at `privacy-nodes/<node-id>/` | Include offline servers in the same request | Mount through completion. Same deadlines as integrated instances. Excluded from control backups | `world` |
| Historical copies and erasure deadlines | Backup repository, `privacy.backup_expiry` and expiry event | Recovery and removal of older generations | Configured backup schedule bounded by `backups` after erasure, excluding private export blobs | `exports`, backup scheduler, repository custodian |
| Proxy routes, authentication, rate limiting, node caches and server profiles | Process memory, node content cache and generation status | Authenticate and route connections, provision instances | Session, bounded cache or process lifetime. Node content cache holds release bytes. Restart and reconciliation invalidate live projections | Connection teardown, `players`, `admission`, `sanctions` and `world` |
| Resource pack replies with a random connection ID | Proxy memory, `PackObservations` | Check delivery by release | Last 512 pushes per network in this process. A reconnect gets a fresh ID without an account lookup | Proxy observation window |
| Release a connection can display, custom items waiting for its pack, menus closed by a live update | Server and proxy memory | Show the right items and blocks while a release changes | Until the pack is applied or the connection ends. Saved items keep only their content ID and version. A live update keeps no copy of an inventory or a world | Connection teardown, `world` for saved items |
| Content and game updates for a running server | Instance `data/kraken-live-v1/` and `data/kraken-cache-v1/`, generation `reload.json`, `game-reload.wasm` and `game-reload.json` | Switch content or a development game without a restart | Release and build bytes, IDs, digests and public reasons, no player data. The live cache keeps the running and the next release, a game build stays until the next reload or removal of the generation | Node content lifecycle |
| Development viewers, overlay commands and tick profiles | `control.desired`, `control.health`, `control.health_partial`, generation `dev.json`, server memory | Private diagnostics for one login | Viewer list until newer health samples replace it, overlay command until the server acknowledges it, overlay until disconnect | None. A viewer is the entity number of one login, which the server does not use again while it runs. No name or UUID is kept with it |
| Diagnostics, metrics, standard output, crash status and panic notices | Diagnostic sink, proxy and server metric files, generation logs and `status.json` | Diagnose failures | Bounded rotating logs and current status. Filters mask recognized sensitive fields and omit panic payloads. Names and text printed by console commands can remain in stored and downloadable logs until rotation. External sinks follow their custodian's schedule | Diagnostics, monitor and instance access filters |
| Browser cookie and saved CLI credentials | Client profile and `~/.atoll/sessions.json` on the user's device | Authenticate requests | Client logout or replacement. Revocation and expiry invalidate any remaining client copy | `accounts`, `delegations` and client sign-out |
| Studio theme | `atoll_theme` cookie sent to the Studio host | Set the chosen theme before the page appears | Up to one year from the last explicit choice | Browser user |
| Studio display settings, last tabs, sort and filter choices, Home setup progress, named camera bookmarks, open draft ID and unsaved Kraken entries | Browser local storage on the Studio origin | Restore preferences and resume editing | Can survive sign-out. Saving or discarding an entry removes its matching recovery copy. Clear site data to remove all local copies | Browser user, outside network export and erasure |
| Public site scenes, controls, guide search text and results | Tide and Voyage in browser memory | Draw the page and search the downloaded guide index locally | Page lifetime. These modules set no cookies and write no local storage. Copy buttons write the selected example to the device clipboard on request | Browser and device user |

The public site host can log page and search index requests. The search
text stays in the browser. The browser may cache the public files. The
native Voyage preview tool writes PNG and WAV files to developer-selected
paths. It has no connection to a running network.

## Request an export or erasure

| Operation | Required authority | Result |
| --- | --- | --- |
| `privacy.export` | Linked player for themselves or network staff with `privacy.export` and a reason | Planned job returning a `job_id` |
| `privacy.erase` | Same ownership rules with `privacy.erase` and destructive-plan approval | Planned job returning a `job_id` |
| `job.get` | Requester with `jobs.read` and the original operation grant | Progress and terminal status |
| `privacy.download` | Original requester with current export authority in the same scope | Base64 ZIP and exclusive `expires_at` |
| `privacy.retention.preview` | Global staff with `audit.retention`, without a selected scope | Policy, eligible counts and review queue |
| `privacy.retention.change` | Global staff with `audit.retention` and human confirmation | Configure, renew or release |
| `audit.query` | Global staff with `audit.read` | Filtered page of events. `changes: true` returns committed changes only, without looking at the reads between them |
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

If a Minecraft name changes hands, the earlier holder's `players.profiles`
section marks it with `former_name: true` until that player returns under
another name. The marker remains when the dated name history expires.

## Durability and erasure

The runner advances one source or one page of a world survey per lease. A private content-addressed section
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
disappears. Staff in that network who have `jobs.read` and `privacy.erase`
can check the audited job ID with `job.get`. A self-erasure receipt carries
no requester identity. The audit entry `privacy.erasure.completed` records
the final acknowledgement. The job result,
structured reason, exception records and backup-expiry schedule commit
with the deletion. A failed commit leaves the previous state intact.

Erasing a staff account removes its ID from temporary passwords it issued.
Those passwords keep their deadlines. The same erasure clears the staff
member's attribution on moderation annotations and reviews, even when a
restored copy predates their player profile.

An upgrade does not repeat completed erasures. Earlier versions could leave
an issuer ID until the password changed, or staff attribution after a restore
until the annotation expired.

### Erasures across a restore

The [backup repository](../../crates/atoll-store/src/backup/erasures.rs)
keeps `erasures.json` outside the generations. Each entry is sealed for the
same recovery recipient as the backups. It holds a job ID, decision sequence
and time, deadline, rules, owner inventory and the retention decisions used
by the owners, including their grounds and review dates. A keyed record
digest identifies the action on each known case, appeal and sanction.
A legal hold and an enforcement hold can both apply to the same decision. The selectors for the
network's player, directory reference and linked account are keyed digests.
There is no name, login credential or copy of the evidence in the list.
The installation key lives in `.backup-erasures.key` and in each encrypted
generation body. It authenticates the list and its repository identity.

The repository lock covers generation creation and the final erasure
transaction. Owners first evaluate the erasure in a transaction that rolls
back. The worker seals and syncs the draft outside the database writer,
then rechecks authorization, repository binding and the decision in the
commit. A busy repository defers the job without using a retry. The signed
list identifies the generations it still covers. Recovery refuses a copy
outside that list unless the operator explicitly accepts the risk. Even with scheduled
backups disabled, the configured repository must be writable. A failed
prepare aborts erasure. After a crash the original store can reconcile
`erasures.pending` against its committed deadline on the next scheduler run.
Every backup refreshes the list. An offline restore cannot guess the outcome
of a pending transaction. See [Restore](backups.md#erasures-after-a-restore) for
recovery and the limits of an explicit override.

Restore stages the matching decisions in `backup.replay`. Before opening
listeners, the host [runs the checked registry](../../crates/atoll-auth/src/privacy/replay.rs)
in committed sequence, independent of clock changes. It matches the player
and account independently, even if
the restored account predates the link. Owners apply the recorded policy and
exceptions to records that exist in the snapshot. A case closed before
erasure, a decided appeal or a lifted ban follows the recorded action,
even if it was open in the snapshot. Later changes to a hold are outside
this decision. Replay does not sweep by age. Staff have 24 hours from the
first start to review and renew restored holds, even ones whose original
deadline has passed. Restarting does not renew this period. Kraken removes
attribution through its privacy owner.
Immutable content and release links keep their original digests.

### Managed worlds

The [world owner](../../crates/atoll-control/src/server_privacy.rs) reads the
network and environment from `node/identity.json`. It checks shared data and
old generations under `node/<environment>/instances/<instance>/` and local
build instances under `build/build-*/instance`. It rejects unexpected links
and unreadable private files. A player gets selected numeric save fields,
statistics and advancement progress, their own furniture anchors and access
flags. Raw NBT, inventories containing arbitrary text, other owners and
restrictions by address stay out of the archive.

The archive reports counts of native entity links, including links on
passengers. Erasure removes only recognized player fields with the selected
UUID. It keeps unrelated fields and entity IDs. Unsupported or damaged
regions, orphaned sidecars and chunks beyond the decoder's 16 MiB limit
need operator review. Surveys save their place between groups of up to four
entity regions and between instance roots. Active workers renew the lease
during a slow page. Consent and staging deadlines still apply. If either
expires, review a new plan before continuing.
This is logical erasure. It removes live records and reachable file entries.
Unallocated database pages, unused region sectors and other free space can
retain earlier bytes until reuse. Use storage encryption and the storage
provider's media disposal controls for that risk.

An approved erasure needs no change to development plans. An overlay plan
holds a connection number, which is refused once the player is disconnected,
and a reload plan holds only the number of players.

Revocation and the durable world request commit together. The job stays at
99% if cleanup needs the writer lock. Drain the affected server so it saves
and stops. Until cleanup finishes, the same player cannot rejoin this
network and load the old inventory. Other players and networks can still
sign in. The collector takes the lock, removes the player's current,
temporary and fallback files and clears furniture ownership. It replaces
changed checkpoints under their new digests and switches the current pointer.
The same step cleans the copy an upgrade keeps in `rollout-checkpoint`,
because a rollback would otherwise bring the player back.
`rollout-checkpoint.json` maps the digest recorded by the rollout to the
cleaned save, so `group.rollout.rollback` still works. If the copy matches
its digest but cleanup cannot publish its replacement, the original stays
and erasure remains pending. Repair an unreadable rename record before
retrying. A copy that no longer
matches its digest cannot be restored. Erasure deletes it, and a rollback of
that upgrade stops with `world_checkpoint_invalid`. Exports read only the
live world.
A development server that stopped because nobody was connected is cleaned
like every stopped server. The collector works on its files and does not
start it.
The next managed launch checks the journal before loading a save. Cancellation
after revocation records a late request and leaves cleanup in place. Retrying
an acknowledged delivery cannot delete progress made after a later login.
Backups continue during a pending world cleanup. The signed list covers each
generation whose snapshot includes the pending job. On restore the host
resumes that job against the restored world before opening its listeners.

The collector discards unpublished queue files after 60 seconds and clears
abandoned scratch saves under the writer lock. A damaged report awaiting
ingestion blocks a complete scan. Repair it or let it reach the
`game_results` cutoff by file modification time. The collector sets aside
malformed and oversized reports already in `refused` as `.invalid` files
and warns without logging their contents. They expire by file age.
Backups omit the refused queue.

**Restart the static lobby after erasing an operator.** Keep that player
disconnected until the restart. The lobby can still grant the old operator
level from memory after the entry has been removed from disk.

Active native player bans keep their enforcement ID with identifying prose
removed. End the ban on the server to clear its hold. The next review must
be within 30 days or by its earlier end. An IP ban alone does not establish
account ownership. The collector expires bans at their own deadlines.

### Nodes on separate hosts

For each enrolled node in the request's network that uses separate storage,
drain the servers and stop the node agent. This includes cordoned nodes.
An unused enrollment code needs no mount. On a Unix control host, mount the
original node state directory at `privacy-nodes/<node-id>/`. The directory
must contain the original `identity.json`, `agent.lock` and
`<environment>/instances/`. Use a filesystem with shared advisory locks
and stable device and inode numbers. Keep the volumes mounted and stopped
from planning through completion. Unmount them before resuming the agents.

The plan shows the number of detached nodes. Missing, busy, duplicate or
misidentified volumes prevent a complete request. The job checks volume
identities again during export and at publication. If a volume disappears
after revocation, restore the original mount to finish cleanup. A copy made
before the plan cannot be distinguished reliably from an original. Changing
only the copy would leave the server's data untouched.

An unavailable enrolled host delays its network's cleanup. Other networks
can finish. A volume that cannot be assigned safely, such as a local node
with a damaged identity file, can block the whole survey. Repair its
identity and check the mounts before the next sweep.

The control host cannot enumerate unmanaged standalone servers, offline
world copies or third-party destinations. Their
custodians must remove corresponding copies. Operators must also review
arbitrary authored text in signs, books, imported worlds and published content.
An account reference cannot reliably identify everyone mentioned in prose.

### Before uploading a map

Uploaded maps keep player data left by their authors. Erasure of a live
save does not rewrite the staged or published map. Restoring that map
can bring the data back. Work on a stopped copy before making the ZIP.

1. Remove `players/`, `playerdata/`, `stats/` and `advancements/`, including
   old saves and temporary copies.
2. Use an NBT editor to remove `Data.Player` from `level.dat` and any
   fallback copy. Check every dimension for player UUIDs in entity and
   block entity data, including owners, trust lists and villager memories.
3. Remove identifying text from books and signs. Inspect the finished ZIP
   and leave out any backup copies or files you could not check.

The `privacy.backup.expire` outbox event contains the job ID, erasure instant
and deadline. The live `privacy.backup_expiry` table holds a digest of the
random player reference for matching older snapshots. The backup scheduler
([crates/atoll-ops/src/backups.rs](../../crates/atoll-ops/src/backups.rs))
starts cleanup a day before the deadline, even when scheduled backups are
off. It covers snapshots taken before the erasure and those still waiting
for its world cleanup. If expiry would leave no recovery point, the
scheduler tries to take a replacement when enabled. The last good copy
stays until a clean replacement is available. The scheduler collects objects no
surviving generation references. An unreachable repository keeps its pending
deadline. Repair or remove unreadable manifests and check the backup status
to confirm cleanup. A returning
player with the same reference can see the erasure and expiry dates in
their export until the deadline. Copies the
operator made outside the repository must be expired by hand. Replay deletion
decisions from the current authority before serving a restored snapshot.
An older generation also restores its outdated privacy state.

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

## First-visit scenes

For [scenes set to play once](../development/scenes.md#start-a-scene-automatically),
the network records the scene ID before playback. The ID can appear even if
the player skipped the scene or lost the connection. The `players` export
lists up to 1,024 IDs in `players.profiles` under `arrival_scenes`. It omits
this field when the list is empty. Erasing the profile clears the list in
that network, so a returning player can see those scenes again.

An embedded server playing unpublished scenes has no network profile for
this purpose. It remembers the player and scene IDs in memory until shutdown.

## Game results

The `game_results` source owns `control.game_results`, the rounds games
played on arenas. The `control.game_starts` table holds network-scoped
player digests to check delayed reports. Erasure removes the player's digest.
Queued rosters expire on result acceptance. The same retention period as
results applies to outstanding starts and operator-managed rosters.
The [result store](../../crates/atoll-control/src/results.rs)
has the callbacks. An export lists the player's rounds with game, time, place,
score and statistics, without other players. Erasure removes the player's
place and statistics from every round of the network, and the round's winner
and summary, because games write those texts and can name the player. The rest
of the round stays. Once a result expires, a digest of its key prevents
duplicate ingestion. The host timestamps the result when the round ends,
before disk writes. A winner label that uniquely identifies a player in
the roster gets that player's identifier. Legacy and ambiguous labels
can only be matched against current and retained names. Statistics carry the
time their player joined the match, so an erasure covers everything from
that session, including a round that starts while the connection closes.
A development reload copies the running match in memory only and keeps these
times. It writes nothing but the result of the round it ends.
Replay combines
the network-bound name digests sealed at approval with names in the
snapshot. An old name may have disappeared or been reused.

The control host strips erased participants and summaries from delayed
reports sealed before erasure. It keeps network-specific identity digests for
the results period and then advances a network cutoff. Older reports and
reports without a seal can no longer establish freshness after this point.
Upgrade older nodes before resuming delivery.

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
evidence buffers, which exist only in the memory of each listener. Messages
stay out of exports and last at most 24 hours. An erasure commits the opaque
player reference to `chat.erasures`. Listeners discard that player's buffered
[chat evidence](chat.md) on refresh. The row expires after 25 hours. While
it exists, a player who returns under the same enforcement reference can
export the notice and expiry dates.

Set `private_messages` to zero to switch off private capture in every
network. The policy transaction publishes a new configuration revision
where needed. Private reads require a listener on the current revision.
Listeners clear the old buffers on refresh. Raising the ceiling leaves
capture disabled until an authorized channel change enables it again.

## Appeals

The `appeals` source owns appeal records and their per-sanction index.
The appellant's export includes their statement and outcome. It omits
the staff response and other participants. On networks with web appeals,
anyone with a valid code can read the player-facing reason and reply
for that ban. A lift leaves only an end notice and any lift reply for
24 hours. The `sanctions` source owns the two code indexes and excludes
them from exports. Erasure deletes both entries for the subject, even
if enforcement continues. The next verified refusal can issue a fresh code.
A decided appeal follows the `audit` period counted from the decision. A
pending appeal is settled when the appellant is erased. A hold can keep
the statement and settlement date without a staff verdict. See
[appeal retention](appeals.md#retention-and-erasure).

## Support conversations

The `support` source ([owner](../../crates/atoll-moderation/src/support/privacy.rs))
owns conversations, messages, staff notes, delivery marks and counters. An
ended conversation expires after the `support` period. An open one expires
after the same period without a message, note or change of state. Messages
and notes have their own shorter deadlines and go with their conversation
if it expires first.
An erasure deletes the player's conversations in any state. For a staff
account it removes authored notes and replaces attribution on replies in
other people's tickets without restarting the retention clock. Exports
include only the player's own unexpired messages. Staff activity includes
the role and date. Notes and staff replies stay private. The counters
contain no identities.

## Webhook retries

The delivery worker finishes retries for active destinations. For paused or
disabled destinations the sweep also removes abandoned attempts once the
`webhooks` period, 24-hour retry window and scheduled retry or 30-second
lease have all elapsed. Replaying a delivery starts a new retry window.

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
| `messages` | 30 days | Routine messages and support posts |
| `private_messages` | 7 days | Zero disables private capture. Positive limits still respect each channel's shorter window of at most 24 hours |
| `support` | 180 days | Ended or inactive conversations |
| `game_results` | 90 days | Round results, stats and delayed reports |
| `webhooks` | 30 days | Terminal deliveries and abandoned inactive retries |
| `evidence` | 180 days | Preserved case evidence |
| `staff_notes` | 90 days | Case and support notes, map comments |
| `audit` | 365 days | Staff audit, ended sanctions and Kraken activity |
| `export_hours` | 24 hours | Authenticated downloads |
| `annotations` | 30 days | Derived model output |
| `history` | 90 days | Closed sessions, prior identities, completed edits, job and retry history, part delivery answers, movement details, Insights buckets |
| `backups` | 30 days | Backup expiry schedule |

Open **Data retention** in Studio at installation scope or read
`privacy.retention.preview` with `{}`. Edit the returned policy object,
then send the complete object under the `configure` key. Durations range from
1 to 3650 days. Only `private_messages` accepts zero. Exports use 1–168 hours.
The runner checks for
due work on startup and every minute. A durable deadline prevents duplicate
sweeps. Enforcement commits owner changes, exception cleanup, audit and
outbox together. File collection follows the commit. The tests advance the
same clock through `Registry::run_maintenance`.

[Insights](moderation-integrations.md#dashboards) keeps at most 90 UTC
calendar days, including today. A shorter history setting fences old
buckets immediately. The scheduled sweep removes expired buckets, player
count changes, distinct-count registers, closed case revisions and event
receipts. The expiry index groups these rows by UTC day. Each transaction
removes at most 1,024 Insights data rows and their index entries. The
writer is free between batches. After an interruption the next maintenance
run resumes at the oldest remaining day. Increasing the setting cannot
recover discarded days. Receipts for live sessions stay through the session.
Open case references remain in a separate ordered index until resolution.
Deleting a resolved case also removes its revision from the projection.

The Insights owner registers all projection tables. Numeric rows contain
no player IDs, names, message text or case references. A subject erasure
ends their live session through the player owner. There is no per-player
entry to export or remove from an aggregate. Case access, erasure and
holds remain with the case owner.

An erasure preserves unexpired security audit rows under finite exceptions
with a review within 30 days or earlier at expiry. A review date is a staff
obligation. It does not silently release an indefinite legal hold. Inspect
`protected` in the preview, ordered by next review. Use `renew` with `id`,
`reason` and a future `review_at` within a year, or `release` with `id` and
`expected_revision` from the displayed hold. Review the current grounds and
dates in the plan. The plan also shows the expiry after renewal. A later
review date extends a finite hold to that date. An earlier review date
does not shorten it. An indefinite hold stays open until released.
A renewal requires a fresh review before release.
The next sweep deletes the deferred record after release or finite expiry.
Repeating an identical active hold returns the same review ID. A conflicting
decision or an attempt to revive a released hold fails.
Audit readers cannot change holds. Expired rows are hidden from ordinary
audit inspection and export even while physical pruning is pending.
The operation registry audits authorization failures and sensitive reads.
When the same credential repeats a read with the same input within five
minutes, Atoll checks the rights again but adds no second row. Another page,
another search text, another file or another filter is another read and gets
its own row. A chat stream or a server log that goes on, and the tiles of one
map, count as one read. Refusals and changes always get a row, and so does each
call of an agent, each downloaded privacy archive and each audit export.
A page of the player list that shows exactly one person records that person.
REST and MCP record refusals before dispatch with the request ID and a
trusted operation or endpoint name. To bound anonymous writes, each
authenticator limits anonymous and rate-limit refusal events to bursts of
five per operation and twenty overall, refilling over one minute. This
budget does not suppress registry denials or other authenticated authorization
failures. A player search uses a digest of a validated scoped reference
when available. Unresolved name and UUID searches record the operation alone.
Keep record keys, identifiers, reasons containing
free text and archive bodies out of logs, diagnostics and metric labels.

## Register a data owner

Declare each new table in the owning domain,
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

The [storage coverage test](../../crates/atoll-auth/src/privacy/inventory.rs)
scans Rust sources for table declarations, publication sites and literal
file kinds. For the native static site generator it checks the list of
Atoll dependencies instead. Their sources remain in the scan. Classify
new storage there and update the table above.
The scan follows workspace conventions. It cannot infer the contents of
arbitrary byte strings, dynamically generated filenames or third-party code.
Include a marker exercise for any new transport in the
[diagnostic test](../../crates/atoll/tests/up/redaction.rs).
