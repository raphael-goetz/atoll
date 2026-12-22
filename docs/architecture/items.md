# Custom items at runtime

A player inventory stores a vanilla Java stack. Its `minecraft:custom_data`
contains a permanent `atoll:id` and an integer `atoll:schema_version`.
The key, translated name, material and pack selector can all change without
changing that identity. Two definitions can use paper and still have different
models, permissions and cooldowns. See [the registry](../../crates/atoll-content/src/items/registry.rs)
and [the release decision](../adr/0008-content-releases.md).

## From release to inventory

1. The [server loader](../../crates/atoll-server/src/items.rs) verifies a pinned
   private manifest and registry before binding. It selects the Java 26.4.1
   target and asks [the compiler](../../crates/atoll-pack/src/compiler/archive.rs)
   to check the artifact digest, source, schema, allocations and component
   patches. [Server configuration](../../crates/atoll-server/README.md#custom-items)
   describes the standalone files and managed Kraken projection.
2. [The engine adapter](../../crates/atoll-pumpkin/src/items.rs) builds a
   template for each definition off the tick thread. Installation fails if
   the engine cannot encode a component. A single tick-boundary command
   switches registries and refreshes online inventories.
   `RunningEngine::item_registry` exposes that snapshot. Call
   `describe_item` to inspect the encoded stack without granting it.
3. `give_item` checks the permanent ID and stack limit. It copies a template
   in the configured locale and checks the same registry and locale again
   on the tick that inserts it. It requires a connected recipient and one
   empty main or hotbar slot. A full inventory stays unchanged, even if a
   partial stack has room. The operation never spills items into the world.
4. The client receives the retained selector in `minecraft:item_model`,
   styled text in `minecraft:custom_name`, ordered `minecraft:lore` and
   the definition's component patch. The pinned engine's `item_name`
   implementation retains only a translation key. The
   [wire decoder](../../crates/atoll-wire/src/items.rs) compares component
   values in stable compound-key order, including nested text runs.

The [component adapter](../../crates/atoll-pumpkin/src/items/extra.rs)
resolves equipment sounds in the same release, tool rules against the
pinned engine's block tags and attribute modifiers against its attribute
registry. A use remainder is a full count-one item, including its identity,
model and translated tooltip. Remainder chains allow up to 16 links.

On login and release change the adapter rebuilds stacks by ID. An absent
definition, a schema mismatch or a count above the new limit keeps the
identity, count and original material. A barrier model, a “Retired item”
label and `atoll:inert` mark the fallback. The adapter refuses its actions.
Restoring a compatible definition rebuilds the active stack. A malformed
Atoll identity stays untouched and cannot dispatch behavior.

## Management operations

The [operation registry](../../crates/atoll-ops/src/items/engine.rs) serves
REST, CLI and MCP. For a live instance supply the network, group and instance
IDs, generation and release. The control process requires an accepting,
current report with the same release and published manifest digest.
A projected Kraken grant cannot read the private registry.

| Operation | Grant | Result |
| --- | --- | --- |
| `item.engine.list` | `content.read` | Active IDs, keys, materials and selectors in permanent ID order |
| `item.engine.get` | `content.read` | Definition and normalized patch for one ID |
| `item.give` | `content.write` | Existing release-only stack preview, with no side effects |
| `item.deliver` | `content.write` | Plan and apply one queued grant to the selected generation |
| `item.delivery.get` | `content.write` | Outcome for the returned request ID and generation |

The delivery mutation commits a typed instruction to the bounded
[console queue](../../crates/atoll-control/src/access.rs) in the same
transaction as the audit and retry receipt. An identical authorized retry
returns that receipt. The [runtime](../../crates/atoll-server/src/console.rs)
consumes this reserved instruction before the text dispatcher and rechecks
the release and manifest. Subsequent execution checks the recipient on the
game server, where a player may have disconnected since planning.
The public console operation rejects the reserved delivery prefix, including
the optional leading slash. A console grant alone cannot issue a delivery.

Only `delivered` confirms inventory insertion. The node relays a
[fixed, bounded result file](../../crates/atoll-ops/src/instances/item_status.rs)
containing process identity, request IDs and outcome codes. Missing, expired
or superseded results are inconclusive. An `unknown` result is unsafe to
retry as a new grant. The inventory, queue and result file have separate
durability boundaries.

## Behavior

Call `RunningEngine::subscribe_items` with an `ItemListener` to observe a
decision. The listener receives the player, permanent ID, current key if
available, action and any refusal. It runs synchronously on the engine task.
Queue slow work elsewhere. The observer cannot turn a refusal into an
allowed action. The [hook series](../../vendor/PATCHES.md) keeps application
policy outside Pumpkin.

- A definition's optional `permission` is a lowercase node such as
  `port:item.relic`. The adapter checks Pumpkin's permission manager on
  use, melee hit, completed consumption and equip.
- A use checks the authored cooldown group or the retained model selector.
  The server sends the Java cooldown packet. A consumable starts its
  cooldown on completion. Other uses start it immediately.
- Right-clicking a block with a custom carrier invokes use policy. The
  engine corrects the predicted hand and block states and skips vanilla
  placement. Ordinary items continue through Pumpkin.
- A forwarded connection must have a proxy-confirmed base pack for this
  release at the point of delivery and interaction. Direct connections
  have no proxy pack state. The operator must supply the matching pack.

Each action checks the material, count and full component patch against
the installed template. Creative packets cannot create, replace or drop a
stack carrying an Atoll marker or an active selector, even with an exact
copy. The check also examines bundles, containers and use remainders.
The server resends the authoritative inventory on a refused replacement.

On inventory clicks the host checks the server's clicked slot, cursor and
hotbar swap source after mutable handlers. The client supplies prediction
hashes. These hashes never authorize a stack. The host checks quick armor
placement before its immediate equipment update, rejects creative cloning
and blocks taking a vanilla crafting result made with a custom ingredient.
It also inspects the held stack before a drop and the item entity before a
pickup. A full creative inventory cannot discard a leftover custom pickup.
Recipe-book auto-fill skips custom stacks, because vanilla ingredients match
only the carrier. A dispenser refuses to run a carrier's vanilla behavior for
a custom stack and keeps it. Droppers and hoppers move the server's stack
unchanged, and a later pickup is checked as above.

Wear is the only mutable state of a custom stack. The engine accepts a
`minecraft:damage` value below the stack's durability that the server itself
recorded. Clients cannot write one, because creative input of custom stacks
is refused. A refresh, restart or release switch keeps the wear, so none of
them repairs a stack. If a new release lowers the durability to or below the
recorded wear, the stack becomes the retired fallback with its wear intact.

## Boundaries and tests

A stack restored from a save is validated against the installed release.
The engine does not record which release wrote a save. Identity lives only
in the stack, so it does not depend on the instance that saved it: a
replacement instance with another data directory or distro that loads the
same world and player data restores the same IDs, counts and wear. Chests,
hoppers and droppers keep custom stacks the same way. Each instance owns its
inventories. Installing a registry neither transports an inventory nor
pushes a pack.

Known limit: per-viewer fallback rendering (CT-022) is not built. A
forwarded player without the release's base pack receives no grants and no
item behavior, but sees the packed stack, not the configured vanilla
fallback. [ViewerPacks](../../crates/atoll-server/src/packs.rs) can select
that presentation; nothing rewrites inventory packets per viewer yet.

The [bot scenarios](../../crates/atoll-testkit/tests/items.rs) cover stock
protocol delivery, policy, persistence, replacement instances, drops and
pickups. The [container tests](../../crates/atoll-pumpkin/src/items/containers.rs)
cover dispensers, droppers, hoppers and saved chests. The
[control tests](../../crates/atoll-ops/tests/control/items.rs) exercise
generation checks, receipt replay and the node exchange.
