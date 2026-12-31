# ADR-0016 · Native Bedrock connections

**Status** Accepted · **Date** 2026-12-30

Replaces point 3 of [ADR-0003](0003-minecraft-versions.md). Its Java release
and resource pack decisions still apply.

## Context

The pinned engine already has a Bedrock player and a NetherNet listener.
Java and Bedrock players should meet in the same world, join the same queues
and be subject to the same admission checks. A game server can disappear
while the player is connected.

## Decision

Terminate NetherNet and authenticate the Xbox account at the proxy. Use
the XUID for account identity and a reserved name prefix for display. Keep
the edition on the connection. Share routing, sanctions, reservations,
ownership and fallback with Java under [ADR-0010](0010-proxy-and-admission.md).

Carry native Bedrock packets over a private authenticated stream to Pumpkin.
Keep the player's own entity number and the first world's item and block
numbering across compatible moves. Reject incompatible tables before
switching. A new connection is required to load different tables.

Use one content source and compile a pack for each edition. Keep packet
and presentation differences out of games and content APIs. Leave the
public Bedrock listener off unless requested.

## Consequences

The proxy must keep its server identity across restores, limit pending
offers, and clear the previous world before showing the next one.
Client compatibility and pack delivery need independent tests for each
edition. The first Bedrock target is 1.26.70 and 1.26.71, both at 2259.

## Alternatives considered

A separate translation service would add another deployment and a second
place to enforce login and movement rules. A public listener on every
game server would let clients bypass the proxy's reservation checks.

## Verification

Run the [Bedrock checks](../architecture/bedrock.md) with Java and Bedrock
players together. Refuse an invalid forwarding proof, move to a second
server and back, and stop a destination during a move. Keep the same
public connection whenever the tables are compatible.

## Evidence

- [Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/bedrock/mod.rs](../../vendor/pumpkin/crates/pumpkin-core/src/net/bedrock/mod.rs), player transport at the pin in [ADR-0002](0002-pumpkin-integration.md).
- [Mojang/bedrock-protocol-docs/changelog](https://mojang.github.io/bedrock-protocol-docs/changelog/), December 2026 releases.
- [Network requirements](../requirements/network.md), NW-003–005, NW-008–012 and NW-017–033.
