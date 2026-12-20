# Vanilla font measurements

The [default-font lookup](../src/rich_text/metrics.rs) models the unmodified
Java 26.4.1 `minecraft:default` provider chain with the uniform and Japanese
font overrides off. The build uses only measured widths. No font art, asset
downloads, system fonts or image decoders are required to use the lookup.

- `ascii_columns.json` contains 94 rightmost occupied column counts for
  U+0021 through U+007E in order. The compiler adds the one-pixel gap.
  The higher-priority space provider sets U+0020 to four pixels and U+200C to zero.
- `unicode_columns.bin` contains sorted four-byte records. The first three
  bytes are a big-endian range start. The next record ends the range, exclusively.
  The last byte gives occupied columns, with its high bit set for Unihex.
  ASCII and the space overrides bypass these ranges.
- The [measurement test](../src/rich_text/metrics/measure.rs) scans bitmap alpha
  to the last occupied column, including left padding. All three default sheets
  have a one-to-one scale. A missing character uses a five-column box.
  Unihex trims both margins on the union of sixteen scanlines, then applies
  the provider's size overrides. Its advance is half the resulting width,
  rounded down, plus one pixel. Bold adds half a pixel to Unihex glyphs
  and one pixel to the others. Sum before rounding the line up to whole pixels.

The rules follow `BitmapProvider`, `UnihexProvider` and `SpecialGlyphs` under
`net/minecraft/client/gui/font`, and `com/mojang/blaze3d/font/GlyphInfo`
in the pinned client. The lookup measures input scalars. A client that
reshapes text, changes font options or applies another resource pack can
produce different line widths.

The [Java 1.21.4 compiler fixture](https://piston-meta.mojang.com/v1/packages/a564ad80fc1a102f6a85be5e02489b972abc51f7/1.21.4.json)
has the same ASCII sheet, ASCII character grid and space provider. Its
non-Latin sheet differs. Unicode measurements target the pinned Java client.

## Reproduce the measurements

Start with the [pinned Java version metadata](https://piston-meta.mojang.com/v1/packages/2e78ccd27d8b41f8450ba452a9d47689ee544578/26.4.1.json).
It identifies the client JAR by SHA-1 `c51ee711a01fe08367403248f57ab6be85b372ac`
and references [asset index 36](https://piston-meta.mojang.com/v1/packages/0ce67b61b37acccf33b9851b92095c2b8343f9a9/36.json).
Place these extracted files together in a temporary directory outside the repository.

| Source | Files in the temporary directory |
| --- | --- |
| Client JAR, `assets/minecraft/font/include/` | `default.json`, `space.json` |
| Client JAR, `assets/minecraft/textures/font/` | `ascii.png`, `accented.png`, `nonlatin_european.png` |
| Index object `minecraft/font/include/unifont.json`, SHA-1 `402ded0eebd448033ef415e861a17513075f80e7` | `unifont.json` |
| Index object `minecraft/font/unifont.zip`, SHA-1 `ccd5ac4767ce0a9c71d1dd62f2dc25449789b5dd` | Extract its single `.hex` file as `unifont.hex` |

Set `ATOLL_FONT_ASSETS` to that directory. Run
`cargo test -p atoll-content --lib measured_font_matches_vanilla`
to compare both files byte for byte. Set `ATOLL_BLESS_FONT=1` on that
command to regenerate the two files after a deliberate pin change.
