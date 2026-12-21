# Routing a Java session

[Policy compilation](src/policy.rs) validates an ordered list of 1–512 rules.
A revision is immutable after publication. An empty list, duplicate name,
malformed host, inverted party bounds or conflicting target constraints
rejects the publication. Read the [control operations](../atoll-control/README.md#route-new-arrivals)
for permissions, history, review and recovery. The [proxy](../atoll-proxy/README.md)
receives the policy alongside its backend directory. `atoll status` shows
the local proxy's `routing_revision`.

## Example policy

The following `policy` value routes eligible parties on a game host into
waiting games. A separate fallback rule lets a disconnected player recover
to a lobby. An unauthorized player on that host stays out of the game.

```json
{
  "rules": [
    {
      "name": "recover",
      "when": {"purpose": "fallback"},
      "selection": "lobby"
    },
    {
      "name": "party-game",
      "when": {
        "host": "play.example.invalid",
        "protocol": 779,
        "permissions": ["event.join"],
        "party_state": "leader",
        "min_party_size": 2,
        "max_party_size": 4
      },
      "selection": "game",
      "phase": "waiting"
    },
    {
      "name": "default-hub",
      "selection": "lobby"
    }
  ]
}
```

For `routing.simulate`, supply `network_id` and a `request` such as
`{"host":"play.example.invalid","permissions":["event.join"],"party_state":"leader","party_size":3}`.
Simulation uses the active policy and control directory in one read snapshot.
Supply hypothetical facts only for simulation. The live proxy takes access
facts from its trusted embedding and rechecks admission separately.

The first matching rule wins. Every condition in `when` is required,
including every listed permission. Host matching ignores ASCII case and a
final dot. A leading `*.` requires at least one subdomain label.
`when.group`, `when.instance`, `when.release` and `when.phase` match facts
in the request. The corresponding fields on the rule restrict the actual
destination. Request constraints still apply. Use the group and instance
IDs from `instance.list` for managed replicas. A missing match, a `deny`
rule or a fully excluded group yields `no_destination`. Exhaustion never
continues to a later rule.

## Reading a decision

[Evaluation](src/decision.rs) uses one Unix second for all lease checks.
It reports the matched rule, revision, selected lifetime, all eligible
alternatives, and the first exclusion reason and seat calculation for every
ineligible replica. The fallback list uses the rule for the same session
with purpose `fallback`, retaining its release and access facts and clearing
the original target and game phase. Only eligible lobbies appear, excluding
the current choice and failed attempts. An actual retry checks a fresh
snapshot. A player without a destination may wait in authorized limbo.

* Available seats are the smaller of free connections and free places in
  the requested role, including pending seats and floored at zero. Observers
  require trusted player state `spectator` and the `network.spectate`
  permission. Unknown required occupancy excludes the replica. The whole
  party must fit.
* Lobbies minimize the larger occupied fraction across both limits, divided
  by the positive weight. Both fractions include pending seats. Games
  maximize the participant fraction, using connections when no participant
  limit exists. The `rank` records the numerator and denominator. Comparisons
  use integer cross-products and break ties by replica ID and generation.
* `auto` prefers a lobby. A non-lobby with no phase requires a named target.
  Managed games and arenas require a reported game phase. A game route
  requires `waiting` unless the rule explicitly pins another phase.
* Live decisions increment [fixed counters](src/metrics.rs). Traces include
  the revision, purpose, outcome and aggregate counts. They omit the host,
  permissions, player facts, rule names, replica IDs and endpoints.
  Simulation leaves counters, tickets and seats untouched. A directory
  choice is advisory until admission succeeds.

## Committing seats

The [control authority](../atoll-control/src/admission.rs) runs the
[seat ledger](src/seats/ledger.rs) under the same writer as the current
policy, directory, authenticated sessions, roster revision and global
limits. A cached directory is valid only for its committed revision and
lease window. Under the writer, each destination must still pass admission
and fit the named roster. The Java server-list maximum has no effect.
Transfers charge both destinations until cutover and count the player once
globally. A change of role must fit both role ceilings during the transfer.

All members of a party hold seats under one reservation ID. An application
reuses the request ID across attempts. A successful allocation records a
durable receipt that outlives its claims for the replay window
(`replay_seconds`, 24 hours by default). Within the window a repeat returns
`Replay` and changed inputs return `Conflict`. Neither starts a new move.
After the window the ID is refused with `RequestExpired` by its own ULID
timestamp, even once the receipt is pruned. Committed allocations prune
expired receipts in small batches.
An uncommitted rejection leaves the next candidate available for the same
request. Each runtime claim binds one player, session epoch, role,
destination generation and deadline. Only a confirmed arrival replaces the
old attachment. Uncertain outcomes remain charged until reconciled by ID.

On edge loss a protected place can be reclaimed with a fresh epoch after
the current access, routing and runtime checks. A crash of the bundled
edge uses its last persisted activity to bound grace. Replaying a loss or
restarting after expiry cannot extend grace. During an outage, established
play continues. New commitments require a reconciled inventory of confirmed
claims. See [proxy handoff](../atoll-proxy/README.md#seat-reservations) and
[control operations](../atoll-control/README.md).

## Local latency

Run `cargo bench -p atoll-routing --bench routing` for NW-049.
The [benchmark](benches/routing.rs) compiles 100 distinct host rules and
matches the last. A party of three evaluates 1,000 lobbies with capacities
100–199, weights 1–4, 0–96 occupied and 0–6 pending seats. Half are eligible.
The remaining five equal cohorts are unready, blocked, draining, failed
and expired. Each iteration constructs and drops a complete live decision,
including 499 eligible alternatives, 500 exclusions, ordered recovery and
metrics. The 500 warm-up iterations and policy and directory setup are
outside the 10,000 timed samples. Percentiles use the nearest rank.

On 2026-12-20 the optimized benchmark on an ARM64 Mac running macOS
27.2.1 measured **120.583 µs p50** and **193.167 µs p99** on one thread.
The provisional target is below 1 ms p99. These figures exclude network
I/O, authentication, heartbeat ingestion and policy compilation.

### Managed reservation latency

Run `cargo test -p atoll-control --lib health::tests::managed_reservation_latency_1000_replicas -- --ignored --exact --nocapture`.
The [fixture](../atoll-control/src/health.rs) enrolls one node with 1,000
serving lobbies, publishes the default policy and registers a player. One
caller reserves one place at the selected lobby with a fresh request ID on
each iteration. Timing includes the session and capacity checks and the
durable transaction commit. It excludes selection, heartbeat publication,
release and network round trips. Percentiles use nearest rank over 500
samples after 20 warm-ups.

On 2026-12-20 the unoptimized test profile on an ARM64 Mac measured
**3.133 ms p50** and **5.084 ms p99**. A second run on the same day, while
other builds shared the CPU, measured 4.949 ms p50 and 9.625 ms p99. This
measures a single writer with no competing requests and an otherwise empty
seat ledger.


## Invitation-only matches

`matchmaking::private::PrivateRound` is a host-side, in-memory helper for
two-player challenges, private rounds and rematches. The host supplies
authenticated player references and current party-verified ticket entries.
Invitations expire within five minutes and bind one account. The oldest
remaining participant inherits the host role and outstanding invitations
are revoked when the host leaves. A sealed selection is stable on replay.
A rematch preserves the mode, limits the roster to previous participants,
requires fresh tickets and records both the previous round and explicit
replay reward eligibility. The host still needs to claim the selected
tickets, reserve capacity and commit the allocation under the admission
writer. This helper exposes no Java commands or reward payouts.
