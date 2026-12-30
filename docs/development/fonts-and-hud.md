# Fonts and HUD layout

This page covers CT-012, CT-033, CT-034, CT-037 and the handle model in
GM-023. [Layout](../../crates/atoll-content/src/hud/layout.rs) uses the same
Rust code in Studio WASM and on the server. It outputs one Java component
and its drawing instructions. Delivery belongs to the [HUD runtime](../architecture/hud-menu-runtime.md).

## Author and freeze

Install [`Kraken::register_huds`](../../crates/atoll-kraken/src/builtin/hud.rs)
once per network to enable `atoll.font` and `atoll.hud` version 1. This is
separate from the five live presentation schemas. Within `Kraken::submit_with`,
call `hud_content` with the frozen graph and its verified asset catalog. It
also includes active items, blocks and their dependencies. Compilation resolves
the glyph names against the selected font revisions.

For example, the following font defines a coin and a signed cursor movement.
Replace the example digest with the imported PNG's BLAKE3 address.

```json
{
  "glyphs": {
    "coin": {
      "kind": "bitmap",
      "source": {
        "path": "port:textures/ui/coin.png",
        "hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
      },
      "height": 8,
      "ascent": 7
    },
    "back": {"kind": "space", "advance": -4}
  }
}
```

[The allocator](../../crates/atoll-pack/src/compiler/allocation.rs) visits
permanent font IDs and local names in sorted order. Each font has its own
U+E000–U+F8FF range. Always set `CompileOptions::previous` from the last
successful build of the same target and world. Deleting a name retires its
slot. Restoring that name restores its character. A key rename keeps the
font ID and assignments. A duplicate reservation fails with
`AllocationConflict`. A full range fails with `GlyphExhausted` at the
unassigned name. Reserve `atoll:space` and `atoll:shift/` for the compiler.

[Bitmap lowering](../../crates/atoll-pack/src/compiler/fonts.rs) measures
the last nonzero alpha column across all rows. Left padding counts, right
padding does not. Java scales this width by rendered height divided by source
height, rounds to the nearest pixel and adds one pixel. A blank image advances
one. The outer `GlyphMetrics.advance` is authoritative even when a legacy
`glyph.advance` hint is present. Use `ascent` for pixels above the baseline.
Positive `y` moves an icon down. Negative `y` moves it up. When the shifted
ascent exceeds the height, the compiler adds transparent bottom padding in
whole source heights and scales the provider height accordingly. The original
and padded cells must each fit 256 × 256 source pixels.

## Compose a line

A localized action bar using that coin might look like this. Use the actual
font ID issued by Kraken and supply an integer `coins` binding.

```json
{
  "surface": "action_bar",
  "width": 182,
  "elements": [
    {
      "anchor": "right",
      "x": -3,
      "parts": [
        {"kind": "icon", "glyph": {"font": "cnt_00000000000000000000000001", "glyph": "coin"}},
        {"kind": "space", "advance": 2},
        {
          "kind": "text",
          "packaged": "<color:gold>Coins </color>",
          "translations": {"de": "<color:gold>Münzen </color>"}
        },
        {"kind": "number", "value": "coins"}
      ]
    }
  ]
}
```

