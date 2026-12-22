# Custom items and the inventory hook

This is the step 35A contract for CT-002, CT-003, CT-012, CT-022–024 and the
item side of RT-019. The [registry](../../crates/atoll-content/src/items/registry.rs)
is pure Rust. See the [item runtime](../architecture/items.md) for the engine
implementation, its current limits and the managed delivery operations.

## Author a definition

Install `Kraken::register_items()` once per network. The call is idempotent and
separate from the five presentation schemas. Use the existing
[Kraken drafts](kraken-operations.md) with schema `atoll.item`, version 1.
Kraken supplies the permanent `ContentId`, editable namespaced key, schema
version and revision. A rename or tooltip edit keeps the ID. A new item must
get a fresh ID even when it uses a retired item's old key.

A payload for `port:token` could look like this. Replace the illustrative digest
with the BLAKE3 of the imported model.

`model` is optional. Most custom items are a vanilla-looking item with their
own name, lore and behavior: leave `model` out and the item renders as its
base `material` on every client, with or without the resource pack. Such an
item gets no item model selector, sends no `minecraft:item_model` component,
adds no files to the pack and is shown even where the pack is not loaded. It
keeps its permanent ID in `minecraft:custom_data`, its name, lore, components,
permission and hooks. Its default use cooldown group is `atoll:item/<id>`, so
it never shares a cooldown with the vanilla material. The Studio item editor
says "uses the look of <material>" while no model is set.

```json
{
  "material": "minecraft:paper",
  "model": {
    "path": "port:models/token.json",
    "hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
  },
  "display_name": [{"text": "Harbor token", "color": "#F0C770"}],
  "lore": [[{"text": "Valid for one crossing."}]],
  "translations": {
    "de": {
      "display_name": [{"text": "Hafenmarke", "color": "#F0C770"}],
      "lore": [[{"text": "Gilt für eine Überfahrt."}]]
    }
  },
  "components": {
    "max_stack_size": 16,
    "rarity": "uncommon",
    "enchantment_glint_override": true
  },
  "tags": ["port:currency"],
  "permission": "port:item.token",
  "fallback": {"material": "minecraft:gold_nugget", "label": "Harbor token"}
}
```

[Item validation](../../crates/atoll-content/src/items/mod.rs) reports JSON
Pointers relative to the payload. A frozen set prefixes them with
`/entries/<index>/definition/data`. Use a literal `text` or a client
`translate` key per span. The requested Java locale is normalized, e.g.
`de_at` becomes `de-AT`. The registry selects an exact translation, then
the language, then the packaged name and lore together. It resolves font IDs
to pack resource keys and preserves client translation components.
Custom font and equip sound references require the built-in `atoll.font` and
`atoll.sound` schemas. Install them with `register_huds()` and
`register_sounds()`, or all at once with `register_builtins()`. Tags remain on
the server. Omit `permission` for unrestricted interactions. Otherwise use a
lowercase namespace and one or more dot-separated segments, up to 128 bytes.
Wildcards and empty segments are invalid.

The [material snapshot test](../../crates/atoll-content/tests/all/materials.rs)
compares the offline profile with `vendor/pumpkin/assets/items.json`.
It retains resource names, stack limits and the presence of max damage.
On a reviewed Java pin change, regenerate it with
`ATOLL_BLESS_MATERIALS=1 cargo test -p atoll-content --test all materials::`.
Review schema changes separately with
`ATOLL_BLESS_CONTENT=1 cargo test -p atoll-content --test schemas`.

## Freeze, compile and load

1. In `Kraken::submit_with`, pass the frozen graph and the approved asset map
   to [`Kraken::item_content`](../../crates/atoll-kraken/src/builtin/item.rs).
   It reads exact payload digests, including proposed revisions and typed
   dependencies. Supply model, texture and other resource bindings by full
   path. Do this on a worker outside the simulation tick.
