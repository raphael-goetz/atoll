# One release for Java and Bedrock

The standard Java 26.4.1 release build also makes a Bedrock resource pack and a
private index. Authors keep one set of entries. Run `pack.check` on a draft to see
where Bedrock will look or sound different. The same warnings are available
when checking the built release. Studio groups findings marked `bedrock_only`
under **Bedrock compatibility** in the pack report. Open it to see the warnings
and follow links to affected entries. Build failures stay in the main report.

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
| `blocks` | Send properties with default values first, base components and ordered permutations. Use `block_state_token` for authored names and values. Hash the identifier and sorted states for the runtime ID. |
| `entities` | Register the actor type and use its clip map to trigger named animations. Each spawned instance still needs its own ID. |
| `pictures` | Resolve a font ID and local name with `character`. The Unicode value is the picture's number. |

Pass the previous manifest's `bedrock_allocations()` to the next build. Entries
keep their numbers from 10,000 through 32,767. All fonts share the 5,888 slots
from U+E200 through U+F8FF. Deleted entries and icons keep their reservations.
Rollback reads the original index. A capacity failure drops the companion,
reports the limit and carries forward the last good reservations. Java remains
available. Corrupt input or inconsistent artifacts still fail verification.

## Client resources

- NPCs use Bedrock's player model. When a dual release includes NPC skins,
  revision 7 of the private server registry carries one PNG per texture name.
  The server checks its hash and prepares the pixels off the tick when a
  Bedrock visitor first comes within range. If the images would exceed the
  registry size limit, the compiler warns and omits them. Older registries
  and builds without these images use the default Bedrock look.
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
  settings. Each event has one maximum distance. The compiler warns about
  conflicting distances. Music can stream.

## Delivery and integrity

The [host](../../crates/atoll-pack/src/host/bedrock.rs) stages the verified ZIP
and index alongside the Java build. Publication exposes both editions' ZIPs
together. The index stays private. Use the trusted network scope and release
with `PackHost::bedrock_index` and `PackHost::bedrock_transfer` after publication.
`PackHost::bedrock_document` adds the current item model selectors, font
characters and sound keys from the same release. The digest on the private
link covers this complete document.

The [proxy](../../crates/atoll-proxy/src/packs/bedrock.rs) selects the same
published release as Java, including a configured lobby override. The
Bedrock offer contains the manifest UUID, version, size and required flag.
With a public base URL it also advertises the [pack host](pack-hosting.md)
at `/packs/<digest>.zip`. A phone can use its cache or request pieces over
the game connection. Without a public URL only the latter two choices are
available. Java needs a reachable web address.

The proxy reads one verified piece at a time off the connection task, up to
256 KiB per piece. It checks the ID, version and position before reading.
Connections share the catalog and index. No connection holds a ZIP in memory.
A changed destination invalidates a pending download. The default pack
deadline is 20 seconds. Declining a required pack or failing to load it
ends the login with the same reason as Java. If the player declines an
optional pack or it fails to load, the proxy sends an empty stack and waits
for confirmation. That player receives only built-in definitions.

