# Publish, and it is on your servers

On a network started with `atoll up`, the bundled lobby follows the
default Kraken environment, `dev`. Whatever you publish there reaches the
lobby on its own. You never type a release ID or a hash.

## Publish a custom item

1. In Studio, open Kraken and create a draft in `dev`, or call
   `kraken.draft.create`.
2. Add an item (`kraken.draft.add` with the `atoll.item` schema) with its
   material, model and name.
3. Request review (`kraken.review.request`), approve it
   (`kraken.review.approve`) and publish (`kraken.release.publish`).
4. Build the Java pack (`pack.build`) and publish it (`pack.publish`).
   Servers wait for this build before they switch to a release with items.

Within a few seconds the controller publishes a lobby template revision
with the new release and replaces the lobby with a rolling deploy. Players
move to the new lobby; the old one drains. `instance.list` shows the
release a server runs under `runtime.release`.

To give the item to a player, call `item.deliver` with the instance, its
generation, the release, the player and the item.

## Roll back

Restore an earlier release in Kraken (`kraken.release.restore`), then
review, approve, publish and build it like any other release. The lobby
follows the new head back to the earlier content.

## Pin or follow

- `group.content.set` with `follow` set to an environment makes a group
  follow it. Use `production` for live servers and `dev` for testing.
- `group.content.set` without `follow` stops following. The group keeps
  the release of its current revision. Publish a template revision to pin
  another release by hand, or none to run vanilla.

## When something goes wrong

A server that cannot fetch or verify its release does not start. Its
status shows `failed` with a reason such as `content_unavailable`, and
during a rollout the previous lobby keeps serving. A server that restarts
while the control plane is away reuses the release it already verified.
See [Content on deployed servers](../architecture/content-delivery.md) for
the details.
