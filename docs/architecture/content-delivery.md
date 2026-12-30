# Content on deployed servers

A Kraken release reaches the servers of a network in three steps. Each
server runs one complete, immutable set of inputs at a time.

1. **Follow.** A group can follow a Kraken environment
   (`group.content.set`). The installation's controller checks every five
   seconds whether the environment's current release differs from the
   serving revision's `content_release`. If it does, the controller
   builds and publishes the release's Java pack when needed, publishes
   a template revision with that pin through `template.publish`
   and starts a rollout with `group.rollout.begin`, both with the
   normal review and audit path. An automatic build writes a `pack.build`
   and a `pack.publish` audit entry for the release. Both name the account
   that published or rolled back, with principal kind `local` and request
   surface `automatic`. Publish, promote and rollback all move the
   environment's head, so they all reach the group the same way. The
   bundled lobby of `atoll up` follows `dev` from its first start.
2. **Provision.** Before a start or a live update, the node asks control for the
   assignment's release (`node.content`). Control projects the release for
   one server consumer and hands back a sealed Kraken snapshot. The node
   feeds it to the Kraken SDK, which requests every missing artifact. The
   node fetches each one with `node.artifact`, its existing bounded fetch,
   and the SDK verifies and stages the release in the instance's data
   directory. When the release has a staged Java build, the node also stores its manifest and registry under `items/`.
3. **Load.** For a new process the node writes a `[content]` section (consumer, environment,
   projection) and, with items, an `[items]` section (release, manifest
   pin) into the instance's `atoll.toml`. The server restores the view
   from local files and checks that it is exactly the release its runtime
   link assigns. For a live update the monitor sends the same pins on
   that link. The server never talks to control.

## Which changes are live

The [rollout decision](../../crates/atoll-control/src/rollout/reload.rs)
compares both complete releases for a group following an environment.
Every running replica must already serve the previous pin and advertise
`content.reload`. All changes must qualify. If one needs replacement, the
whole revision goes through the usual surge or writer restart.

| Change | Boundary |
| --- | --- |
| Messages, menus and their actions, fonts and HUDs | Live. A menu or dialogue that did not change stays open while the Java pack keeps its build. The others close. Existing HUD layers redraw. |
| Games, their maps, kits and rewards | Live on a lobby and on every other server without matches, also when the game's program changes. Such a server never runs the program. It reads the names and kits for its menus and figures. |
| MOTD, server list, sidebar and tab list templates | Live. The proxy consumes its own status entries. Sidebar and tab list templates are available to SDK consumers. |
| Item definitions, including additions, removals and model changes | Live with the same base material and schema. A running cooldown keeps its group and duration. Changing the group or removing the cooldown needs replacement. A saved count or wear stays inert until a definition can hold it. |
| Recordings, sound settings and emitter placements | Live. Changing a sound key needs replacement because block effects keep the key. |
| A placed furniture kind | Only seat heights change live. The next use reads the new height. |
| A mob kind | Only drops change live. Each death uses the current table once. |
| A rig's texture bindings | Live when the model, baked display graph, selectors and motion stay the same. Living actors and mobs keep their animations and hitboxes. |
| NPCs and holograms | Existing NPCs can change names, translations, dialogue and click actions. Non-clickable holograms can change text and translations. Clickable ones can change their action. Geometry, skins and placements stay fixed. |
| Resource pack from a compatible edit | Per player after application. Previously applied, identical pack bytes require no new offer. |
| Block definitions or state allocations, rig geometry or clips, spawn rules, new kinds of placed objects and other unlisted types | Replacement. This includes changes the client can learn only at join or in configuration. There is no separate live registry for recipes or standalone action rules. |
| Scenes | Replacement when a scene changes. A live switch of other content leaves a running scene and music alone while the Java pack keeps its build. A new build ends every running scene, gives the viewer camera, title and sound back, and starts sounds again. Playback then uses the new release. |
| Network settings | Replacement. |
| The map of a lobby | A lobby whose template binds a map follows live while the new revision selects the same map, map release, world and lighting as the running server. Another map, another release of it or a channel that moved in the meantime needs replacement, because a server loads its map only at start. |
| Match servers and other groups with a map | Use the existing deployment and match boundaries. A running match retains its release and pack. This includes development servers with match slots. |

First deployment, manual pin changes, schema changes, altered compatibility
requirements or release artifacts, other template changes and a
generation-based disconnect limit also use replacement. Building a new
Java pack alongside a release is separate from changing artifacts embedded
in the release. The files of the asset library that a release is bound to do
not count as launch artifacts, so a new texture alone stays live. A failed
build blocks publication to servers before rollout.

