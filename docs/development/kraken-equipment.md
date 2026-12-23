# Kits and rewards in Kraken

Use the version 1 `atoll.kit` and `atoll.reward` schemas through the
[usual draft and release operations](kraken-operations.md). The
[equipment types](../../crates/atoll-kraken/src/builtin/equipment.rs)
use [custom item](custom-items.md) IDs. A stack can also name the logical
[block](custom-blocks.md) it places with the optional `places` field.
Install those content families for the references you use. Replace all
example IDs with the permanent IDs from your network.

## A two-team arena kit

The [two-team game](kraken-games.md#two-versus-two) refers to this kit
as `cnt_01J00000000000000000000003` and the reward below as
`cnt_01J00000000000000000000004`. The two entries in its supply table
are the weapon and supplies used here. The item in
the last entry must declare `components.equippable.slot` as `head`.
A stack has 1–99 items within its pinned item's effective stack limit.
Durable items stack to one. The host owns the final inventory transaction.

```json
{
  "inventory_slots": 9,
  "entries": [
    {
      "id": "kitentry_01J00000000000000000000001",
      "slot": 0,
      "item": "cnt_01J00000000000000000000007",
      "quantity": 1
    },
    {
      "id": "kitentry_01J00000000000000000000002",
      "slot": 2,
      "item": "cnt_01J00000000000000000000006",
      "quantity": 8
    },
    {
      "id": "kitentry_01J00000000000000000000003",
      "slot": "head",
      "item": "cnt_01J00000000000000000000012",
      "quantity": 1
    }
  ]
}
```

Generate each new stack's `KitEntryId` once. Preserve that ID across edits,
including array reordering. Never assign a retired ID to a new stack. Two
stacks of one item have different IDs. Give each a distinct default slot.
Number ordinary inventory slots from zero, with 1–36 slots available.
Equipment uses `head`, `chest`, `legs`, `feet` or `off_hand` and holds one
item per slot. The main hand is the selected hotbar position.

`cooldown_seconds` is optional. It is the shortest time before a menu's
`give_kit` action gives the same player this kit again, up to one hour (3600). It
starts again when the server restarts and does not follow the player to
another server. To give something once, wait for the `give_reward` action.

Save a player's preferences per kit as a map from entry ID to inventory
slot. Call `kit.resolve_layout(&saved)?` on the pinned definition. Only
the inventory position is customizable. The algorithm ignores retired
entries, out-of-range preferences and attempts to move equipment. It keeps
valid saved positions first, breaking ties in permanent ID order. It then
reserves available authored defaults before assigning the lowest remaining
free slots. The resulting stacks retain their IDs, quantities and placement
bindings in permanent ID order. Invalid kits fail before equipping anything.

## A weekend cup reward

```json
{
  "grants": [
    {"kind": "item", "item": "cnt_01J00000000000000000000006", "quantity": 2},
    {"kind": "currency", "currency": "arena:tokens", "amount": 50},
    {"kind": "permission", "permission": "player:arena/podium", "duration_seconds": 86400},
    {"kind": "cosmetic", "cosmetic": "arena:trail/gold"}
  ]
}
```

Use 1–64 grants. Each item grant is one stack. Currency is a placeholder for
1–1,000,000 ledger units. Each cosmetic grant unlocks one cosmetic. Permission
grants are game entitlements in the `player:` namespace with lifetimes from
one second to 365 days after settlement. They confer no staff capability.
Each namespaced key is at most 128 bytes. Granting, expiring and deduplicating
rewards requires an authorized settlement by the game host.
