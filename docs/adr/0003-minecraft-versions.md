# ADR-0003 · Minecraft versions and pack targets

**Status** Accepted · **Date** 2026-12-20

## Context

The pinned engine reports the same current and lowest supported Java version in [Pumpkin-MC/Pumpkin/crates/pumpkin-data/src/generated/packet.rs](../../vendor/pumpkin/crates/pumpkin-data/src/generated/packet.rs). A resource-pack build for another client does not establish that the proxy and game server can speak its protocol.

## Decision

Follow the latest **Java Edition** release supported by the Pumpkin pin in [ADR-0002](0002-pumpkin-integration.md). At `d93303e`, use the following values from [Pumpkin-MC/Pumpkin/assets/game_version.json](../../vendor/pumpkin/assets/game_version.json).

| Java release | Protocol | Resource-pack format | World data version |
| --- | --- | --- | --- |
| 26.4.1 | 779 | 104 (104.0) | 5141 |

1. Publish one compatibility record per release with the pin, these values and the content schema. Use the same protocol in `atoll-wire`, proxy, limbo, server and test bots. Reject unsupported clients with a version diagnostic.
2. Keep `atoll-pack` multi-target. Each build selects an explicit profile for pack metadata, item definitions and available carriers. Keep Java 1.21.4 with pack format 46 as a compiler fixture only ([ADR-0008](0008-content-releases.md)).
3. Start with Java. Reserve an extension boundary for later Bedrock translation of identity, protocol and content capabilities. Keep edition-specific packets outside game and content APIs.

## Consequences

A Pumpkin upgrade can move the network's minimum client version. Operators need the compatibility record before promotion. Old asset profiles can still be tested independently.

## Alternatives considered

- **Follow each Minecraft release immediately** risks advertising a protocol before the pinned backend can accept it.
- **Translate multiple Java versions and support Bedrock at launch** expands reach but multiplies the login, switching, item and pack combinations to validate.

## Verification

Compare the release record to generated engine constants. Exercise login and switching with protocol 779, reject a mismatched client, and build both pack profiles with separate expected outputs. Repeat on each pin change.

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 7–8, 11, 17–18, 33–34 and 51.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
- [raphael-goetz/atoll/docs/requirements/content.md](../requirements/content.md), CT-009–011.
- [raphael-goetz/atoll/docs/requirements/runtime.md](../requirements/runtime.md), RT-003–005.
- [Pumpkin-MC/Pumpkin/crates/pumpkin-data/src/generated/game_version.rs](../../vendor/pumpkin/crates/pumpkin-data/src/generated/game_version.rs).