2. Compile the resulting set with the same target's last successful
   `CompileOptions::previous`. Keep allocations across removals. A retained
   selector cannot move to another ID. The compiler emits
   `assets/<namespace>/items/<path>.json` for the allocated selector and
   the referenced geometry under `models/`. See the
   [static Blockbench limits](../../crates/atoll-pack/README.md#custom-items).
   The Java 1.21.4 target is a compiler fixture only.
3. Verify the complete build. Include the approved input assets, ZIPs,
   private registry and manifest in `BuildOutput.artifacts`, and pin the
   allocation digest in `BuildOutput.compatibility.allocation`. Kraken
   retention follows these pins. A hash in an item payload alone does
   not retain a model blob.
   Stage the reviewed build under the resulting release ID and scope.
   [Publish](../api/README.md#publish-and-download-packs) before serving item
   operations. The [integration test](../../crates/atoll-ops/tests/all/items.rs)
   exercises draft, build, release, host, lookup and archive recovery.
   A [restore](kraken-history.md#restore-without-rebuilding) reuses the
   same build under a new release ID. Stage and publish it for that ID
   before switching consumers.
4. Load `PackManifest::item_registry` from trusted manifest and registry
   bytes, or use `PackHost::item_registry` for a published release. Keep
   this immutable registry with the release and target. Switch the whole
   set at a safe boundary. Rebuild older [compiler revisions](../../crates/atoll-pack/README.md#custom-items)
   using their retained allocations. For mixed releases check the
   [world pool migration rules](custom-blocks.md#select-pools-per-world).

## RT-019 pre-write contract

The full contract requires `registry.validate(&incoming, locale)` **before** a creative
slot write, inventory move, craft, drop, pickup or restore from a save.
Restores follow the procedure below. This check is synchronous
and needs no store, network or engine access.

1. Pin the server's registry and locale for the transaction. Classify any
   Atoll marker, allocated selector or expected custom slot as custom. Reject
   missing or malformed identity, including an attempt to strip the ID and
   keep the appearance. Ordinary vanilla stacks stay on the vanilla path.
2. Decode the complete stack without loss. Bind `custom_data` to
   `minecraft:custom_data` with `atoll:id` and `atoll:schema_version`.
   Match material and count, `minecraft:item_model`, `minecraft:custom_name`,
   `minecraft:lore` and the entire typed patch. Reject duplicate components,
   removals, unknown fields, unsupported subfields and extra custom data before
   conversion. Never discard an unsupported component to make a stack match.
3. The patch sets an explicit effective stack limit. Authored durability
   maps to `minecraft:max_damage` and requires a single item. The pinned
   [material profile](../../crates/atoll-content/src/items/materials.json)
   supplies omitted limits and identifies damageable carriers. Food without
   an explicit consumption action gets ordinary eating. Resolve equip sounds
   with `registry.sound`. For `use_remainder`, build the referenced stack
   at count one from this registry. On input validate the entire nested stack
   and count before reducing it to a reference. Enforce decoding limits and
   reject cycles. Model data floats, flags, strings and colors are independent
   presentation inputs. Only the logical ID selects behavior.
4. On `StackError`, abort the transaction and resynchronize affected slots.
   On success use only the returned canonical stack. Check the expected
   server-owned item ID and quantity, source and destination slots, recipe,
   ownership and permissions separately. A valid stack alone cannot authorize
   creation, duplication or an action. Validate all affected stacks before
   committing any slot. Recheck the release and inventory version at commit.
   Reject unmodeled mutable state. The engine accepts only wear the server
   recorded itself, below the stack's durability, and keeps it across
   refreshes (see the [item runtime](../architecture/items.md#behavior)).

## Saves and viewer state

Persist the complete canonical stack. On load the engine validates every
restored stack against the installed release, the same check as any other
incoming stack: a matching definition, schema version, stack limit and wear
rebuild the same ID and count with the current material, model, components
and tooltip. An absent definition, incompatible schema, lower stack limit or
wear beyond the durability keeps the identity, count and wear in the inert
fallback, which never activates or is deleted. Restoring a compatible
definition revives it. Never resolve by editable key, vanilla material or
model. The engine does not record which release wrote a save.

Per-viewer fallback rendering is not built yet; see the
[item runtime](../architecture/items.md#boundaries-and-tests) for the limit.
The registry API below describes the intended viewer contract.

Wait for `PackSession::active() == Some(release)` before presenting content.
For each viewer pass `session.item_models_usable(release)` to
`registry.view(&validated_stack, models_usable)`. The result selects the
packed stack, the configured vanilla material and plain label with the same
count, or no presentation. The server retains the canonical stack throughout.
A client echo of a fallback cannot grant an item. Reconcile viewer actions
against the server's slot and session. A pending or failed required pack
keeps the session held. Refresh views after a successful optional download.

The [stack tests](../../crates/atoll-content/tests/all/items.rs) cover stale and
forged inputs, locale changes, tombstones and revival. The
[session tests](../../crates/atoll-pack/tests/all/offer.rs) cover readiness.