- A definition targets `action_bar`, `boss_bar` (the bar's title), `title`,
  `subtitle`, `sidebar` (one row) or `notice` (a temporary action bar).
  Only a notice takes `duration_ticks`, which must be positive. The default
  surface is the action bar. Width defaults to 182 unscaled font pixels.
- Absolute `layers` of `{glyph, x, y}` draw first in order. Each subsequent
  `elements` group positions its measured parts together using `left`,
  `center` or `right` alignment plus signed `x`. Explicit overlap and
  drawing beyond either edge are allowed. The final movement restores the
  declared canvas width so the client can center the whole line consistently.
- Text uses [rich text](rich-text.md) with one typed binding signature per
  localized field. Each field tries the exact normalized locale, its language
  and finally `packaged`. Use icons for custom fonts. Client translations,
  keybinds, font switches and line breaks would invalidate measurement and
  are rejected. Substituted strings remain literal in logical Unicode order.
- A `bar` uses `filled` and `empty` bitmap references, `segments` from 1 to
  128, and integer `value` and `maximum` fields. Integers can be literals or
  binding names. The number filled is the floor of `segments × value / maximum`.
  Values must be between zero and a positive maximum. Each cell reserves the
  larger advance so the adjacent text stays put as the bar changes.
- The [shared space provider](../../crates/atoll-content/src/hud/registry.rs)
  encodes signed powers of two from half a pixel to 8,192 pixels. Bold
  Unihex advances can include a half-pixel. Center alignment rounds down
  to the nearest half-pixel. The [measured default font](../../crates/atoll-content/data/README.md)
  assumes the pinned Java client with default font options. Client-side
  shaping, bidirectional reordering, alternate fonts and GUI scale still
  need stock-client review.
- Use at most 256 total layers and parts, 64 translations per field and a
  canvas from 1 to 4,096 pixels. The result is limited to 4,096 characters
  including movement glyphs and 65,536 bytes of compact component JSON.

## Stage, preview and deliver

1. Build on a worker and verify the [pack](../../crates/atoll-pack/README.md).
   Compiler revisions 5 and 6 bind the measured advances, private registry and
   optional shader profiles to one manifest. Rebuild packs from before revision 5
   with their retained allocations. Pin the verified artifacts and allocation
   digest in Kraken, then stage and publish under the release ID.
2. Load `PackManifest::hud_registry` with trusted registry bytes or use
   `PackHost::hud_registry` for a published build. For an editor preview
   use `HudRegistry::for_preview` with [`hud.get` and `font.get`](../api/README.md#inspect-fonts-and-preview-a-hud)
   results from one release. Edited offsets and new glyphs require a pack
   rebuild before delivery.
3. Call `registry.preview(id, locale, &values)` for each viewer. The
   `component.extra` children and `runs` correspond one to one. Each run has
   its starting `x`, signed `advance` and paint instructions. A bitmap uses
   the original asset reference, height and effective ascent. A text run
   supplies plain text with styles in the component. A space paints nothing.
4. The base ZIP always carries the complete layout. Optional shader layers
   need a `ShaderProfile` listing tested targets and exact asset hashes.
   Untested targets omit the layer with a warning. Ordinary overlays cannot
   supply shaders or replace measured resources. No shader support is
   advertised by default. A declined shader layer leaves the base unchanged.
5. The adapter owns [viewer handles](../../crates/atoll-content/src/hud/handles.rs).
   Issue a fresh scope on connection or match entry and check the full
   viewer, scope and handle identity for each create, update and remove.
   Resolve the specified release only after its base pack is usable for that
   session. On expiry remove the notice and restore the covered line.
   On scope exit release its handles. Scheduling, authorization and sending
   packets belong to the HUD runtime.

## Reproduce the layout check

The [golden test](../../crates/atoll-content/tests/hud_parity.rs) checks
both editor and server paths on all six surfaces with English and Hebrew
text, CJK glyphs, fractional advances and overlaid icons. It compares
the same BLAKE3 digest of canonical JSON on both targets.

Run `cargo test -p atoll-content --test hud_parity` natively, then
`cargo build -p atoll-content --target wasm32-unknown-unknown --test hud_parity --message-format=json`.
Use the emitted test executable path from the Cargo artifact message as
`$WASM`. With the workspace's matching wasm-bindgen CLI and a temporary
output directory `$OUT`, run
`wasm-bindgen --target nodejs --out-dir "$OUT" --out-name hud "$WASM"`
and `node "$OUT/hud.js"`. The generated bindings invoke the Rust assertion
at module startup. No browser-specific layout implementation is needed.
