# Offering packs from a local installation

Use [Kraken CMS → Packs](pack-studio.md) in the network created by
`atoll up`. Build the pack of a reviewed content release for Java 26.4.1 and publish its
ZIPs. A published pack is named by the ID of its content release (`rel_…`). The manifest hash,
ZIP digest and push UUID are different identifiers.

## Bundled lobby

The lobby offers the published pack that belongs to the content release of
its environment (`dev`). Nothing has to be configured or restarted:

- After `pack.publish`, players on the lobby get the offer at once and new
  players get it while they join.
- A later content release that changes no item, block, font or HUD keeps the
  pack. One that does change them keeps the previous pack until its own pack
  is published.
- A restore or promotion of earlier content offers the pack that was built
  for that content. A content release without any such entry offers none to
  new players.

To hold the lobby on one pack regardless of the content, for example while
testing, restart with an explicit release:

```sh
atoll up --data-dir "$DATA" --lobby-pack "$RELEASE"
```

For local testing with offline clients, add `--offline-dev` and keep the
Java listener on loopback. Studio and the proxy share the API listener's
bound loopback address, including an automatically assigned port. The
startup check rejects a missing, private, wrong-network or compiler-only
release. Remove `--lobby-pack` on restart to follow the content again. The
published ZIP remains public.

The override applies only to the trusted lobby group. It leaves the
server's content cache, readiness, routing and ordinary seat deadline
unchanged. A conflicting runtime release blocks entry. Required layers
must load before entry even for this presentation-only lobby. A declined
offer disconnects that client. In Studio choose **Refresh applications**
to see recent outcomes for this release. The in-memory observations reset
on restart and only cover this proxy.

## Remote clients

Set `--pack-base-url https://assets.example.org` to an address players can
reach. Forward only `/packs/` from that address to the loopback API's
`/packs/` route. Keep management, authentication, MCP and Studio private.
With a prefix such as `https://assets.example.org/game`, remove `/game`
when forwarding. No request header selects a pack host. A non-loopback
Java listener without a configured base has no embedded pack offers and
rejects an explicit lobby selection.

## Managed content and standalone proxies

The runtime advertises the exact content release verified in its server
cache. Before selecting a managed template with `content_release`, prepare
that cache using the [server configuration](../../crates/atoll-server/README.md)
and publish a Java pack under the same network and release. A proxy with
delivery enabled requires a published stack for each such pin. Changing
the environment head does not replace a running instance's pin. The managed
server still rejects a separate template `pack` activation requirement.

For a separate static proxy use the [standalone pack
configuration](../../crates/atoll-proxy/README.md#resource-packs). Close
the publisher before opening its store in the standalone process. Set
`packs.scope` to the exact publisher scope (`network:<network ID>`), and
`release` on each participating backend to its published release ID. A
standalone proxy needs its own observation integration to populate Studio.

The [bundled bot exchange](../../crates/atoll/tests/up.rs) checks offers
on join and in play, the rollback, ZIP download and digest, application and decline. The [managed
runtime test](../../crates/atoll-server/tests/runtime_link.rs) checks the
running server's release against its published manifest and delivery.
