# Content, resource packs and live experiences

The Steps column refers to `raphael-goetz/atoll/docs/ROADMAP.md`. The responsibilities of `atoll-content`, `atoll-model`, `atoll-pack` and `atoll-pumpkin` follow `raphael-goetz/atoll/docs/architecture/crate-map.md`. [Kraken](cms.md) owns editorial history and promotion. [Runtime](runtime.md) defines the pinned Java profile, tick boundaries and engine hooks.

## Definitions, assets and releases

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CT-001 | MUST | Provide versioned JSON Schemas and Rust definitions for items, blocks, furniture, rigs, mobs, sounds, fonts, HUDs, menus, NPCs and scenes. | Round-trip a document of each type through native Rust and Studio WASM and compare validation results. | 31 |
| CT-002 | MUST | Persist permanent logical IDs and schema revisions independently of editable namespaced keys, display names, vanilla materials, carrier assignments and runtime indices. | Save items and blocks, rename their keys, remap their appearances and reload with the same identities and properties. | 31, 35, 37 |
| CT-003 | MUST | Preserve unresolved IDs and state for deleted definitions without granting their behavior until a compatible definition or migration restores them. | Delete, load, save, restore and roll back a definition and compare original state and allowed actions at each stage. | 31, 35, 37, 50 |
| CT-004 | MUST | Reject duplicate IDs, broken typed references, dependency cycles, uncovered property combinations and missing assets with a source path, field and reason. | Run a negative fixture for each error and confirm no invalid build is publishable. | 31, 33 |
| CT-005 | MUST | Store textures, sounds and models by BLAKE3 digest while preserving full namespace and path references. | Import distinct files with the same basename and identical files with different names and verify resolution and deduplication. | 9, 32 |
| CT-006 | MUST | Reject path traversal and enforce limits on archive expansion, decoded dimensions, media duration, object counts and recursion before accepting imported assets. | Feed malformed images, audio, nested models, oversized archives and escaping paths through the importer and check bounded rejection. | 32, 41 |
| CT-007 | MUST | Publish the pack, registry, mappings, glyph metrics, rig data, sound catalog and scenes atomically in one immutable manifest per source revision and target. | Race development and production builds, interrupt publication and confirm that readers see one complete release with matching digests throughout. | 33, 50, 62 |
| CT-008 | MUST | Build from a frozen draft outside simulation ticks and leave the active release intact when validation or compilation fails. | Edit a source during compilation and inject a compiler failure while bots continue using the prior release. | 33, 50 |

## Deterministic pack compilation

The starting profile comes from `Pumpkin-MC/Pumpkin/assets/game_version.json`. The older fixture’s format is listed in `Xiao-MoMi/craft-engine/core/src/main/java/net/momirealms/craftengine/core/util/MinecraftVersion.java`. Carrier allocation has a precedent in `Xiao-MoMi/craft-engine/core/src/main/java/net/momirealms/craftengine/core/pack/allocator/VisualBlockStateAllocator.java`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CT-009 | MUST | Produce byte-identical ZIPs and registries for identical source, compiler, allocation manifest and target inputs. | Rebuild on two clean workers with different clocks and file enumeration order and compare every byte, including archive metadata. | 33 |
| CT-010 | MUST | Generate separate packs for the pinned profile (initially Java 26.4.1, format 104.0) and a Java 1.21.4 format 46 compiler fixture. | Inspect both archives against their profile rules and confirm that the fixture leaves the server’s protocol allowlist unchanged. | 33 |
| CT-011 | MUST | Generate profile-specific item definitions, models, layered textures, animation metadata, atlases, block variants, fonts, sound events and pack metadata. | Reopen the archive, traverse all generated references and compare resolved resources with the release registry and declared target. | 33 |
| CT-012 | MUST | Reuse existing glyphs, model selectors and block carriers and assign new ones in stable ID order within each target’s available pools. | Shuffle declarations, add and remove resources and reject collisions, unsafe reuse and pool exhaustion before publication. | 33, 37, 39 |
| CT-013 | MUST | Merge imported packs using explicit sound replacement rules, ordered font providers, atlas source deduplication and preserved vanilla item fallbacks. | Merge overlapping fixtures and reject conflicting glyphs, models or shaders without a declared resolution. | 33 |
| CT-014 | MUST | Record the source, compiler and allocation revisions, target constraints, artifact sizes, registry and pack digests and Java delivery hashes in each manifest. | Recompute the fields from published bytes and reject a swapped registry, corrupted archive or mismatched allocation revision. | 33, 34 |
| CT-015 | COULD | Split optional audio or cosmetic assets into separately cacheable packs with declared ordering and dependencies. | Change one audio file, compare unaffected pack digests and check load order and removal in a stock client. | 33, 34 |

