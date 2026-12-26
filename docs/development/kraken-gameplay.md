# Network and gameplay definitions in Kraken

Install the [built-in schemas](../../crates/atoll-kraken/src/builtin/mod.rs)
once per network, then use the [usual draft and release operations](kraken-operations.md).
A release freezes the exact revisions of all referenced entries, including
entries selected transitively. Changes to an authoring head cannot change a
submitted candidate.

| Schema ID | Rust input | Example and checks |
| --- | --- | --- |
| `atoll.network_settings` | `NetworkSettings` | [Weekend cup, maintenance and gradual rollout](kraken-network.md) |
| `atoll.game` | `Game` | [Lobby parkour and two-team duel](kraken-games.md) |
| `atoll.map` | `Map` | [Verified projection of a world publication](kraken-games.md#published-map-projection) |
| `atoll.kit` | `Kit` | [Arena equipment and saved layouts](kraken-equipment.md#a-two-team-arena-kit) |
| `atoll.reward` | `Reward` | [Bounded player grants](kraken-equipment.md#a-weekend-cup-reward) |
| `atoll.menu` | `Menu` | [Two-page game selector](kraken-interactions.md#menu) |
| `atoll.npc` | `Npc` | [Harbor guide and typed replies](kraken-interactions.md#npc) |
| `atoll.hologram` | `Hologram` | [Sign in two languages](kraken-interactions.md#hologram) |
| `atoll.scene` | `atoll_content::Scene` | [Private camera move, actor clips and game events](../guide/publish-content.md#publish-a-scene) |

## Provision a network

In a trusted host, populate a `BindingCatalog` with the network's real
destination groups, approved interactions and placeholder providers.
For example, the following configuration allows editors with the
`cms.write` capability to link to a single route. Supply the actual
settings ID if one is already known. On a fresh network, use
`set_permission` for a whole destination kind before creating entries.

```rust
use atoll_kraken::builtin::{BindingCatalog, DestinationKind};

let mut catalog = BindingCatalog::default();
catalog.register_group(duel_group)?;
catalog.actions_mut().register_route(settings_id, "duel", "cms.write")?;
catalog.actions_mut().set_permission(DestinationKind::OpenMenu, "menus.open")?;
cms.register_builtins(&catalog)?;
```

This one transaction installs the seven v1 families above, the
[five presentations](kraken-presentations.md), [items](custom-items.md),
[blocks](custom-blocks.md), fonts and HUDs. It skips identical existing
definitions, preserving their revision histories and registration records.
Any conflicting version aborts the entire installation. Use the same
placeholder providers as the network's existing presentation schemas.
The presentation-only management operation retains its five-schema
contract. It has no inputs for a trusted group or action policy.

The stored JSON Schemas pin `x-atoll-bindings` for rich text,
`x-atoll-groups` for routes and `x-atoll-actions` for interactions.
Operation bindings require an explicit registration. Treat these
annotations as installation policy. Changing them requires a higher
schema version and a declared migration. Before granting a binding, the
host must check the actual operation's capability, scope and input contract.

## Author and validate

1. Import a published world using [the map importer](kraken-games.md#published-map-projection).
   Save items and messages before their dependents. For direct Rust edits,
   use a separate `cms.clone().with_binding_permissions(grants)` for the
   authenticated author. Each new handle starts without binding grants.
   Never derive permissions from editable JSON. See
   [interaction authorization](kraken-interactions.md#register-and-authorize-bindings).
2. Generate forms from `catalog.schemas()` or fetch the installed definition
   with `kraken.schema.get`. For game settings, use `Game::settings_json_schema()`
   for the declared fields and `Game::typed_settings()` for values with
   defaults applied.
3. Build a [Targets](../../crates/atoll-kraken/src/builtin/validation.rs)
   map keyed by permanent content ID from the candidate snapshot. Include
   each live target's family, schema version, revision and complete payload.
   Call `validation::check(&schema, &payload, &targets, &allows)` for each
   changed entry and affected dependent. Compare a game with its previous
   contract using `previous.compatible(&next)` within the same schema version.
   The browser target builds these APIs without the embedded store.
4. Save the draft, validate it and request review. The server extracts
   typed edges before saving, resolves the complete graph, and checks the
   selected target versions, equipment, routes, events and map facts again.
   A diagnostic identifies the referring entry and a JSON Pointer. A change
   to a referenced entry can invalidate an otherwise unchanged definition.
   Use [the frozen-revision tests](../../crates/atoll-kraken/src/builtin/game/tests.rs)
   to compare editor and submission failures.

## Consume a release

Enable the native `client` feature, call `Compiler::register_builtins(&catalog)`
and provision a grant for the entire required dependency set. Runtime staging
checks the consumer's own catalog, including on offline recovery. Read
`view.get::<NetworkSettings>(id)` at the live boundary. Game, map, kit and
reward definitions activate at the next match. Field grants that omit part
of a gameplay definition or any of its dependencies withhold the affected
definition. This prevents a hidden override from silently reverting to its
default. Use `Compiler::require_entry` for games the server needs to start.

For games with a pack, include the exact pack as a named release artifact,
grant access to that artifact and register its name and offer UUID with
`Compiler::require_pack`. Staging rejects absent or mismatched digests.
Even without a separate item or HUD dependency, the pack must be applied
before the next match boundary. Connected entries advance together at the
strictest applicable boundary. Check `view.ready_for` for each session.

Before admission, call `view.match_pins(game_id)` and retain the view for
the match. The [distribution test](../../crates/atoll-kraken/src/builtin/game/tests.rs)
keeps the original view while a later match gets updated settings.
A binding still needs current authorization at click time. Rendering,
spawning and settling grants belong to their respective runtime hosts.
