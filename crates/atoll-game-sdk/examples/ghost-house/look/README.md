# Ghost House artwork and sound

These original models, pixels and sounds were made for Atoll in Rust. They
share the game SDK's license, MIT OR Apache-2.0. No client assets, samples or
fonts are included.

Run from the workspace root.

```sh
cargo xtask ghost-look
cargo run -p xtask --features ghost-sounds -- ghost-look --sounds
cargo xtask ghost-look --sheet target/ghost-sheet
```

The first command rebuilds the art and entries using the checked-in Ogg files.
The second also synthesizes the recordings and needs a C compiler for the
bundled Vorbis libraries. The last command writes software previews and plots
of the source audio. Open `look.png` for the figure beside a 32-unit player,
the equipment, the powers and the caught face. Compare the hotbar icons
at actual size and at three times that size on light and dark backgrounds.
`textures.png` shows each texture at ten times its size and at actual size.
`ghost-night.png` estimates visibility at 3 and 20 blocks in the dark.
`hands.png` shows the left and right grips in first person, then in third
person. These are orthographic views with a square for the fist. Check the
perspective and swing in a client.

On the audio plots, time runs left to right in milliseconds.
Below each waveform, higher frequencies are higher up (Hz). Bright bands are
louder. The plots and model views need no encoder.

## Editing the pixels

The drawings in `xtask/src/ghost_look` use one character per pixel. A dot
cuts through the surface. The other characters select colours from the
palette, starting at `0` and continuing with `A` after `9`. Every texture
is 16×16 with at most 16 colours, including transparency. Each face takes
one pixel per model unit. Edit the box dimensions and the top left corner
of its patch together. Run `cargo test -p xtask ghost_look` after rebuilding.

The brass key has a skull on its bow and stacks up to 64. The sickle has a
blue edge and the candlestick holds three candles. Each has its own hand,
inventory, ground and item frame views.

The haunted see a winged boot for Sprint, a skull springing from a box for
Leap, a red cloak for Vanish and a bomb with a lit fuse for Smoke. Ghosts
see a diving bat for Dash, a heart in blue flames for Rush, a purple urn
for Mist and a screaming skull for Shriek.

## Use in a release

The scaffold reads this folder and plans the draft and asset library together.
Another built-in template can put a `look` folder next to its component.
Map namespaced file names to BLAKE3 digests in `assets.json`. Remove the
namespace to get the path here. Include textures referenced inside models.
Each row of `entries.json` gives Kraken's key, schema, version and payload
for an item, sound, font or HUD. Optional `titles.json` binds a title key
to a font key, glyph and width. A repeated scaffold keeps existing entries
and paths. Copies of the game share these names.
See `xtask/src/ghost_look/tests.rs` for the working import and pack build.

* Equip `ghost_house:ghost` on the head of the invisible player. The Java
  model keeps the head transform. The editable `ghost.bbmodel` embeds the
  same shroud, but baking it directly drops display transforms. The figure
  tilts with the wearer's head. The game resolves its release ID with
  `ctx.released_item` and locks slot 39.
* For the house, show the same item as a public `Head` prop at eye height
  with scale 0.625. Show `ghost_house:eyes` at the same pose with full
  brightness. Each cube sits behind a one-pixel opening in a black socket.
  Move both layers together when changing the model. Without the pack the
  skull stands in for the figure and the eyes stay hidden. The cloth has
  a dim glow in unlit rooms.
* Use the assigned ID of font `ghost_house:face` in a title layer at (0, 0)
  with glyph `caught` and width 101. Show it once and clear the handle. Respect
  the player's `/pictures off` choice. The title scale is fixed, so cropping
  varies by GUI scale. The game calls `ctx.picture` with the HUD key
  `ghost_house:caught`.
* Play events by `ghost_house:sound/<name>`. Their English subtitles double
  as fallback translation keys. Repeat the hunt at normal pitch every 240
  ticks. The file wraps continuously. Server or packet delays can leave a gap.

## Listening notes

All eleven files are mono Vorbis at 44.1 kHz, with peaks near −3 dBFS.
The event levels keep the distant sounds low.

| Name | What to listen for |
| --- | --- |
| heart_far | Two low, muffled falls in pitch with long reflections, like a pulse through a wall. |
| heart_near | A much tighter pair with a gritty chest resonance, urgent enough to crowd the next beat. |
| breath | Filtered air draws in through teeth and spills out lower, close to one ear. |
| whisper | A hiss between shifting vowel resonances suggests a sentence that never finishes. |
| hunt | Slightly mismatched bass tones beat under a rising dissonance that recedes every twelve seconds. |
| music_box | A slowing cylinder plucks paired, detuned tines in an original tune that ends unresolved. |
| shriek | A gasp gives way to two slipping pitches in a resonant throat, then a long fall away. |
| creak | A sticking hinge excites wood and metal in two reluctant pushes. |
| clock | A hard hammer wakes a deep, wavering bell that hangs over the hall. |
| key | Four bright, uneven metal contacts sound like a loose key lifted from a ring. |
| lock | Small tumblers chatter, the bolt scrapes and a heavy double clunk confirms it is open. |