## Hosting and client readiness

Relevant response paths are `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/java/pending.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/java/play/resource_pack_response.rs`. The distinction between progress and final application also appears in `Xiao-MoMi/craft-engine/core/src/main/java/net/momirealms/craftengine/core/pack/host/ResourcePackResponseAction.java`. [Network](network.md) covers the cross-proxy handoff.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CT-016 | MUST | Stream immutable packs from the embedded HTTP host at digest-based URLs with a configurable public base, ETags, bounded concurrency and the Java SHA-1 delivery hash. | Fetch remotely and from cache, compare wire and storage hashes, saturate the stream limit and check memory and conditional responses. | 34 |
| CT-017 | MUST | Register each pending pack UUID, session, target release, required flag and deadline before pushing the URL, hash and prompt during configuration or play. | Send an immediate response in both phases and verify that it resolves the intended pending request. | 34 |
| CT-018 | MUST | Enable dependent content exactly once and only after every required pack for the current session and release reports successful application. | Replay accepted, downloaded, applied, duplicate, reordered, wrong-UUID, stale-release and previous-session events and count activations. | 34, 50 |
| CT-019 | MUST | Handle decline, invalid URL, failed download, failed reload, discard, unknown response and timeout without exposing unconfirmed content. | Exercise every outcome for optional and required packs and verify the configured fallback, controlled wait or disconnect and cleared pending state. | 34 |
| CT-020 | MUST | Replace compatible packs live by UUID, refresh affected representations after application and preserve a compatible experience or hold the viewer safely on failure. | Test cached and interrupted replacement, deleted assets, stacked pack order, rollback and two viewers completing at different times. | 34, 50 |
| CT-021 | MUST | Apply registry-only updates without prompting a fresh download when the target pack digest is unchanged. | Change item balance on a running server and inspect the new behavior and absence of pack pushes. | 50 |
| CT-022 | SHOULD | Supply a configurable vanilla representation for optional content when a player has no applied pack. | Decline an optional pack and verify readable labels, usable menu actions and distinguishable fallback items. | 34, 35, 40 |

## Items, blocks and furniture

An item’s carrier is the vanilla material used to represent it. For a block, the carrier is a vanilla block state. Integration points include `Pumpkin-MC/Pumpkin/crates/pumpkin-data/src/data_component_impl/basic.rs`, `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/java/play/set_creative_slot.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-world/src/chunk/format/mod.rs`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CT-023 | MUST | Resolve and grant custom stacks through the authoritative item registry with namespaced identity, material, count, model, component patch, localized name and lore. | Give two items sharing a material, round-trip components through packets and saves and compare their distinct models and behavior. | 35 |
| CT-024 | MUST | Validate the entire incoming stack against server definitions before accepting creative input, inventory moves, crafting, drops, pickups or restored stacks. | Forge identity, count, model and privileged components in each path and check that no unauthorized stack or action survives. | 35, 36 |
| CT-025 | MUST | Dispatch use, hit, consume and equip behavior by logical item ID with permission checks, cooldowns and ordinary vanilla handling for unmodified items. | Exercise each hook with allowed, denied, repeated and vanilla interactions and compare inventory and cooldown state. | 36 |
| CT-026 | MUST | Choose per-world carrier pools that preserve declared collision and reserve distinct mappings for genuine vanilla states and custom appearances. | Check every assignment with a vanilla neighbor and test note blocks, mushroom growth, tripwire, fluids and redstone in permitted profiles. | 33, 37 |
| CT-027 | MUST | Commit a block’s sparse chunk-local logical state and carrier together on every successful mutation and leave both unchanged on rejection. | Test cancellation, concurrent placement, replacement, break, explosions, pistons, bulk edits and save/reload against paired state assertions. | 37, 76 |
| CT-028 | MUST | Encode the same visual state exactly once on initial chunks, individual block changes and section updates for every allocated carrier. | Decode all three packet forms for the full allocation table, including neighboring vanilla states and rejoining viewers. | 37 |
| CT-029 | MUST | Apply block placement, orientation, interaction, break, drops and sounds from the committed logical definition. | Race two breaks and verify one drop and sound sequence, then cancel a placement and verify no effects. | 37 |
| CT-030 | MUST | Support persistent furniture and display-backed blocks with anchors, rotation, independent visual and interaction entities, collision and ownership. | Place and rotate a multi-part fixture on full blocks and slabs, reload the chunk and compare transforms, collision and authorized actions. | 38 |
| CT-031 | MUST | Recover interrupted multi-cell furniture changes without duplicate instances, orphaned entities, occupied cells or extra drops. | Interrupt placement and removal at each write stage and reconcile twice after restart. | 38 |
| CT-032 | SHOULD | Allow furniture definitions to specify seats and destruction rules. | Seat and dismount two players in sequence and verify configured hit thresholds and clean removal while occupied. | 38 |

