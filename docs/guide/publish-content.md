# Publish, and it is on your servers

On a network started with `atoll up`, the bundled lobby follows the
default Kraken environment, `dev`. Whatever you publish there reaches the
lobby on its own. You never type a release ID or a hash.

## Publish a custom item

Once per network, install the schemas: `kraken.schema.install_packs` for
items, blocks, furniture, fonts, HUDs, mobs and sounds, and
`kraken.schema.install_interactions` for menus and NPCs. Repeating a call is
safe.

1. In Studio, open Kraken and create a draft in `dev`, or call
   `kraken.draft.create`.
2. Add an item (`kraken.draft.add` with the `atoll.item` schema) with its
   material, model and name.
3. Request review: `kraken.review.request {draft_id, expected}`, where
   `expected` is the draft's `edit_version`. In `dev` the answer already has
   the status `approved` and a `candidate`.
4. Publish that candidate: `kraken.release.publish {draft_id, candidate}`.

`dev` and `staging` need no approval for a draft made by a staff member.
`production` needs one from somebody other than the author: the status stays
`in_review` until that person calls `kraken.review.approve`. A draft made
with an agent or API token, for example by an AI client, needs a person's
approval in every environment. This policy is part of the environment's settings, which
`kraken.environment.get` shows. No operation changes it yet, only Rust code
with
[`Kraken::configure_environment`](../../crates/atoll-kraken/src/release.rs).

You do not build or publish a resource pack by hand. Within a few seconds
the controller builds and publishes the release's Java pack, publishes a lobby template revision
with the new release and replaces the lobby with a rolling deploy. Players
move to the new lobby; the old one drains. `instance.list` shows the
release a server is assigned under `content_release` and the one it runs
under `runtime.release`. On a local test host the new lobby was listed
about eight seconds after the publication, and the old one as `stopped`.
Connected players move over without a disconnect. They get an offer only if
the pack changed; new players get it when they join. A release with
server-side content only, such as messages, needs no pack.

Menus, kits, rewards, games and NPCs can refer to your items, blocks,
fonts and HUDs. Mobs are the exception: servers do not load `atoll.mob`
entries yet. A release can contain a mob, but the servers run without it,
and a game that refers to a mob keeps the whole release off your servers.
`group.get` then names the entry under `content.blocked`.

A sound works the same way: publish an `atoll.sound` with its recording and an
`atoll.sound_emitter` that places it, in one draft. The new lobby plays it by
itself. See [Sounds](../development/sounds.md).

Furniture needs an item that places it: publish both in one draft and name the
item in the `atoll.furniture` entry. Players place it on a server with a
writable world, such as survival. The lobby has none. See
[Placed furniture](../architecture/furniture.md).

## Hand it to a player

`item.deliver` puts one stack into the inventory of an online player. It
takes the network, group, instance, its `generation`, the `release`, the
player's UUID as `player`, the item's permanent ID as `id` and a `count`.
`item.engine.list` shows the IDs of the items on an instance.

- A count above the item's stack size is refused with "Count is outside this
  item's stack limit".
- The receipt only says that the delivery is queued. Call
  `item.delivery.get` with its `request` ID. `delivered` means that the stack
  is in the first empty slot, where the hotbar comes first.
- **A replaced lobby starts every player with an empty inventory.** The lobby
  distro does not save player data, so a delivered item is gone after the
  next release. Deliver it again on the new instance.

`menu.open` opens a menu for an online player. It takes the same instance
fields without the release, the UUID as `player` and the menu's permanent ID
as `menu`. The items that the menu uses as icons must be in the same release.

### Find the player's UUID

`player.lookup` returns a reference (`pref_…`), which these two operations
do not accept. `player.resolve` returns the UUID in the field `player`, for
anyone who has joined the network:

```sh
atoll ops call player.resolve --input '{"name":"Player1"}' \
  --scope '{"network":"<id>"}'
```

It needs the grant `players.identity`, which the roles `owner` and
`duty.identity` hold, and a staff session. API and agent tokens cannot call
it. Without a network in `--scope`, all `player.*` operations are refused and
`atoll ops list` leaves them out. Its last line says how many operations are
missing and which `--scope` shows them.

With real accounts this is the Mojang UUID. Under `--offline-dev` it is the
offline UUID that Minecraft derives from the name, including its upper and
lower case.

### Call operations from a script

Sign in once and reuse the session. An account has five sign-in attempts,
and one comes back every 12 seconds. After that `auth.login` answers
`rate_limited` with "Too many login attempts".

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
