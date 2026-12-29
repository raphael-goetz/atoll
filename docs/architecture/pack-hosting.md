# Offering packs from a local installation

Open **Content**, **More actions**, then [**Resource pack**](pack-studio.md) in
the network created by `atoll up`. Build a reviewed release for Java 26.4.1 and publish its ZIPs.
Copy the release ID (`rel_…`) from the release selector. The manifest hash,
ZIP digest and push UUID are different identifiers. The push UUID follows from the layer's
name and digest: a client that joins again finds its download under it.

## Bundled lobby

The bundled lobby [follows](content-delivery.md) the `dev` environment, and
the proxy offers the pack of the release the lobby runs. No flag is needed.
To offer one particular pack there instead, for example in a test, stop the
local installation cleanly and restart it with the same data directory and
an explicit offer.

```sh
atoll up --data-dir "$DATA" --lobby-pack "$RELEASE"
```

For local testing with offline clients, add `--offline-dev` and keep the
Java listener on loopback. Studio and the proxy share the API listener's
bound loopback address, including an automatically assigned port. The
startup check rejects a missing, private, wrong-network or compiler-only
release. Remove `--lobby-pack` on restart to clear this selection. The
published ZIP remains public.

The override applies only to the trusted lobby group. It leaves the
server's content cache, readiness, routing and ordinary seat deadline
unchanged. While it is set, the lobby offers this pack even when it follows
published content, and `atoll up` logs a warning at the start that packs of
published content are not offered there. A server uses custom items, blocks
and HUDs only for players who have the pack of the release it runs, so
players of an overridden lobby see its fallbacks. Required layers
must load before entry even for this presentation-only lobby. A declined
offer disconnects that client. In Studio choose **Refresh applications**
to see recent outcomes for this release. The in-memory observations reset
on restart and only cover this proxy.

## Declining during play

A pack can also be offered to somebody who already plays, when the release
that their server advertises changes. What happens on a decline, a failed
download or a timeout depends on whether the pack is required.

- **Optional:** the player stays on the server and keeps the pack they had.
  The server shows its fallbacks for the new content.
- **Required:** the player leaves the server and is moved to the waiting
  room, where a message asks them to reconnect. Only if no waiting room can
  take them are they disconnected.

Before play, while somebody joins or changes servers, declining a required
pack disconnects them. The packs of Kraken releases are required. A group
that follows an environment can [switch a release in play](content-delivery.md#which-changes-are-live).
The proxy offers changed packs on the existing connection. When the digest
stays the same it carries the successful application forward to the new
release without another push.

## Remote clients

`atoll up --friends` opens a second, small HTTP listener for players on other
computers, on port 8081 or the address in `--listen-packs`. It answers `GET`
and `HEAD` for `/packs/<hash>.zip` of published packs. Every other path is a
404 and every other method a 405. It has no Studio, no API and no sign-in.
Each connection carries one request, because the listener ends a connection
that starts HTTP/2. It limits connections in total and per address, requests
per minute for each address, the size and time of the request, the lowest speed
and the length of a whole transfer
([limits](../../crates/atoll-api/src/packs/public.rs)).

Each player gets a pack address made of the host name they typed and the pack
port. The proxy accepts a valid DNS name or an IP address of up to 253
characters. For anything else it uses the address the connection came in on. If
that one is private and the player is not in the same network, the offer has a
name that leads nowhere instead.
The name is used only for that player's own offer. `--pack-base-url` takes
precedence over this.

To serve packs from somewhere else, set `--pack-base-url https://assets.example.org` to an address players can
reach. Forward only `/packs/` from that address to the loopback API's
`/packs/` route. Keep management, authentication, MCP and Studio private.
With a prefix such as `https://assets.example.org/game`, remove `/game`
when forwarding. No request header selects a pack host. A non-loopback
Java listener with neither a configured base nor a pack listener has no embedded pack offers and
rejects an explicit lobby selection. Nobody can load a pack there, so saved
items with a model stay in the inventory as “Waiting for resource pack” and
cannot be used. Items without a model work.

## Managed content and standalone proxies

The runtime advertises the exact Kraken release verified in its server
cache. The node [provisions](content-delivery.md) that cache for a managed
instance. A group that follows an environment gets its Java pack built and
published by the controller. For a template that pins `content_release` by
hand, publish the pack first. The proxy refuses entry to a release with
pack content but no published pack. Changing
the environment head does not replace a running instance's pin. The managed
server still rejects a separate template `pack` activation requirement.

For a separate static proxy use the [standalone pack
configuration](../../crates/atoll-proxy/README.md#resource-packs). Close
the publisher before opening its store in the standalone process. Set
`packs.scope` to the exact publisher scope (`network:<network ID>`), and
`release` on each participating backend to its published release ID. A
standalone proxy needs its own observation integration to populate Studio.

The [bundled bot exchange](../../crates/atoll/tests/up.rs) checks a vanilla
join, ZIP download and digest, application and decline. The [managed
runtime test](../../crates/atoll-server/tests/runtime_link.rs) checks the
running server's release against its published manifest and delivery.
