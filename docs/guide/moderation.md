# Moderation team

This guide sets up moderators on an installation started with `atoll up`.
Every step is a registry operation, so the CLI, REST, MCP and Studio offer
the same steps. The rules are in
[Reports and cases](../architecture/cases.md#staff-directory).

## Add a moderator

1. As the owner, create the account: `account.create` with a handle,
   display name and password. The password works for 7 days, and the
   moderator chooses their own at the first sign-in. Until then the session
   can do nothing else. `account.password.reset` gives them a new one.
2. Assign the built-in `moderator` role in the network:
   `role.assign {account_id, scope: {"network": "<id>"}, role: "moderator"}`.

That is all. The moderator now acts with the role default limits: rank 1,
timed sanctions of at most 30 days, every kind, the whole network. Permanent
sanctions additionally need `moderation.permanent`, which only the owner
role holds.

Notifications in Discord and linked Discord accounts are optional. See
[Discord](discord.md).

## Handle a player

Open **Players** and start typing a name. Players online appear first,
followed by earlier visitors. Select a row for visit dates and time connected.
With `players.read` in a network, `player.list` returns retained visits newest
first. It holds everybody who is online or has a visit within the retention
period for `history`. Filter by name `prefix` and use a `limit` of 1–100. Over
HTTP, pass `next_cursor` as `cursor` on the next request envelope. Keep the input
unchanged. With `reference` the list holds exactly that person or nobody.

The first visit, the number of visits and the time connected need
`players.sessions`, which moderators have and supporters do not. Without it,
`player.list` leaves these three fields out.

A person hidden with `social.hide` appears in no list and causes no live event,
the counts of connections stay true, and only staff who may act on people
(`moderation.sanction`, `players.identity`, `players.links` or `social.moderate`)
can still look up the exact name. So can those who answer privacy requests
(`privacy.export` or `privacy.erase`). Everybody else gets “Unknown player”, as
for a name that does not exist, also from `player.sessions` and `observe.start`.
Readers who may not act on people do not see a hidden person in game results
either. `concealed` says how many entries are missing, and a hidden winner is
called “Hidden player”. The recipients of a public message leave hidden people
out in the same way. `chat.stream` (`moderation.chat`) does include what a
hidden person writes, because the players on the server read it too.

To kick a hidden person who is online, pass `session: true` to `player.lookup`.
It adds the live session that the kick needs, for staff who may act on people.

When a Minecraft name changes hands, its new owner gets it at their next login.
The earlier holder keeps everything else: sanctions, reports, links, friends and
support conversations belong to the person and never to the name. Until they
return under their new name, lists show the old one with `former_name: true`,
and the search finds both people. In the game it reads “(former name)”. A network
started with `--offline-dev` cannot tell who owns a name, so there a name stays
with the first player who used it.

**Players → Inbox** shows reports and appeals alongside support conversations.
Choose **Nothing wrong** or **Kick, mute or ban** to review and take a report
in one step. If a sanction succeeds but the report stays open, choose
**Close with an existing sanction**. For the same filters in
`moderation.case.list`, use `mine: true` for your assignments and
`oldest_first: true` to see the longest waits first. `subject` limits the list
to the cases about one player reference.

1. Find the player reference: `player.lookup {name}`.
2. Open a case: `moderation.case.open {subject, reason, evidence: [...]}`.
   Evidence entries are references such as message IDs or screenshot links.
   A player's own report (`/report` in game) also opens a case.
3. Issue the sanction against that case: `sanction.issue` with `case_id`,
   `subject`, the subject's current revision (`sanction.list`), kind, scope
   and `duration_seconds`. Null means without an end, and an end more than ten
   years away counts the same: both parties need `moderation.permanent`. Staff confirm the plan
   before it applies, and the length counts from that confirmation, however long
   the plan was open. For a fixed period, supply `starts_at` and `expires_at`
   instead.

A kick names the player's current session. If the player changes to another
server before you confirm, the kick follows them. If they left, connected again
or changed servers more than once, it is refused, because it would reach nobody.

## Support conversations

Moderators read, assign and escalate [support conversations](support.md). To
answer players as well, they need the role `supporter` in addition.

## Read network Insights

Select a network in Studio and open **Insights**. Choose 24 hours, 7 days,
30 days or 90 days. The last point includes the current hour or day so far,
in UTC. Choose **View data** for the chart values in a table. **Refresh**
updates the counts. A group selection changes only players and queues.

**Counting since** shows when this network began collecting figures.
For an existing network, that is the first start of Atoll with Insights.
New networks start counting at creation. Earlier events are excluded.
If the selected range begins before collection or reaches beyond retained
history, each dashboard shows the first available time. Tern uses those
same dates when you add figures to a question.

- **Activity** shows players online now, peak concurrency and estimated
  unique players per day. A transfer within the network counts the same
  player once. Queue waits cover admitted tickets. Abandoned tickets have
  their own count. First reply and resolution times cover completed
  observations. “No sample” means there was no recorded duration. The
  median and 90th percentile are [upper estimates](../architecture/moderation-integrations.md#dashboards).
- **Unresolved cases** includes all open and claimed cases, even older
  ones recorded since collection began. **View unresolved cases** loads
  all pages, oldest first. This separate read requires `moderation.read`
  and is audited. Follow a case link to the Inbox. Readers without assist
  access see the case timeline. Evidence requires `moderation.evidence`.
- **Oversight** shows repeat reports, appeal decisions, reversed sanctions,
  explicit chat filter exceptions, failed deliveries and authorized economy
  adjustments. Atoll has no built-in economy ledger.

The CLI, REST and MCP use the same network reads. Use `insights.activity`
with `{"range":"7d"}` and optionally a `group` ID, `insights.oversight` with
the same range, or `insights.cases` with `{}`. Range values are `24h` (the
default), `7d`, `30d` and `90d`. Supporters, moderators, administrators and
the audit duty can see activity. Administrators and the audit duty can see
oversight. The owner has all three reads.

With Tern configured, open **Ask** on Insights and choose **Add activity**
or **Add oversight**. Review the figures and edit your question before
choosing **Send**. Only the text you send goes to the provider.

## When a moderator leaves

Remove their role (`role.assign` with `remove: true`). Another moderator can
then claim their cases with `moderation.case.claim` and decide the appeals.
To move a case while its moderator is still on the team, an account with
`moderation.staff` runs `moderation.case.reassign {id, expected_revision,
assignee}`; without `assignee` the case goes back to the open cases.

## Reverse a decision

Whoever took part in a decision cannot revoke or reduce it. A second
moderator runs `sanction.revoke` or `sanction.reduce`, or confirms the first
moderator's plan with `plan.approve`. The longest length of a role limits what
is left after a reduction, counted from now. How long ago the sanction began
does not matter.

## Narrow or widen a moderator

Accounts with `moderation.staff` (the owner and `admin` roles) manage the
staff directory in Studio under **Settings → Team** or with operations.

- `moderation.staff.list` shows explicit entries and the limits that apply
  without one.
- `moderation.staff.set {account_id, limits: {rank, max_duration_secs,
  scopes, address_ranges, kinds}}` creates or replaces an entry. Ranks run
  from 1 to 999. Ranks do not protect a moderator's own player yet, see
  [Known limit](#known-limit).
- `moderation.staff.remove {account_id}` returns the account to the role
  default. To end moderation entirely, remove the role: repeat
  `role.assign` with `remove: true`.

Nobody changes their own entry or grants more than they hold. The one
exception is `address_ranges`: nobody has it by default, managers included,
and a manager can grant it to someone else without holding it. A network with
a single manager therefore needs a second one to give that manager the right.

## Appeals

A sanctioned player files an appeal in game with `/appeal`. The operations
also accept one from a linked player session on the web, but no route creates
such a session yet, so nobody can use that way and a banned player cannot
appeal. A moderator who did not take part in the sanction claims the
appeal's case and runs `moderation.appeal.decide`.

## Data retention and privacy requests

Open the installation in Studio and select **Data retention**. The page
applies across networks. It requires `audit.retention`. Reading audit
events requires `audit.read` and exporting them requires `audit.export`.
Grant each permission separately.

1. Check the counts due for cleanup under the saved policy. Set each
   period in days, except export access, which uses hours. Set private
   messages to zero to disable private capture everywhere. Raising this
   value leaves capture off until staff enable it for a channel.
2. Select **Review changes** and compare the old and new periods. Confirm
   only when ready. Shorter export access applies immediately. Cleanup
   can permanently remove eligible records on its next pass.
3. Check holds in order of their next review. To renew one, choose the
   reason and enter a future date within one year. To end preservation,
   review the release. End active restrictions through their moderation
   workflow before releasing the corresponding hold.

The same controls use `privacy.retention.preview` and the planned
`privacy.retention.change` operation. For a verified request in a network,
use `privacy.export` or `privacy.erase` and follow `job.get`. For
[nodes on separate hosts](../architecture/privacy.md#nodes-on-separate-hosts),
mount their stopped state volumes before planning the request. A job at
99% can be waiting for a running server to save and stop. Drain that
server before restarting it. The player can sign back in to the
network after world cleanup finishes. Only the original requester can use
`privacy.download` during its access period. See the
[data inventory and account checks](../architecture/privacy.md).

## Known limit

Privacy requests can verify an explicit staff account link. Moderation
decisions do not yet use those links to enforce two protections.

- A moderator can lift or shorten a sanction on their own player, and can
  decide the appeal of their own player. Atoll only refuses whoever took part
  in the original sanction.
- A moderator can sanction the player of another moderator, whatever the
  ranks are.

Until then, agree in the team that nobody handles their own player, and check
the audit log. It names who issued, lifted and decided.
