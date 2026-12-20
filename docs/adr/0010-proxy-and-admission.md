# ADR-0010 · Rust proxy and authoritative seat reservations

**Status** Accepted · **Date** 2026-12-20

## Context

Two proxies can read the same last free seat before either player's arrival appears in a heartbeat. Both players may authenticate successfully. Admission needs a single authority that accounts for pending moves across proxies. Queued players also need a place to wait when a game group has scaled to zero.

## Decision

Build Atoll's own Rust proxy. `atoll-proxy` uses Pumpkin's protocol code exclusively through `atoll-wire` ([ADR-0002](0002-pumpkin-integration.md), [ADR-0003](0003-minecraft-versions.md)). It owns the Java connection, online-mode authentication, encryption, compression, backend switching and built-in limbo. Use **Velocity modern forwarding** to trusted managed backends. Verify the response to the outstanding login query and reject untrusted direct joins.

1. Check session ownership, sanctions, access, maintenance and release compatibility on login and every move. Exclude stale, draining and unready instances.
2. **`atoll-routing` owns authoritative seat reservations.** Atomically check global and destination limits including occupied and reserved seats. Reserve the entire party together. Bind the expiring reservation to the players, session epochs and backend generation.
3. If eligible but full, keep the player in proxy limbo with queue position and cancellation. Retry in queue order when capacity returns. Limbo starts no Pumpkin world.
4. Require the destination to validate the reservation and required pack state. Convert reserved seats to occupancy once on confirmed arrival. Release known failures. Resolve an uncertain arrival by reservation ID before attempting another destination.

## Consequences

The proxy must implement configuration transitions and discard stale backend packets. During authority loss preserve established play and suspend new ownership and seat commitments. On a backend crash, try eligible lobbies in bounded order and fall back to limbo when allowed.

## Alternatives considered

- **Raw byte relay** reduces packet handling but gives up switching and limbo. See [Shadowner/Infrarust/docs/v2/reference/zerocopy.md](https://github.com/Shadowner/Infrarust/blob/7aa83ad410b8064ff1b12b61402fa887d035496a/docs/v2/reference/zerocopy.md).
- **Proxy-local player counts** avoid a reservation round trip but cannot coordinate concurrent claims on the last seat.

## Verification

Race two proxies for one seat. Admit one player, queue the other and replay the first arrival without increasing occupancy. Reject a stale generation and invalid forwarding. Crash a backend mid-switch and verify fallback without a duplicate session.

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 17–18, 34, 51–58 and 82.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
- [raphael-goetz/atoll/docs/requirements/network.md](../requirements/network.md), NW-001–005, NW-008–039.
- [Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/proxy/velocity.rs](../../vendor/pumpkin/crates/pumpkin-core/src/net/proxy/velocity.rs), backend forwarding validation.
