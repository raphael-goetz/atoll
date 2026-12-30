# Kraken games and map pins

Use `atoll.game` v2 for the editable contract of a match and `atoll.map` v1
for a trusted projection of a published world. The
[game types](../../crates/atoll-kraken/src/builtin/game/mod.rs) have generated
JSON Schemas. Install them with `Kraken::register_builtins`. Use the usual
[draft, review and release flow](kraken-operations.md) for games. Replace
the example IDs and digests with real pins.

Version 2 uses full schema IDs in reference settings and dependencies. A
version 1 release still reads short names such as `kit` as `atoll.kit`.
Editing that game expands the names in the new revision. Earlier releases
keep their original bytes for verification, recovery and rollback.

## Lobby parkour

One player starts at the entrance. Touching the finish region ends the run.
The optional timer defaults to 120 seconds. The retry button can emit a
declared event through a registered binding.

A [scene](scenes.md) can also signal
`retry` for a viewer in this match. To pin the scene with the game,
include `{"kind": "atoll.scene", "id": "<scene entry_id>"}` in the game's
`dependencies`. The dependency pins the content. Start playback with
`scene.play` or the in-game staff command.

Staff can also play scenes without adding them as game dependencies.
The viewer still needs `atoll:menu.emit` to signal a declared event.

```json
{
  "component": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "map": {
    "id": "cnt_01J00000000000000000000001",
    "revision": 1,
    "spawns": {"start": {"purpose": "start", "team": null}},
    "regions": ["finish"]
  },
  "players": {"min": 1, "max": 1},
  "initial_phase": "ready",
  "phases": {"ready": ["run"], "run": ["ready", "finish"], "finish": []},
  "events": ["retry"],
  "settings_schema": {
    "time_limit": {"kind": "integer", "min": 30, "max": 300, "default": 120}
  },
  "settings": {"time_limit": 90}
}
```

## Two versus two

Each player gets a distinct team start. Spectators use a neutral balcony.
The game references one kit setting, a win reward, a translation bundle
and a weighted supply table. The model and pack digests are immutable.

```json
{
  "component": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "pack": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
  "models": ["dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"],
  "map": {
    "id": "cnt_01J00000000000000000000002",
    "revision": 3,
    "spawns": {
      "red_1": {"purpose": "start", "team": "red"},
      "red_2": {"purpose": "start", "team": "red"},
      "blue_1": {"purpose": "start", "team": "blue"},
      "blue_2": {"purpose": "start", "team": "blue"},
      "balcony": {"purpose": "spectator", "team": null}
    }
  },
  "players": {"min": 4, "max": 4},
  "teams": {"red": {"min": 2, "max": 2}, "blue": {"min": 2, "max": 2}},
  "initial_phase": "countdown",
  "phases": {"countdown": ["fight"], "fight": ["results"], "results": []},
  "settings_schema": {
    "kit": {"kind": "reference", "target": "atoll.kit"},
    "friendly_fire": {"kind": "boolean", "default": false},
    "rounds": {"kind": "integer", "min": 1, "max": 9, "default": 3}
  },
  "settings": {"kit": "cnt_01J00000000000000000000003"},
  "dependencies": [
    {"kind": "atoll.reward", "id": "cnt_01J00000000000000000000004"},
    {"kind": "atoll.message", "id": "cnt_01J00000000000000000000005"}
  ],
  "loot_tables": {
    "supply": [
      {"item": "cnt_01J00000000000000000000006", "weight": 4},
      {"item": "cnt_01J00000000000000000000007", "weight": 1}
    ]
  }
}
```

## Published map projection

This is the parkour game's map at Kraken revision 1. Its world manifest and
validation evidence identify the exact world reviewed by the map publisher.

```json
{
  "world": "map_01J00000000000000000000001",
  "release": "mrel_01J00000000000000000000001",
  "manifest": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
  "evidence": "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
  "component": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "players": {"min": 1, "max": 1},
  "dimensions": {"minecraft:overworld": {"min": [-16, 0, -16], "max": [32, 96, 32]}},
  "spawns": {
    "start": {
      "position": {"dimension": "minecraft:overworld", "xyz": [0.5, 65, 0.5]},
      "purpose": "start",
      "team": null,
      "safe_floor": true,
      "clear_headroom": true
    }
  },
  "regions": ["finish"]
}
```

