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

You do not build or publish a resource pack by hand. Within a few seconds
the controller builds and publishes the release's Java pack, publishes a lobby template revision
with the new release and replaces the lobby with a rolling deploy. Players
move to the new lobby; the old one drains. `instance.list` shows the
release a server is assigned under `content_release` and the one it runs
under `runtime.release`. Players get the pack when they join. A release
with server-side content only, such as messages, needs no pack.

Menus, kits, rewards, games and NPCs can refer to your items, blocks,
fonts and HUDs. Mobs are the exception: servers do not load `atoll.mob`
entries yet. A release can contain a mob, but the servers run without it,
and a game that refers to a mob keeps the whole release off your servers.
`group.get` then names the entry under `content.blocked`.

A sound works the same way: publish an `atoll.sound` with its recording and an
`atoll.sound_emitter` that places it, in one draft. The new lobby plays it by
itself. See [Sounds](../development/sounds.md).

To give the item to a player, call `item.deliver` with the instance, its
generation, the release, the player and the item.

## Roll back

Restore an earlier release in Kraken (`kraken.release.restore`), then
review, approve and publish it like any other release. The lobby
follows the new head back to the earlier content. Players get the pack
that was built for that content the first time.

You can also move only the servers with `group.rollout.begin` and an earlier
template revision. If that revision pins another release, the group stops
following its environment, so your rollback holds. The plan says so. Call
`group.content.set` when the group should follow again.

## Pin or follow

- `group.content.set` with `follow` set to an environment makes a group
  follow it. Use `production` for live servers and `dev` for testing.
  These are Kraken environments. A group in a deployment environment that
  needs staff approval cannot follow; roll releases out there by hand.
- A group with writable worlds, such as survival, needs
  `accept_replacement: true` as well. Every publication then disconnects its
  players and restarts its servers in place, and a rollback does not undo
  changes to the world.
- `group.content.set` without `follow` stops following. The group keeps
  the release of its current revision. Publish a template revision to pin
  another release by hand, or none to run vanilla.

A bundled lobby created by an earlier version starts to follow `dev` at the
next start of `atoll up`, unless you pinned a release on it by hand. Groups
you created yourself follow only after `group.content.set`.

## When something goes wrong

If the controller cannot use a release, for example because its pack does
not build, no server is touched. `group.get` shows the release and the
reason under `content.blocked`. Publish a corrected release, or call
`group.content.set` again to retry the same one. A release whose rollout
failed shows up there too. Short errors go away by themselves: the entry
says `retrying`, and the next attempt comes within five minutes.

A server that cannot fetch or verify its release does not start. Its
status shows `failed` with a reason such as `content_unavailable`, and
during a rollout the previous lobby keeps serving. If you stop Atoll in
the middle of a rollout, the next start restores the previous lobby and
then begins the rollout again. A server that restarts
while the control plane is away reuses the release it already verified.
See [Content on deployed servers](../architecture/content-delivery.md) for
the details.

## More servers on one machine

The first start reserves two loopback ports for game servers, one lobby
and its replacement. Add a range before you create more groups:

```sh
atoll up --game-ports 25600-25631
```

`node.ports.set` changes the ranges of any node at runtime. It refuses to
drop a port that a running instance uses.

## Lobby commands

Servers run with the settings of their template's
[distro](../architecture/distros.md). The lobby and arena distros register
no built-in game commands. Their console still answers `list` and
`say <message>`; any other command is unknown there.
