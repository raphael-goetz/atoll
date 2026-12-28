# Sanctions and enforcement

The control process owns the [decision tables](src/decisions.rs) and the
[network journal](src/feed.rs) in its existing embedded store. Each proxy
owns a separate [durable cache](src/edge.rs). Neither side needs a broker.
The management surface is the [standard operation registry](../atoll-ops/src/sanctions.rs).

## Configure staff authority

Authenticate with `Scope::Network`. Staff identities are account IDs. Players
are opaque, network-local `PlayerRef` values from [the player registry](../atoll-auth/src/players/mod.rs).
A delegated identity carries its delegator's account ID.

The [staff directory](../../docs/architecture/cases.md#staff-directory) of a
network starts empty. Staff with a live `moderation.sanction` grant then use
`RoleLimits::role_default`, and accounts with `moderation.staff` use
`RoleLimits::manager`. Managers narrow or widen one account with the
`moderation.staff.*` operations. A host can still install a whole
`decisions::NetworkPolicy` with `decisions::configure`: read the current
record with `decisions::configuration` and supply its version, or zero on
first setup. A directory edit invalidates pending plans.
Resolve the subject through the authenticated network's player registry
before proposing a decision. A reference alone does not establish membership.
For a kick, select the live epoch from that same session authority. The edge
checks the epoch again at delivery.

- An entry holds an account's `RoleLimits`. Rank zero belongs to
  ordinary players. Lower ranks cannot sanction a staff character listed in
  `bindings`.
- Known limit: nothing in Atoll writes `bindings` today, so the checks that
  depend on them never apply. A moderator can lift a sanction on their own
  player and decide their own appeal, unless they took part in the sanction,
  and rank does not protect anyone's player. Only a host that installs
  `bindings` itself with `decisions::configure` gets these protections.
- A network scope covers the whole network. Other entries match exact group,
  server or channel IDs. A group assignment cannot issue a server-wide
  sanction by asserting that the server belongs to the group.
- Limits apply to requester and confirmer independently, in addition to
  [live capability checks](../atoll-auth/src/roles.rs). A subject
  bound to the actor, or to staff of equal or higher rank, denies the
  decision. A timed action
  must fit the role's duration ceiling. Open-ended bans, mutes and confinement
  require `moderation.permanent` for both parties, including on review.
- Address selectors are opt-in: no default allows them, not even the manager
  limits. An account needs a directory entry with `address_ranges`, and
  nobody writes their own entry. Generate a selector using
  `policy::address_range` with the network, a protected installation key,
  the verified peer and a prefix length. Full width matches one address.
  Prefixes use the canonical address family, including mapped IPv4 peers.
  Keep the key stable across subscribers. Never store raw peer addresses in
  a proposal. A range extends the named player's restriction to other matches.
  Staff bindings at issuance are exempt from indirect matches.

## Make and review a decision

| Operation | Grant | Purpose |
| --- | --- | --- |
| `sanction.list` | `moderation.read` | Read a player's decisions and latest subject revision |
| `sanction.search` | `moderation.read` | Filter by case, issuer, scope and effective instant |
| `sanction.explain` | `moderation.read` | Compare original terms, ordered reviews and current terms |
| `sanction.preview` | `moderation.read` | Simulate the final check against current restrictions without consuming an effect, now, at a time (`at`) or `duration_seconds` from now |
| `sanction.issue` | `moderation.sanction` | Warn, kick a specific epoch, mute selected channels, ban or confine |
| `sanction.reduce` | `moderation.sanction` | Shorten one restriction to `duration_seconds` from the confirmation, or to an earlier future expiry |
| `sanction.revoke` | `moderation.sanction` | Withdraw just one decision |

List and search examine up to 32 issue positions per request. Pass
`next_after` as `after` until absent, including after an empty filtered page.
`sanction.issue` takes `duration_seconds`, null for no end, and starts when it
is confirmed. It also takes the fixed `starts_at` and `expires_at` of the
[wire contracts](../atoll-types/src/sanctions.rs), but never both forms at once.
Select an existing case about the player (`moderation.case.open` creates one), a brief staff reason and an independent
player-facing explanation. The explanation snapshots localized Kraken message
markup with resolved substitutions and a packaged fallback. Future CMS edits
cannot change the recorded copy.

All writes require `expected_revision` (initially zero) and the
[plan and confirmation protocol](../../docs/architecture/ai.md#authority-and-review).
An agent can propose a decision. A staff session must confirm the exact
digest before it can commit. The original requester and confirming issuer
are both ineligible to approve a reduction or revocation, except that an
owner may take back a decision of their own that nobody appealed
([rules](../../docs/architecture/cases.md#staff-directory)). A stale revision
requires a new review. A retry of the same committed plan with the same
request ID returns its receipt.

The registry transaction rechecks authority and commits the decision,
subject projection, network journal entry, outbox notification, redacted
audit row and receipt together. A failed audit rolls back the decision.
The general outbox wake-up carries only network and cursor. Treat histories,
review plans, range tokens and enforcement storage as restricted data.
Case workflows and cross-machine delivery belong to later integration work.

The [privacy registry](../../docs/architecture/privacy.md#sanctions-and-enforcement)
uses the [moderation owner](src/decisions/privacy.rs) for redacted exports,
erasure, review exceptions and scheduled retention. Purged decisions leave
empty history positions so existing pagination cursors remain valid. Once
an erased subject has no protected decisions, their personal index can go
away. Network positions contain no remaining link to them.

## Integrate a trusted edge

1. Bind `Feed::new` to the authorized network. Use a single
   `EdgeCache::open` owner for each local store and network. Set the
   freshness window explicitly. Call `reconcile` before serving verified
   admissions. Synchronous store work belongs on a blocking worker.
2. Resume with `feed.subscribe(cache.cursor())`. Its asynchronous `recv`
   waits for a nonempty page and replays at most 128 consecutive changes.
   Each change replaces one subject's entire projection. Apply the page
   before acknowledging the durable cache cursor. If delivery fails, discard
   the stream and restart from the cache's cursor. Privacy compaction can
   invalidate a previous cursor. On a conflict, call `EdgeCache::reconcile`
   to install a fresh snapshot, then subscribe again at `cache.cursor()`.
   A disconnected replica purges its old copy on successful reconciliation.
3. Reconcile periodically on idle links before the freshness deadline.
   A page includes the authority's head and observation time. An empty
   `deltas` response proves freshness only through that head. Never advance
   freshness from a local timer. A missing cursor or subject revision fences
   admissions until replay or a consistent snapshot closes the gap.
4. Call `disconnect` on authority loss. Preserve active play under the last
   known policy. Timed entries remain effective from the inclusive start to
   the exclusive expiry. New admissions and moves fail closed at the
   freshness deadline, on clock rollback and during incomplete catch-up.
   The edge has no privileged mutation path.
5. On each page, refresh connected sessions, including indirect address
   matches. Recheck at scheduled starts and expiries even without traffic.
   Use `Check::Live` and the current epoch. Warnings and kicks are claimed
   durably per edge before returning. Disconnect only if the connection
   still owns the returned epoch. A denial from a ban remains effective
   independently of any kick. A cache acknowledgement does not prove a
   socket was closed.

Supply verified session and destination facts to `CheckContext`, deriving
the peer token set once with `policy::address_tokens`. For final enforcement,
call `EdgeCache::check` after mutable handlers and before the effect. Use
`policy.allowed` as the gate. Missing facts that could hide a denial yield
`incomplete`. A stale admission also sets `unverified`. All applicable
messages are separate literal components. Never reparse them as commands or
markup. Resolve chat aliases to the final channel using `policy::command`.
The channel name `atoll:all` in a mute stands for every chat, including the
channels an owner registers later. A program from before that name reads it as
one more channel, so name the usual channels beside it.
Reserve `Check::Help` for a verified support route. Confinement allows only
the specified destination and keeps help available.

The [proxy admission hook](../atoll-proxy/src/lib.rs) receives a UUID and a
backend. Part B supplies the authenticated network-local reference, route,
peer and epoch, combines this gate with other admission checks, updates the
live receiver and performs disconnects. The cache and evaluator have no
engine dependency.

## Verify the propagation budget

```sh
cargo test -p atoll-moderation propagation_to_persistent_edges -- --ignored --nocapture
```

The test issues 100 separate changes against a local embedded authority and
32 independent on-disk subscribers. It times each publication through the
last durable cache update and live denial. It fails on missing acknowledgements
or p99 of at least one second. Transport, socket closure and remote nodes are
outside this measurement.

The step 82A run of the test in [src/feed.rs](src/feed.rs) produced 3,200
acknowledgements. With the default test profile and all stores on the same
machine, the slowest subscriber per change took 54.2 ms at p50, 103.7 ms at
p99 and 127.2 ms at maximum. Rerun on the intended host before sizing it.

## Reports and cases

[`cases`](src/cases.rs) stores reports, case timelines and preserved chat
snapshots. `cases::report` rate limits reporters, joins reports about a player
with an open case and verifies every snapshot digest. `cases::edit` claims,
comments on or resolves a case against its current revision, so one of two
concurrent claims wins and the other gets a recoverable conflict. Staff use the
`moderation.case.*` registry operations. See [reports and cases](../../docs/architecture/cases.md).
[`cases::privacy`](src/cases/privacy.rs) erases preserved snapshots once a
resolved case passes the evidence period, deletes the case after the longer
case period and handles export and erasure for the privacy registry. The
caller supplies the clock and both cutoffs. See
[retention and erasure](../../docs/architecture/cases.md#retention-and-erasure).

## Appeals

[`appeals`](src/appeals.rs) lets the sanctioned player appeal their own
sanction. `appeals::file` checks ownership and the limits (one pending appeal
per sanction, three in total, fourteen days after a decision) and reopens
the sanction's case with an `appeal_filed` event. Staff claim that case with
`cases::edit`, which refuses an issuer of the sanction. `appeals::decide`
needs the claim and excludes both issuance parties as requester and
reviewer. A reduction or lift runs `decisions::commit`, so edges apply it
from the journal. [`appeals::privacy`](src/appeals/privacy.rs) handles
export, erasure and retention for the privacy registry. See
[appeals](../../docs/architecture/appeals.md).
