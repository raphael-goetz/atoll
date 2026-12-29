# Atoll wordmark

The README uses a looping GIF and a matching PNG for readers who prefer
reduced motion. All three layouts use the [Studio canvas and text colours](../docs/style-guide/README.md).
The background is solid black to all four corners. The slogan reads
“Make Minecraft networks affordable again” in white (`#FAFAFA`).

The Tide lettering uses the shared grass and stone tiles. The stone faces
grade from white to light grey with charcoal sides. Only the turf, the
lantern and its light carry colour. A soft gleam crosses the stone once
per loop.

The slogan aligns to both edges of the lettering. The margins are measured
from the tallest blade of grass and the lowest point of the last line.

| Picture | Canvas | Lettering and slogan width | Jersey 10 | Top and bottom |
|---|---|---|---|---|
| README | 1280 × 400 | 768 px | 50 px | 48 px |
| GitHub | 1280 × 640 | 1024 px | 70 px | 94 px |
| Site | 1200 × 630 | 1024 px | 70 px | 89 px |

## Export

From the repository root, render the stills and the 64 frames with the native
preview tool. The GIF plays at ten frames per second for 6.4 seconds.
Keep the loop under 400 KB. Optimizing frame differences preserves the
still lettering and lets a few moving blades use very little space.

```sh
cargo run -p atoll-voyage --bin look -- banner --out banner.png
cargo run -p atoll-voyage --bin look -- social --out social.png
cargo run -p atoll-voyage --bin look -- social --size 1200x630 --out preview.png
cargo run -p atoll-voyage --bin look -- banner --film 64 --every 0.1 --cols 8 --raw --out frames.png
magick -limit thread 1 frames.png -strip +dither -crop 1280x400 +repage \
  -set delay 10 -loop 0 -layers Optimize design/banner.gif
magick banner.png -strip -define png:exclude-chunks=all design/banner.png
magick social.png -strip -define png:exclude-chunks=all design/social.png
magick preview.png -strip -define png:exclude-chunks=all crates/atoll-site/pictures/preview.png
```

## Slogan

`banner-slogan.png` is a one-bit impression of the [page’s Jersey 10](fonts/README.md).
The renderer fits each letter to whole pixels before it spaces the words.
Repeated letters keep the same shape. To refresh the mask, render at
224 pixels per em so one type cell occupies exactly 12 pixels.
Use the bundled font, FontTools with Brotli, HarfBuzz and ImageMagick.

```sh
fonttools ttLib.woff2 decompress design/fonts/jersey10/jersey10.woff2 -o jersey.ttf
hb-view jersey.ttf 'Make Minecraft networks affordable again' --font-size=224 --margin=0 --output-file=line.png
magick line.png -trim +repage -sample '279x12!' -threshold 50% -strip \
  -define png:exclude-chunks=all design/banner-slogan.png
```