## Fonts, HUDs and menus

The inventory integration surface includes `Pumpkin-MC/Pumpkin/crates/pumpkin-inventory/src/screen_handler.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-inventory/src/drag_handler.rs`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CT-033 | MUST | Generate bitmap font providers with collision-free glyphs, measured advances, ascents and signed spacing shared by Studio and the runtime. | Compare measured rows and cursor offsets in native and WASM builds, including negative spacing and overlapping glyph imports. | 39, 72 |
| CT-034 | MUST | Render localized HUD layers, action bars, boss bars, dialogue and temporary notices without requiring shaders. | Review stock-client captures at multiple GUI scales and font settings for clipping, overlap and restoration after a notice expires. | 39, 49 |
| CT-035 | MUST | Render textured, paginated inventory menus with localized text and typed Kraken bindings. | Switch locale and page, update a bound entry and compare visible rows and actions with the active revision. | 40, 66 |
| CT-036 | MUST | Authorize menu actions against the current viewer, menu revision and slot and prevent movement of decorative stacks into player inventories. | Replay stale clicks, drags, shift-clicks, hotbar swaps and denied actions and compare both inventories. | 40 |
| CT-037 | COULD | Enable optional shader effects only for tested target profiles with a shader-free fallback. | Toggle shader support and compare layout, interaction regions and readable text on each advertised profile. | 39, 74 |

## Models, animation and actors

Importer and sampler references include `toxicity188/BetterModel/api/src/main/java/kr/toxicity/model/api/data/ModelImporter.java` and `toxicity188/BetterModel/api/src/main/java/kr/toxicity/model/api/data/blueprint/AnimationGenerator.java`. Runtime integration uses `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/entity/decoration/display.rs`, `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/world/entity_tracker.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/entity/interaction.rs`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CT-038 | MUST | Import Blockbench `.bbmodel` files with inline or separate groups, UUID-linked outliners, cubes, pivots, locators, visibility, inflation, mirrored box and face UVs, textures and named clips. | Import all 19 format-5 reference models and compare hierarchy and totals of 837 cubes, 23 animations and 1,001 keyframes, plus a separate legacy fixture. | 41 |
| CT-039 | MUST | Reject ambiguous or cyclic references, malformed numerical channels and unsupported expressions or geometry with diagnostics naming the affected object, bone or clip. | Import negative fixtures and verify that no unsupported value silently becomes zero or disappears from a published model. | 41, 44 |
| CT-040 | MUST | Bake renderable rigid groups into target-compatible item models and atlases while preserving empty transform parents without creating displays for them. | Compare generated geometry, texture references and display counts against a rig with nested pivots and empty nodes. | 42, 43 |
| CT-041 | MUST | Use the same Rust sampler in Studio WASM and the server for parent-first transforms, easing, step, linear and Catmull–Rom interpolation, signed full turns and discontinuities. | Compare native and WASM pose traces at keyframes and intermediate times with reference transforms, including wraparound and mirrored motion. | 43, 44, 73 |
| CT-042 | MUST | Drive clips through state transitions with blending, looping and timed events that fire once per crossing. | Replay a timed transition across a loop, interruption and skipped sample and compare poses and emitted event counts. | 44 |
| CT-043 | MUST | Send tracked viewers a complete initial item or block display pose followed by interpolated changes and remove children when tracking ends. | Join midway through a clip, leave range, re-enter and reload the world while checking initial metadata, unchanged poses and child counts. | 43, 44 |
| CT-044 | MUST | Keep private animations, particles, sounds, UI and cinematics isolated to their intended audience. | Observe a private sequence with a second player at the same location and verify no private packets or state changes reach that player. | 43, 47, 48 |
| CT-045 | MUST | Route interaction and damage from a registered child hitbox to its authoritative actor only after ownership, reach, world, permission, instance generation and geometry checks. | Forge each mismatch, reuse a stale child ID and verify zero effects, then check one damage event for a valid hit. | 45 |
| CT-046 | MUST | Define custom mob rigs, statistics, AI goals, spawn rules, movement, collision and drops on a single authoritative actor. | Spawn under allowed and denied conditions, track a goal, reload the actor and verify one health pool and one death reward across all hitboxes. | 46 |
| CT-047 | MUST | Provide NPCs and text-display holograms with skins where applicable, localized dialogue and clicks bound to authorized operations or game events. | Exercise a dialogue branch and hologram action with different locales and permissions and reject a stale interaction after despawn. | 49, 66 |
| CT-048 | SHOULD | Share common poses, index viewers spatially, reduce distant updates and skip invisible cosmetic work while retaining gameplay hitbox updates. | Compare sampled poses, packets and hit results with near, distant and absent viewers and thousands of unrelated static decorations. | 43, 44, 50 |
| CT-049 | COULD | Allow opt-in procedural bone controllers and inverse kinematics within a configured animation budget. | Compare a constrained limb pose with its target and verify fallback to the baked clip on budget exhaustion. | 44, 50 |

