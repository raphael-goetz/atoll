# Pack compilation and delivery

The [compiler](src/compiler/mod.rs) builds Java resources with `compile`.
Use `compile_release` to also build the [Bedrock pack and private index](../../docs/architecture/bedrock-pack.md).
The [host](src/host/mod.rs) publishes verified ZIPs. A [pack session](src/offer.rs)
decides when a particular connection can use the release. Hosting a ZIP leaves
the environment head and all connected viewers unchanged.

## Build and stage

On a blocking worker, pass the trusted release ID, the authenticated scope
and the compiler output to `PackHost::stage`. Use the same `Store` as the
operation registry. The call returns the BLAKE3 digest of the canonical
manifest. Staging the same build again is safe. A different manifest needs
a new release ID within that scope and target.

```rust
use atoll_content::ContentSet;
use atoll_pack::{
    compiler::{CompileOptions, LayerAssets, OptionalLayer, Target, compile},
    host::PackHost,
};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::ReleaseId;

fn stage_audio_release(
    store: &Store,
    scope: &str,
    release: ReleaseId,
    content_with_sounds: &ContentSet,
) -> Result<BlobId, Box<dyn std::error::Error>> {
    let layers = [OptionalLayer {
        name: "audio".into(),
        dependencies: vec!["base".into()],
        assets: LayerAssets::Audio,
    }];
    let mut options = CompileOptions::new(Target::Java26_4_1);
    options.layers = &layers;
    let build = compile(content_with_sounds, store.blobs(), options)?;
    Ok(PackHost::new(store.clone()).stage(scope, release, &build)?)
}
```

The required base is first. Set `CompileOptions::required` to false for an
optional base. Up to 31 optional layers follow in increasing precedence.
Each dependency names a distinct earlier layer. Empty layers are rejected.

- `LayerAssets::Audio` moves every namespace's sound catalog and sound files
  together. Changing the audio leaves unrelated ZIPs cacheable.
- `LayerAssets::Cosmetics` maps Java texture IDs such as `demo:item/bell` to
  alternate PNG bindings in the snapshot. Include `base` as a dependency for
  custom sprites. Their original textures stay in the base. Measured glyphs
  must retain their original texture in every layer.
- `LayerAssets::Shaders` takes a `ShaderProfile`. Pin each shader asset key
  and hash from the frozen snapshot and list the targets tested with those
  bytes. Include `base` as a dependency. The compiler omits untested shader
  layers with a warning and rejects shaders in ordinary overlays. No profile
  is enabled by default. Keep other layers independent of this optional ZIP.
- `CompileOptions::fallbacks` associates each optional logical content ID with
  a layer name, a vanilla material key and a plain label. A viewer lacking
  that layer keeps the logical ID and actions. The runtime must resolve the
  material in the target registry and render the fallback.

`PackManifest::packs()` and `CompiledPack::zips()` have the same order.
`CompiledPack::verify()` checks each ZIP and its members against the
[manifest](src/compiler/archive.rs) and registry. The registry binds the
ordered stack, dependencies, SHA-1 delivery hashes and fallback configuration.
Older single-ZIP manifests can seed allocations. Rebuild them to create a
registry that binds every download before hosting.

## Custom items

Use the previous manifest's `allocations` for the same target. The compiler
keeps selectors reserved across renames and deletions. The manifest's
`item_carriers` maps active item IDs to vanilla materials. The private
registry stores the compiled `item_patches` alongside the source and retained
selectors. Compiler revisions 5 and 6 verify these bindings on load. Rebuild
earlier releases with their retained allocations before using the item registry.
Revision 6 selects atlas sprites after resolving inherited model textures.
Upgrade pack hosts before staging revision 6 builds. They can still load
revision 5 builds after the upgrade.

An item can reference a Java model or a Blockbench project. The compiler
flattens visible, unrotated groups into one static model at rest. It preserves
individual cube rotations supported by the target. Projects requiring group
rotations, separate displays or scale compensation report a build error.
Java block projects use `[8, 8, 8]` as the center. Other projects use the
model origin. Textures come from embedded PNGs or frozen resource bindings.

On a worker, use `PackHost::item_registry(scope, release, target)` for a
published build or `PackManifest::item_registry` with the verified private
registry bytes when staging. Retain the result for that release. After
activation, use `PackSession::item_models_usable(release)` to select the
presentation for each viewer. An optional base inherits item fallbacks from
the definitions. `CompileOptions::fallbacks` can supply missing base fallbacks
in the runtime registry without changing the frozen source. Both paths use
the same material and label validation. Conflicting settings fail compilation.
Settings for other layers remain in the manifest for the layer's renderer.

