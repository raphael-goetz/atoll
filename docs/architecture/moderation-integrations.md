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
destination. When a rate-limit answer (429) names a delay in
`Retry-After`, the next attempt waits at least that long, up to the five
minutes that are also the longest backoff.

A Discord webhook URL contains its token. As with every destination, whatever
its format, the address is sealed and shown only as scheme and host; see
[webhooks.md](webhooks.md#the-address-is-a-secret). A failed attempt records a
fixed word such as `connect` or `timeout`, never the text of the transport
error.

When all attempts fail, the delivery is marked `failed`, an audit row and an
outbox fact `webhook.delivery.failed` are written, and the case stays as it was.
Studio lists the destinations with their state and the last failed deliveries
under **Integrations** (`/settings/integrations`), from `webhook.list` and
`webhook.history`.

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
and remove the link in the game.

Whoever controls the Discord application, or can change the saved key, can
assert any Discord account. `discord.configure` therefore needs a signed-in
staff session and the grant `discord.manage`. An installed verifier for other
providers cannot assert a Discord account.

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
| Linked | A confirmation |

Only the person who typed the command sees the message. Answers to a command
leave 250 milliseconds after the request arrived, or at the next multiple of
that, so the time does not tell a used code from one that never existed.

| Limit | Value |
| --- | --- |
| Body | 32 KiB, received within 3 seconds |
| Requests per source address | 600 a minute, before the signature is checked |
| Signed requests per network | 240 a minute |
| Commands per Discord account and network | 10 a minute |

Atoll never trusts forwarding headers. Behind a reverse proxy all requests share
the proxy's address and so one budget; set a limit per client there.

### What is stored

| Stored | Not stored |
| --- | --- |
| The application's public key | A bot token, a client secret or any other Discord credential |
| A keyed digest of an open code, with its player and expiry | The code |
| The Discord account ID of a link, with its time | Discord names, avatars, servers, or the interaction itself |

Audit rows and outbox facts name the operations `player.link.discord` and
`player.unlink.discord` without the account ID. Export contains the link and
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
| `discord.manage` | admin | Names the Discord application whose signature proves a Discord account. |
| `moderation.assist` | moderator, duty.evidence | Triage reads case material and, with the evidence duty, preserved chat. Supporters have no case access. |
| `moderation.assist.manage` | admin | Turning the assist on decides what leaves the network, like other integration settings. |
| `moderation.read` | moderator | Reads status and the support summary. |
| `players.read` | supporter, moderator and every duty | Reads the player summary. |

The owner holds every grant.
