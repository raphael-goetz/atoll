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
   empty main or hotbar slot. A player who is dead or respawning cannot
   receive a grant, even with inventory retention enabled.
   A full inventory stays unchanged, even if a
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
  The server sends the Java cooldown packet. An accepted use performs the
  ordinary use of the carrier, such as throwing an ender pearl, and then
  starts the cooldown. A consumable starts its cooldown on completion, or at
  once if the use does not lead to eating, for example without hunger. A cooldown is counted in
  whole ticks and a started tick is cut off, so 1.03 seconds are 20 ticks.
- One right click is one use. A stock client sends “use on block” and, if it
  predicts no result, “use” right after it with the next sequence number. The
  first packet decides and reports the use; the second one only performs what
  is left of it. It must arrive before the end of the next tick. Each packet
  also counts when it arrives alone.
- A use without a target works while the player looks at a custom block, for
  custom and ordinary items. The block answers only a click on itself. A full
  bucket stays full if its content would go into a custom block, also in a
  dispenser.
- Placing a custom block is a use of its item. It needs the complete, unforged
  stack, the permission and a finished cooldown. The event and the cooldown
  follow once the block is placed. If the block cannot be placed, for example
  because the space is taken, there is no use: no event, no cooldown and the
  item stays.
- A running cooldown refuses a use. It also refuses a consumption, because
  that begins as a use. A hit or an equip neither starts a cooldown nor obeys
  one. Putting armor on by using it counts as a use first.
- A refusal comes before any effect. The listener receives the refused event,
  and nothing else happens: no cooldown starts, no item is spent or worn, no
  damage is dealt and no other player sees a change.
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

A stack belongs to a definition by its Atoll marker, and the server rebuilds
a marked stack from the active definition when a player clicks it or picks it
up. So nothing from outside may bring a marker along:

- The import of a world ZIP and of a schematic takes every field whose name
  starts with `atoll:` out of its data, also inside containers, entities and
  stacks within stacks. The items stay as plain items. The world import names
  the files as `removed_item_identity`.
- Worlds that a server saved keep their markers, and so do copies and
  releases made from them. A schematic saved from a build session loses them
  when it is pasted, because the file looks like any other.
- Commands are not covered. An imported map may contain command blocks, and
  they run commands like vanilla ones. A `/give` with custom data can write a
  marker. Turn the game rule `command_blocks_work` off for maps you do not
  trust.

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

Wear and the load of a crossbow are the only mutable state of a custom stack.
The adapter accepts one arrow or firework rocket that the server loaded into
an item built on a crossbow. Loading and shooting are two uses. A refresh
keeps the load, also on a retired crossbow and on one that waits for a pack.
Neither can shoot.
The engine accepts a
`minecraft:damage` value below the stack's durability that the server itself
recorded. Clients cannot write one, because creative input of custom stacks
is refused. A refresh, restart or release switch keeps the wear, so none of
them repairs a stack. If a new release lowers the durability to or below the
recorded wear, the stack becomes the retired fallback with its wear intact.

### Behavior matrix

The [behavior tests](../../crates/atoll-testkit/tests/all/item_behaviors.rs)
drive the matrix with stock protocol packets. Each case compares the events,
the cooldown packets, the inventory and what a second player receives. The
tests for a row cover its cells, except that no test here places a vanilla
block. “Repeated” means again while the cooldown of the same item runs, or
directly after the first time for actions without one.

| Action | Denied (no permission) | Allowed | Repeated | Vanilla item |
| --- | --- | --- | --- | --- |
| Use | Refused, no cooldown | Accepted, the carrier's use happens, cooldown starts | Refused, cooldown not restarted | Ender pearl is thrown with its own cooldown, no event |
| Use that places a block | Refused, no block, nothing spent | Block placed, one item spent, cooldown starts | Refused, no block, nothing spent | Pumpkin places it, no event |
| Hit | Refused, no damage, no wear | Accepted, damage and wear | Accepted, also during a cooldown | Sword damages and wears, no event |
| Consume | Refused as a use, nothing eaten | One item eaten, cooldown starts at the end | Refused as a use, nothing eaten | Golden apple is eaten, no event |
| Equip | Refused, piece stays in the inventory | Worn and announced | Accepted, also during a cooldown | Helmet is worn and announced, no event |
| Use on a player, animal or other entity | Refused, entity and stack unchanged | Accepted, the carrier's effect happens, cooldown starts | Refused, nothing spent | Dye colors a sheep, no event |