## Custom blocks

Compile one world per release and target. Set `CompileOptions::world` and
`pools` and retain the same world's `previous` allocations. A world can narrow
the target's slots. Each generated blockstate file preserves the vanilla
variants and reserves alternatives for genuine states displaced by custom
models. Overlays cannot replace those mappings. Declare collision-compatible
fallback states directly on each block.

Use `PackManifest::registries` with verified private registry bytes to load
both blocks and items, or `PackHost::block_registry` for a published build.
Pass `PackSession::base_usable(release)` to the chunk encoder after activation.
See the [world and hook contract](../../docs/development/custom-blocks.md)
for supported shapes, vanilla substitutions and migration from earlier builds.

## Fonts and HUDs

The compiler reserves private-use characters by font ID and local name,
including retired names. The manifest and private registry store the active
bitmaps' measured `glyph_advances` and the optional layers' `shader_profiles`.
Use `PackManifest::hud_registry` with verified private registry bytes, or
`PackHost::hud_registry` for a published release. Keep the same registry
for [layout and preview](../../docs/development/fonts-and-hud.md).

## Publish and fetch

Use the [management operations](../../docs/api/README.md#publish-and-download-packs)
for planned, audited publication. The trusted local equivalent is
`PackHost::publish(scope, release, target)`. It rechecks retained objects
before committing the entire stack. Readers cannot retrieve private blobs by
passing their hashes to the [public route](../atoll-api/src/packs.rs).

The BLAKE3 in a URL covers the **complete ZIP**. The store holds its bytes in
ordered, deduplicated chunks of at most 256 KiB. A range reader verifies only
the chunks it needs. Use `PackHost::open` and `PackReader::read_chunk` for a
public ZIP. Read the manifest and registry by their own blob IDs. Include
`host::retained_blobs(tx)` in the installation's collection roots alongside
other domains and in-flight builds. Coordinate collection with staging and
allow a grace period through the metadata commit, as required by
[the blob store](../atoll-store/src/blob.rs). This catalog retains staged
and published builds for reuse and rollback.

## Drive one connection

Use one `PackSession` per authenticated connection. Keep a single ordered
queue for registration, response processing, timer events and returned actions.
The engine adapter owns packet encoding, prompts, timers and viewer updates.

1. Pin the destination release and target. Obtain a `Delivery` from
   `pack.delivery` or `HostedRelease::delivery`. The ZIP digest and layer name
   determine the first UUID. The URL uses the public base and ZIP digest.
   Call `PackSession::renew` before registering another offer on the connection.
2. Before sending any packet, call `register(delivery.release, &delivery.packs,
   phase, now, deadline)`. Both times are monotonic durations from the same
   origin. Process actions in order. On `Hold`, suspend dependent visuals and
   admission. On `Pop`, remove that UUID. On `Push`, find the actual UUID in
   `packs()` and send its URL, SHA-1, required flag and the configured prompt.
3. In configuration and play, call `respond(session, release, uuid, response,
   now)` with the registered identity. Call `expire(now)` even for silent
   clients. Acceptance and download are progress. A cached load may succeed
   immediately. Terminal replies, unknown UUIDs and stale sessions cannot
   advance the gate a second time.
4. Only `Activate(release)` switches the viewer's registry. Refresh all usable
   representations then. An optional-only stack can activate immediately
   with vanilla representations. Check `PackState::usable` for each optional
   layer, apply `Refresh` on late success and `Fallback` after failure.
5. For a live update, register the new stack on the same session. A confirmed
   identical prefix keeps its actual client UUIDs. Normally the session removes
   the old suffix top-down before pushing replacements. During play, if every
   replacement is optional, applied layers stay until a replacement is usable.
   If all are declined, the old layers stay. Deletions alone take effect at once.
   A required failure withdraws the stack and leaves the gate
   held. Call `PackSession::renew` before a retry or
   rollback, or disconnect. A transport
   failure while executing actions must also keep the viewer safely suspended.

See [session replays](tests/all/offer.rs), [publication tests](../atoll-ops/tests/all/packs.rs)
and [HTTP tests](../atoll-api/tests/all/packs.rs) for executable examples.

See [Pack Studio](../../docs/architecture/pack-studio.md) for private builds, comparisons, public delivery and proxy outcomes.
