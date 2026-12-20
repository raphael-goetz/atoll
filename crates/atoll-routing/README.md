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

* Available seats are the smaller of free connections and free participants
  when both limits apply, less pending seats, floored at zero. Unknown
  required occupancy excludes the replica. The whole party must fit.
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
  choice is advisory until admission succeeds. Cross-proxy reservations
  belong to step 52 in [the roadmap](../../docs/ROADMAP.md).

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
