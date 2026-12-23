# Moderation integrations: Discord, account linking and AI moderation assist

This page covers step 88 (Discord and webhooks) and step 89 (AI moderation
assist), plus the support and player dashboards of step 90. Delivery itself
is the [webhook worker](webhooks.md); cases are described in [cases.md](cases.md).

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
destination. A rate-limit answer (429) is retried like any other failure.

A Discord webhook URL contains its token. As with every destination, whatever
its format, the address is sealed and shown only as scheme and host; see
[webhooks.md](webhooks.md#the-address-is-a-secret). A failed attempt records a
fixed word such as `connect` or `timeout`, never the text of the transport
error.

When all attempts fail, the delivery is marked `failed`, an audit row and an
outbox fact `webhook.delivery.failed` are written, and the case stays as it was.

## Linking a Minecraft player to Discord

| Step | Operation | Caller | Rule |
| --- | --- | --- | --- |
| 1 | `discord.link.request` | The player, from a linked session. No route creates a player's web session yet, so nobody can start the linking. | Returns an 8-character code once. It expires after 10 minutes and replaces any earlier code of that player. Only a keyed digest is stored. |
| 2 | `discord.link.confirm` | The network's Discord integration, with an API token (grant `discord.link`) | Submits the code, the player it was given to and the numeric Discord account ID. A used, expired, unknown or foreign code gets the same refusal. One Discord account links to at most one player per network. |
| – | `discord.link.remove` | The player | Deletes the link and any open code. |

Links and codes are registered with the privacy registry: export contains the
link, erasure removes link and code, and retention deletes expired codes.

### Who may confirm a link

Only an API token with `discord.link` may call `discord.link.confirm`. Every
signed-in session is refused, the owner's included, and so is every agent
token. The operation checks that the code belongs to the player. It cannot
check that the caller speaks for the Discord account: it takes the account ID
as given. Whoever confirms with a code they learned can therefore bind any
Discord account to that player. For this reason the staff roles `supporter`
and `moderator`, every `duty.*` role and `admin` do not hold the grant.

| Role | Holds `discord.link` | Meant for |
| --- | --- | --- |
| `integration.discord` | yes | The account that issues the integration's API token. It is not a staff role; do not assign it to a team member. Beyond the grants every role has, it can do nothing else. |
| `owner` | yes | Delegation. `role.assign` and `token.create` hand on only what the acting account holds, so without this grant nobody could set up the integration. |

Atoll has no service accounts. An API token has no role of its own: its
grants are the ones it names, limited at every request by the current roles of
the account that issued it. To give the integration its token:

1. As the owner, create an account that nobody else uses with
   `account.create`.
2. Assign the role **without a scope**:
   `role.assign {account_id, role: "integration.discord"}`. Issuing a token
   needs `auth.tokens` in an installation-wide session, and an assignment with
   a scope never carries `auth.*` grants. An account that holds the role only
   for one network can neither issue the token nor confirm a link.
3. Sign in once as that account, installation-wide, and issue the token for
   one network:
   `token.create {kind: "api", label: "Discord integration", capabilities: ["discord.link"], scope: {"network": "<id>"}, expires_at}`.
4. Give the integration only the token. Removing the role or disabling the
   account ends the token's access at once.

No role can be marked as "not for a person", so `role.assign` warns in its plan
but does **not** refuse `integration.discord` for a team member's account. Until the verified
path below exists, whoever can sign in as the owner or as an account that
holds the role installation-wide can still issue a token and confirm with it.
That takes a separate step, which the audit log records. The owner can also
put `discord.link` into a custom role.

Installations that used an earlier version: `supporter` and `moderator` lose
the grant with the update, without a migration, and so do the tokens such an
account issued. An integration that ran on one needs the steps above. Custom
roles that name `discord.link` keep it. Stored links stay, but none of them
proves control over the Discord account; do not base access decisions on them.

### Open parts of step 88

1. **One verified linking path.** Discord becomes a provider of the external
   links in [`players/links.rs`](../../crates/atoll-auth/src/players/links.rs),
   with proof of control over the Discord account. It replaces the code flow
   above and decides what happens to links stored by it.
2. **`Retry-After`.** A 429 answer is retried with the normal backoff; the
   delay Discord asks for is ignored.
3. **Delivery failures in Studio.** They are visible through `webhook.list`,
   `webhook.history` and the audit log, but no Studio page shows them.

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
  model. Earlier entries and their reviews are never overwritten.
- Retention removes annotations and attempts older than `policy.annotations` or
  whose case is gone. Erasure of the case subject removes them too, and a job
  that is still running can then send and store nothing. When a case is redacted
  for an erased reporter, chat recipient or staff member, its annotations and
  attempts go as well, because a summary may retell what that person wrote. An
  unresolved case keeps its text, and its annotations stay with it.
- A privacy export lists the annotations of the subject's cases with time, model
  and staff decision, and with score, labels and uncertainty unless the
  annotation was made from preserved chat. It never holds the summary, which
  retells reports of other people. Nobody is exempt, staff with the privacy duty
  included.
- An answer that was stored or given up leaves the memory of the control process
  with the next job maintenance, at most a minute later.
- Requests, results and reviews are audited as changes, reads as privileged
  reads.

## Dashboards

| Route | Operation | Shows |
| --- | --- | --- |
| `/support` | `moderation.support.summary` (`moderation.read`) | Open, claimed and resolved cases, high priority, oldest and median unresolved age, median time to resolve, outcomes, pending appeals and appeal outcomes. With `case=…` also the case's assist panel. Also open conversations, longest wait, first reply and resolution times of [live support](../guide/support.md), read from counters. |
| `/players` | `player.summary` (`players.read`) | Online now, active and sessions in 24 hours, known players, session starts per hour. |
| `/queues` | `queue.inspect`, `reservation.inspect` | Waiting players, oldest wait, rooms and matches (step 53). |

All three return numbers only.

## Built-in roles

| Grant | Roles | Why |
| --- | --- | --- |
| `discord.link` | integration.discord | Never a staff role: see [who may confirm a link](#who-may-confirm-a-link). |
| `moderation.assist` | moderator, duty.evidence | Triage reads case material and, with the evidence duty, preserved chat. It works only together with `moderation.read`, which `duty.evidence` does not carry: the base role has to. |
| `moderation.assist.manage` | admin | Turning the assist on decides what leaves the network, like other integration settings. |
| `moderation.read` | moderator | Reads cases, the assist status and the support summary, and is needed for every assessment. No other built-in role except the owner carries it, so `supporter` with `duty.evidence` can use no assessment. |
| `support.read` | supporter, moderator, admin | Reads [support conversations](../guide/support.md). |
| `support.respond`, `support.notes` | supporter | Answering players is a duty of its own. |
| `support.assign` | moderator, admin | Assigns and escalates conversations. |
| `players.read` | supporter, moderator and every duty | Reads the player summary. |

The owner holds every grant.
