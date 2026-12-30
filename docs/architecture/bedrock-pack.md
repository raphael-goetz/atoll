# One release for Java and Bedrock

The standard Java 26.4.1 release build also makes a Bedrock resource pack and a
private index. Authors keep one set of entries. Run `pack.check` on a draft to see
where Bedrock will look or sound different. Each warning points to the entry.
The same warnings are available when checking the built release.

The [compiler](../../crates/atoll-pack/src/compiler/mod.rs) validates the shared
snapshot and resolves imports once. `compile_release` builds the companion from
the resolved resources, before Java splits its optional layers. Bedrock gets a
single ZIP with the base pack's required flag. The standalone `compile` API,
older builds and the Java compatibility target can still be Java only.

## Names and registrations

Load the [index](../../crates/atoll-pack/src/compiler/bedrock/index.rs) for the
release selected by the server. Resolve entries by permanent content ID.
Simple keys such as `atoll:bell` keep their spelling. Other namespaces, reserved
prefixes, long keys and punctuation use an abbreviated name with a digest.
Always look up the name, even when the key seems easy to predict.

| Index field | How to use it |
| --- | --- |
| `entries` | Read the name and number for each entry. Play sound events by name. |
| `items` | Pair the entry's name and number with its component object. |
| `blocks` | Send properties with default values first, base components and ordered permutations. Use `block_state_token` for authored names and values. Compute state positions against the client's full palette. |
| `entities` | Register the actor type and use its clip map to trigger named animations. Each spawned instance still needs its own ID. |
| `pictures` | Resolve a font ID and local name with `character`. The Unicode value is the picture's number. |

Pass the previous manifest's `bedrock_allocations()` to the next build. Entries
keep their numbers from 10,000 through 32,767. All fonts share the 5,888 slots
from U+E200 through U+F8FF. Deleted entries and icons keep their reservations.
Rollback reads the original index. A capacity failure drops the companion,
reports the limit and carries forward the last good reservations. Java remains
available. Corrupt input or inconsistent artifacts still fail verification.

## Client resources

- Creatures and furniture use client entities. The [model exporter](../../crates/atoll-model/src/bedrock)
  packs faces into an atlas and writes bones, pivots, cube rotations and clips.
  Multiple actors can use one rig. Movement selects clips by ground speed.
- Items have inventory icons. Three-dimensional items use
  [attachables](https://learn.microsoft.com/en-us/minecraft/creator/documents/attachables?view=minecraft-bedrock-stable)
  for hands and head. Models that rely on unavailable game assets can fall back
  to the base item. No game files are bundled.
- Blocks use terrain textures and geometry. The index carries collision,
  emitted light and mining time. Each property supports up to 16 values,
  with at most 65,536 state combinations per block.
- [Picture pages](https://wiki.bedrock.dev/text/custom-emojis) contain 16 rows
  of 16 fixed cells, each 16 pixels square. Custom spacing and raised baselines
  do not carry over. Some client menus use a different text renderer and may
  omit these pictures.
- Language files include authored item names, lore and HUD text with fallback
  for missing translations. The client can select only languages it supports.
  Dynamic messages and bound values still come from the server.
- Sound events expand to weighted recordings with volume, pitch and streaming
  settings. An event has one mixer category and one maximum distance. Shared
  events with conflicting settings produce a warning. Music can stream.

## Delivery and integrity

The [host](../../crates/atoll-pack/src/host/bedrock.rs) stages the verified ZIP
and index alongside the Java build. Publication exposes both editions' ZIPs
together. The index stays private. Use the trusted network scope and release
with `PackHost::bedrock_index` and `PackHost::bedrock_transfer` after publication.

1. Read `offer()` for the ID, version, required flag, length, SHA-256 and chunk
   counts. With a public base URL the offer also points to the existing
   [pack host](pack-hosting.md) at `/packs/<digest>.zip`.
2. Without a public base URL, serve `chunk(pack_id, index)` on the game
   connection. Each response gives the byte offset and up to 256 KiB. Requests
   can repeat or arrive out of order. An unrelated ID, stale version or invalid
   position fails before reading.
3. Keep the offer and index together on the connection. Compare the private
   index digest separately when moving between servers. A changed registration
   can require fresh tables even if the player already has the ZIP.

The connection adapter owns the exchange with the client. Preparing a transfer
does not send packets or establish that a player applied the pack.

Sorted paths, canonical JSON and fixed ZIP metadata make the bytes repeatable.
The [manifest](https://learn.microsoft.com/en-us/minecraft/creator/reference/content/addonsreference/packmanifest?view=minecraft-bedrock-stable)
uses version 1.0.0. Its header and module UUIDs derive from the manifest template,
member paths and content hashes. Private changes alone leave the download cached.
Paths are lowercase ASCII and at most 80 bytes. Limits are 65,534 members and
256 MiB uncompressed. Before staging, verification reopens the ZIP, checks its
members and [resolves references](../../crates/atoll-pack/src/compiler/bedrock/validate.rs)
against the finished files and private registrations.

## HUD today and proposed extensions

`index.hud(&registry)?.line(id, locale, values)` uses the common text formatter,
bindings and segmented bars. It returns a title, subtitle, action bar, timed
notice, sidebar row or boss bar label for the connection adapter. Stock text
flows in order. Exact positions, overlapping layers and menu backgrounds are
lost. The pack ships no interface overrides.

A future opt-in interface pack could reserve screen regions for layered
pictures and custom backgrounds. Keep a stock text equivalent for each region.
Test touch controls, safe areas, interface scale, small screens and controller
navigation for every supported client version. Disable a layout on versions
where it would cover a control or hide a message.

## First five checks on a device

1. Join with a fresh cache over the web, then with only the game port reachable.
   Rejoin unchanged and again after editing a texture. Check download prompts.
2. Compare an asymmetric item in inventory, in both hands, on another player
   and on the head. Check the direction of the handle.
3. Place each orientation of a block, walk over its collision box, check the
   light at night and time a break.
4. Walk around a Ghost House creature and rotated furniture. Check left and
   right, bent joints, face textures, glowing eyes in darkness and moving clips.
5. Switch languages. Check pictures in chat, menus and the sidebar, a title
   and a changing bar. Listen for near and distant sounds and adjust the music
   slider. Check lowercase page and language filenames on a case-sensitive device.