For unchanged custom blocks, control also checks the active assignments in
both hosted Java packs. Building retained releases out of order can assign
another vanilla state to the same block. A different target, world or active
mapping requires replacement. Retired reservations do not affect that check.
If either manifest cannot be verified, the rollout cannot begin.

An item without an explicit cooldown group uses its model selector or, if
it has no model, its permanent ID. Adding or removing that model changes
the group. Replacing one model with another preserves the selector. A
change to the cooldown duration takes effect on the next use.

## What players see during a live update

Update the control plane, nodes and game servers together.

On a compatible release players who load the new pack stay on the same
server. They keep their position and inventory. Keep the same explicit cooldown group
to preserve a running cooldown across model changes. The server changes all its
definitions together between ticks. Each player gets an offer in play if
the pack changed. A balance change with the same pack needs no download.
Players can finish loading at different times.

- A held item keeps its identity. Its name and appearance update when the
  player has the pack it needs. An item whose definition disappeared stays
  in the inventory as an inactive fallback. Restoring a compatible
  definition brings it back. Worn armor stays on its owner without giving
  protection. Stored and dropped items update when a player moves or picks
  them up.
- Open menus and conversations close. Open them again for the new text
  and actions. NPCs stay in place. HUD layers redraw, with text fallbacks
  while icons are unavailable.
- A placed stool stays where it is. Someone sitting on it keeps their seat
  until they stand. The next rider gets the new height. Living mobs keep
  their health and use the new drops when they die.
- Emitters start on the new schedule as each player becomes ready.
  A long sound triggered by a block can keep playing after the switch.
  You can repaint a rig by changing its texture bindings while the same
  actor keeps moving.
- Only your own inventory waits for your pack. What other players hold,
  wear or drop changes at the switch, so until your pack is ready you can see
  a missing model on their equipment or on the ground.
- If the new definition has a lower stack limit or durability, stacks that are
  larger or more worn become inactive. They keep their count and wear, and
  work again once a release allows them.
- A running scene ends at the switch. Its viewer gets their camera, title and
  sound back and can start it again from the new release. A change to a scene
  itself needs a new server.

