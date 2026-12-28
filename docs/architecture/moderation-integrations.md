# Moderation integrations: Discord, account linking and AI moderation assist

This page covers Discord and webhooks, the AI moderation assist and the figures
about support and players. Delivery itself is the
[webhook worker](webhooks.md); cases are described in [cases.md](cases.md).
[Get notifications in Discord](../guide/notifications.md) has the steps in
Studio.

## Moderation events

Every path that changes a case or an appeal writes one outbox fact in the same
transaction: reports from Studio, the API or the game, appeal filing and appeal
decisions ([`atoll-moderation/src/notify.rs`](../../crates/atoll-moderation/src/notify.rs)).
The webhook projection turns them into these envelope types:

| Type | Payload fields | When sent |
| --- | --- | --- |
| `case.opened` | `case` (ID), `reference` (digest), `priority` | The first report opens a case. |
| `case.escalated` | `case`, `reference`, `priority` | Three independent reporters raise the priority to `high`. |
| `appeal.filed` | `appeal` (ID), `case`, `reference`, `outcome: null` | A sanctioned player appeals. |
| `appeal.decided` | `appeal`, `case`, `reference`, `outcome` | An independent reviewer decides: `upheld`, `reduced` or `lifted`. |

Facts carry only identifiers, the priority and the outcome category. Names,
player references, reasons, statements, notes, evidence and staff identities
never enter the outbox.

## Redaction and the Discord format

Every outgoing body is rendered and scrubbed in one place,
[`hooks/redact.rs`](../../crates/atoll-ops/src/hooks/redact.rs), called by the
worker when it claims a delivery. Two layers apply:

1. The projection admits only the fields in the table above.
2. Every string of the rendered body is scrubbed: e-mail and network addresses,
   UUIDs and player references are masked, and chat mentions (`@everyone`,
   `@here`, `<@…>`, `<#…>`) are neutralized.

A destination chooses its body with `format`:

| Format | Body |
| --- | --- |
| `atoll` (default) | The signed envelope described in [webhooks.md](webhooks.md). |
| `discord` | A Discord incoming-webhook message: a title, the priority or outcome, the first 12 characters of the reference and, when `studio_url` is set, a link to `/support?network=…&case=…` that requires sign-in. `allowed_mentions` is empty. |

Discord destinations keep the signature headers, retries with backoff, the
24-hour age limit, dead letters and pause-after-three-failures of every other
destination. When a rate-limit answer (429) names a delay in
`Retry-After`, the next attempt of that delivery waits at least that long, up to
the five minutes that are also the longest backoff. Other deliveries to the same
destination are not held back.

