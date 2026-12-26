# Content on deployed servers

A Kraken release reaches the servers of a network in three steps. Each
step keeps the existing guarantee that a process runs exactly one
immutable set of inputs.

1. **Follow.** A group can follow a Kraken environment
   (`group.content.set`). The installation's controller checks every five
   seconds whether the environment's current release differs from the
   serving revision's `content_release`. If it does, the controller
   builds and publishes the release's Java pack when it has fonts, HUDs,
   blocks, items or sounds, publishes a template revision with that pin through `template.publish`
   and starts a rolling deploy with `group.rollout.begin`, both with the
   normal review and audit path. An automatic build writes a `pack.build`
   and a `pack.publish` audit entry for the release. Both name the account
   that published or rolled back, with principal kind `local` and request
   surface `automatic`. Publish, promote and rollback all move the
   environment's head, so they all reach the group the same way. The
   bundled lobby of `atoll up` follows `dev` from its first start.
2. **Provision.** Before an instance starts, its node asks control for the
   assignment's release (`node.content`). Control projects the release for
   one server consumer and hands back a sealed Kraken snapshot. The node
   feeds it to the Kraken SDK, which requests every missing artifact. The
   node fetches each one with `node.artifact`, its existing bounded fetch,
   and the SDK verifies and stages the release in the instance's data
   directory. When the release has a staged Java build, the node also stores its manifest and registry under `items/`.
3. **Load.** The node writes a `[content]` section (consumer, environment,
   projection) and, with items, an `[items]` section (release, manifest
   pin) into the instance's `atoll.toml`. The server restores the view
   from local files and checks that it is exactly the release its runtime
   link assigns. It never talks to control.

## Where the policy lives

The follow policy is a field of the group, `content.follow`, and shows up
in `group.get` and `group.list`. The template revision still holds the
exact pin. Without a policy, a template revision's own `content_release`
applies, so a fixed pin, or none, stays possible.

A followed release that contains fonts, HUDs, blocks, items or sounds is pinned
only after its Java pack is published, so a server never starts without its
registries and a player can always join. The proxy offers the pack of the
release the instance runs. A release without such content is joinable
without an offer.

A restored release gets the Java pack it had. If an earlier release of the
same environment has a build and the same content digest, that build is
used again, byte for byte. A promoted release takes over the build of its
source only while its own environment has no build. A new build extends the
carrier table of the nearest ancestor that has one, so custom blocks keep
their carriers when releases in between were never built.

**Known gap:** library files are bound by path when a pack is compiled, and
the release does not record the file hashes. A release that was never built
is therefore compiled with the files the library holds at that moment, also
when it is restored. For the same reason a replaced library file alone does
not change the pack: the release needs a content change.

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
with writable worlds needs `accept_replacement`: each publication stops its
servers and starts them again in place, and no checkpoint is restored on a
rollback. `group.create` can set `follow` in the same change.

Kraken retention never collects a release that a group is pinned to, rolls
to or would roll back to, or that an instance still runs. The same holds for
the release whose build such a release took over. `kraken.retention.plan`
leaves them out of its removals whatever `keep_releases` says.

## Consumer identity

Each instance is its own consumer, named by its instance ID. The grant
allows exactly the definitions that the server's compiler registers
(`Compiler::server`, the one profile that control, node and server share),
every release output and the item allocation. Items, blocks, furniture,
fonts, HUDs, rigs, mobs, sounds, emitters and
[scenes](../guide/publish-content.md#publish-a-scene) are part of it.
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

- **No pin:** nothing is fetched and no section is written, so the server
  runs vanilla.
- **Same pin after a restart:** the node reopens the verified cache with
  the recorded settings and reuses it, so a restart works while control is
  unreachable. Only when the record has no Java build does the node ask
  control once whether there is one now.
- **Short control failure:** the instance stays in `preparing` and the node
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
- **Another release in the data directory:** the node discards the cache
  first, so the server cannot restore a different slot.

The instance status (`instance.list`, and so the CLI, MCP and Studio)
reports the release assigned to the lifetime as `content_release` and the
one a running server verified as `runtime.release`. Routing uses the
assigned release while a heartbeat is outstanding, so players are not moved
at a phase change. The proxy also waits up to a second for the next heartbeat
before it gives up on a lobby that a player is just entering. Game servers get
no such wait.

During a rollout the proxy moves players off an old lobby to one with another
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
  section. A standalone host can still name one required entry and its
  schema instead.
- `crates/atoll-kraken`: `Grant::pinned` projects one exact release, and
  `View::release` names the restored release.
