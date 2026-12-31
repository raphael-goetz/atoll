# Kraken menus, NPCs and holograms

The [interaction types](../../crates/atoll-kraken/src/builtin/interactions/mod.rs)
describe inventory pages, NPCs with skins and conversations, and floating text.
All schemas use the
[Kraken draft, review and release flow](kraken-operations.md). How a server
shows them is described under
[NPCs, holograms and dialogues](../architecture/hud-menu-runtime.md#npcs-holograms-and-dialogues). Replace the sample IDs
and asset hash with real entries and a verified skin in the same network.

## Menu

Save this two-page game selector under `hub:games` with schema `atoll.menu`.
The first page uses the `duel` route in the
[network settings example](kraken-network.md). The second page sends the
`retry` event declared by the [parkour game](kraken-games.md).

```json
{
  "locales": {"network_default": "en", "required": ["en"]},
  "pages": [
    {
      "title": {"translations": {"en": "Play together"}, "packaged": "Play together"},
      "rows": 1,
      "slots": [
        {
          "index": 4,
          "item": "cnt_01J00000000000000000000006",
          "label": {"translations": {"en": "Join a duel"}, "packaged": "Join a duel"},
          "action": {
            "kind": "transfer",
            "network": "cnt_01J00000000000000000000008",
            "route": "duel"
          }
        }
      ]
    },
    {
      "title": {"translations": {"en": "Solo challenges"}, "packaged": "Solo challenges"},
      "rows": 1,
      "slots": [
        {
          "index": 0,
          "item": "cnt_01J00000000000000000000007",
          "label": {"translations": {"en": "Try again"}, "packaged": "Try again"},
          "action": {
            "kind": "emit_event",
            "game": "cnt_01J00000000000000000000009",
            "event": "retry"
          }
        }
      ]
    }
  ]
}
```

A menu opens at the first of 1–16 ordered pages. Each page has 1–6 rows of
nine cells. Supply 1–54 icons with distinct zero-based indices inside the
grid. Omit an icon's action for decoration. An optional `background` has a
`font` content ID and a `glyph` name that must select a bitmap in that
exact font revision. Page navigation is local to the inventory.

Instead of `pages`, `list` names a list of an installed part, for example
`"list": "trail.quest_list"`. The part supplies the title and one row per
entry for each player ([how it works](../architecture/hud-menu-runtime.md#lists-of-parts)).
A menu has pages or a list, never both.

Optional `opened_by` lists up to 16 distinct [custom items](custom-items.md)
by content ID, for example `"opened_by": ["cnt_01J00000000000000000000001"]`.
A player who uses one of them opens the menu. The item's own `permission` node
decides who may use it.

## NPC

Save this guide under `hub:guide` with schema `atoll.npc`. The first reply
opens the menu above. The second continues the conversation.

```json
{
  "locales": {"network_default": "en", "required": ["en"]},
  "name": {"translations": {"en": "Harbor guide"}, "packaged": "Harbor guide"},
  "skin": {
    "path": "hub:skins/guide.png",
    "hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
  },
  "placements": [
    {
      "place": {"kind": "map", "map": "duel"},
      "position": [8.5, 64, 12.5],
      "yaw": 180
    }
  ],
  "dialogue": [
    {
      "id": "welcome",
      "text": {
        "translations": {"en": "Welcome, <player>! Ready to play?"},
        "packaged": "Welcome, <player>! Ready to play?"
      },
      "choices": [
        {
          "label": {"translations": {"en": "Show games"}, "packaged": "Show games"},
          "action": {"kind": "open_menu", "menu": "cnt_01J00000000000000000000010"}
        },
        {
          "label": {"translations": {"en": "How do I start?"}, "packaged": "How do I start?"},
          "next": "help"
        }
      ]
    },
    {
      "id": "help",
      "text": {
        "translations": {"en": "Step on the gold plate to begin the course."},
        "packaged": "Step on the gold plate to begin the course."
      }
    }
  ]
}
```

The optional `skin` uses the [asset reference format](../../crates/atoll-content/src/identity.rs)
and a namespaced PNG path of at most 256 bytes. The image must be 64 by 64
pixels. It travels in the release's resource pack, and nothing is fetched from
an account service. `slim` selects slim arms. Without a skin, and for a player
without the pack, the client shows a default player look.

Optional `on_click` binds a direct interaction and takes the place of the
dialogue. Dialogue starts at the first node. Each of the 1–64 nodes has a
unique ID and up to eight replies. A reply can visit a child by ID or end
with one action. From any other node, a reply can also restart the dialogue
by naming the opening node in `next`. For example, a **Back** reply on
`help` above would use `"next": "welcome"`.

A leaf ends the conversation. The validator rejects other cycles, shared
children, missing links and orphan nodes. A placed NPC may have at most
16 nodes in a branch, including the opening.

`placements` lists up to 16 spots. `place` names a permanent map, a match map
or a server template, as for a [sound emitter](sounds.md). `position`
holds world coordinates in blocks, and `yaw` the facing in degrees: 0 south, 90
west, 180 north, -90 east. `world` names another dimension than the server's
default one. `view_range` limits how far players see the NPC, from 4 to 128
blocks, 48 by default. An NPC without a placement is not shown.
By default the character keeps the placed facing. With `"follow_viewer": true`,
each viewer within eight blocks sees the character turn its head towards
them, up to 75 degrees either side of that facing.

Skins from the pack, `placements` and `view_range` need schema version 3 or
later. `follow_viewer` needs version 4.

## Hologram

Save this sign under `hub:welcome` with schema `atoll.hologram`. It shows two
lines in the viewer's language and opens the menu on a click.

```json
{
  "locales": {"network_default": "en", "required": ["en", "de"]},
  "lines": [
    {
      "translations": {"en": "<color:gold>Welcome, <player></color>", "de": "<color:gold>Willkommen, <player></color>"},
      "packaged": "<color:gold>Welcome, <player></color>"
    },
    {
      "translations": {"en": "Click to play", "de": "Klicke zum Spielen"},
      "packaged": "Click to play"
    }
  ],
  "line_width": 200,
  "view_range": 32,
  "on_click": {"kind": "open_menu", "menu": "cnt_01J00000000000000000000010"},
  "placements": [
    {
      "place": {"kind": "map", "map": "duel"},
      "position": [8.5, 66, 8.5]
    }
  ]
}
```

A hologram has 1–16 lines of at most 256 UTF-16 units each. The client wraps
a line after `line_width` pixels, from 16 to 1024 and 200 by default. The text
turns to each viewer unless `follow_viewer` is false. Then it keeps the `yaw`
of its place. The position is the middle of the lowest line. Placements and
`view_range` work as for an NPC.

Version 2 can show how many players are at a
[transfer destination](../guide/menu-actions.md#join-a-waiting-room).
Add a `destination` like this one to the sign. Use the same network settings
entry and route as the transfer button.

```json
{
  "network": "cnt_01J00000000000000000000010",
  "route": "duel",
  "empty": {"translations": {"en": "Be the first to play"}, "packaged": "Be the first to play"}
}
```

Put `<destination_online:int>` in the last line and its translations. The
server replaces that line with `empty` when the count reaches zero. A dash
means the count is missing or stale. Adding a count leaves the sign's
click action unchanged.

## Shown by a game

An NPC or hologram with `"hidden": true` stays away until the game of a match
shows it: `ctx.show_figure("cnt_…")` in the [game SDK](kraken-games.md), with
the capability `figures` in the game's manifest. `ctx.remove_figure` takes it
away again. Both reach only the game's own match and only entries of the same
release that have a place on its map.

## Limits per place

One map or server template holds at most 128 NPCs and holograms, counted over
all entries of a release. All places of a release together hold at most 1024.
Validation refuses a release with more.

The whole text of a hologram, and the name of an NPC, take at most 4 KiB as
the client gets them. For a hologram each line counts in its longest language.
Formatting counts as well: a gradient takes about 28 bytes for each letter.

All schemas reuse [viewer bindings, required locales and packaged fallback
text](kraken-presentations.md). Titles, names and labels fit one line of
64 UTF-16 units and 270 estimated pixels. Dialogue uses the message budget.
Use a typed action for each click. Inline click tags are rejected in every
translation and packaged variant.

## Register and authorize bindings

Before `Kraken::register_builtins(&catalog)`, configure
`catalog.actions_mut()` in trusted host code. Generated schemas carry viewer
types in `x-atoll-bindings` and the [action catalog](../../crates/atoll-kraken/src/builtin/interactions/action.rs)
in `x-atoll-actions`. Changing the catalog needs a new schema version. An
authored payload cannot supply a capability or register an operation.

| Action kind | Destination fields | Default required capability |
| --- | --- | --- |
| `open_menu` | `menu` content ID | `cms.write` |
| `emit_event` | `game` content ID and declared `event` | `cms.write` |
| `give_kit` | `kit` content ID | `cms.write` |
| `give_reward` | `reward` content ID | `rewards.settle` |
| `interact` | `family`, `entry` content ID, `action` and optional `place` content ID | `cms.write` |
| `transfer` | `network` settings content ID and logical `route` | `cms.write` |
| `run_operation` | `operation` registry name and `parameters` object | `cms.write` until the first registration, then individually registered |

The built-in developer and admin roles hold `cms.write`. Binding a reward
also requires `rewards.settle`, held by administrators and owners. The host
checks the publisher's current rights again when paying a claim.

An `interact` action addresses a released entry by ID and family. The
network dispatches `atoll.interaction.accepted` to the recipes that name this
word in `on`. Review warns about a word that no installed part declares.
Only a figure or its dialogue can identify a place. The entry must refer
to that place and its map must match the server's assigned world.

By default a menu may name every operation. That grants nothing: the control
plane runs only [operations an operator approved](../architecture/hud-menu-runtime.md#operations),
and checks the parameters against that approval at the click.

For each destination kind, the capability applies to all correctly typed
destinations in the pinned graph until the first explicit registration for
that kind. Use `set_permission(DestinationKind::OpenMenu, "menus.open")` to
change the menu authoring capability. With `register_menu`, `register_event`,
`register_kit`, `register_reward`, `register_interaction` or `register_route`, only listed destinations
of that kind are allowed, each with its own capability. Register up to 256
distinct targets per kind. Game events and routes must also exist in the
selected game and network settings revisions.

To limit authors further, register the operations they may name. Only expose approved [registered operations](../adr/0005-operation-registry.md)
with their actual capabilities and compatible parameter domains. For example,
`register_operation("system.info", "system.read", Default::default())`
permits `{"kind":"run_operation","operation":"system.info","parameters":{}}`.
Register at most 256 operations with up to 16 required parameters each. A
parameter is a boolean, a bounded signed 32-bit integer or a choice of 1–64
literal identifiers. Omitted, extra, mistyped and out-of-range values fail
at the parameter's JSON Pointer. Arbitrary command text and nested actions
have no representation.

Supply the authenticated author's effective permissions to
[`validation::check`](../../crates/atoll-kraken/src/builtin/validation.rs).
Use `Kraken::with_binding_permissions` on a request-scoped handle for
direct Rust writes. A fresh handle grants no binding permissions. The
standard [draft edit operations](kraken-operations.md) can establish
`cms.write` and `content.read`. Other permissions require a trusted host
to supply additional effective grants. For an unsubmitted draft,
`kraken.draft.validate` proves only `content.read` in addition to those
explicit grants. A reviewer can inspect an already authorized, frozen
candidate without acquiring the author's binding permissions.

Draft validation and submission check all actions on newly selected menus
and NPCs, including those reached through other entries. Changing the pinned
revision of a direct action target also rechecks every binding on the
referring menu or NPC. For example, increasing a referenced reward requires
authority for the menu that grants it. Changing only a menu icon or a
background font leaves the interaction's authorization unchanged.

Before acting on a click, check the player, session, current view and
revision, then call `catalog.actions().authorize(&action, &allows)` with
current authority. The host still applies the operation's own access,
scope and approval checks. Publishing an interaction grants no rights.