Use the native `Kraken::import_map(actor, map_id, release_id, target)` importer
with an authenticated principal and a release in this network. It authorizes
the read, loads the immutable manifest, reruns
[terrain and inventory checks](../../crates/atoll-world/src/validation.rs)
and reads the [metadata](../../crates/atoll-world/src/metadata.rs). The map
release profile must pin the guest component. Component and pack addresses
must match the game. Each model digest must belong to an active model
binding in that map's verified content registry.

Use `MapImport::New(key)` for the first import and `MapImport::Update(pin)`
for a later revision. For a read-only preview, call `Kraken::map_projection`.
Generic JSON saves and draft edits cannot supply map evidence.
The safety flags summarize verified floor and clearance across
the full player hitbox at every spawn. Studio can check these facts offline.
Editing a world requires a new map publication and a fresh projection.
After saving the projection, pin its content ID and **Kraken revision number**
in the game. When updating a game and its map, include both revisions in
the same draft. A map branch or channel moving later cannot change the pins.

## Editor and publication checks

Pass the installed schema, game payload, candidate snapshot and actor's
capability check to [validation::check](../../crates/atoll-kraken/src/builtin/validation.rs).
Failures identify the JSON Pointer of the invalid field. The checked
contract includes the following rules.

- Every phase is reachable from `initial_phase` and can reach a terminal
  phase with no successors. Cycles with an exit are valid.
- Player and team bounds are inclusive and positive. The team minima
  and capacities must accommodate every allowed roster. Team IDs must
  agree with the map. Each player needs a distinct safe start block.
- Every named spawn must exist on the pinned map and match both purpose
  and owning team. Include spectator spawns explicitly when needed.
  Required regions and objectives must exist. Positions use floored
  block coordinates inside the dimension's inclusive bounds.
- Each declared loot table has 1–256 item outcomes. Positive integer
  weights must sum to at most 4,294,967,295. All item references, typed
  settings, defaults and other dependencies resolve in the frozen graph.

## Guest settings and evolution

`Game::settings_json_schema()` generates a closed editor schema for the
`settings` object. The three v1 declarations are `boolean`, `integer` with
inclusive signed 32-bit bounds and `reference` with an explicit target kind.
`x-atoll-reference` names the expected Kraken family. A declaration without
a default requires an override. `Game::typed_settings()` fills defaults and
returns typed values, including the target family with each permanent ID.

Use the full Kraken schema ID in a reference's `target` and in a dependency's
`kind`. Both accept any registered family. For example, declare
`{"kind": "reference", "target": "league.prize"}` and set its value to
the prize's content ID. The release pins the prize and each entry it
references. A missing prize or a reference to another type blocks release.

Compare revisions with `previous.compatible(&next)` in Studio. Changing
values, widening numeric, player or team bounds, and adding fields with valid
defaults preserve the guest contract. Removing a setting, changing its
type or reference family, making it required, narrowing bounds or adding
a required field needs a new schema version. So does changing team IDs or
removing an event from the same component. Register the higher version
with an explicit entry in `Schema::migrations` from the prior version.
Supply the migrated payload on upgrade. Pinning a historical revision or
promoting a snapshot also checks the destination's deployed contract.
Retained releases keep their original schema and revisions. Use the
reviewed rollback flow for an earlier snapshot of the same schema version.

Before admitting a player, call `MatchPins::resolve(game_id, &targets)` on
one validated release view. Preserve the resulting game and map pins, world
manifest, component, kits, translations, model and pack digests and other
direct dependency revisions with the match. Retain the same release view
for transitive lookups, reconnects and late spectators.

## Give a part its released entries

A game's `settings` declaration names the type of its settings entry.
Request that type in the [server template](kraken-operations.md#request-types-on-a-server)
or reference the entry from a released game. Before starting a match, call
`View::game_settings` with the checked game declaration and an exact
`RevisionRef`. Pass `settings_json()` to the match step. The JSON object
contains `release`, `root` and `entries` keyed by content ID. Each entry
includes its typed payload, schema version, revision and references.
Use `target(source, "/steps/2/map")` on the pinned input to resolve a row.

A service lists every type it reads in `definitions`. The host supplies
the delivery's release, root revision and family to
`Grant::service_definitions`. The service must have permission to read
every entry in full. An undeclared type or a partial grant stops the
delivery. Both host calls limit a graph to 1,024 entries and 4 MiB of
serialized entry data.