Kraken packs are required. If a player declines, the download fails or
it times out during play, the proxy moves that player to the waiting room
and asks them to reconnect. If the waiting room is unavailable, the player
disconnects. See [pack behavior](pack-hosting.md#declining-during-play).

In Studio, **Content**, **More actions**, **Versions**, **Servers using this
version** shows the release each server has applied. In the API, compare `instance.list` fields
`content_release`, `runtime.release` and `generation`. A live update keeps
the same generation. `group.get` shows `rollout.strategy` and `rollout.reason`.

A change such as adding a custom block requires a new server. The whole
release then takes the [replacement path](rollouts.md).
Lobby players move to another lobby. A writable world restarts in place.
A match in progress keeps its original release and pack. See the
[complete list of live changes](content-delivery.md#which-changes-are-live).

Menus, kits, rewards, games and NPCs can refer to your items, blocks,
fonts and HUDs, and games to your mobs. An entry that refers to a definition
of your own schemas keeps the whole release off your servers. `group.get`
then names the entry under `content.blocked`.

## The live boundary

1. Control keeps the acknowledged assignment intact. Only the owning
   node gets the proposed pin in its work and permission to fetch those
   artifacts. The node stages at most one transfer per generation and
   publishes a complete instruction by atomic rename. The monitor checks
   the instance, generation and expected pin before offering it.
2. The [server supervisor](../../crates/atoll-server/src/reload.rs)
   verifies the cache and Java build and compiles one pending snapshot
   outside simulation. A superseded result is discarded. The supervisor
   must still have the same instruction before it queues one command.
3. At a tick boundary the command checks capabilities and the active
   release. If a placement, save or menu operation is busy it yields the
   intact candidate for another boundary. Fallible checks finish before
   the first registry changes. The menu state fences clicks and preserves
   cooldowns. The ordered actions switch items, block views, mob rewards,
   actor visibility, HUDs, sounds and furniture. Existing entities keep
   their identities. Earlier menu and dialogue answers cannot run new actions.
4. An authenticated heartbeat advances the assignment and the rollout
   together. `instance.list` and the proxy use the confirmed pin. The
   server's row in `kraken.consumer.list` identifies the generation and
   applied release. `node.live` includes the rollout under `reload`.
   The proxy [handles pack changes per connection](pack-hosting.md#declining-during-play).

The boundary is per server. Other replicas can still be preparing or
waiting for their batch. A rejected candidate leaves the old snapshot
active. A failed health gate after activation sends the old release back
to every started slot, including one whose reply may still be in flight.
Restoring and publishing an older release uses the same decision again.

## Where the policy lives

The follow policy is a field of the group, `content.follow`, and shows up
in `group.get` and `group.list`. The template revision still holds the
exact pin. Without a policy, a template revision's own `content_release`
applies, so a fixed pin, or none, stays possible.

[needs_pack](../../crates/atoll-ops/src/follow.rs) checks each entry's type
and schema version against [in_pack](../../crates/atoll-kraken/src/builtin/mod.rs).
For example, a scene needs a pack even if the release has no items. An NPC
needs one starting with schema version 3. If any entry needs a pack, the
controller waits for publication of the Java pack before pinning the release.
The proxy offers the pack of the release the instance runs.

A restored release gets the build of the release it restores, byte for byte.
Any other release takes the build of the one before it if neither the pack
entries nor the recorded files changed, so a change to texts or to other
entries outside the pack builds no pack. A release that records its files
never takes the build of one that does not. A promoted release takes over the
build of its source only while its own environment has no build. A new build extends the
carrier table of the nearest ancestor that has one, so custom blocks keep
their carriers when releases in between were never built.

A release is bound to the files it was reviewed with. The review request
compiles the pack once, and the release lists each file of the asset library
that the pack uses with its digest, as the artifact `file:<path>`. The
release digest covers them. A file that somebody replaces later changes
neither the approved release nor a copy of it in another environment, and a
replaced file reaches players with the next release that changes the pack. A
file that the pack does not use is named neither in the release nor in the
registry that servers download. An upload during a review stops the review
only if the pack compiler looked for a file at that path. Two limits remain. A
release from before this rule does not say which files it uses. Until it has a
build it is compiled with the files the library holds at that moment. And the
carriers of custom blocks
belong to the environment: a promoted release has the same blocks and files,
but its blocks can use other carriers there.

A release that cannot be used is not pinned: its pack does not build, it
targets another distro, or it requires a capability the distro lacks. The
group then shows `content.blocked` with the release, the error code, its
message and whether the controller retries. Input
errors are final for that release. Any other error is tried again after 5
seconds, then after twice as long each time, up to 5 minutes. A release whose
rollout rolled back is final too, and the message names the gate that failed.
Another release clears a final reason, and `group.content.set` with the same
environment tries the same release once more. An environment that does not
exist is recorded in the same place, without a release. A problem of one group
or network never stops the others.

The bundled lobby of `atoll up` follows `dev`. A lobby that an earlier version
created starts to follow at the next start, once, unless an operator pinned a
release on it by hand. After that the policy belongs to the operator, and a
restart does not turn it on again. Other groups are never changed.

A guarded Kraken rollout (`kraken.rollout.schedule`) holds back following
groups. While the gate is open or halted they stay on its baseline. They move
to the candidate when `kraken.rollout.finish` widens it. A gate that restored
its baseline moves nobody, because the restored release has the content the
servers already run.

A gate that nobody decides about [ends by itself](../development/kraken-history.md).
If a canary consumer activated the release and none rejected it, the groups
move to it. Otherwise Kraken publishes the baseline again and the groups stay.

**Limit:** in this version a game server is never part of a canary, also when
the gate lists consumer groups. Canary consumers are other subscribers of the
environment. To try a release on servers first, pin it on one group with
`group.rollout.begin`.

A group stops following in two cases:

- `group.content.set` without `follow`.
- A manual `group.rollout.begin` to a revision with another content release.
  The controller would otherwise undo an operator's rollback within seconds.
  The plan says so, and the same change clears the policy.

Following is refused for a group in an environment that needs staff approval
for its rollouts, because the controller cannot give that approval. A group
with writable worlds needs `accept_replacement` because an incompatible
publication stops its servers and starts them again in place. A rollback
leaves the world intact. `group.create` can set `follow` in the same change.

Kraken retention never collects a release that a group is pinned to, rolls
to or would roll back to, or that an instance still runs. The same holds for
the release whose build such a release took over. `kraken.retention.plan`
leaves them out of its removals whatever `keep_releases` says.
It also keeps the releases in each game's publication history and the
sources of their pack builds, even if the game has never opened.

## Consumer identity

Each instance is its own consumer, named by its instance ID. The grant
allows exactly the definitions that the server's compiler registers
(`Compiler::server`, the one profile that control, node and server share),
every release output and the item allocation. Items, blocks, furniture,
fonts, HUDs, rigs, mobs, sounds, emitters and
[scenes](../development/scenes.md) are part of it.
Menus, kits, rewards, games and NPCs that refer to them stay in the
server's view and resolve against the staged Java build. The proxy
delivers the pack itself. A scene uses the rigs, clips, fonts and sounds
of that build. The server refuses playback until the viewer applies the pack.

Definitions of a network's own schemas never reach a server. A release may
contain them. If an entry that a server does read refers to one of them, the release is not pinned and `content.blocked` names that entry.
Control compiles the projection before it hands it out, so an entry that a
server would reject is found there too.

The grant's capabilities are the release's
`required_capabilities`, which control already checked against the distro.
The server presents its own capabilities when it opens the cache. If it
lacks one the release needs, the Kraken compiler rejects the view and the
server does not become ready.

## Failure and recovery

If the controller cannot use a release, for example because its pack does
not build, no server is touched. `group.get` shows the release and the
reason under `content.blocked`. Publish a corrected release, or call
`group.content.set` again to retry the same one. A release whose rollout
failed shows up there too. Short errors go away by themselves: the entry
says `retrying`, and the next attempt comes within five minutes.

If a live update fails verification or installation, the server keeps its
working release. The rollout asks any servers that already switched to
return to the previous release. Look for the reason in `group.get` and
the affected server's entry in `kraken.consumer.list`.
If a server misses the deadline for restoring the previous release,
`group.get` shows `restore_failed`. The unconfirmed servers drain.
Run `group.reconcile` after they exit to restore capacity.

A new server that cannot fetch or verify its release does not start. Its
status shows `failed` with a reason such as `content_unavailable`, and
during a rollout the previous lobby keeps serving. If you stop Atoll in
the middle of a rollout, the next start restores the previous lobby and
then begins the rollout again. A server that restarts
while the control plane is away reuses the release it already verified.

### Every case

- **No pin:** nothing is fetched and no section is written, so the server
  runs vanilla.
- **Same pin after a restart:** the node reopens the verified cache with
  the recorded settings and reuses it, so a restart works while control is
  unreachable. Only when the record has no Java build does the node ask
  control once whether there is one now.
- **Live cache recovery.** Each candidate has its own directory under
  `kraken-live-v1` in the instance data. A later generation verifies the
  exact assigned cache again, even if a different transfer was interrupted.
  Staging retains the running and proposed caches and prunes earlier ones.
- **Short control failure on startup.** The instance stays in `preparing` and the node
  repeats the transfer until `startup_ms` has passed. Then the instance
  fails and restarts within the restart limit. Transfers run beside
  the supervision loop, so a slow download delays no heartbeats. One transfer
  at a time fills the node's artifact cache, so replicas on one node share a
  single download. Waiting for it does not use up the limit.
- **Release cannot be fetched or verified:** the node reports the instance
  `failed` with a reason in its status: `content_unavailable`,
  `content_forbidden`, `content_rejected` or `content_staging_failed`. During a rollout the replacement never becomes
  ready, the health gate rolls the group back and the previous instances
  keep serving. The controller does not retry that release by itself.
- **Host stopped during a rollout:** the rollout rolls back with the gate
  `interrupted`, which says nothing about the release. The next start
  restores the previous revision and the controller begins again.
- **Another release in the data directory:** the node fills a new cache in
  `kraken-live-v1/staging` and replaces the old one when it is complete, so
  the server cannot restore a different slot. If a file cannot be fetched or
  does not match, the earlier release stays and can still start. The same
  holds for a failure or a crash while the new cache takes its place: the
  earlier one waits in `kraken-live-v1/previous` until the new one is
  recorded. During the download the disk needs room for both. If the earlier
  release cannot be moved back, the server does not start, the node reports
  `content_staging_failed` and the copy stays where it is.

The instance status (`instance.list`, and so the CLI, MCP and Studio)
reports the release assigned to the lifetime as `content_release` and the
one a running server verified as `runtime.release`. Routing uses the
assigned release while a heartbeat is outstanding, so players are not moved
at a phase change. The proxy also waits up to a second for the next heartbeat
before it gives up on a lobby that a player is just entering. Game servers get
no such wait.

During a replacement the proxy moves players off an old lobby to one with another
release. It compares releases and does not know which one is the target, so a
player can need one move more than necessary when:

- the new lobby has no current report for a moment, for example just after its
  first player arrived,
- an operator drains a lobby that already runs the new release,
- a new lobby crashes and its players fall back to an old one,
- the new lobbies are full or refuse the player,
- the rollout changes the template but not the release.

## Distro

The node writes `server.distro` from the manifest. Pinned configuration
that names another distro fails the instance with `distro_mismatch`. A
running server reports `distro.<name>` among its capabilities.

## Code

- `crates/atoll-control/src/content.rs`: the policy, `group.content.set`,
  the follow planner and the assignment check for `node.content`.
- `crates/atoll-ops/src/follow.rs`: `node.content`, the content pins that
  `node.artifact` accepts and the controller pass.
- `crates/atoll-node/src/content.rs`: provisioning and the rendered
  sections.
- `crates/atoll-server/src/content.rs`: the release-level `[content]`
  section. A template or a standalone host can also name one required entry
  and its schema. The server then refuses a release without this entry, at
  the start and in a live update.
- `crates/atoll-kraken`: `Grant::pinned` projects one exact release, and
  `View::release` names the restored release.
