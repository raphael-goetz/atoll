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
| `moderation.assist.status` | `moderation.read` | Whether triage would run now and, if not, why. |
| `moderation.assist.configure` | `moderation.assist.manage` | Turn it on or off; `allow_remote_evidence` approves sending material to a remote provider. Turning it on clears an automatic pause. |
| `moderation.assist.triage` | `moderation.assist` | Score and summarize one case. Hidden from MCP. |
| `moderation.assist.get` | `moderation.assist` | The case's annotation history. |
| `moderation.assist.review` | `moderation.assist` | Record that staff accepted or dismissed one annotation. |

Limits and guarantees:

- **Advisory only.** Results are annotations next to the case, labeled
  `advisory: true` in every response and in Studio. Nothing in this path creates,
  changes or lifts a sanction, changes the case or messages a player.
- **Data minimization.** The request contains report reasons and, only for
  callers holding `moderation.evidence`, the preserved chat lines. Players
  appear as roles (`subject`, `reporter 1`, `other player`) and every text
  passes the same scrubber as notifications. A remote provider additionally needs
  `allow_remote_evidence` (AI-038). The provider is shared with Tern: when
  `assistant.configure` changes its kind, scheme, host or port, or removes it, that
  approval is withdrawn and must be given again. The preview names the host,
  and a planned approval is refused if the provider changed since.
- **Strict answers.** The model must answer with exactly `score`, `labels`
  (a fixed set), `summary`, `uncertainty` and `sources` ([`atoll-ai/src/triage.rs`](../../crates/atoll-ai/src/triage.rs)).
  Player text is sent as quoted JSON data; an answer with any other field is
  rejected and repaired once at most.
- **Failure is quiet and visible.** A spent budget or a failing provider pauses
  triage and records why (`budget_exhausted`, `provider_failed`); status and the
  Studio panel show the reason. Moderation keeps working.
- **History.** Each run appends an annotation with its requester, time, provider
  kind and model; earlier entries and their reviews are never overwritten. A case
  keeps at most 64. Retention removes annotations older than
  `policy.annotations` or whose case is gone; erasure of the case subject removes them.
- **Audit.** Triage and reads are privileged reads and audited by the registry.

## Dashboards

| Route | Operation | Shows |
| --- | --- | --- |
| `/support` | `moderation.support.summary` (`moderation.read`) | Open, claimed and resolved cases, high priority, oldest and median unresolved age, median time to resolve, outcomes, pending appeals and appeal outcomes. With `case=…` also the case's assist panel. Live support conversations do not exist yet. |
| `/players` | `player.summary` (`players.read`) | Online now, active and sessions in 24 hours, known players, session starts per hour. |
| `/queues` | `queue.inspect`, `reservation.inspect` | Waiting players, oldest wait, rooms and matches (step 53). |

All three return numbers only.

## Built-in roles

| Grant | Roles | Why |
| --- | --- | --- |
| `discord.link` | integration.discord | Never a staff role: see [who may confirm a link](#who-may-confirm-a-link). |
| `moderation.assist` | moderator, duty.evidence | Triage reads case material and, with the evidence duty, preserved chat. Supporters have no case access. |
| `moderation.assist.manage` | admin | Turning the assist on decides what leaves the network, like other integration settings. |
| `moderation.read` | moderator | Reads status and the support summary. |
| `players.read` | supporter, moderator and every duty | Reads the player summary. |

The owner holds every grant.