The [private link](bedrock.md#joining-a-game-server) carries the decision
and the index digest. A managed server without the matching definitions
requests the index in 128 KiB frames, with an 8 MiB total limit. Both
registry fingerprints include the index and ZIP digests. Matching worlds
reuse the confirmed tables. A different index or ZIP triggers a reload at
the same proxy. A new release ID alone does not force a reload.

## What the world sends

The [wire adapter](../../crates/atoll-wire/src/bedrock/world/resources.rs)
builds item components, block properties and permutations, and actor type
identifiers for the waiting room and managed servers. Registering an actor
type does not spawn it. A custom item keeps its server identity through
moves, drops, pickup and equipment changes. The client sees its own item
number, count, name and lore. A use names the selected slot and stack.
The server checks its own inventory before dispatching the game action.

For blocks, the [world adapter](../../crates/atoll-pumpkin/src/blocks/bedrock.rs)
checks the logical record and physical state together. A vanilla block that
shares a carrier stays vanilla. Initial chunks, edits and prediction
corrections use the same oriented state. Bedrock receives the authored
light and collision components. The server uses the carrier's collision
class and the custom hardness for Bedrock mining. Device rendering and
lighting still need the phone checks below.

Sorted paths, canonical JSON and fixed ZIP metadata make the bytes repeatable.
The [manifest](https://learn.microsoft.com/en-us/minecraft/creator/reference/content/addonsreference/packmanifest?view=minecraft-bedrock-stable)
uses version 1.0.0. Its header and module UUIDs derive from the manifest template,
member paths and content hashes. Private changes alone leave the download cached.
Paths are lowercase ASCII and at most 80 bytes. Limits are 65,534 members and
256 MiB uncompressed. Before staging, verification reopens the ZIP, checks its
members and [resolves references](../../crates/atoll-pack/src/compiler/bedrock/validate.rs)
against the finished files and private registrations.

## Menus

The [menu adapter](../../crates/atoll-pumpkin/src/menus/bedrock.rs) uses a form
for a nonempty list of consecutive buttons starting at slot zero. Each must
have an action, a count of one and an icon other than a paging arrow.
Everything else opens as a chest. Empty slots, decorations, counters and
paging controls keep their positions. Bedrock pads the grid to three or six
rows. The temporary chest blocks are visible only to the viewer. Closing
the menu restores the current terrain.

Both screens feed the same server actions, visit checks, permissions and
rate limit as Java. Buttons never move items. A click racing a value refresh
can still run if the actions stayed the same. A successful click, a page turn
or a change of actions retires the previous form or stack IDs. A late reply
cannot select a button on a replacement page.

## Text and HUD

The [HUD adapter](../../crates/atoll-pumpkin/src/hud.rs) uses the common
locale, bindings and bar layout. It updates stock title and subtitle text,
the action bar, timed notices, boss bars and sidebar scores. Changed values
keep the same bar or score ID. The server evaluates released sidebar and
player-list templates at their own intervals. When several templates name
one surface, the lowest content ID wins. Visible template rows precede
individual HUD rows. The client limits how many fit.

Bedrock keeps its own roster. Header and footer share one bar above the
player, separated by a dot. Names, order and visibility stay with the
native roster. Custom name formats and rank sorting are unavailable.
`index.hud(&registry)?.line(id, locale, values)` previews a stock line.
In messages, labels and HUDs the recipient's pack maps each styled font run
to its picture page, including raised and lowered icons. Unstyled player
text is left alone. Stock text flows in order. Exact positions, overlapping
layers and menu backgrounds are lost.

## Sound and scenes

[Playback](../../crates/atoll-pumpkin/src/sounds.rs) uses the same recipients,
position or moving listener, volume and pitch as Java. Bedrock stops sounds
by name. Each released event therefore has a name per mixer channel, all
pointing at the same recordings. Stopping music leaves a simultaneous block
effect alone. Master, ambient and voice use the neutral slider. Built-in
game cues use [Bedrock event names](https://playsoundlist.xyz/) and the
client's own slider assignments. An unmapped vanilla event can be silent.

The [scene camera](../../crates/atoll-pumpkin/src/scenes/camera.rs) follows
the shared timeline using the stock free camera and black fades. If a shot
leaves the terrain around the viewer, the phone returns to the player's
view and later cues continue. Java-only display decorations and particle
options are omitted. Sneak skips a skippable scene. Leaving releases the
viewer's scene, and changing servers clears the camera and stops audio.

## Proposal for custom interface files

The pack ships no interface overrides.

A future opt-in interface pack could reserve screen regions for layered
pictures and custom backgrounds. Keep a stock text equivalent for each region.
Test touch controls, safe areas, interface scale, small screens and controller
navigation for every supported client version. Disable a layout on versions
where it would cover a control or hide a message.

## First look on a phone

Ask the host for the address and port of a Bedrock test server with these
examples set up. Have a friend join to compare what you both see.

1. **Check the download.** In Minecraft, open **Play**, then **Servers** and
   **Add Server**. Enter the address and port, join and accept the resource pack.
   The lobby should open with its custom pictures. Leave and rejoin. The same
   pack should load without another download. Have the host change a picture
   and offer the update through the game alone. Rejoin and check that the new
   picture replaces the old one.
2. **Try the Ghost House items.** Start a round on opposite teams. The ghost
   should hold a sickle and the other player a candlestick. Compare the
   inventory icons and the models in each other's hands. The handles should
   sit in the palms. Check that the ghost's headgear leaves their view clear.
3. **Place a glowing half block.** Face two different directions as you place
   two copies beside each other. The front should turn with you. Walk onto
   them and check that your feet rest halfway up. In the dark they should
   light the floor. Hold to break each one with the same tool. Both should
   take the same amount of time.
4. **Walk around the models.** Circle a chair and a moving creature, then look
   at the ghost in a dark spot. The chair should stay on the
   floor, the creature's limbs should bend at the joints and its markings
   should stay on the same side. The eyes should glow while the cloth darkens.
5. **Check words, pictures and sound.** Switch to another language the host
   has prepared and reopen the menu. The labels should change. Look for the
   same icon in chat and the sidebar, with no empty squares. Turn a page
   and tap a button once. Its action should run once. Start the test scene.
   The camera should move, then return to you when you sneak. The round
   title should be readable and the progress bar should fill.
   Walk away from the music box until it fades. Lower the music volume during
   a music track. The track should get quieter while nearby effects stay audible.