A Discord webhook URL contains its token. As with every destination, whatever
its format, the address is sealed and shown only as scheme and host; see
[webhooks.md](webhooks.md#the-address-is-a-secret). A failed attempt records a
fixed word such as `connect` or `timeout`, never the text of the transport
error.

When all attempts fail, the delivery is marked `failed`, an audit row and an
outbox fact `webhook.delivery.failed` are written, and the case stays as it was.
Studio lists the destinations with their state and the last failed deliveries
under **Settings**, **Connections**, **Discord and webhooks**
(`/settings/integrations`), from `webhook.list` and `webhook.history`.

## Linking a Minecraft player to Discord

Discord is a provider of the external account links in
[`players/links.rs`](../../crates/atoll-auth/src/players/links.rs). Its proof
is in [`players/discord.rs`](../../crates/atoll-auth/src/players/discord.rs).
[Set it up](../guide/discord.md) in Discord's developer portal and in Studio.

| Step | Who | What happens |
| --- | --- | --- |
| 1 | The player, in the game | `/link discord` shows a 10-character code. It lives ten minutes, works once and replaces an earlier code of that player. |
| 2 | The same person, in Discord | They type `/link` with the code. Discord sends the command, signed, to `POST /v1/discord/interactions/{network}`. |
| 3 | Atoll | It checks the signature and its age, consumes the code and links both accounts in one transaction. |

| Claim | Proved by |
| --- | --- |
| The Minecraft account | The live game session that asked for the code. No web session is involved. |
| The Discord account | The account ID inside an interaction that the network's own Discord application signed. |
| That the message comes from that application | Ed25519 over timestamp and body, checked with the public key an admin saved. |
| That the message is fresh | A timestamp at most 60 seconds from the clock of this host, and a code that works once. |

What is not proved: that both accounts belong to one person. Somebody who types
another player's code links their own Discord account to that player. The code's
message therefore tells the player to show it to nobody, and the player can see
and remove the link in the game. In the other direction, somebody can be talked
into typing a stranger's code. The answer names the linked character, so they can
[ask staff to remove the link](../guide/discord.md#what-is-not-proved); Discord
has no command for it.

Whoever controls the Discord application, or can change the saved key, can
assert any Discord account. `discord.configure` therefore needs a signed-in
staff session that holds the grant `discord.manage`, to plan and to apply.
`discord.get` shows the path of the endpoint. The grant cannot be delegated: API tokens, agents and characters that act for a staff
account never have it. An installed verifier for other providers cannot assert a
Discord account.

### The endpoint

The endpoint is public, because Discord has no Atoll credential. It accepts
nothing without a valid signature and runs nothing but the `/link` command.

| Situation | Answer |
| --- | --- |
| No application saved for this network, or no such network | 404. This is the default. |
| Missing or wrong signature, or an old timestamp | 401 |
| Discord's test of the address | The expected answer to a ping |
| Unknown, used, expired or foreign code | One message for all of them |
| The Discord account already has a link in this network | Says so, before the code is looked at |
| Linked | A confirmation with the name of the character |
| Over the limit of the Discord account | Says so at once, before the code is looked at |

Only the person who typed the command sees the message. Answers about a code
leave 250 milliseconds after the request arrived, or at the next multiple of
that, so the time does not tell a used code from one that never existed.

| Limit | Value |
| --- | --- |
| Body | 32 KiB, received within 3 seconds |
| Requests per source | 600 a minute, before the signature is checked. A source is an IPv4 address or the /64 of an IPv6 address. |
| Commands per Discord account and network | 10 a minute |
| Signed requests per network | 240 a minute. Commands over the limit of their account do not count. |

Atoll never trusts forwarding headers. Behind a reverse proxy all requests share
the proxy's address and so one budget, which unsigned requests can use up. Set a
[limit per client at the proxy](../guide/discord.md#before-you-start). At most
16,384 sources are counted at a time; while the table is full, new sources share
one budget.

### What is stored

| Stored | Not stored |
| --- | --- |
| The application's public key | A bot token, a client secret or any other Discord credential |
| A digest of an open code, with its player and expiry | The code |
| The Discord account ID of a link, with its time | Discord names, avatars, servers, or the interaction itself |

The digest has no secret key. It hides the code from a casual reader of the
store; a code is also useless after ten minutes or one use.

`player.resolve` shows the full Discord account ID of a link to staff with
`players.identity` (the role `duty.identity`, and the owner). In the game, the
player sees its last four digits.

Audit rows and outbox facts name the operations `player.link.discord` and, for
the player's own command, `player.unlink.discord`. Removal by staff is recorded
as `player.unlink`. None of them holds the account ID. Export contains the link and
the expiry of an open code, erasure removes both, and retention deletes expired
codes.

### Removing a link

The player types `/link discord remove`. Staff with `players.links` use
`player.unlink {reference, provider: "discord"}`. Both end every session that
was opened with the link. A new link to the same account does not revive them.
Turning Discord linking off or changing the key keeps existing links.

### The earlier flow

`discord.link.request`, `discord.link.confirm` and `discord.link.remove` took
the Discord account ID from whoever held `discord.link`. They are removed. No
installation could use them: a code needed a player's web session, and no route
creates one. The upgrade deletes what that flow stored, see
[the upgrade guide](../guide/upgrades.md#before-the-upgrade-discord-links-are-dropped).
The built-in role `integration.discord` still exists, so assignments stay
valid, but it only holds the grants every role has.

## AI moderation assist

Optional toxicity triage and case summaries, off by default. It uses the
network's provider from `assistant.configure`: the same settings, the same
sealed key and the same token and cost budget as Tern. There is no second
provider configuration.

| Operation | Grant | Purpose |
| --- | --- | --- |
| `moderation.assist.status` | `moderation.read` | Whether triage would run now and, if not, why. Also how many annotations of the last 30 days staff accepted and overrode. |
| `moderation.assist.configure` | `moderation.assist.manage` | Turn it on or off; `allow_remote_evidence` approves sending material to a remote provider. Turning it on clears an automatic pause. |
| `moderation.assist.triage` | `moderation.assist` and `moderation.read` | Start a job that scores and summarizes one case. Returns the job receipt. Hidden from MCP. |
| `moderation.assist.get` | `moderation.assist` and `moderation.read` | The newest request with its state, the annotation history and recent failed attempts of the case. |
| `moderation.assist.review` | `moderation.assist` and `moderation.read` | Record that staff accepted or overrode one annotation. |

### Advisory only

Results are annotations next to the case, labeled `advisory: true` in every
response and in Studio. Nothing in this path creates, changes or lifts a
sanction, changes the case or messages a player.

### The job

`moderation.assist.triage` is planned and applied like any other change. It is
refused while triage is off, while another request for the same case runs, while
two assessments of the same person run, when the case already holds 64
annotations, and when [somebody in the case is unknown](#what-leaves-the-server).
Otherwise it answers at once and the
[job worker](../../crates/atoll-ops/src/assist/triage.rs) does the rest.

- The job checks again before every request, a repair included: it is still
  active, no erasure removed it, triage is on and not paused, the provider is the
  one the text was prepared for, a remote provider is still approved, and the
  requester still holds `moderation.assist` and `moderation.read`, and
  `moderation.evidence` if chat is to be sent. If a check fails, nothing more is
  sent, nothing is stored, and the job ends as `failed`. The code is `forbidden`
  for a withdrawn grant or approval, `unauthorized` for a disabled or removed
  account or an ended API token, and `conflict` for the rest.
- The job belongs to the account that asked, not to its session. A moderator can
  start an assessment, sign out or close the browser, and find the result at the
  case later. A job that an API token started ends when the token does.
- Before every request it also looks up the people of the case again. If one of
  them was erased meanwhile, nothing more is sent and the attempt ends as
  `person_unknown`.
- The provider has two minutes. After that the attempt counts as `timed_out`.
  Other jobs, other moderation work and the shutdown of the control process do
  not wait for it.
- A request is sent at most once. If the control process stops during a request,
  the attempt is recorded as `interrupted` and not repeated, because the
  provider may have charged for it. Whatever a stopped control process, Tern
  included, had reserved for open requests is charged when it starts again,
  before it serves anything.
- `job.cancel` ends the job at once, and no repair follows. A request that is
  already on its way cannot be taken back: within half a second the connection
  is closed and the request is charged in full, because the provider may have
  worked on it. The same happens when an erasure removes the request or a
  failed check ends the job. If the answer had already arrived, only its real
  usage is charged. A new request for the case waits until the old one is closed.
- While the job waits, it writes no job event. Clients hear when it is queued,
  when it starts and when it ends. Studio reads only `moderation.assist.get` in
  the meantime, every five seconds.

### Who may read an annotation

An assessment retells its case, so reading, requesting and reviewing one needs
`moderation.read` besides `moderation.assist`.

An annotation made from preserved chat is marked `evidence: true`. Its score,
labels, summary and sources need `moderation.evidence`. Without that grant a
reader sees that the annotation exists, with its time, requester, model and staff
decision, and `withheld: true`. They cannot review it either. Annotations stored
before the mark existed count as made from chat.

### What leaves the server

| Sent | Not sent |
| --- | --- |
| The report reasons | Player references, UUIDs, case and account IDs |
| The preserved chat lines, if the requester holds `moderation.evidence` | Staff notes, evidence references, closing notes, sanctions |
| A placeholder and a role for each speaker | The names that the case knows, as described below |

- Every text first passes the scrubber of the notifications, which masks e-mail
  and network addresses, UUIDs and mentions.
- Then every name the case knows becomes a placeholder: the current and earlier
  names of the reported player, of the reporters and of the authors of the chat,
  and the login and display names of staff who filed a statement, are or were
  assigned, or claimed, reassigned, commented on or resolved the case. Letter case
  does not matter, and color codes (`&c`, `&#ff0000`) and underscores around a
  name do not hide it.
  `Player A` is always the reported player. Nothing is mapped back: a summary
  keeps the placeholders.
- If the identity service no longer knows one of these people, for example after
  an erasure, their name cannot be looked for. Then nothing is sent: the request
  is refused, or the attempt ends as `person_unknown` if the erasure came later.
  A resolved case that was redacted for an erased person holds a random
  reference in their place, so it cannot be assessed any more either.
- A player who was erased while a ban or another restriction holds their
  reference gets that reference back at the next login, but not their earlier
  names. They count as unknown from then on, and none of their cases can be
  assessed, new ones included.
- These names stay in the text:
  - names of people who have no part in the case;
  - names joined to other letters or digits, such as `xSteve` or `Steve123`;
  - names that are misspelled or broken up by spaces, signs or color codes;
  - earlier names that retention already removed from the player's profile.
- A remote provider also needs `allow_remote_evidence` (AI-038). When
  `assistant.configure` changes the kind, scheme, host or port of the provider, or
  removes it, that approval is withdrawn and must be given again. The preview
  names the host, and a planned approval is refused if the provider changed since.

### What the model may answer

The model must answer with exactly `score`, `labels` (a fixed set), `summary`,
`uncertainty` and `sources` ([`atoll-ai/src/triage.rs`](../../crates/atoll-ai/src/triage.rs)).
Player text is sent as quoted JSON data. An answer with any other field is
rejected and repaired as often as the limits of the provider allow.

### What pauses triage

Only the provider's own failures and the budget turn triage off for the network.
Status and the Studio panel show the reason. A failure that the text of one case
could cause stays with that case, and the next case works.

| What happened | Reason in `failures` | Pauses the network |
| --- | --- | --- |
| Cannot connect, key refused (401), payment required (402), wrong address (404), server error | `provider_failed` | Yes |
| The budget is too small even for the shortest case | `budget_exhausted` | Yes |
| The budget is too small for this case, or for its repair | `budget_too_small` | No |
| Somebody in the case is no longer known | `person_unknown` | No |
| Answer does not fit the closed format | `invalid_answer` | No |
| No complete answer in time | `timed_out` | No |
| The provider refuses this request (400, 403, 413, 422, 451) | `request_rejected` | No |
| The provider asks to slow down (429) | `provider_busy` | No |
| The case text is longer than one request may be | `too_long` | No |
| The control process stopped | `interrupted` | No |

Some gateways answer 403 when their own filter flags a text, so it stays with the
case. A key that is refused with 403 therefore fails case by case and does not
pause triage.

A pause of any kind also stops the jobs that were already queued.

A case keeps its 16 most recent failed attempts. They hold no case or answer text.

### History, privacy and audit

- Each run appends an annotation with its requester, time, provider kind and
  model. Erasing a staff account removes its attribution on other players'
  annotations and reviews. It removes that account's requests and failures
  and prevents an outstanding reply from being saved.
- Retention removes annotations and attempts at the `annotations` deadline or
  whose case is gone. Erasure of the case subject removes them too, and a job
  that is still running can then send and store nothing. When a case is redacted
  for an erased reporter, chat recipient or staff member, its annotations and
  attempts go as well, because a summary may retell what that person wrote. An
  unresolved case keeps its reports. Annotations still expire on schedule.
  Deleting a case or its preserved evidence removes its annotations and attempts.
- A privacy export lists the annotations of the subject's cases with time, model
  and staff decision, and with score, labels and uncertainty unless the
  annotation was made from preserved chat. It never holds the summary, which
  retells reports of other people. Nobody is exempt, staff with the privacy duty
  included. A verified staff account can also export its own request and review
  activity across networks without the case IDs or the players' identities.
- An answer that was stored or given up leaves the memory of the control process
  with the next job maintenance, at most a minute later.
- Requests, results and reviews are audited as changes, reads as privileged
  reads.

## Dashboards

| Route | Operation | Shows |
| --- | --- | --- |
| `/support` | `moderation.support.summary` (`moderation.read`) | Open, claimed and resolved cases, high priority, oldest and median unresolved age, median time to resolve, outcomes, pending appeals and appeal outcomes. With `case=…` also the case's assist panel. Also open conversations, longest wait, first reply and resolution times of [support conversations](support.md), read from counters. |
| `/players` | `player.summary` (`players.read`) | Online now, active and sessions in 24 hours, known players, session starts per hour. A known player is online or has a visit within the retention period. |
| `/queues` | `queue.inspect`, `reservation.inspect` | Waiting players, oldest wait, rooms and matches (step 53). |
| `/insights` | `insights.activity` (`insights.read`) | Player peaks and daily unique estimates, admitted waits, abandoned tickets, unresolved cases and support times. |
| `/insights` | `insights.oversight` (`insights.oversight`) | Network outcomes and exceptions, without case material. |
| `/insights` | `insights.cases` (`moderation.read`) | All unresolved case IDs, opening times and claim states, oldest first. |

### Reading Insights

Studio shows these figures on the page [Trends](../guide/trends.md). Over the
CLI, REST and MCP, use `insights.activity` with `{"range":"7d"}` and optionally
a `group` ID, `insights.oversight` with the same range, or `insights.cases` with
`{}`. Range values are `24h` (the default), `7d`, `30d` and `90d`.

All three Insights operations require an exact network scope. The registry
checks and audits each read. Opening the dashboard does not request case
IDs. Expanding the case list reads a separate ordered index and checks the
current cases. `moderation.case.get` still controls the timeline and
`moderation.evidence` controls preserved evidence. A group ID narrows player
and queue results within that network. Only Studio looks up group names.

The 24-hour view combines this UTC hour and the previous 23. Longer views
combine today so far and the preceding 6, 29 or 89 UTC days. The
[history policy](privacy.md#configure-and-enforce-retention) may shorten a
range. Each dashboard returns the start of collection (`counted_since`),
the first requested bucket (`requested_from`) and the effective interval
(`from` through `as_of`). The first bucket can begin partway through an
hour or day. Online players and unresolved cases are current at the read.
MCP signs the activity timestamp into continuations. Each page rechecks
access and the result digest. If the figures change, restart the read.

### How counts are maintained

Source writers update hourly and daily buckets in the same store transaction
as the change. A receipt hashes the network, event kind and stable source
key. Retries reuse it. Late events update their original bucket.

Collection starts when the control plane first starts with Insights or
when it creates a new network. The network keeps this timestamp across
restarts. Earlier activity is excluded. Reads use only the buckets,
current group totals and the open-case index.

- Session starts and ends at the same instant cancel in the network total.
  Each interval stores its population change and peak relative to its start.
  A late boundary recomputes the affected second, minute, hour and day.
  Reading backwards from the live population gives the peak in each bucket.
  Unassigned sessions count toward the network only. During bundled startup
  the local proxy closes surviving epochs from its previous process through
  the normal disconnect path before accepting players.
- Daily distinct players use 16,384 HyperLogLog registers per network or
  group and UTC day, allocated in pages. The hash includes the scope and
  date. Small counts use linear counting. Typical relative standard error
  is about 0.81%, without a guaranteed bound. Players online continuously
  since midnight come from the opening count minus overnight departures.
  An overnight player who leaves after midnight enters that day's sketch,
  so a later return still counts once. No daily roster is stored.
- A ticket contributes once on leaving a managed queue. Admission records
  its wait. Cancellation and expiry count as abandonment. A support ticket
  contributes its first staff reply once and a resolution for each finished
  cycle. Closing a resolved conversation adds no second resolution.
- An additional accepted report on a case is a repeat. Appeal outcomes say
  whether the sanction was upheld, reduced or lifted. Each reduction or
  revocation also counts as a reversal. A webhook failure counts after
  retries end. A successful audited `economy.adjust` change with a plan ID
  counts once. Atoll has no built-in ledger that issues these changes.
- A filter publication counts once if an explicit allow rule's text was
  previously restricted and is now allowed. Removing an earlier restriction
  can expose a retained allow rule and count as an override. This check can
  miss exceptions that affect only other matching texts.

### Timing accuracy

Merge the histograms before selecting the nearest rank, rounded up. The
result is the inclusive upper bound of that bin in whole seconds. The
bounds are 0, 1, 2, 3, 5, 10, 15, 20, 30, 45, 60, 90, 120, 180, 300,
600, 900, 1,800, 3,600, 7,200, 14,400, 43,200, 86,400, 259,200, 604,800
and 2,592,000. Zero is exact. Each other bound can overstate the ranked
whole-second sample by at most the gap from the preceding bound minus one
second. For example, 16 through 20 seconds all display as 20 seconds.
Above 30 days the result is the observed maximum and the error is at most
that maximum minus 2,592,001 seconds. Studio rounds up to the displayed
minute or hour for long durations. A missing percentile means no samples.

## Built-in roles

| Grant | Roles | Why |
| --- | --- | --- |
| `discord.manage` | admin | Names the Discord application whose signature proves a Discord account. |
| `moderation.assist` | moderator, duty.evidence | Triage reads case material and, with the evidence duty, preserved chat. It works only together with `moderation.read`, which `duty.evidence` does not carry: the base role has to. |
| `moderation.assist.manage` | admin | Turning the assist on decides what leaves the network, like other integration settings. |
| `moderation.read` | moderator | Reads cases, the assist status and the support summary, and is needed for every assessment. No other built-in role except the owner carries it, so `supporter` with `duty.evidence` can use no assessment. |
| `support.read` | supporter, moderator, admin | Reads [support conversations](support.md). |
| `support.respond`, `support.notes` | supporter | Answering players is a duty of its own. |
| `support.assign` | moderator, admin | Assigns and escalates conversations. |
| `insights.read` | supporter, moderator, admin, duty.audit | Reads aggregate activity without opening case files. |
| `insights.oversight` | admin, duty.audit | Reads aggregate decisions and exceptions. |
| `players.read` | supporter, moderator and every duty | Reads the player summary, the list of known players with their name and last visit, who is online and where, and looks up a player by exact name. |
| `players.sessions` | moderator | Reads when, how often and how long a player was here, and the exact session. |

The owner holds every grant.