## Sound and cinematics

Camera and audio operations are exposed in `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/entity/player.rs`. Camera movement handling also appears in `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/entity/player/client_move.rs`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CT-050 | MUST | Compile namespaced sound events with validated OGG assets, subtitles, pitch, volume, streaming, preload and attenuation settings. | Inspect generated sound definitions and play a one-shot effect and streamed music on the pinned client. | 47 |
| CT-051 | MUST | Schedule point, biome, region and music playback per viewer and channel with loops, probability, spatial membership and independent stopping. | Move two bots through overlapping regions with a seeded clock and confirm that leaving one emitter preserves other active uses of the same sound. | 47 |
| CT-052 | SHOULD | Index emitters by chunk and schedule due sounds without scanning every world emitter on each tick. | Increase distant emitters while measuring candidates and due work for a fixed local path. | 47, 50 |
| CT-053 | MUST | Run cancellable, per-viewer timelines coordinating camera paths, actor clips, audio, particles, fades, UI and gameplay events. | Replay a multi-track scene with a virtual clock and verify cue order, timing and cancellation between simultaneous cues. | 48 |
| CT-054 | MUST | Preload camera destinations, confirm the target exists before attachment and split path moves into interpolation windows valid for the target profile. | Follow an unevenly spaced path across a chunk boundary, delay a chunk and remove the target during playback. | 48 |
| CT-055 | MUST | On finish, skip, disconnect, death, transfer, replacement or reload, release scene resources exactly once and restore owned camera, location, game mode, UI and temporary changes without overwriting unrelated player state. | Interrupt each phase twice, reconnect where necessary and compare player state, equipment, entities, scheduled tasks and active audio with the expected post-scene state. | 48, 50 |

## Studio and acceptance

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CT-056 | MUST | Let Studio users edit items, blocks and furniture with target-specific 3D previews and inspect imported rigs, hitboxes, animation timelines and mob behavior on a development server. | Author one of each type, preview it privately and compare browser poses, placements and interaction results with the running target. | 72, 73 |
| CT-057 | MUST | Show release targets, validation failures, pack diffs, build progress and per-session application outcomes in Studio. | Build a broken draft, follow a diagnostic to its source, fix it and inspect a successful and a declined application. | 74 |
| CT-058 | SHOULD | Show affected worlds and reverse dependencies alongside changes in archive size, carrier usage, visible display count and expected update rate before promotion. | Compare impact analysis with a fixture containing shared textures, deleted blocks and changed rigs across two maps. | 74, 77 |
| CT-059 | MUST | Demonstrate a complete release, live replacement and rollback on two pinned stock Java clients without restarting the server. | Check login and application, a custom item and block, interactive furniture, an animated actor, HUD, positional audio and a skippable private camera path before and after each change. | 50, 74 |
| CT-060 | SHOULD | Keep p95 content work below 5 ms per tick for 100 animated actors with 12 visible bones each observed by 50 bots (provisional target). | Run the mandatory step 50 benchmark on documented hardware and report tick percentiles, packet bytes and counts, RSS, active displays, allocations and update frequency. | 50, 99 |