A right-click on an entity is a use of the held item, whatever the entity does
with it. An accepted use has the effect of the plain item: a custom item made
from a dye colors a sheep and is used up. A refused use also stops the entity's
own answer, so a player holding an item that is cooling down or not permitted
cannot mount a horse or trade with a villager until they hold something else.
Clicks on actors of the host, such as NPCs, are never stopped by the item.

| Action | Test |
| --- | --- |
| Use | `use_is_denied_allowed_cooled_down_and_left_alone_for_vanilla`, `a_use_with_a_cooldown_performs_the_use_of_its_carrier`, `one_click_on_a_block_is_one_use`, `a_use_after_a_finished_click_is_a_new_use` and `a_crossbow_loads_shoots_and_loads_again`; `a_pearl_is_thrown_while_looking_at_a_custom_block` in the [block tests](../../crates/atoll-testkit/tests/all/block_writes.rs) |
| Use on an entity | `a_right_click_on_an_entity_is_one_checked_use` |
| Use that places a block | `placing_a_block_obeys_the_permission_of_its_item` and `a_forged_stack_places_no_block` in the [block tests](../../crates/atoll-testkit/tests/all/block_writes.rs) |
| Hit | `hit_is_denied_allowed_and_repeated_without_any_cooldown` |
| Consume | `consume_is_denied_allowed_cooled_down_and_left_alone_for_vanilla`, and `consume_is_denied_when_the_permission_ends_while_eating` for a permission revoked after the use; `a_use_of_food_without_hunger_starts_the_cooldown` |
| Equip | `equip_is_denied_allowed_and_repeated_without_any_cooldown` |

### Crafting grid

A custom stack can lie in the crafting grid, but no click takes a result made
from it. A forged stack without a real identity cannot be moved into the grid at
all. The tests are `a_custom_stack_in_the_crafting_grid_crafts_nothing` and
`a_forged_stack_never_enters_the_crafting_grid` in the same file.

A stack with the identity of a real item looks like one from an older release.
The first click on it makes it the current item and drops every component that
the release does not define. If it holds more pieces than a stack may, it becomes
the inert fallback instead. The test is
`a_click_turns_a_stack_with_a_real_identity_into_the_current_item`.

Known limit: a custom item in a crafting grid can show the result of the plain
item it is built on; the result cannot be taken.

### Windows that make something

The same rule covers the anvil, smithing table, loom, grindstone, stonecutter
and cartography table: while a custom stack lies in the window, no click takes
the result, and the inputs and levels stay. An enchanting table refuses its
buttons for a custom item. A villager trade is not covered. The tests are
`an_anvil_keeps_a_custom_item_its_book_and_the_levels` and
`an_enchanting_table_takes_no_payment_for_a_custom_item` in the same file.

### Failed block writes

A block write commits the carrier and the block data together or not at all,
and a failed placement keeps the stack. The
[bot tests](../../crates/atoll-testkit/tests/all/block_writes.rs) place a
block above the build height, which only the engine refuses, and check the
stack. The [write tests](../../crates/atoll-pumpkin/src/blocks/writes.rs)
cover a changed cell, an unchanged state, an unloaded chunk, a commit that
lands in between and dispensers with full buckets.

### Known limits

- A bow without arrows still counts as a use: it reports the event and starts
  its cooldown, although nothing is drawn. The same holds for an unloaded
  crossbow without ammunition.
- Starting to eat counts as a use, but the cooldown starts only when the meal
  is finished. A player who starts and stops reports a use each time. Reward
  the completed consumption, not the use.
- Right-clicking a block with a custom item performs no block use of the plain
  item, such as lighting a fire with a flint and steel carrier. The host
  receives the use instead.
- After a refused click on a block, the engine sends other players the held
  item again. It is unchanged, so they see no difference.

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

The [bot scenarios](../../crates/atoll-testkit/tests/all/items.rs) cover stock
protocol delivery, policy, persistence, replacement instances, drops and
pickups. The [container tests](../../crates/atoll-pumpkin/src/items/containers.rs)
cover dispensers, droppers, hoppers and saved chests. The
[control tests](../../crates/atoll-ops/tests/all/control/items.rs) exercise
generation checks, receipt replay and the node exchange.
